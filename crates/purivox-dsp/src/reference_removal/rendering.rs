use std::collections::HashMap;
use std::path::PathBuf;

use crate::error::{PurivoxError, Result};
use crate::reference_removal::dsp::alignment::{
    AlignmentScore, align_audio, alignment_score, alignment_score_summary,
};
use crate::reference_removal::dsp::cancel::{
    DEFAULT_TRUE_PEAK_CEILING_DBTP, enforce_true_peak_ceiling, process_audio_multi_async,
};
use crate::reference_removal::dsp::stretch::time_stretch;
use crate::reference_removal::models::{
    IsolationJob, IsolationResult, OutputTracks, StageAnalysis, TimelineClip,
};
use crate::reference_removal::outputs::export_tracks_async;
use crate::shared::audio::{
    AudioData, BLOCK_FRAMES, compute_audio_rms_dbfs, conform_rate, copy_audio, create_pcm_audio,
    read_audio, read_audio_range,
};
use crate::shared::progress::{
    AsyncYield, CancellationToken, ProgressFn, SyncYield, block_on_ready, report_progress,
    report_progress_kv,
};

pub(crate) fn split_channels_mut(
    slice: &mut [f32],
    channels: usize,
    frames: usize,
) -> Vec<&mut [f32]> {
    let mut out = Vec::with_capacity(channels);
    let mut rest = slice;
    for _ in 0..channels {
        let (head, tail) = rest.split_at_mut(frames);
        out.push(head);
        rest = tail;
    }
    out
}

fn fade_frames(length: usize, sample_rate: u32) -> usize {
    ((0.05 * sample_rate as f64).round() as usize)
        .max(1)
        .min(length / 2)
}

#[inline]
fn raised_cosine_weight(i: usize, fade: usize) -> f32 {
    0.5 * (1.0 - (std::f32::consts::PI * (i as f32) / (fade as f32)).cos())
}

fn blend_segment(
    destination: &mut AudioData,
    stage_start: usize,
    processed: &AudioData,
    sample_rate: u32,
) {
    let length = processed.frames();
    let fade = fade_frames(length, sample_rate);
    let channels = destination.channels().min(processed.channels());

    for ch in 0..channels {
        let dst = &mut destination.channel_mut(ch)[stage_start..stage_start + length];
        let src = processed.channel(ch);

        if fade > 0 {
            for i in 0..fade {
                let w = raised_cosine_weight(i, fade);
                dst[i] = dst[i] * (1.0 - w) + src[i] * w;
            }
        }

        let body_end = length - fade;
        let mut pos = fade;
        while pos < body_end {
            let end = (pos + BLOCK_FRAMES).min(body_end);
            dst[pos..end].copy_from_slice(&src[pos..end]);
            pos = end;
        }

        if fade > 0 {
            let tail_start = length - fade;
            for i in 0..fade {
                let w = 1.0 - raised_cosine_weight(i, fade);
                dst[tail_start + i] = dst[tail_start + i] * (1.0 - w) + src[tail_start + i] * w;
            }
        }
    }
}

fn accumulate_segment(
    destination: &mut AudioData,
    stage_start: usize,
    processed: &AudioData,
    sample_rate: u32,
) {
    let length = processed.frames();
    let fade = fade_frames(length, sample_rate);
    let channels = destination.channels().min(processed.channels());

    for ch in 0..channels {
        let dst = &mut destination.channel_mut(ch)[stage_start..stage_start + length];
        let src = processed.channel(ch);

        if fade > 0 {
            for i in 0..fade {
                let w = raised_cosine_weight(i, fade);
                dst[i] += src[i] * w;
            }
        }

        let body_end = length - fade;
        let mut pos = fade;
        while pos < body_end {
            let end = (pos + BLOCK_FRAMES).min(body_end);
            for i in pos..end {
                dst[i] += src[i];
            }
            pos = end;
        }

        if fade > 0 {
            let tail_start = length - fade;
            for i in 0..fade {
                let w = 1.0 - raised_cosine_weight(i, fade);
                dst[tail_start + i] += src[tail_start + i] * w;
            }
        }
    }
}

fn clips_overlap(clips: &[&TimelineClip], sample_rate: u32) -> bool {
    let mut spans: Vec<(usize, usize)> = clips
        .iter()
        .map(|c| {
            (
                (c.stage_start * sample_rate as f64).round() as usize,
                (c.stage_end * sample_rate as f64).round() as usize,
            )
        })
        .collect();
    spans.sort_by_key(|s| s.0);
    spans.windows(2).any(|w| w[1].0 < w[0].1)
}

const MINIMUM_ALIGNMENT_SCORE: f64 = 0.08;
const RESIDUAL_REALIGN_THRESHOLD: f64 = 0.12;
const MAX_JOINT_REFS: usize = 4;
const INTERVAL_SNAP_SECONDS: f64 = 0.25;
const CONTEXT_PAD_SECONDS: f64 = 1.0;

enum PlacementDecision {
    Timeline,
    Aligned,
    Skip,
}

fn placement_decision(raw: AlignmentScore, aligned: AlignmentScore) -> PlacementDecision {
    let raw_ok = raw.local >= MINIMUM_ALIGNMENT_SCORE;
    let aligned_ok = aligned.local >= MINIMUM_ALIGNMENT_SCORE;
    match (raw_ok, aligned_ok) {
        (false, false) => PlacementDecision::Skip,
        (true, false) => PlacementDecision::Timeline,
        (false, true) => PlacementDecision::Aligned,
        (true, true) => {
            if raw.median > aligned.median {
                PlacementDecision::Timeline
            } else {
                PlacementDecision::Aligned
            }
        }
    }
}

fn placed_source(
    stage: &[&[f32]],
    source: &[&[f32]],
    sample_rate: u32,
    name: &str,
    token: &CancellationToken,
) -> Result<PlacementDecisionResult> {
    let aligned = align_audio(stage, source, sample_rate, token, false)?;
    let aligned_refs: Vec<&[f32]> = aligned.iter().map(|c| c.as_slice()).collect();
    let raw = alignment_score_summary(stage, source, sample_rate);
    let aligned_score = alignment_score_summary(stage, &aligned_refs, sample_rate);
    match placement_decision(raw, aligned_score) {
        PlacementDecision::Skip => {
            tracing::info!(
                "skipping weak source match for {} (quality {:.4}/{:.4}, aligned {:.4}/{:.4})",
                name,
                raw.median,
                raw.local,
                aligned_score.median,
                aligned_score.local
            );
            Ok(PlacementDecisionResult::Skip)
        }
        PlacementDecision::Timeline => {
            tracing::info!(
                "keeping matched timeline position for {} (quality {:.4}/{:.4}, aligned {:.4}/{:.4})",
                name,
                raw.median,
                raw.local,
                aligned_score.median,
                aligned_score.local
            );
            Ok(PlacementDecisionResult::Timeline(raw.median))
        }
        PlacementDecision::Aligned => {
            tracing::info!(
                "using drift alignment for {} (quality {:.4}/{:.4}, raw {:.4}/{:.4})",
                name,
                aligned_score.median,
                aligned_score.local,
                raw.median,
                raw.local
            );
            Ok(PlacementDecisionResult::Aligned(
                aligned,
                aligned_score.median,
            ))
        }
    }
}

enum PlacementDecisionResult {
    Timeline(f64),
    Aligned(Vec<Vec<f32>>, f64),
    Skip,
}

struct AlignedClip {
    stage_start: usize,
    stage_end: usize,
    channels: Vec<Vec<f32>>,
    quality: f64,
    name: String,
}

struct PreparedClip {
    stage_start: usize,
    stage_end: usize,
    raw_source: Vec<Vec<f32>>,
    aligned: Option<AlignedClip>,
    quality: f64,
    name: String,
}

#[allow(clippy::too_many_arguments)]
fn prepare_clip_for_alignment(
    job: &IsolationJob,
    clip: &TimelineClip,
    stage: &AudioData,
    token: &CancellationToken,
    cached_sources: &mut HashMap<PathBuf, AudioData>,
    source_counts: &HashMap<PathBuf, usize>,
) -> Result<Option<PreparedClip>> {
    let Some(clip_source) = &clip.source else {
        return Ok(None);
    };
    let rate = stage.sample_rate();
    let total_frames = stage.frames();
    let stage_start = ((clip.stage_start * rate as f64).round() as isize).max(0) as usize;
    let stage_end =
        total_frames.min(((clip.stage_end * rate as f64).round() as isize).max(0) as usize);
    if stage_end <= stage_start {
        return Ok(None);
    }
    let length = stage_end - stage_start;
    let mix_audio = stage.slice_frames(stage_start, stage_end)?;

    let mut owned_reference: Option<AudioData> = None;
    let offset_seconds: f64;
    if !cached_sources.contains_key(clip_source) {
        if let Some((raw_audio, off)) = read_audio_range(
            clip_source,
            clip.source_start,
            clip.source_end,
            token,
            Some(rate),
        )? {
            let conformed = conform_rate(raw_audio.into_stereo()?, rate, token)?;
            owned_reference = Some(conformed);
            offset_seconds = off;
        } else {
            let conformed =
                conform_rate(read_audio(clip_source, token)?.into_stereo()?, rate, token)?;
            offset_seconds = 0.0;
            if cfg!(not(target_arch = "wasm32"))
                && source_counts.get(clip_source).copied().unwrap_or(0) > 1
            {
                cached_sources.insert(clip_source.clone(), conformed);
            } else {
                owned_reference = Some(conformed);
            }
        }
    } else {
        offset_seconds = 0.0;
    }

    let mut source_vecs: Vec<Vec<f32>> = {
        let reference: &AudioData = match (&owned_reference, cached_sources.get(clip_source)) {
            (Some(r), _) => r,
            (None, Some(c)) => c,
            (None, None) => return Ok(None),
        };

        let source_start =
            (((clip.source_start - offset_seconds) * rate as f64).round() as isize).max(0) as usize;
        let source_end = reference.frames().min(
            (((clip.source_end - offset_seconds) * rate as f64).round() as isize).max(0) as usize,
        );
        if source_end <= source_start {
            return Ok(None);
        }

        let ref_channels = reference.channels();
        (0..ref_channels)
            .map(|c| reference.channel(c)[source_start..source_end].to_vec())
            .collect()
    };
    drop(owned_reference);

    let name = clip_source
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("source")
        .to_string();

    tracing::debug!(
        "clip {}: stage={:.2}..{:.2}s source={:.2}..{:.2}s speed={:.4} conf={:.3}",
        name,
        clip.stage_start,
        clip.stage_end,
        clip.source_start,
        clip.source_end,
        clip.speed,
        clip.confidence
    );

    if (clip.speed - 1.0).abs() > 1e-9 {
        tracing::info!("stretching {} by {:.4}", name, clip.speed);
        let refs: Vec<&[f32]> = source_vecs.iter().map(|c| c.as_slice()).collect();
        source_vecs = time_stretch(&refs, rate, clip.speed, token)?;
    }

    let mix_slices = mix_audio.channels_slices();
    let src_refs: Vec<&[f32]> = source_vecs.iter().map(|c| c.as_slice()).collect();
    let (aligned, quality, raw_source) = if job.auto_align {
        match placed_source(&mix_slices, &src_refs, rate, &name, token)? {
            PlacementDecisionResult::Aligned(mut al, q) => {
                for ch_vec in &mut al {
                    ch_vec.resize(length, 0.0);
                }
                let keep_raw = if q < RESIDUAL_REALIGN_THRESHOLD {
                    source_vecs
                } else {
                    Vec::new()
                };
                (
                    Some(AlignedClip {
                        stage_start,
                        stage_end,
                        channels: al,
                        quality: q,
                        name: name.clone(),
                    }),
                    q,
                    keep_raw,
                )
            }
            PlacementDecisionResult::Timeline(q) => {
                let mut al = source_vecs.clone();
                for ch_vec in &mut al {
                    ch_vec.resize(length, 0.0);
                }
                let keep_raw = if q < RESIDUAL_REALIGN_THRESHOLD {
                    source_vecs
                } else {
                    Vec::new()
                };
                (
                    Some(AlignedClip {
                        stage_start,
                        stage_end,
                        channels: al,
                        quality: q,
                        name: name.clone(),
                    }),
                    q,
                    keep_raw,
                )
            }
            PlacementDecisionResult::Skip => (None, 0.0, source_vecs),
        }
    } else {
        let q = alignment_score(&mix_slices, &src_refs, rate).max(clip.confidence);
        let mut al = source_vecs;
        for ch_vec in &mut al {
            ch_vec.resize(length, 0.0);
        }
        (
            Some(AlignedClip {
                stage_start,
                stage_end,
                channels: al,
                quality: q,
                name: name.clone(),
            }),
            q,
            Vec::new(),
        )
    };
    drop(mix_audio);

    Ok(Some(PreparedClip {
        stage_start,
        stage_end,
        raw_source,
        aligned,
        quality,
        name,
    }))
}

/// Partition clips into macro-islands separated only by true zero-overlap gaps, bounding peak
/// memory while preserving full spans for alignment and active-set interval splitting.
fn group_macro_islands<'a>(
    clips: &[&'a TimelineClip],
    total_frames: usize,
    sample_rate: u32,
) -> Vec<Vec<&'a TimelineClip>> {
    let mut keyed: Vec<(usize, usize, &'a TimelineClip)> = clips
        .iter()
        .filter_map(|&c| {
            let s = ((c.stage_start * sample_rate as f64).round() as isize).max(0) as usize;
            let e = total_frames
                .min(((c.stage_end * sample_rate as f64).round() as isize).max(0) as usize);
            (e > s).then_some((s, e, c))
        })
        .collect();
    keyed.sort_by_key(|&(s, _, _)| s);
    let mut islands: Vec<Vec<(usize, usize, &'a TimelineClip)>> = Vec::new();
    let mut cur_end = 0usize;
    for item in keyed {
        let (s, e, _) = item;
        if let Some(last_island) = islands.last_mut()
            && s < cur_end
        {
            last_island.push(item);
            cur_end = cur_end.max(e);
        } else {
            cur_end = e;
            islands.push(vec![item]);
        }
    }
    islands
        .into_iter()
        .map(|grp| grp.into_iter().map(|(_, _, c)| c).collect())
        .collect()
}

/// Collect and snap sorted interval boundaries within `snap_frames` to prevent micro-slivers.
fn snap_boundaries(points: &mut Vec<usize>, snap_frames: usize) {
    points.sort_unstable();
    let mut snapped: Vec<usize> = Vec::with_capacity(points.len());
    for &pt in points.iter() {
        if let Some(&last) = snapped.last()
            && pt.saturating_sub(last) <= snap_frames
        {
            continue;
        }
        snapped.push(pt);
    }
    // Always preserve the exact final endpoint if it was snapped away.
    let snapped_len = snapped.len();
    if let (Some(&orig_last), Some(&snap_last)) = (points.last(), snapped.last())
        && orig_last > snap_last
    {
        if snapped_len >= 2 && orig_last - snap_last <= snap_frames {
            if let Some(slot) = snapped.last_mut() {
                *slot = orig_last;
            }
        } else {
            snapped.push(orig_last);
        }
    }
    *points = snapped;
}

/// Disjoint active-set interval `[start, end)` with the indices of clips covering it,
/// sorted by alignment quality descending.
struct ActiveInterval {
    start: usize,
    end: usize,
    clip_indices: Vec<usize>,
}

fn partition_active_intervals(
    spans: &[(usize, usize, f64)],
    sample_rate: u32,
) -> Vec<ActiveInterval> {
    if spans.is_empty() {
        return Vec::new();
    }
    let snap_frames = (INTERVAL_SNAP_SECONDS * sample_rate as f64).round() as usize;
    let mut pts: Vec<usize> = Vec::with_capacity(spans.len() * 2);
    for &(s, e, _) in spans {
        if e > s {
            pts.push(s);
            pts.push(e);
        }
    }
    snap_boundaries(&mut pts, snap_frames);

    let mut intervals = Vec::new();
    for win in pts.windows(2) {
        let a = win[0];
        let b = win[1];
        if b <= a {
            continue;
        }
        let len = b - a;
        let min_cover = (len / 2).max(1);
        let mut active: Vec<usize> = spans
            .iter()
            .enumerate()
            .filter_map(|(idx, &(s, e, _))| {
                let ov = e.min(b).saturating_sub(s.max(a));
                (ov >= min_cover).then_some(idx)
            })
            .collect();
        if active.is_empty() {
            continue;
        }
        active.sort_by(|&i, &j| spans[j].2.total_cmp(&spans[i].2));
        intervals.push(ActiveInterval {
            start: a,
            end: b,
            clip_indices: active,
        });
    }
    intervals
}

fn slice_clip_with_pad(clip: &AlignedClip, win_start: usize, win_end: usize) -> Vec<Vec<f32>> {
    let win_len = win_end - win_start;
    let mut out = vec![vec![0.0f32; win_len]; clip.channels.len()];
    let ov_start = clip.stage_start.max(win_start);
    let ov_end = clip.stage_end.min(win_end);
    if ov_end <= ov_start {
        return out;
    }
    let copy_len = ov_end - ov_start;
    let src_off = ov_start - clip.stage_start;
    let dst_off = ov_start - win_start;
    for (dst_ch, src_ch) in out.iter_mut().zip(clip.channels.iter()) {
        let avail = copy_len.min(src_ch.len().saturating_sub(src_off));
        if avail > 0 {
            dst_ch[dst_off..dst_off + avail].copy_from_slice(&src_ch[src_off..src_off + avail]);
        }
    }
    out
}

/// Re-align weak/skipped clips against the stage minus the strongest overlapping clip(s).
async fn residual_realign_weak_clips_async<Y: AsyncYield>(
    prepared: &mut [PreparedClip],
    stage: &AudioData,
    job: &IsolationJob,
    token: &CancellationToken,
    yielder: &mut Y,
) -> Result<()> {
    let rate = stage.sample_rate();
    let channels = stage.channels();
    let bit_depth = stage.bit_depth();

    // Collect snapshots of strongly aligned clips so we can borrow them while mutating weak ones.
    let strong_indices: Vec<usize> = prepared
        .iter()
        .enumerate()
        .filter(|(_, p)| p.aligned.is_some() && p.quality >= RESIDUAL_REALIGN_THRESHOLD)
        .map(|(i, _)| i)
        .collect();
    if strong_indices.is_empty() {
        return Ok(());
    }

    for idx in 0..prepared.len() {
        token.check()?;
        if prepared[idx].raw_source.is_empty()
            || prepared[idx].quality >= RESIDUAL_REALIGN_THRESHOLD
        {
            continue;
        }
        let w_start = prepared[idx].stage_start;
        let w_end = prepared[idx].stage_end;
        if w_end <= w_start {
            continue;
        }
        let w_len = w_end - w_start;

        let mut overlapping_strong: Vec<(f64, usize)> = strong_indices
            .iter()
            .filter_map(|&si| {
                let sc = prepared[si].aligned.as_ref()?;
                let ov = sc
                    .stage_end
                    .min(w_end)
                    .saturating_sub(sc.stage_start.max(w_start));
                (ov >= w_len / 4).then_some((sc.quality, si))
            })
            .collect();
        if overlapping_strong.is_empty() {
            continue;
        }
        overlapping_strong.sort_by(|a, b| b.0.total_cmp(&a.0));
        overlapping_strong.truncate(MAX_JOINT_REFS);

        let mix_audio = stage.slice_frames(w_start, w_end)?;
        let strong_refs: Vec<Vec<Vec<f32>>> = overlapping_strong
            .iter()
            .filter_map(|&(_, si)| {
                prepared[si]
                    .aligned
                    .as_ref()
                    .map(|sc| slice_clip_with_pad(sc, w_start, w_end))
            })
            .collect();
        if strong_refs.is_empty() {
            continue;
        }

        let mut residual = create_pcm_audio(channels, w_len, rate, bit_depth)?;
        {
            let mix_slices = mix_audio.channels_slices();
            let ref_ch_vecs: Vec<Vec<&[f32]>> = strong_refs
                .iter()
                .map(|r| r.iter().map(|ch| ch.as_slice()).collect())
                .collect();
            let ref_slices: Vec<&[&[f32]]> = ref_ch_vecs.iter().map(|v| v.as_slice()).collect();
            let mut res_slices = split_channels_mut(residual.as_mut_slice(), channels, w_len);
            process_audio_multi_async(
                &mix_slices,
                &ref_slices,
                rate,
                1.0,
                job.sigma as f32,
                token,
                &mut res_slices,
                None,
                None,
                yielder,
            )
            .await?;
        }
        drop(strong_refs);
        drop(mix_audio);

        let res_slices = residual.channels_slices();
        let src_refs: Vec<&[f32]> = prepared[idx]
            .raw_source
            .iter()
            .map(|c| c.as_slice())
            .collect();
        let name = prepared[idx].name.clone();
        let new_result = placed_source(&res_slices, &src_refs, rate, &name, token)?;
        drop(residual);

        match new_result {
            PlacementDecisionResult::Aligned(mut al, q) if q > prepared[idx].quality => {
                tracing::info!(
                    "residual re-alignment recovered {} (quality {:.4} -> {:.4})",
                    name,
                    prepared[idx].quality,
                    q
                );
                for ch_vec in &mut al {
                    ch_vec.resize(w_len, 0.0);
                }
                prepared[idx].quality = q;
                prepared[idx].aligned = Some(AlignedClip {
                    stage_start: w_start,
                    stage_end: w_end,
                    channels: al,
                    quality: q,
                    name,
                });
            }
            PlacementDecisionResult::Timeline(q) if q > prepared[idx].quality => {
                tracing::info!(
                    "residual re-alignment kept timeline for {} (quality {:.4} -> {:.4})",
                    name,
                    prepared[idx].quality,
                    q
                );
                let mut al = std::mem::take(&mut prepared[idx].raw_source);
                for ch_vec in &mut al {
                    ch_vec.resize(w_len, 0.0);
                }
                prepared[idx].quality = q;
                prepared[idx].aligned = Some(AlignedClip {
                    stage_start: w_start,
                    stage_end: w_end,
                    channels: al,
                    quality: q,
                    name,
                });
            }
            _ => {}
        }
        prepared[idx].raw_source.clear();
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn render_clip_async<Y: AsyncYield>(
    job: &IsolationJob,
    clip: &TimelineClip,
    stage_ref: Option<&AudioData>,
    output: &mut Option<AudioData>,
    backing: &mut Option<AudioData>,
    token: &CancellationToken,
    cached_sources: &mut HashMap<PathBuf, AudioData>,
    source_counts: &HashMap<PathBuf, usize>,
    on_block_progress: Option<&dyn Fn(usize, usize)>,
    yielder: &mut Y,
) -> Result<()> {
    let clip_source = match &clip.source {
        Some(p) => p,
        None => return Ok(()),
    };

    let (rate, total_frames, channels, bit_depth) = if let Some(s) = stage_ref {
        (s.sample_rate(), s.frames(), s.channels(), s.bit_depth())
    } else if let Some(o) = output.as_ref() {
        (o.sample_rate(), o.frames(), o.channels(), o.bit_depth())
    } else {
        return Ok(());
    };

    let stage_start = ((clip.stage_start * rate as f64).round() as isize).max(0) as usize;
    let stage_end =
        total_frames.min(((clip.stage_end * rate as f64).round() as isize).max(0) as usize);
    if stage_end <= stage_start {
        return Ok(());
    }
    let length = stage_end - stage_start;

    // Copy this clip's mix slice so we never alias `output` mutably and immutably.
    let mix_audio = if let Some(s) = stage_ref {
        s.slice_frames(stage_start, stage_end)?
    } else if let Some(out) = output.as_ref() {
        out.slice_frames(stage_start, stage_end)?
    } else {
        return Ok(());
    };

    // Load or fetch cached source audio at `rate`.
    let mut owned_reference: Option<AudioData> = None;
    let offset_seconds: f64;
    if !cached_sources.contains_key(clip_source) {
        if let Some((raw_audio, off)) = read_audio_range(
            clip_source,
            clip.source_start,
            clip.source_end,
            token,
            Some(rate),
        )? {
            let conformed = conform_rate(raw_audio.into_stereo()?, rate, token)?;
            owned_reference = Some(conformed);
            offset_seconds = off;
        } else {
            let conformed =
                conform_rate(read_audio(clip_source, token)?.into_stereo()?, rate, token)?;
            offset_seconds = 0.0;
            if cfg!(not(target_arch = "wasm32"))
                && source_counts.get(clip_source).copied().unwrap_or(0) > 1
            {
                cached_sources.insert(clip_source.clone(), conformed);
            } else {
                owned_reference = Some(conformed);
            }
        }
    } else {
        offset_seconds = 0.0;
    }

    let mut source_vecs: Vec<Vec<f32>> = {
        let reference: &AudioData = match (&owned_reference, cached_sources.get(clip_source)) {
            (Some(r), _) => r,
            (None, Some(c)) => c,
            (None, None) => return Ok(()),
        };

        let source_start =
            (((clip.source_start - offset_seconds) * rate as f64).round() as isize).max(0) as usize;
        let source_end = reference.frames().min(
            (((clip.source_end - offset_seconds) * rate as f64).round() as isize).max(0) as usize,
        );
        if source_end <= source_start {
            return Ok(());
        }

        let ref_channels = reference.channels();
        (0..ref_channels)
            .map(|c| reference.channel(c)[source_start..source_end].to_vec())
            .collect()
    };
    drop(owned_reference);

    let name = clip_source
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("source");

    tracing::debug!(
        "clip {}: stage={:.2}..{:.2}s source={:.2}..{:.2}s speed={:.4} conf={:.3}",
        name,
        clip.stage_start,
        clip.stage_end,
        clip.source_start,
        clip.source_end,
        clip.speed,
        clip.confidence
    );

    if (clip.speed - 1.0).abs() > 1e-9 {
        tracing::info!("stretching {} by {:.4}", name, clip.speed);
        let refs: Vec<&[f32]> = source_vecs.iter().map(|c| c.as_slice()).collect();
        source_vecs = time_stretch(&refs, rate, clip.speed, token)?;
        yielder.yield_now().await;
    }

    let mut aligned_vecs: Vec<Vec<f32>> = {
        let mix_slices = mix_audio.channels_slices();
        if job.auto_align {
            let src_refs: Vec<&[f32]> = source_vecs.iter().map(|c| c.as_slice()).collect();
            match placed_source(&mix_slices, &src_refs, rate, name, token)? {
                PlacementDecisionResult::Aligned(aligned, _) => aligned,
                PlacementDecisionResult::Timeline(_) => source_vecs,
                PlacementDecisionResult::Skip => return Ok(()),
            }
        } else {
            source_vecs
        }
    };
    yielder.yield_now().await;

    // Fit reference to exact `length` frames in-place (truncate or zero-pad).
    for ch_vec in &mut aligned_vecs {
        ch_vec.resize(length, 0.0);
    }

    let mut processed = create_pcm_audio(channels, length, rate, bit_depth)?;
    let mut processed_backing = if backing.is_some() {
        Some(create_pcm_audio(channels, length, rate, bit_depth)?)
    } else {
        None
    };

    {
        let mix_slices = mix_audio.channels_slices();
        let ref_slices: Vec<&[f32]> = aligned_vecs.iter().map(|c| c.as_slice()).collect();
        let refs = [ref_slices.as_slice()];
        let mut out_slices = split_channels_mut(processed.as_mut_slice(), channels, length);
        if let Some(pb) = processed_backing.as_mut() {
            let mut back_slices = split_channels_mut(pb.as_mut_slice(), channels, length);
            process_audio_multi_async(
                &mix_slices,
                &refs,
                rate,
                job.strength as f32 / 100.0,
                job.sigma as f32,
                token,
                &mut out_slices,
                Some(&mut back_slices),
                on_block_progress,
                yielder,
            )
            .await?;
        } else {
            process_audio_multi_async(
                &mix_slices,
                &refs,
                rate,
                job.strength as f32 / 100.0,
                job.sigma as f32,
                token,
                &mut out_slices,
                None,
                on_block_progress,
                yielder,
            )
            .await?;
        }
    }
    drop(aligned_vecs);
    drop(mix_audio);

    if let Some(out_audio) = output.as_mut() {
        blend_segment(out_audio, stage_start, &processed, rate);
    }
    processed.release_pages();
    if let (Some(pb), Some(back_audio)) = (processed_backing.as_ref(), backing.as_mut()) {
        if job.stack {
            accumulate_segment(back_audio, stage_start, pb, rate);
        } else {
            blend_segment(back_audio, stage_start, pb, rate);
        }
        pb.release_pages();
    }

    Ok(())
}

/// Cooperatively yielding stage renderer sharing the exact same DSP path as [`render_stage_job`].
pub async fn render_stage_job_async<Y: AsyncYield>(
    job: &IsolationJob,
    analysis: &StageAnalysis,
    token: &CancellationToken,
    progress: ProgressFn<'_>,
    yielder: &mut Y,
) -> Result<IsolationResult> {
    tracing::info!(
        "stage render settings: strength={} sigma={} auto_align={} stack={}",
        job.strength,
        job.sigma,
        job.auto_align,
        job.stack
    );

    let matched = analysis.matched_clips();
    if matched.is_empty() {
        return Err(PurivoxError::InvalidArgument(
            "no source could be matched to the stage audio".into(),
        ));
    }

    let mut source_counts: HashMap<PathBuf, usize> = HashMap::new();
    let mut last_use: HashMap<PathBuf, usize> = HashMap::new();
    for (index, clip) in matched.iter().enumerate() {
        if let Some(src) = &clip.source {
            *source_counts.entry(src.clone()).or_insert(0) += 1;
            last_use.insert(src.clone(), index);
        }
    }
    let mut cached_sources: HashMap<PathBuf, AudioData> = HashMap::new();

    report_progress(progress, 31, "stage_render_loading");
    yielder.yield_now().await;
    let stage = read_audio(&job.stage, token)?.into_stereo()?;
    yielder.yield_now().await;
    let channels = stage.channels();
    let frames = stage.frames();
    let sample_rate = stage.sample_rate();
    let bit_depth = stage.bit_depth();
    let stage_rms_dbfs = compute_audio_rms_dbfs(&stage, token)?;

    let has_overlap = clips_overlap(&matched, sample_rate);
    let need_vocal = job.tracks != OutputTracks::Backing || has_overlap;

    let mut output = if need_vocal {
        let mut buf = create_pcm_audio(channels, frames, sample_rate, bit_depth)?;
        copy_audio(&stage, &mut buf, token)?;
        Some(buf)
    } else {
        None
    };

    let mut backing = if job.tracks != OutputTracks::Vocal {
        Some(create_pcm_audio(channels, frames, sample_rate, bit_depth)?)
    } else {
        None
    };

    if has_overlap {
        // Unified active-set interval renderer:
        // 1. Group clips only across contiguous overlap regions (macro-islands) to bound memory.
        // 2. Align every clip on its full span against the clean original `stage`, then
        //    re-align weak/skipped clips against the residual with strong overlapper(s) removed.
        // 3. Partition each macro-island into disjoint active-set intervals `[a, b]` and run
        //    multi-wave MIMO cancellation (<= MAX_JOINT_REFS per wave) so NO clip is dropped.
        let macro_islands = group_macro_islands(&matched, frames, sample_rate);
        let total_clips = matched.len().max(1);
        let mut remaining_uses = source_counts.clone();
        let mut clips_done = 0usize;
        let n_macro_islands = macro_islands.len().max(1);
        let context_pad_frames = (CONTEXT_PAD_SECONDS * sample_rate as f64).round() as usize;

        for (meta_idx, macro_island) in macro_islands.into_iter().enumerate() {
            let mut prepared_group: Vec<PreparedClip> = Vec::with_capacity(macro_island.len());
            for clip in macro_island {
                token.check()?;
                let name = clip
                    .source
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .and_then(|s| s.to_str())
                    .unwrap_or("source");
                let pct = 35 + ((22.0 * clips_done as f64 / total_clips as f64).round() as u8);
                report_progress_kv(
                    progress,
                    pct,
                    "stage_render_clip",
                    &[
                        ("current", (clips_done + 1).to_string()),
                        ("total", total_clips.to_string()),
                        ("name", name.to_string()),
                    ],
                );
                yielder.yield_now().await;
                clips_done += 1;
                if let Some(pc) = prepare_clip_for_alignment(
                    job,
                    clip,
                    &stage,
                    token,
                    &mut cached_sources,
                    &source_counts,
                )? {
                    prepared_group.push(pc);
                }
                yielder.yield_now().await;
                if let Some(src) = &clip.source
                    && let Some(rem) = remaining_uses.get_mut(src)
                {
                    *rem = rem.saturating_sub(1);
                    if *rem == 0 {
                        cached_sources.remove(src);
                    }
                }
            }

            if prepared_group
                .iter()
                .any(|p| !p.raw_source.is_empty() && p.quality < RESIDUAL_REALIGN_THRESHOLD)
            {
                residual_realign_weak_clips_async(&mut prepared_group, &stage, job, token, yielder)
                    .await?;
            }

            let aligned_group: Vec<AlignedClip> = prepared_group
                .into_iter()
                .filter_map(|p| p.aligned)
                .collect();
            if aligned_group.is_empty() {
                continue;
            }

            let island_min = aligned_group
                .iter()
                .map(|c| c.stage_start)
                .min()
                .unwrap_or(0);
            let island_max = aligned_group.iter().map(|c| c.stage_end).max().unwrap_or(0);
            let spans: Vec<(usize, usize, f64)> = aligned_group
                .iter()
                .map(|c| (c.stage_start, c.stage_end, c.quality))
                .collect();
            let intervals = partition_active_intervals(&spans, sample_rate);
            let n_intervals = intervals.len().max(1);

            for (iv_idx, interval) in intervals.into_iter().enumerate() {
                token.check()?;
                let core_start = interval.start;
                let core_end = interval.end;
                let core_len = core_end - core_start;
                let pad_left = core_start
                    .saturating_sub(island_min)
                    .min(context_pad_frames);
                let pad_right = island_max.saturating_sub(core_end).min(context_pad_frames);
                let win_start = core_start - pad_left;
                let win_end = core_end + pad_right;
                let win_len = win_end - win_start;

                let pct_lo = 57
                    + ((26.0 * (meta_idx as f64 + iv_idx as f64 / n_intervals as f64)
                        / n_macro_islands as f64)
                        .round() as u8);
                let pct_hi = 57
                    + ((26.0 * (meta_idx as f64 + (iv_idx + 1) as f64 / n_intervals as f64)
                        / n_macro_islands as f64)
                        .round() as u8);
                let lead_name = interval
                    .clip_indices
                    .first()
                    .and_then(|&i| aligned_group.get(i))
                    .map(|c| c.name.as_str())
                    .unwrap_or("source");
                report_progress_kv(
                    progress,
                    pct_lo.min(84),
                    "stage_render_clip",
                    &[
                        ("current", (iv_idx + 1).to_string()),
                        ("total", n_intervals.to_string()),
                        ("name", lead_name.to_string()),
                    ],
                );
                yielder.yield_now().await;

                let n_waves = interval.clip_indices.len().div_ceil(MAX_JOINT_REFS).max(1);
                let waves = interval.clip_indices.chunks(MAX_JOINT_REFS);
                tracing::info!(
                    "joint interval {}/{} (island {}/{}): {:.2}..{:.2}s with {} refs in {} wave(s) ({})",
                    iv_idx + 1,
                    n_intervals,
                    meta_idx + 1,
                    n_macro_islands,
                    core_start as f64 / sample_rate as f64,
                    core_end as f64 / sample_rate as f64,
                    interval.clip_indices.len(),
                    interval.clip_indices.len().div_ceil(MAX_JOINT_REFS),
                    interval
                        .clip_indices
                        .iter()
                        .map(|&i| format!(
                            "{}[{:.3}]",
                            aligned_group[i].name, aligned_group[i].quality
                        ))
                        .collect::<Vec<_>>()
                        .join(", ")
                );

                // Wave 0 runs on the context-padded original stage slice `[win_start..win_end]`.
                // Subsequent waves (only when > MAX_JOINT_REFS overlap simultaneously) run on the
                // previous wave's core residual so every matched reference contributes.
                let mut current_core: Option<AudioData> = None;
                let mut total_backing_core: Option<AudioData> = if backing.is_some() {
                    Some(create_pcm_audio(
                        channels,
                        core_len,
                        sample_rate,
                        bit_depth,
                    )?)
                } else {
                    None
                };

                for (wave_idx, wave_indices) in waves.enumerate() {
                    token.check()?;
                    let (w_start, w_end, w_len, core_off) = if wave_idx == 0 {
                        (win_start, win_end, win_len, pad_left)
                    } else {
                        (core_start, core_end, core_len, 0)
                    };

                    let mix_audio = if let Some(ref prev) = current_core {
                        prev.slice_frames(0, core_len)?
                    } else {
                        stage.slice_frames(w_start, w_end)?
                    };

                    let placed_refs: Vec<Vec<Vec<f32>>> = wave_indices
                        .iter()
                        .map(|&i| slice_clip_with_pad(&aligned_group[i], w_start, w_end))
                        .collect();

                    let mut processed = create_pcm_audio(channels, w_len, sample_rate, bit_depth)?;
                    let mut processed_backing = if backing.is_some() {
                        Some(create_pcm_audio(channels, w_len, sample_rate, bit_depth)?)
                    } else {
                        None
                    };
                    {
                        let mix_slices = mix_audio.channels_slices();
                        let ref_ch_vecs: Vec<Vec<&[f32]>> = placed_refs
                            .iter()
                            .map(|r| r.iter().map(|ch| ch.as_slice()).collect())
                            .collect();
                        let ref_slices: Vec<&[&[f32]]> =
                            ref_ch_vecs.iter().map(|v| v.as_slice()).collect();
                        let mut out_slices =
                            split_channels_mut(processed.as_mut_slice(), channels, w_len);
                        let wave_span = (pct_hi.saturating_sub(pct_lo)) as f64;
                        let block_cb = |done: usize, total_blocks: usize| {
                            let frac = (wave_idx as f64 + done as f64 / total_blocks.max(1) as f64)
                                / n_waves as f64;
                            let cur = (pct_lo as f64 + wave_span * frac).round() as u8;
                            report_progress_kv(
                                progress,
                                cur.min(84),
                                "stage_render_clip",
                                &[
                                    ("current", (iv_idx + 1).to_string()),
                                    ("total", n_intervals.to_string()),
                                    ("name", lead_name.to_string()),
                                ],
                            );
                        };
                        if let Some(pb) = processed_backing.as_mut() {
                            let mut back_slices =
                                split_channels_mut(pb.as_mut_slice(), channels, w_len);
                            process_audio_multi_async(
                                &mix_slices,
                                &ref_slices,
                                sample_rate,
                                job.strength as f32 / 100.0,
                                job.sigma as f32,
                                token,
                                &mut out_slices,
                                Some(&mut back_slices),
                                Some(&block_cb),
                                yielder,
                            )
                            .await?;
                        } else {
                            process_audio_multi_async(
                                &mix_slices,
                                &ref_slices,
                                sample_rate,
                                job.strength as f32 / 100.0,
                                job.sigma as f32,
                                token,
                                &mut out_slices,
                                None,
                                Some(&block_cb),
                                yielder,
                            )
                            .await?;
                        }
                    }
                    drop(placed_refs);
                    drop(mix_audio);

                    let next_core = processed.slice_frames(core_off, core_off + core_len)?;
                    drop(processed);
                    current_core = Some(next_core);

                    if let (Some(pb), Some(tb)) =
                        (processed_backing.as_ref(), total_backing_core.as_mut())
                    {
                        for ch in 0..channels {
                            let dst = tb.channel_mut(ch);
                            let src = &pb.channel(ch)[core_off..core_off + core_len];
                            for i in 0..core_len {
                                dst[i] += src[i];
                            }
                        }
                    }
                    drop(processed_backing);
                }

                if let (Some(core), Some(out_audio)) = (current_core.as_ref(), output.as_mut()) {
                    blend_segment(out_audio, core_start, core, sample_rate);
                }
                drop(current_core);
                if let (Some(tb), Some(back_audio)) =
                    (total_backing_core.as_ref(), backing.as_mut())
                {
                    blend_segment(back_audio, core_start, tb, sample_rate);
                }
                drop(total_backing_core);
            }
        }
        drop(cached_sources);
        drop(stage);
    } else {
        // Non-overlapping clips: release `stage` early when `output` already holds a copy.
        let stage_opt = if output.is_some() {
            drop(stage);
            None
        } else {
            Some(stage)
        };

        let total = matched.len();
        for (index, clip) in matched.iter().enumerate() {
            token.check()?;
            let name = clip
                .source
                .as_ref()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .unwrap_or("source");
            let pct_lo = 35 + ((48.0 * index as f64 / total as f64).round() as u8);
            let pct_hi = 35 + ((48.0 * (index + 1) as f64 / total as f64).round() as u8);
            report_progress_kv(
                progress,
                pct_lo,
                "stage_render_clip",
                &[
                    ("current", (index + 1).to_string()),
                    ("total", total.to_string()),
                    ("name", name.to_string()),
                ],
            );
            yielder.yield_now().await;

            let clip_span = pct_hi.saturating_sub(pct_lo) as f64;
            let block_cb = |done: usize, total_blocks: usize| {
                let cur = (pct_lo as f64 + clip_span * (done as f64 / total_blocks.max(1) as f64))
                    .round() as u8;
                report_progress_kv(
                    progress,
                    cur.min(84),
                    "stage_render_clip",
                    &[
                        ("current", (index + 1).to_string()),
                        ("total", total.to_string()),
                        ("name", name.to_string()),
                    ],
                );
            };
            render_clip_async(
                job,
                clip,
                stage_opt.as_ref(),
                &mut output,
                &mut backing,
                token,
                &mut cached_sources,
                &source_counts,
                Some(&block_cb),
                yielder,
            )
            .await?;

            if let Some(src) = &clip.source
                && last_use.get(src).copied() == Some(index)
            {
                cached_sources.remove(src);
            }
            yielder.yield_now().await;
        }

        drop(cached_sources);
        drop(stage_opt);
    }

    // Final track-level 4x true-peak ceiling covers unmatched lossy spans (e.g. Opus > 0 dBFS)
    // and stacked backing sums so neither exported track can sample- or intersample-clip.
    if let Some(out_audio) = output.as_mut() {
        let mut slices = split_channels_mut(out_audio.as_mut_slice(), channels, frames);
        enforce_true_peak_ceiling(&mut slices, DEFAULT_TRUE_PEAK_CEILING_DBTP);
        yielder.yield_now().await;
    }
    if let Some(back_audio) = backing.as_mut() {
        let mut slices = split_channels_mut(back_audio.as_mut_slice(), channels, frames);
        enforce_true_peak_ceiling(&mut slices, DEFAULT_TRUE_PEAK_CEILING_DBTP);
        yielder.yield_now().await;
    }

    let (outputs, audio_stats, output_waveforms) = export_tracks_async(
        output,
        backing,
        &job.output,
        job.tracks,
        token,
        progress,
        yielder,
    )
    .await?;

    Ok(IsolationResult {
        analysis: analysis.clone(),
        outputs,
        audio_stats,
        stage_rms_dbfs,
        output_waveforms,
    })
}

/// Render all enabled matched clips in `analysis` out of `job.stage` and export requested tracks.
pub fn render_stage_job(
    job: &IsolationJob,
    analysis: &StageAnalysis,
    token: &CancellationToken,
    progress: ProgressFn<'_>,
) -> Result<IsolationResult> {
    block_on_ready(render_stage_job_async(
        job,
        analysis,
        token,
        progress,
        &mut SyncYield,
    ))
}

#[cfg(test)]
mod tests {
    use super::{
        AlignmentScore, MAX_JOINT_REFS, PlacementDecision, group_macro_islands,
        partition_active_intervals, placement_decision, raised_cosine_weight, snap_boundaries,
    };
    use crate::reference_removal::models::{ClipKind, TimelineClip};
    use std::path::PathBuf;

    fn uniform_score(v: f64) -> AlignmentScore {
        AlignmentScore {
            median: v,
            local: v,
        }
    }

    #[test]
    fn rejects_matches_without_minimum_alignment_evidence() {
        assert!(matches!(
            placement_decision(uniform_score(0.0155), uniform_score(0.0195)),
            PlacementDecision::Skip
        ));
        assert!(matches!(
            placement_decision(uniform_score(0.0324), uniform_score(0.0551)),
            PlacementDecision::Skip
        ));
        assert!(matches!(
            placement_decision(uniform_score(0.0029), uniform_score(0.0453)),
            PlacementDecision::Skip
        ));
    }

    #[test]
    fn keeps_or_aligns_matches_with_alignment_evidence() {
        assert!(matches!(
            placement_decision(uniform_score(0.9041), uniform_score(0.9641)),
            PlacementDecision::Aligned
        ));
        assert!(matches!(
            placement_decision(uniform_score(0.2781), uniform_score(0.9601)),
            PlacementDecision::Aligned
        ));
        assert!(matches!(
            placement_decision(uniform_score(0.09), uniform_score(0.04)),
            PlacementDecision::Timeline
        ));
    }

    #[test]
    fn accepts_partial_rearrangement_via_local_excerpt_score() {
        // Median dragged below 0.08 by rearranged section, but corroborated local excerpts pass.
        let raw = AlignmentScore {
            median: 0.063,
            local: 0.097,
        };
        let aligned = AlignmentScore {
            median: 0.075,
            local: 0.130,
        };
        assert!(matches!(
            placement_decision(raw, aligned),
            PlacementDecision::Aligned
        ));
        // If drift alignment loses local evidence while raw timeline keeps it, fall back to timeline.
        let broken_aligned = AlignmentScore {
            median: 0.078,
            local: 0.050,
        };
        assert!(matches!(
            placement_decision(raw, broken_aligned),
            PlacementDecision::Timeline
        ));
    }

    #[test]
    fn raised_cosine_weights_are_smooth_and_monotonic() {
        let fade = 2205;
        assert_eq!(raised_cosine_weight(0, fade), 0.0);
        let mid = raised_cosine_weight(fade / 2, fade);
        assert!((mid - 0.5).abs() < 1e-3);
        let end = raised_cosine_weight(fade, fade);
        assert!((end - 1.0).abs() < 1e-6);
        for i in 1..=fade {
            assert!(raised_cosine_weight(i, fade) >= raised_cosine_weight(i - 1, fade));
        }
    }

    #[test]
    fn group_macro_islands_splits_only_true_zero_overlap_gaps() {
        let mk = |s: f64, e: f64| TimelineClip {
            kind: ClipKind::Song,
            stage_start: s,
            stage_end: e,
            source: Some(PathBuf::from("src.wav")),
            source_index: Some(0),
            source_start: 0.0,
            source_end: e - s,
            confidence: 0.8,
            enabled: true,
            manual: false,
            speed: 1.0,
        };
        let c1 = mk(10.0, 40.0);
        let c2 = mk(37.0, 70.0);
        let c3 = mk(80.0, 120.0);
        let refs = [&c3, &c1, &c2];
        let islands = group_macro_islands(&refs, 44_100 * 150, 44_100);
        assert_eq!(islands.len(), 2);
        assert_eq!(islands[0].len(), 2);
        assert_eq!(islands[1].len(), 1);
    }

    #[test]
    fn partition_active_intervals_splits_5song_crossfaded_medley_without_truncation() {
        let sr = 44_100u32;
        let f = |s: f64| (s * sr as f64).round() as usize;
        // 5 songs, each 30s long, with 3s crossfades -> 9 disjoint intervals.
        let spans = vec![
            (f(0.0), f(30.0), 0.9),
            (f(27.0), f(57.0), 0.85),
            (f(54.0), f(84.0), 0.8),
            (f(81.0), f(111.0), 0.75),
            (f(108.0), f(138.0), 0.7),
        ];
        let intervals = partition_active_intervals(&spans, sr);
        assert_eq!(
            intervals.len(),
            9,
            "expected 5 solo + 4 crossfade intervals"
        );
        for (idx, iv) in intervals.iter().enumerate() {
            let expected = if idx % 2 == 0 { 1 } else { 2 };
            assert_eq!(iv.clip_indices.len(), expected);
        }
        for song_idx in 0..5 {
            assert!(
                intervals
                    .iter()
                    .any(|iv| iv.clip_indices.contains(&song_idx)),
                "song {song_idx} must not be truncated"
            );
        }
    }

    #[test]
    fn partition_active_intervals_keeps_all_6_refs_for_multi_wave_cancellation() {
        let sr = 44_100u32;
        let f = |s: f64| (s * sr as f64).round() as usize;
        let spans = vec![
            (f(0.0), f(30.0), 0.95),
            (f(0.0), f(30.0), 0.88),
            (f(0.0), f(30.0), 0.75),
            (f(0.0), f(30.0), 0.62),
            (f(0.0), f(30.0), 0.50),
            (f(0.0), f(30.0), 0.40),
        ];
        let intervals = partition_active_intervals(&spans, sr);
        assert_eq!(intervals.len(), 1);
        assert_eq!(intervals[0].clip_indices.len(), 6);
        assert_eq!(intervals[0].clip_indices.chunks(MAX_JOINT_REFS).count(), 2);
        // Sorted highest quality first so studio/strongest refs run in wave 0.
        assert_eq!(intervals[0].clip_indices, vec![0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn snap_boundaries_merges_near_duplicate_cuts() {
        let mut pts = vec![0, 10_000, 10_500, 50_000, 50_200, 100_000];
        snap_boundaries(&mut pts, 11_025 / 4);
        assert_eq!(pts, vec![0, 10_000, 50_000, 100_000]);
    }
}
