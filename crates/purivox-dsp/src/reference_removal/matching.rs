use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

#[cfg(not(target_arch = "wasm32"))]
use rayon::prelude::*;

use crate::error::{PurivoxError, Result};
use crate::reference_removal::dsp::rate::estimate_rate;
use crate::reference_removal::dsp::spectral::{
    istft_bin_major, log_flux_bands, spectral_contrast_bands, stft_bin_major, tonal_bands,
};
use crate::reference_removal::dsp::stretch::time_stretch_mono_f64;
use crate::reference_removal::dsp::transfer::{
    uniform_filter1d_reflect, uniform_filter1d_reflect_complex,
};
use crate::reference_removal::fingerprints::{
    CorrelationScratch, StageSpectra, normalized_correlation_window, slice_bands, stage_spectra,
};
use crate::reference_removal::models::{ClipKind, IsolationJob, StageAnalysis, TimelineClip};
use crate::reference_removal::repeats::{
    MAX_REFERENCE_REPEAT_SECONDS, ReferenceRepeat, find_reference_repeats, waveform_correlations,
};
use crate::reference_removal::segments::{
    DEFAULT_MINIMUM_SCORE, DiffCache, NarrowbandCache, find_peaks_with_distance,
    match_segments_cached, median_f64, narrowband_score, waveform_score,
};
use crate::reference_removal::timeline::build_timeline;
use crate::shared::audio::read_audio;
use crate::shared::progress::{
    AsyncYield, CancellationToken, ProgressFn, SyncYield, block_on_ready, report_progress,
    report_progress_kv,
};

const FEATURE_RATE: u32 = 4_000;
const HOP_SECONDS: f64 = 0.04;
const FRAMES_PER_SECOND: f64 = 1.0 / HOP_SECONDS;
const MIN_ANCHORS: usize = 7;
const MAX_ANCHORS: usize = 48;
const ANCHOR_SPACING_SECONDS: f64 = 30.0;

fn anchor_count_for_duration(source_duration: f64) -> usize {
    ((source_duration / ANCHOR_SPACING_SECONDS).round() as usize).clamp(MIN_ANCHORS, MAX_ANCHORS)
}
const CLUSTER_TOLERANCE_SECONDS: f64 = 0.8;
const PARTIAL_TRIM_SECONDS: f64 = 2.5;
const TONAL_VERIFY_STRONG: f64 = 0.30;
const TONAL_VERIFY_SUPPORTED: f64 = 0.15;
const MAX_PEEL_ROUNDS: usize = 4;
const PEEL_WAVEFORM_THRESHOLD: f64 = 0.07;
const PEEL_TONAL_STRONG: f64 = 0.32;
const PEEL_TONAL_SUPPORTED: f64 = 0.20;
const PEEL_NARROWBAND_MIN: f64 = 0.035;
const PEEL_FFT_SIZE: usize = 512;
const PEEL_HOP_SIZE: usize = 128;
const PEEL_SMOOTH_SECONDS: f64 = 2.0;
const PEEL_FULL_COVERAGE_RATIO: f64 = 0.95;

#[derive(Debug, Clone, Copy)]
struct Hit {
    anchor_index: usize,
    source_start: f64,
    timeline_start: f64,
    score: f64,
}

#[derive(Debug, Clone)]
struct Candidate {
    timeline_start: f64,
    source_duration: f64,
    anchor_duration: f64,
    hits: Vec<Hit>,
}

impl Candidate {
    fn votes(&self) -> usize {
        let mut set = HashSet::new();
        for h in &self.hits {
            set.insert(h.anchor_index);
        }
        set.len()
    }

    fn confidence(&self) -> f64 {
        let mut values: Vec<f64> = self.hits.iter().map(|h| h.score).collect();
        values.sort_by(|a, b| b.total_cmp(a));
        let useful = self.votes().max(1).min(values.len());
        if useful == 0 {
            return 0.0;
        }
        let mean = values[..useful].iter().sum::<f64>() / useful as f64;
        mean.clamp(0.0, 1.0)
    }
}

struct FeatureMatrix {
    data: Vec<f64>,
    bands: usize,
    frames: usize,
}

fn load_proxy(path: &Path, token: &CancellationToken) -> Result<(f64, Vec<f64>)> {
    token.check()?;
    let audio = read_audio(path, token)?;
    let duration = audio.duration_seconds();
    let proxy =
        crate::shared::audio::resample::resample_audio_to_mono_f64(&audio, FEATURE_RATE, token)?;
    audio.release_pages();
    Ok((duration, proxy))
}

fn compute_features(proxy: &[f64], contrast: bool) -> Result<FeatureMatrix> {
    let n_fft = 512.min(proxy.len());
    let hop = ((HOP_SECONDS * FEATURE_RATE as f64).round() as usize).max(1);
    let result = if contrast {
        spectral_contrast_bands(proxy, n_fft, hop, 12, 0.0, FEATURE_RATE, 1.0)
    } else {
        log_flux_bands(proxy, n_fft, hop, 12, 0.0)
    };
    let (data, bands, frames) = result.ok_or_else(|| {
        PurivoxError::InvalidArgument("audio is too short to match sources against".into())
    })?;
    Ok(FeatureMatrix {
        data,
        bands,
        frames,
    })
}

fn match_speed(
    stage_proxy: &[f64],
    source_proxy: &[f64],
    name: &str,
    token: &CancellationToken,
) -> Result<f64> {
    let estimate = estimate_rate(stage_proxy, source_proxy, FEATURE_RATE, token)?;
    if let Some(est) = estimate
        && est.reliable()
    {
        tracing::info!(
            "source {} needs a {:.4} stretch to match the stage tempo (score {:.3}, improvement {:.3})",
            name,
            est.ratio,
            est.score,
            est.improvement
        );
        return Ok(est.ratio);
    }
    Ok(1.0)
}

fn cluster_hits(mut hits: Vec<Hit>, source_duration: f64, anchor_duration: f64) -> Vec<Candidate> {
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut clusters: Vec<Candidate> = Vec::new();
    for hit in hits {
        if let Some(cluster) = clusters
            .iter_mut()
            .find(|c| (c.timeline_start - hit.timeline_start).abs() <= CLUSTER_TOLERANCE_SECONDS)
        {
            cluster.hits.push(hit);
            let mut starts: Vec<f64> = cluster.hits.iter().map(|h| h.timeline_start).collect();
            cluster.timeline_start = median_f64(&mut starts);
        } else {
            clusters.push(Candidate {
                timeline_start: hit.timeline_start,
                source_duration,
                anchor_duration,
                hits: vec![hit],
            });
        }
    }
    clusters.sort_by(|a, b| {
        b.votes()
            .cmp(&a.votes())
            .then_with(|| b.confidence().total_cmp(&a.confidence()))
    });
    clusters
}

fn anchor_hits(
    anchor_index: usize,
    source_start: usize,
    scores: &[f64],
    peaks: &[usize],
    threshold: f64,
) -> Vec<Hit> {
    let source_seconds = source_start as f64 / FRAMES_PER_SECOND;
    let mut out = Vec::new();
    for &peak in peaks {
        let score = scores[peak];
        if score >= threshold {
            out.push(Hit {
                anchor_index,
                source_start: source_seconds,
                timeline_start: peak as f64 / FRAMES_PER_SECOND - source_seconds,
                score,
            });
        }
    }
    out
}

fn source_candidates(
    stage_features: &FeatureMatrix,
    source_features: &FeatureMatrix,
    source_duration: f64,
    token: &CancellationToken,
    stage_cache: &Mutex<HashMap<usize, std::sync::Arc<StageSpectra>>>,
) -> Result<Vec<Candidate>> {
    let anchor_seconds = (source_duration * 0.28).clamp(6.0, 20.0);
    let anchor_width = ((anchor_seconds * FRAMES_PER_SECOND).round() as usize)
        .max(24)
        .min(source_features.frames);
    let maximum_start = source_features.frames.saturating_sub(anchor_width);

    let num_anchors = anchor_count_for_duration(source_duration);
    let mut anchor_starts = Vec::with_capacity(num_anchors);
    for i in 0..num_anchors {
        let pos = if num_anchors > 1 {
            (i as f64 * maximum_start as f64 / (num_anchors - 1) as f64) as usize
        } else {
            0
        };
        if anchor_starts.last().copied() != Some(pos) {
            anchor_starts.push(pos);
        }
    }

    let mut hits = Vec::new();
    let peak_distance = ((4.0 * FRAMES_PER_SECOND).round() as usize).max(1);
    let stage = {
        let mut guard = stage_cache.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = guard.get(&anchor_width) {
            existing.clone()
        } else {
            let built = std::sync::Arc::new(stage_spectra(
                &stage_features.data,
                stage_features.bands,
                stage_features.frames,
                anchor_width,
            ));
            guard.insert(anchor_width, built.clone());
            built
        }
    };

    let mut corr_scratch = CorrelationScratch::new(&stage);
    let mut scores = Vec::with_capacity(stage.length.saturating_sub(anchor_width) + 1);

    for (anchor_index, &source_start) in anchor_starts.iter().enumerate() {
        token.check()?;
        normalized_correlation_window(
            &stage,
            &source_features.data,
            source_features.frames,
            source_start,
            anchor_width,
            &mut corr_scratch,
            &mut scores,
        );
        if scores.is_empty() {
            continue;
        }
        let mut peaks = find_peaks_with_distance(&scores, peak_distance);
        if peaks.is_empty() {
            let best = scores
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .map(|(i, _)| i)
                .unwrap_or(0);
            peaks.push(best);
        }
        peaks.sort_by(|&a, &b| scores[a].total_cmp(&scores[b]));
        let keep_from = peaks.len().saturating_sub(12);
        hits.extend(anchor_hits(
            anchor_index,
            source_start,
            &scores,
            &peaks[keep_from..],
            0.08,
        ));
    }

    Ok(cluster_hits(
        hits,
        source_duration,
        anchor_width as f64 / FRAMES_PER_SECOND,
    ))
}

struct BoundarySpectra {
    head: StageSpectra,
    tail: Option<StageSpectra>,
    tail_offset: usize,
}

fn boundary_fragment_candidates(
    stage_features: &FeatureMatrix,
    source_features: &FeatureMatrix,
    source_duration: f64,
    token: &CancellationToken,
    cache: &Mutex<HashMap<usize, std::sync::Arc<BoundarySpectra>>>,
) -> Result<Vec<Candidate>> {
    let width = ((10.0 * FRAMES_PER_SECOND).round() as usize).min(source_features.frames);
    if width == 0 {
        return Ok(Vec::new());
    }
    let step = ((5.0 * FRAMES_PER_SECOND).round() as usize).max(1);
    let boundary = (75.0 * FRAMES_PER_SECOND).round() as usize;

    let entry = {
        let mut guard = cache.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = guard.get(&width) {
            existing.clone()
        } else {
            let stage_len = stage_features.frames;
            let slice_len = boundary + width - 1;
            let created = if stage_len > 2 * boundary + width - 1 {
                let tail_offset = stage_len - slice_len;
                let head_slice = slice_bands(
                    &stage_features.data,
                    stage_features.bands,
                    stage_len,
                    0,
                    slice_len,
                );
                let tail_slice = slice_bands(
                    &stage_features.data,
                    stage_features.bands,
                    stage_len,
                    tail_offset,
                    slice_len,
                );
                std::sync::Arc::new(BoundarySpectra {
                    head: stage_spectra(&head_slice, stage_features.bands, slice_len, width),
                    tail: Some(stage_spectra(
                        &tail_slice,
                        stage_features.bands,
                        slice_len,
                        width,
                    )),
                    tail_offset,
                })
            } else {
                std::sync::Arc::new(BoundarySpectra {
                    head: stage_spectra(
                        &stage_features.data,
                        stage_features.bands,
                        stage_len,
                        width,
                    ),
                    tail: None,
                    tail_offset: 0,
                })
            };
            guard.insert(width, created.clone());
            created
        }
    };

    let mut hits = Vec::new();
    let max_start = source_features.frames.saturating_sub(width);
    let mut corr_scratch = CorrelationScratch::new(&entry.head);
    let mut head_scores = Vec::with_capacity(entry.head.length.saturating_sub(width) + 1);
    let mut tail_scores = Vec::with_capacity(
        entry
            .tail
            .as_ref()
            .map_or(0, |t| t.length.saturating_sub(width) + 1),
    );

    let insert_top4 = |top: &mut [(f64, usize); 4], count: &mut usize, score: f64, pos: usize| {
        if *count < 4 {
            top[*count] = (score, pos);
            *count += 1;
            if *count == 4 {
                top.sort_by(|a, b| a.0.total_cmp(&b.0));
            }
        } else if score > top[0].0 {
            top[0] = (score, pos);
            let mut k = 0;
            while k + 1 < 4 && top[k].0 > top[k + 1].0 {
                top.swap(k, k + 1);
                k += 1;
            }
        }
    };

    for (anchor_index, source_start) in (0..=max_start).step_by(step).enumerate() {
        token.check()?;
        let source_seconds = source_start as f64 / FRAMES_PER_SECOND;
        if let Some(tail) = &entry.tail {
            normalized_correlation_window(
                &entry.head,
                &source_features.data,
                source_features.frames,
                source_start,
                width,
                &mut corr_scratch,
                &mut head_scores,
            );
            normalized_correlation_window(
                tail,
                &source_features.data,
                source_features.frames,
                source_start,
                width,
                &mut corr_scratch,
                &mut tail_scores,
            );
            let mut top = [(f64::NEG_INFINITY, 0usize); 4];
            let mut count = 0usize;
            for (idx, &score) in head_scores.iter().enumerate() {
                if score >= 0.22 {
                    insert_top4(&mut top, &mut count, score, idx);
                }
            }
            for (idx, &score) in tail_scores.iter().enumerate() {
                if score >= 0.22 {
                    insert_top4(&mut top, &mut count, score, entry.tail_offset + idx);
                }
            }
            if count > 1 && count < 4 {
                top[..count].sort_by(|a, b| a.0.total_cmp(&b.0));
            }
            for &(score, peak) in &top[..count] {
                hits.push(Hit {
                    anchor_index,
                    source_start: source_seconds,
                    timeline_start: peak as f64 / FRAMES_PER_SECOND - source_seconds,
                    score,
                });
            }
        } else {
            normalized_correlation_window(
                &entry.head,
                &source_features.data,
                source_features.frames,
                source_start,
                width,
                &mut corr_scratch,
                &mut head_scores,
            );
            if head_scores.is_empty() {
                continue;
            }
            let head_end = boundary.min(head_scores.len());
            let tail_start = head_scores.len().saturating_sub(boundary);
            let mut top = [(f64::NEG_INFINITY, 0usize); 4];
            let mut count = 0usize;
            for (idx, &score) in head_scores[..head_end].iter().enumerate() {
                if score >= 0.22 {
                    insert_top4(&mut top, &mut count, score, idx);
                }
            }
            for (offset, &score) in head_scores[tail_start..].iter().enumerate() {
                if score >= 0.22 {
                    insert_top4(&mut top, &mut count, score, tail_start + offset);
                }
            }
            if count > 1 && count < 4 {
                top[..count].sort_by(|a, b| a.0.total_cmp(&b.0));
            }
            for &(score, peak) in &top[..count] {
                hits.push(Hit {
                    anchor_index,
                    source_start: source_seconds,
                    timeline_start: peak as f64 / FRAMES_PER_SECOND - source_seconds,
                    score,
                });
            }
        }
    }

    Ok(cluster_hits(
        hits,
        source_duration,
        width as f64 / FRAMES_PER_SECOND,
    ))
}

fn diff_prepend_first(slice: &[f64]) -> Vec<f64> {
    if slice.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(slice.len());
    out.push(0.0);
    for w in slice.windows(2) {
        out.push(w[1] - w[0]);
    }
    out
}

fn verify_boundary_candidates(
    stage_proxy: &[f64],
    source_proxy: &[f64],
    candidates: Vec<Candidate>,
) -> Vec<Candidate> {
    let mut verified = Vec::new();
    let width = ((10.0 * FEATURE_RATE as f64).round() as usize).min(source_proxy.len());
    if width == 0 {
        return verified;
    }

    for mut candidate in candidates {
        if candidate.votes() < 2 {
            continue;
        }
        let anchor = match candidate
            .hits
            .iter()
            .max_by(|a, b| a.score.total_cmp(&b.score))
        {
            Some(a) => *a,
            None => continue,
        };
        let source_start =
            ((anchor.source_start * FEATURE_RATE as f64).round() as isize).max(0) as usize;
        let src_end = (source_start + width).min(source_proxy.len());
        if src_end <= source_start {
            continue;
        }
        let mut query = diff_prepend_first(&source_proxy[source_start..src_end]);
        let q_mean = query.iter().sum::<f64>() / query.len() as f64;
        for v in &mut query {
            *v -= q_mean;
        }

        let predicted = candidate.timeline_start + anchor.source_start;
        let search_start =
            (((predicted - 1.0) * FEATURE_RATE as f64).round() as isize).max(0) as usize;
        let search_end =
            (search_start + query.len() + 2 * FEATURE_RATE as usize).min(stage_proxy.len());
        if search_end <= search_start {
            continue;
        }
        let search = diff_prepend_first(&stage_proxy[search_start..search_end]);
        if search.len() < query.len() {
            continue;
        }

        let corr = waveform_correlations(&search, &query);
        if let Some((best_idx, best_val)) = corr
            .iter()
            .enumerate()
            .map(|(i, &v)| (i, v.abs()))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            && best_val >= 0.06
        {
            let matched_stage = (search_start + best_idx) as f64 / FEATURE_RATE as f64;
            candidate.timeline_start = matched_stage - anchor.source_start;
            verified.push(candidate);
            continue;
        }

        let coherence = narrowband_score(
            stage_proxy,
            source_proxy,
            (predicted * FEATURE_RATE as f64).round() as isize,
            source_start as isize,
            width,
            FEATURE_RATE,
            1.0,
        );
        if coherence >= 0.025 {
            verified.push(candidate);
        }
    }
    verified
}

fn is_credible(candidate: &Candidate) -> bool {
    (candidate.votes() >= 2 && candidate.confidence() >= 0.10) || candidate.confidence() >= 0.28
}

fn tonal_hit_score(
    stage_tonal: &FeatureMatrix,
    source_tonal: &FeatureMatrix,
    candidate: &Candidate,
    hit: &Hit,
) -> f64 {
    let anchor_frames = ((candidate.anchor_duration * FRAMES_PER_SECOND).round() as usize).max(24);
    let src_frame = ((hit.source_start * FRAMES_PER_SECOND).round() as isize).max(0) as usize;
    let stg_frame = (((candidate.timeline_start + hit.source_start) * FRAMES_PER_SECOND).round()
        as isize)
        .max(0) as usize;
    if src_frame >= source_tonal.frames || stg_frame >= stage_tonal.frames {
        return 0.0;
    }
    let width = anchor_frames
        .min(source_tonal.frames - src_frame)
        .min(stage_tonal.frames - stg_frame);
    if width < 24 {
        return 0.0;
    }

    let bands = source_tonal.bands.min(stage_tonal.bands);
    let mut query_energy = 0.0f64;
    for b in 0..bands {
        let row = &source_tonal.data
            [b * source_tonal.frames + src_frame..b * source_tonal.frames + src_frame + width];
        for &v in row {
            query_energy += v * v;
        }
    }
    if query_energy <= 0.0 {
        return 0.0;
    }

    let low = stg_frame.saturating_sub(4);
    let high = (stage_tonal.frames - width).min(stg_frame + 4);
    let mut best = 0.0f64;
    for at in low..=high {
        let mut dot = 0.0f64;
        let mut win_energy = 0.0f64;
        for b in 0..bands {
            let s_row =
                &stage_tonal.data[b * stage_tonal.frames + at..b * stage_tonal.frames + at + width];
            let q_row = &source_tonal.data
                [b * source_tonal.frames + src_frame..b * source_tonal.frames + src_frame + width];
            for j in 0..width {
                let sv = s_row[j];
                let qv = q_row[j];
                dot += sv * qv;
                win_energy += sv * sv;
            }
        }
        let score = dot / ((win_energy * query_energy).sqrt() + 1e-12);
        if score > best {
            best = score;
        }
    }
    best
}

fn waveform_verified_with(
    stage_proxy: &[f64],
    source_proxy: &[f64],
    candidate: &Candidate,
    segments: &[TimelineClip],
    min_score: f64,
) -> bool {
    if segments.iter().any(|seg| {
        ((seg.stage_start - seg.source_start * seg.speed) - candidate.timeline_start).abs()
            <= CLUSTER_TOLERANCE_SECONDS
    }) {
        return true;
    }
    let mut top_hits = candidate.hits.clone();
    top_hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    for hit in top_hits.iter().take(2) {
        let stage_sample = (((candidate.timeline_start + hit.source_start) * FEATURE_RATE as f64)
            .round() as isize)
            .max(0) as usize;
        let source_sample =
            ((hit.source_start * FEATURE_RATE as f64).round() as isize).max(0) as usize;
        if source_sample >= source_proxy.len() || stage_sample >= stage_proxy.len() {
            continue;
        }
        let width = ((4.0 * FEATURE_RATE as f64).round() as usize)
            .min(source_proxy.len() - source_sample)
            .min(stage_proxy.len() - stage_sample);
        if width >= FEATURE_RATE as usize
            && waveform_score(
                stage_proxy,
                source_proxy,
                stage_sample as isize,
                source_sample as isize,
                width,
                FEATURE_RATE,
            ) >= min_score
        {
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn spectral_verified_with(
    stage_proxy: &[f64],
    source_proxy: &[f64],
    candidate: &Candidate,
    stage_tonal: Option<&FeatureMatrix>,
    source_tonal: Option<&FeatureMatrix>,
    tonal_strong: f64,
    tonal_supported: f64,
    nb_min: f64,
) -> bool {
    let (s_tonal, r_tonal) = match (stage_tonal, source_tonal) {
        (Some(s), Some(r)) => (s, r),
        _ => return false,
    };
    let mut top_hits = candidate.hits.clone();
    top_hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    for hit in top_hits.iter().take(2) {
        let tonal = tonal_hit_score(s_tonal, r_tonal, candidate, hit);
        if tonal >= tonal_strong {
            return true;
        }
        if tonal < tonal_supported {
            continue;
        }
        let stage_sample = (((candidate.timeline_start + hit.source_start) * FEATURE_RATE as f64)
            .round() as isize)
            .max(0) as usize;
        let source_sample =
            ((hit.source_start * FEATURE_RATE as f64).round() as isize).max(0) as usize;
        if source_sample >= source_proxy.len() || stage_sample >= stage_proxy.len() {
            continue;
        }
        let width = ((10.0 * FEATURE_RATE as f64).round() as usize)
            .min(source_proxy.len() - source_sample)
            .min(stage_proxy.len() - stage_sample);
        if width >= FEATURE_RATE as usize
            && narrowband_score(
                stage_proxy,
                source_proxy,
                stage_sample as isize,
                source_sample as isize,
                width,
                FEATURE_RATE,
                0.25,
            ) >= nb_min
        {
            return true;
        }
    }
    false
}

fn segment_verified_strict(stage_proxy: &[f64], match_proxy: &[f64], seg: &TimelineClip) -> bool {
    let stage_start = ((seg.stage_start * FEATURE_RATE as f64).round() as isize).max(0) as usize;
    let source_start =
        ((seg.source_start * seg.speed * FEATURE_RATE as f64).round() as isize).max(0) as usize;
    let dur_samples = (seg.duration() * FEATURE_RATE as f64).round() as usize;
    let len = dur_samples
        .min(stage_proxy.len().saturating_sub(stage_start))
        .min(match_proxy.len().saturating_sub(source_start));
    if len < FEATURE_RATE as usize {
        return false;
    }
    let probe = len.min((10.0 * FEATURE_RATE as f64).round() as usize);
    let mid_off = (len - probe) / 2;
    let stg_mid = (stage_start + mid_off) as isize;
    let src_mid = (source_start + mid_off) as isize;
    let wf = waveform_score(
        stage_proxy,
        match_proxy,
        stg_mid,
        src_mid,
        probe.min(4 * FEATURE_RATE as usize),
        FEATURE_RATE,
    );
    if wf >= PEEL_WAVEFORM_THRESHOLD {
        return true;
    }
    let nb = narrowband_score(
        stage_proxy,
        match_proxy,
        stg_mid,
        src_mid,
        probe,
        FEATURE_RATE,
        0.25,
    );
    nb >= PEEL_NARROWBAND_MIN
}

/// Fast 4 kHz STFT scalar-transfer subtraction of one matched clip from `proxy` so subsequent
/// matching rounds can recover quieter or overlapping sources buried beneath it.
fn peel_proxy_4k(proxy: &mut [f64], match_proxy: &[f64], clip: &TimelineClip) {
    let stg_start = ((clip.stage_start * FEATURE_RATE as f64).round() as isize).max(0) as usize;
    let stg_end = proxy
        .len()
        .min(((clip.stage_end * FEATURE_RATE as f64).round() as isize).max(0) as usize);
    let src_start =
        ((clip.source_start * clip.speed * FEATURE_RATE as f64).round() as isize).max(0) as usize;
    let src_end = match_proxy.len().min(
        ((clip.source_end * clip.speed * FEATURE_RATE as f64).round() as isize).max(0) as usize,
    );
    if stg_end <= stg_start || src_end <= src_start {
        return;
    }
    let len = (stg_end - stg_start).min(src_end - src_start);
    if len < PEEL_FFT_SIZE {
        return;
    }

    let mix_f32: Vec<f32> = proxy[stg_start..stg_start + len]
        .iter()
        .map(|&v| v as f32)
        .collect();
    let ref_f32: Vec<f32> = match_proxy[src_start..src_start + len]
        .iter()
        .map(|&v| v as f32)
        .collect();

    let (m_spec, bins, frames) = stft_bin_major(&mix_f32, PEEL_FFT_SIZE, PEEL_HOP_SIZE);
    let (r_spec, _, _) = stft_bin_major(&ref_f32, PEEL_FFT_SIZE, PEEL_HOP_SIZE);
    if bins == 0 || frames == 0 {
        return;
    }
    let win = ((PEEL_SMOOTH_SECONDS * FEATURE_RATE as f64 / PEEL_HOP_SIZE as f64).round() as usize)
        .clamp(1, frames);

    let mut res_spec = vec![num_complex::Complex32::new(0.0, 0.0); bins * frames];
    let mut cross_row = vec![num_complex::Complex32::new(0.0, 0.0); frames];
    let mut sm_cross = vec![num_complex::Complex32::new(0.0, 0.0); frames];
    let mut pow_row = vec![0.0f32; frames];
    let mut sm_pow = vec![0.0f32; frames];

    for b in 0..bins {
        let base = b * frames;
        for f in 0..frames {
            let m = m_spec[base + f];
            let r = r_spec[base + f];
            cross_row[f] = m * r.conj();
            pow_row[f] = r.norm_sqr();
        }
        uniform_filter1d_reflect_complex(&cross_row, win, &mut sm_cross);
        uniform_filter1d_reflect(&pow_row, win, &mut sm_pow);
        for f in 0..frames {
            let m = m_spec[base + f];
            let r = r_spec[base + f];
            let mut h = sm_cross[f] / (sm_pow[f] + 1e-12);
            let h_mag = h.norm_sqr().sqrt();
            if h_mag > 2.0 {
                h *= 2.0 / h_mag;
            }
            let p = h * r;
            let st = (2.0 * (m * p.conj()).re / (p.norm_sqr() + 1e-20)).clamp(0.0, 1.0);
            res_spec[base + f] = m - p * st;
        }
    }

    let residual = istft_bin_major(&res_spec, bins, frames, PEEL_HOP_SIZE, Some(len));
    if residual.len() < len {
        return;
    }
    let fade = ((0.05 * FEATURE_RATE as f64).round() as usize)
        .max(1)
        .min(len / 2);
    for i in 0..len {
        let w = if i < fade {
            0.5 * (1.0 - (std::f64::consts::PI * i as f64 / fade as f64).cos())
        } else if i >= len - fade {
            let t = (len - 1 - i) as f64;
            0.5 * (1.0 - (std::f64::consts::PI * t / fade as f64).cos())
        } else {
            1.0
        };
        let dst = &mut proxy[stg_start + i];
        *dst = *dst * (1.0 - w) + (residual[i] as f64) * w;
    }
}

fn placement(
    candidate: &Candidate,
    source: &Path,
    source_index: usize,
    speed: f64,
    duration: f64,
) -> TimelineClip {
    let start = candidate.timeline_start.max(0.0);
    let end = duration.min(candidate.timeline_start + candidate.source_duration);
    let source_start = (-candidate.timeline_start).max(0.0) / speed;
    TimelineClip {
        kind: ClipKind::Song,
        stage_start: start,
        stage_end: end,
        source: Some(source.to_path_buf()),
        source_index: Some(source_index),
        source_start,
        source_end: source_start + (end - start) / speed,
        confidence: candidate.confidence(),
        enabled: true,
        manual: false,
        speed,
    }
}

fn bounded_placement(
    candidate: &Candidate,
    source: &Path,
    source_index: usize,
    speed: f64,
    source_duration: f64,
    duration: f64,
    segment: Option<&TimelineClip>,
) -> TimelineClip {
    let full = placement(candidate, source, source_index, speed, duration);
    let seg = match segment {
        Some(s) => s,
        None => return full,
    };
    let start = if seg.stage_start - full.stage_start > PARTIAL_TRIM_SECONDS {
        seg.stage_start
    } else {
        full.stage_start
    };
    let end = if full.stage_end - seg.stage_end > PARTIAL_TRIM_SECONDS {
        seg.stage_end
    } else {
        full.stage_end
    };
    if end <= start || (start == full.stage_start && end == full.stage_end) {
        return full;
    }
    let offset = candidate.timeline_start;
    let source_start = ((start - offset) / speed).max(0.0);
    let source_end = source_duration.min(source_start + (end - start) / speed);
    if source_end <= source_start {
        return full;
    }
    TimelineClip {
        kind: ClipKind::Song,
        stage_start: start,
        stage_end: end,
        source: Some(source.to_path_buf()),
        source_index: Some(source_index),
        source_start,
        source_end,
        confidence: candidate.confidence().max(seg.confidence),
        enabled: true,
        manual: false,
        speed,
    }
}

fn repeat_clips(
    repeats: &[ReferenceRepeat],
    source: &Path,
    index: usize,
    duration: f64,
    source_duration: f64,
    existing: Vec<TimelineClip>,
) -> Vec<TimelineClip> {
    if repeats.is_empty() {
        return existing;
    }
    let mut offset =
        (repeats[0].stage_cut as f64 - repeats[0].source_cut as f64) / FEATURE_RATE as f64;
    let mut start = offset.max(0.0);
    let confidence = repeats
        .iter()
        .map(|r| r.confidence)
        .fold(f64::INFINITY, f64::min);
    let mut clips = Vec::with_capacity(repeats.len() + 1);

    for repeat in repeats {
        let end = repeat.stage_cut as f64 / FEATURE_RATE as f64;
        let cut = repeat.source_cut as f64 / FEATURE_RATE as f64;
        if end <= start || end >= duration || (end - cut - offset).abs() > HOP_SECONDS {
            return existing;
        }
        clips.push(TimelineClip {
            kind: ClipKind::Song,
            stage_start: start,
            stage_end: end,
            source: Some(source.to_path_buf()),
            source_index: Some(index),
            source_start: (start - offset).max(0.0),
            source_end: cut,
            confidence,
            enabled: true,
            manual: false,
            speed: 1.0,
        });
        start = end;
        offset = end - repeat.source_resume as f64 / FEATURE_RATE as f64;
    }

    let end = duration.min(offset + source_duration);
    if end <= start {
        return existing;
    }
    clips.push(TimelineClip {
        kind: ClipKind::Song,
        stage_start: start,
        stage_end: end,
        source: Some(source.to_path_buf()),
        source_index: Some(index),
        source_start: start - offset,
        source_end: source_duration.min(end - offset),
        confidence,
        enabled: true,
        manual: false,
        speed: 1.0,
    });

    let clip_offsets: Vec<f64> = clips
        .iter()
        .map(|c| c.stage_start - c.source_start)
        .collect();
    if existing.len() > 1
        && existing.iter().any(|c| {
            let co = c.stage_start - c.source_start * c.speed;
            clip_offsets
                .iter()
                .map(|&o| (co - o).abs())
                .fold(f64::INFINITY, f64::min)
                > 3.0 * HOP_SECONDS
        })
    {
        return existing;
    }

    tracing::info!(
        "matched {} across {} reference repeats",
        source.file_name().and_then(|s| s.to_str()).unwrap_or(""),
        repeats.len()
    );
    clips
}

struct PlacementOption {
    segment_backed: bool,
    votes: usize,
    confidence: f64,
    source_index: usize,
    source: PathBuf,
    clips: Vec<TimelineClip>,
}

fn source_options(
    candidates: &[Candidate],
    segments: &[TimelineClip],
    source: &Path,
    source_index: usize,
    speed: f64,
    source_duration: f64,
    duration: f64,
) -> Vec<PlacementOption> {
    if segments.len() >= 2 {
        let votes = candidates
            .iter()
            .filter(|c| is_credible(c))
            .map(|c| c.votes())
            .max()
            .unwrap_or(segments.len());
        let cand_conf = candidates
            .iter()
            .filter(|c| is_credible(c))
            .map(|c| c.confidence())
            .fold(0.0f64, f64::max);
        let mut seg_confs: Vec<f64> = segments.iter().map(|s| s.confidence).collect();
        let confidence = cand_conf.max(median_f64(&mut seg_confs));
        return vec![PlacementOption {
            segment_backed: true,
            votes: votes.max(segments.len()),
            confidence,
            source_index,
            source: source.to_path_buf(),
            clips: segments.to_vec(),
        }];
    }

    let only_segment = segments.first();
    let segment_offset = only_segment.map(|s| s.stage_start - s.source_start * s.speed);
    let mut segment_used = false;
    let mut options = Vec::new();

    for candidate in candidates {
        if !(is_credible(candidate)
            && candidate.timeline_start < duration
            && candidate.timeline_start + candidate.source_duration > 0.0)
        {
            continue;
        }
        let matches_segment = segment_offset
            .map(|so| (candidate.timeline_start - so).abs() <= CLUSTER_TOLERANCE_SECONDS)
            .unwrap_or(false);
        let clip = bounded_placement(
            candidate,
            source,
            source_index,
            speed,
            source_duration,
            duration,
            if matches_segment { only_segment } else { None },
        );
        if clip.stage_end <= clip.stage_start {
            continue;
        }
        if matches_segment {
            segment_used = true;
        }
        options.push(PlacementOption {
            segment_backed: matches_segment,
            votes: candidate.votes(),
            confidence: clip.confidence,
            source_index,
            source: source.to_path_buf(),
            clips: vec![clip],
        });
    }

    if let Some(seg) = only_segment
        && !segment_used
    {
        options.push(PlacementOption {
            segment_backed: true,
            votes: 2,
            confidence: seg.confidence,
            source_index,
            source: source.to_path_buf(),
            clips: vec![seg.clone()],
        });
    }
    options
}

fn overlaps(left: &TimelineClip, start: f64, end: f64) -> bool {
    left.stage_end.min(end) - left.stage_start.max(start) > 1.0
}

fn covered(left: &TimelineClip, start: f64, end: f64) -> bool {
    left.stage_end.min(end) - left.stage_start.max(start) > 2.0
}

fn suppressed(left: &TimelineClip, start: f64, end: f64, source: &Path) -> bool {
    overlaps(left, start, end) && left.source.as_deref() == Some(source)
}

fn choose_songs(
    candidates: &[Vec<Candidate>],
    segment_groups: &[Vec<TimelineClip>],
    source_paths: &[PathBuf],
    speeds: &[f64],
    source_durations: &[f64],
    duration: f64,
    existing_by_source: &HashMap<usize, Vec<TimelineClip>>,
) -> (Vec<TimelineClip>, Vec<PathBuf>) {
    let mut ranked: Vec<PlacementOption> = Vec::new();
    for source_index in 0..source_paths.len() {
        ranked.extend(source_options(
            &candidates[source_index],
            &segment_groups[source_index],
            &source_paths[source_index],
            source_index,
            speeds[source_index],
            source_durations[source_index],
            duration,
        ));
    }
    ranked.sort_by(|a, b| {
        b.segment_backed
            .cmp(&a.segment_backed)
            .then_with(|| b.votes.cmp(&a.votes))
            .then_with(|| b.confidence.total_cmp(&a.confidence))
    });

    let mut clips: Vec<TimelineClip> = Vec::new();
    let mut placed: HashMap<usize, Vec<TimelineClip>> = existing_by_source.clone();

    for option in ranked {
        // Cross-source overlaps are always kept so medleys and MR/AR stacks resolve jointly;
        // deduplicate only overlapping placements of the exact same source.
        if let Some(existing_for_source) = placed.get(&option.source_index)
            && existing_for_source.iter().any(|ex| {
                option
                    .clips
                    .iter()
                    .any(|c| covered(ex, c.stage_start, c.stage_end))
            })
        {
            continue;
        }
        if option.clips.len() >= 2 {
            tracing::info!(
                "matched {} in {} continuous segments",
                option
                    .source
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(""),
                option.clips.len()
            );
        }
        clips.extend(option.clips.iter().cloned());
        placed
            .entry(option.source_index)
            .or_default()
            .extend(option.clips);
    }

    let missing: Vec<PathBuf> = source_paths
        .iter()
        .enumerate()
        .filter(|(idx, _)| !placed.contains_key(idx))
        .map(|(_, p)| p.clone())
        .collect();
    clips.sort_by(|a, b| a.stage_start.total_cmp(&b.stage_start));
    (clips, missing)
}

fn find_fragments(
    all_candidates: &[Vec<Candidate>],
    source_paths: &[PathBuf],
    speeds: &[f64],
    songs: &[TimelineClip],
    duration: f64,
) -> Vec<TimelineClip> {
    let mut possible: Vec<(usize, f64, usize, &PathBuf, &Candidate)> = Vec::new();
    for (source_index, (source, options)) in
        source_paths.iter().zip(all_candidates.iter()).enumerate()
    {
        for candidate in options {
            possible.push((
                candidate.votes(),
                candidate.confidence(),
                source_index,
                source,
                candidate,
            ));
        }
    }
    possible.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.total_cmp(&a.1)));

    let min_dur = 5.0_f64.max(2.0 / FRAMES_PER_SECOND);
    let mut fragments: Vec<TimelineClip> = Vec::new();
    for (_votes, _conf, source_index, source, candidate) in possible {
        if candidate.hits.is_empty() {
            continue;
        }
        let source_start = candidate
            .hits
            .iter()
            .map(|h| h.source_start)
            .fold(f64::INFINITY, f64::min);
        let source_end = candidate.source_duration.min(
            candidate
                .hits
                .iter()
                .map(|h| h.source_start)
                .fold(f64::NEG_INFINITY, f64::max)
                + candidate.anchor_duration,
        );
        let start = (candidate.timeline_start + source_start).max(0.0);
        let end = duration.min(candidate.timeline_start + source_end);
        if candidate.votes() < 2 || candidate.confidence() < 0.16 {
            continue;
        }
        if end - start < min_dur {
            continue;
        }
        if songs.iter().any(|s| suppressed(s, start, end, source)) {
            continue;
        }
        if fragments.iter().any(|f| suppressed(f, start, end, source)) {
            continue;
        }
        let speed = speeds[source_index];
        fragments.push(TimelineClip {
            kind: ClipKind::Fragment,
            stage_start: start,
            stage_end: end,
            source: Some(source.clone()),
            source_index: Some(source_index),
            source_start: source_start / speed,
            source_end: source_start / speed + (end - start) / speed,
            confidence: candidate.confidence(),
            enabled: true,
            manual: false,
            speed,
        });
    }
    fragments
}

struct PreparedSource {
    speed: f64,
    source_duration: f64,
    match_duration: f64,
    source_proxy: Vec<f64>,
    match_proxy: Vec<f64>,
    source_features: FeatureMatrix,
    source_tonal: OnceLock<Option<FeatureMatrix>>,
}

struct SourceMatchResult {
    verified_candidates: Vec<Candidate>,
    segment_clips: Vec<TimelineClip>,
    fragment_candidates: Vec<Candidate>,
}

fn source_coverage_seconds(clips: &[TimelineClip]) -> f64 {
    let mut spans: Vec<(f64, f64)> = clips.iter().map(|c| (c.stage_start, c.stage_end)).collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut total = 0.0;
    let mut cur_end = 0.0;
    for (s, e) in spans {
        if e > cur_end {
            total += e - s.max(cur_end);
            cur_end = e;
        }
    }
    total
}

#[allow(clippy::too_many_arguments)]
async fn match_round_async<Y: AsyncYield>(
    round: usize,
    proxy: &[f64],
    features: &FeatureMatrix,
    existing_by_source: &HashMap<usize, Vec<TimelineClip>>,
    prepared: &[PreparedSource],
    source_paths: &[PathBuf],
    duration: f64,
    hop: usize,
    token: &CancellationToken,
    progress: ProgressFn<'_>,
    yielder: &mut Y,
) -> Result<Vec<SourceMatchResult>> {
    let total_sources = source_paths.len();
    let is_peel_round = round > 0;
    let contrast_cell: OnceLock<Result<FeatureMatrix>> = OnceLock::new();
    let tonal_cell: OnceLock<Option<FeatureMatrix>> = OnceLock::new();
    let diff_cache = DiffCache::build(proxy);
    let nb_cell: OnceLock<NarrowbandCache> = OnceLock::new();
    let flux_stage_cache: Mutex<HashMap<usize, std::sync::Arc<StageSpectra>>> =
        Mutex::new(HashMap::new());
    let contrast_stage_cache: Mutex<HashMap<usize, std::sync::Arc<StageSpectra>>> =
        Mutex::new(HashMap::new());
    let boundary_cache: Mutex<HashMap<usize, std::sync::Arc<BoundarySpectra>>> =
        Mutex::new(HashMap::new());

    let match_one = |index: usize, source: &PathBuf| -> Result<SourceMatchResult> {
        token.check()?;
        let prep = &prepared[index];
        let already_matched = existing_by_source.get(&index);
        if is_peel_round
            && let Some(ex) = already_matched
            && source_coverage_seconds(ex) >= duration * PEEL_FULL_COVERAGE_RATIO
        {
            return Ok(SourceMatchResult {
                verified_candidates: Vec::new(),
                segment_clips: Vec::new(),
                fragment_candidates: Vec::new(),
            });
        }

        let run_match = |s_feat: &FeatureMatrix,
                         r_feat: &FeatureMatrix,
                         cache: &Mutex<HashMap<usize, std::sync::Arc<StageSpectra>>>|
         -> Result<(Vec<Candidate>, Vec<TimelineClip>)> {
            let candidates = source_candidates(s_feat, r_feat, prep.match_duration, token, cache)?;
            let pref = candidates.first().map(|c| c.timeline_start);
            let min_score = candidates
                .first()
                .map(|c| (0.65 * c.confidence()).clamp(0.12, DEFAULT_MINIMUM_SCORE))
                .unwrap_or(DEFAULT_MINIMUM_SCORE);
            let found_segments = match_segments_cached(
                &s_feat.data,
                &r_feat.data,
                s_feat.bands,
                s_feat.frames,
                r_feat.frames,
                FRAMES_PER_SECOND,
                duration,
                prep.match_duration,
                token,
                proxy,
                &prep.match_proxy,
                FEATURE_RATE,
                pref,
                min_score,
                &diff_cache,
                &nb_cell,
            )?;
            let seg_clips = found_segments
                .into_iter()
                .map(|seg| TimelineClip {
                    kind: ClipKind::Song,
                    stage_start: seg.start,
                    stage_end: seg.end,
                    source: Some(source.clone()),
                    source_index: Some(index),
                    source_start: ((seg.start - seg.offset) / prep.speed).max(0.0),
                    source_end: prep
                        .source_duration
                        .min((seg.end - seg.offset) / prep.speed),
                    confidence: seg.confidence,
                    enabled: true,
                    manual: false,
                    speed: prep.speed,
                })
                .collect();
            Ok((candidates, seg_clips))
        };

        let (mut candidates, mut segment_clips) =
            run_match(features, &prep.source_features, &flux_stage_cache)?;

        let allow_contrast = !is_peel_round || already_matched.is_none();
        if allow_contrast {
            let mut needs_contrast = !candidates.iter().any(is_credible);
            if !needs_contrast
                && segment_clips.len() < 2
                && let Some(top) = candidates.first()
                && let Some(anchor) = top.hits.iter().max_by(|a, b| a.score.total_cmp(&b.score))
            {
                let stage_sample = (((top.timeline_start + anchor.source_start)
                    * FEATURE_RATE as f64)
                    .round() as isize)
                    .max(0) as usize;
                let source_sample =
                    ((anchor.source_start * FEATURE_RATE as f64).round() as isize).max(0) as usize;
                let win_samples = ((4.0 * FEATURE_RATE as f64).round() as usize)
                    .min(prep.match_proxy.len().saturating_sub(source_sample));
                if win_samples >= FEATURE_RATE as usize
                    && waveform_score(
                        proxy,
                        &prep.match_proxy,
                        stage_sample as isize,
                        source_sample as isize,
                        win_samples,
                        FEATURE_RATE,
                    ) < 0.06
                {
                    needs_contrast = true;
                }
            }

            if needs_contrast && segment_clips.len() < 2 {
                let stage_contrast = contrast_cell.get_or_init(|| compute_features(proxy, true));
                if let Ok(s_contrast) = stage_contrast {
                    let r_contrast = compute_features(&prep.match_proxy, true)?;
                    let (c_cands, c_segs) =
                        run_match(s_contrast, &r_contrast, &contrast_stage_cache)?;
                    let adopt = c_segs.len() >= 2
                        || (!c_cands.is_empty()
                            && (!candidates.iter().any(is_credible)
                                || (c_cands[0].votes() >= candidates[0].votes()
                                    && c_cands[0].confidence() >= candidates[0].confidence())));
                    if adopt {
                        candidates = c_cands;
                        segment_clips = c_segs;
                    }
                }
            }
        }

        if !is_peel_round {
            let mut repeat_offsets: Vec<f64> = candidates
                .iter()
                .take(3)
                .filter(|c| is_credible(c))
                .map(|c| c.timeline_start)
                .collect();
            if (duration - prep.source_duration).abs() <= MAX_REFERENCE_REPEAT_SECONDS {
                repeat_offsets.push(0.0);
            }
            let repeats = find_reference_repeats(
                proxy,
                &prep.source_proxy,
                FEATURE_RATE,
                &repeat_offsets,
                token,
            )?;
            segment_clips = repeat_clips(
                &repeats,
                source,
                index,
                duration,
                prep.source_duration,
                segment_clips,
            );
        } else {
            // Peel-round segments must independently pass strict acoustic verification
            // so residual noise never hallucinates unrelated songs.
            segment_clips.retain(|seg| {
                let dup = already_matched
                    .map(|ex| {
                        ex.iter()
                            .any(|e| covered(e, seg.stage_start, seg.stage_end))
                    })
                    .unwrap_or(false);
                !dup && segment_verified_strict(proxy, &prep.match_proxy, seg)
            });
        }

        let wf_thresh = if is_peel_round {
            PEEL_WAVEFORM_THRESHOLD
        } else {
            0.06
        };
        let tonal_strong = if is_peel_round {
            PEEL_TONAL_STRONG
        } else {
            TONAL_VERIFY_STRONG
        };
        let tonal_supported = if is_peel_round {
            PEEL_TONAL_SUPPORTED
        } else {
            TONAL_VERIFY_SUPPORTED
        };
        let nb_min = if is_peel_round {
            PEEL_NARROWBAND_MIN
        } else {
            0.03
        };

        let credible: Vec<Candidate> = candidates.into_iter().filter(is_credible).collect();
        let mut verified_candidates = Vec::new();
        for candidate in credible {
            if waveform_verified_with(
                proxy,
                &prep.match_proxy,
                &candidate,
                &segment_clips,
                wf_thresh,
            ) {
                verified_candidates.push(candidate);
                continue;
            }
            let s_tonal = tonal_cell
                .get_or_init(|| {
                    tonal_bands(proxy, 512.min(proxy.len()), hop, 36, FEATURE_RATE).map(
                        |(data, bands, frames)| FeatureMatrix {
                            data,
                            bands,
                            frames,
                        },
                    )
                })
                .as_ref();
            let r_tonal = prep
                .source_tonal
                .get_or_init(|| {
                    tonal_bands(
                        &prep.match_proxy,
                        512.min(prep.match_proxy.len()),
                        hop,
                        36,
                        FEATURE_RATE,
                    )
                    .map(|(data, bands, frames)| FeatureMatrix {
                        data,
                        bands,
                        frames,
                    })
                })
                .as_ref();
            if spectral_verified_with(
                proxy,
                &prep.match_proxy,
                &candidate,
                s_tonal,
                r_tonal,
                tonal_strong,
                tonal_supported,
                nb_min,
            ) {
                verified_candidates.push(candidate);
            }
        }

        let fragment_candidates = if !is_peel_round {
            let boundary_cands = boundary_fragment_candidates(
                features,
                &prep.source_features,
                prep.match_duration,
                token,
                &boundary_cache,
            )?;
            verify_boundary_candidates(proxy, &prep.match_proxy, boundary_cands)
        } else {
            Vec::new()
        };

        Ok(SourceMatchResult {
            verified_candidates,
            segment_clips,
            fragment_candidates,
        })
    };

    #[cfg(not(target_arch = "wasm32"))]
    let _ = (progress, yielder);

    #[cfg(not(target_arch = "wasm32"))]
    {
        if total_sources > 1 {
            source_paths
                .par_iter()
                .enumerate()
                .map(|(index, source)| match_one(index, source))
                .collect::<Result<Vec<_>>>()
        } else {
            source_paths
                .iter()
                .enumerate()
                .map(|(index, source)| match_one(index, source))
                .collect::<Result<Vec<_>>>()
        }
    }

    #[cfg(target_arch = "wasm32")]
    {
        let mut results = Vec::with_capacity(total_sources);
        for (index, source) in source_paths.iter().enumerate() {
            if !is_peel_round {
                let name = source
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("source");
                let pct = 67 + ((25.0 * index as f64 / total_sources.max(1) as f64).round() as u8);
                report_progress_kv(
                    progress,
                    pct.min(95),
                    "stage_matching_source",
                    &[
                        ("current", (index + 1).to_string()),
                        ("total", total_sources.to_string()),
                        ("name", name.to_string()),
                    ],
                );
            }
            yielder.yield_now().await;
            results.push(match_one(index, source)?);
            yielder.yield_now().await;
        }
        Ok(results)
    }
}

/// Cooperatively yielding stage analysis sharing the exact same matching logic as [`analyze_stage`].
pub async fn analyze_stage_async<Y: AsyncYield>(
    job: &IsolationJob,
    token: &CancellationToken,
    progress: ProgressFn<'_>,
    yielder: &mut Y,
) -> Result<StageAnalysis> {
    report_progress(progress, 0, "stage_loading");
    yielder.yield_now().await;
    let (duration, stage_proxy) = load_proxy(&job.stage, token)?;
    report_progress(progress, 8, "stage_fingerprinting");
    yielder.yield_now().await;
    let stage_features = compute_features(&stage_proxy, false)?;
    yielder.yield_now().await;

    let source_paths: Vec<PathBuf> = job
        .sources
        .iter()
        .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
        .collect();
    let total_sources = source_paths.len();
    let hop = ((HOP_SECONDS * FEATURE_RATE as f64).round() as usize).max(1);

    #[cfg(not(target_arch = "wasm32"))]
    let prepared: Vec<PreparedSource> = {
        let completed = AtomicUsize::new(0);
        let prepare_one = |source: &PathBuf| -> Result<PreparedSource> {
            token.check()?;
            let name = source
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("source");
            let done_before = completed.fetch_add(1, Ordering::Relaxed);
            let pct =
                12 + ((55.0 * done_before as f64 / total_sources.max(1) as f64).round() as u8);
            report_progress_kv(
                progress,
                pct,
                "stage_matching_source",
                &[
                    ("current", (done_before + 1).to_string()),
                    ("total", total_sources.to_string()),
                    ("name", name.to_string()),
                ],
            );
            let (source_duration, source_proxy) = load_proxy(source, token)?;
            let speed = match_speed(&stage_proxy, &source_proxy, name, token)?;
            let match_proxy = if (speed - 1.0).abs() > 1e-12 {
                time_stretch_mono_f64(&source_proxy, FEATURE_RATE, speed, token)?
            } else {
                source_proxy.clone()
            };
            let source_features = compute_features(&match_proxy, false)?;
            let match_duration = source_duration * speed;
            Ok(PreparedSource {
                speed,
                source_duration,
                match_duration,
                source_proxy,
                match_proxy,
                source_features,
                source_tonal: OnceLock::new(),
            })
        };

        if total_sources > 1 {
            source_paths
                .par_iter()
                .map(prepare_one)
                .collect::<Result<Vec<_>>>()?
        } else {
            source_paths
                .iter()
                .map(prepare_one)
                .collect::<Result<Vec<_>>>()?
        }
    };

    #[cfg(target_arch = "wasm32")]
    let prepared: Vec<PreparedSource> = {
        let mut out = Vec::with_capacity(total_sources);
        for (done_before, source) in source_paths.iter().enumerate() {
            token.check()?;
            let name = source
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("source");
            let pct =
                12 + ((55.0 * done_before as f64 / total_sources.max(1) as f64).round() as u8);
            report_progress_kv(
                progress,
                pct,
                "stage_matching_source",
                &[
                    ("current", (done_before + 1).to_string()),
                    ("total", total_sources.to_string()),
                    ("name", name.to_string()),
                ],
            );
            yielder.yield_now().await;
            let (source_duration, source_proxy) = load_proxy(source, token)?;
            yielder.yield_now().await;
            let speed = match_speed(&stage_proxy, &source_proxy, name, token)?;
            yielder.yield_now().await;
            let match_proxy = if (speed - 1.0).abs() > 1e-12 {
                time_stretch_mono_f64(&source_proxy, FEATURE_RATE, speed, token)?
            } else {
                source_proxy.clone()
            };
            let source_features = compute_features(&match_proxy, false)?;
            yielder.yield_now().await;
            let match_duration = source_duration * speed;
            out.push(PreparedSource {
                speed,
                source_duration,
                match_duration,
                source_proxy,
                match_proxy,
                source_features,
                source_tonal: OnceLock::new(),
            });
        }
        out
    };

    let speeds: Vec<f64> = prepared.iter().map(|p| p.speed).collect();
    let source_durations: Vec<f64> = prepared.iter().map(|p| p.source_duration).collect();

    let mut all_songs: Vec<TimelineClip> = Vec::new();
    let mut all_fragments: Vec<TimelineClip> = Vec::new();
    let mut placed_by_source: HashMap<usize, Vec<TimelineClip>> = HashMap::new();
    let mut residual_proxy = stage_proxy.clone();
    let mut last_new_clips: Vec<TimelineClip> = Vec::new();

    for round in 0..MAX_PEEL_ROUNDS {
        token.check()?;
        let per_source = if round == 0 {
            match_round_async(
                0,
                &stage_proxy,
                &stage_features,
                &placed_by_source,
                &prepared,
                &source_paths,
                duration,
                hop,
                token,
                progress,
                yielder,
            )
            .await?
        } else {
            if last_new_clips.is_empty() {
                break;
            }
            // Peel only the newly discovered clips from the previous round.
            for clip in &last_new_clips {
                if let Some(src_idx) = clip.source_index {
                    peel_proxy_4k(&mut residual_proxy, &prepared[src_idx].match_proxy, clip);
                }
            }
            yielder.yield_now().await;
            let residual_features = match compute_features(&residual_proxy, false) {
                Ok(f) => f,
                Err(_) => break,
            };
            yielder.yield_now().await;
            match_round_async(
                round,
                &residual_proxy,
                &residual_features,
                &placed_by_source,
                &prepared,
                &source_paths,
                duration,
                hop,
                token,
                progress,
                yielder,
            )
            .await?
        };

        let mut candidate_groups = Vec::with_capacity(total_sources);
        let mut segment_groups = Vec::with_capacity(total_sources);
        let mut fragment_candidate_groups = Vec::with_capacity(total_sources);
        for res in per_source {
            candidate_groups.push(res.verified_candidates);
            segment_groups.push(res.segment_clips);
            fragment_candidate_groups.push(res.fragment_candidates);
        }

        let (new_songs, _missing_this_round) = choose_songs(
            &candidate_groups,
            &segment_groups,
            &source_paths,
            &speeds,
            &source_durations,
            duration,
            &placed_by_source,
        );

        let combined_for_fragments: Vec<Vec<Candidate>> = candidate_groups
            .into_iter()
            .zip(fragment_candidate_groups)
            .map(|(mut full, boundary)| {
                full.extend(boundary);
                full
            })
            .collect();

        let mut known_songs = all_songs.clone();
        known_songs.extend_from_slice(&new_songs);
        let mut known_fragments = all_fragments.clone();
        let new_fragments = find_fragments(
            &combined_for_fragments,
            &source_paths,
            &speeds,
            &known_songs,
            duration,
        )
        .into_iter()
        .filter(|nf| {
            let dup = known_fragments.iter().any(|ef| {
                ef.source_index == nf.source_index && covered(ef, nf.stage_start, nf.stage_end)
            });
            if !dup {
                known_fragments.push(nf.clone());
            }
            !dup
        })
        .collect::<Vec<_>>();

        last_new_clips.clear();
        for clip in &new_songs {
            if let Some(idx) = clip.source_index {
                placed_by_source.entry(idx).or_default().push(clip.clone());
            }
            last_new_clips.push(clip.clone());
        }
        for clip in &new_fragments {
            if let Some(idx) = clip.source_index {
                placed_by_source.entry(idx).or_default().push(clip.clone());
            }
            last_new_clips.push(clip.clone());
        }
        if round > 0 && !last_new_clips.is_empty() {
            tracing::info!(
                "peel round {} recovered {} additional clip(s)",
                round + 1,
                last_new_clips.len()
            );
        }
        all_songs.extend(new_songs);
        all_fragments.extend(new_fragments);

        // Single-source full-recording matches have nothing left to peel.
        if total_sources == 1
            && placed_by_source
                .get(&0)
                .map(|c| source_coverage_seconds(c) >= duration * PEEL_FULL_COVERAGE_RATIO)
                .unwrap_or(false)
        {
            break;
        }
        // If only one source exists and Round 1 matched nothing, don't spin empty peel rounds.
        if last_new_clips.is_empty() {
            break;
        }
    }

    let missing: Vec<PathBuf> = source_paths
        .iter()
        .enumerate()
        .filter(|(idx, _)| !placed_by_source.contains_key(idx))
        .map(|(_, p)| p.clone())
        .collect();

    all_songs.sort_by(|a, b| a.stage_start.total_cmp(&b.stage_start));
    let mut occupied = Vec::with_capacity(all_songs.len() + all_fragments.len());
    occupied.extend_from_slice(&all_songs);
    occupied.extend_from_slice(&all_fragments);
    let clips = build_timeline(duration, &occupied);

    report_progress_kv(
        progress,
        100,
        "stage_analysis_done",
        &[("count", all_songs.len().to_string())],
    );
    tracing::info!(
        "stage analysis completed: stage={} songs={} fragments={} missing={}",
        job.stage.display(),
        all_songs.len(),
        all_fragments.len(),
        missing.len()
    );

    Ok(StageAnalysis {
        duration_seconds: duration,
        clips,
        missing_sources: missing,
    })
}

/// Match every source in `job` against `job.stage` using iterative residual peeling to recover
/// quieter or overlapping sources, then build the timeline.
pub fn analyze_stage(
    job: &IsolationJob,
    token: &CancellationToken,
    progress: ProgressFn<'_>,
) -> Result<StageAnalysis> {
    block_on_ready(analyze_stage_async(job, token, progress, &mut SyncYield))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synth_tone_burst(seed: u64, len: usize, sr: u32) -> Vec<f64> {
        let mut s = seed;
        let mut out = vec![0.0f64; len];
        for (i, slot) in out.iter_mut().enumerate() {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let noise = (((s >> 33) as f64) / (i32::MAX as f64) * 2.0 - 1.0) * 0.4;
            let t = i as f64 / sr as f64;
            let env = if ((t * 2.0) as usize).is_multiple_of(2) {
                1.0
            } else {
                0.25
            };
            let tone =
                0.5 * (2.0 * std::f64::consts::PI * (220.0 + (seed % 7) as f64 * 45.0) * t).sin();
            *slot = env * (tone + noise);
        }
        out
    }

    #[test]
    fn partial_trim_seconds_trims_early_medley_cut() {
        let cand = Candidate {
            timeline_start: 0.0,
            source_duration: 60.0,
            anchor_duration: 10.0,
            hits: vec![Hit {
                anchor_index: 0,
                source_start: 10.0,
                timeline_start: 0.0,
                score: 0.8,
            }],
        };
        let seg = TimelineClip {
            kind: ClipKind::Song,
            stage_start: 0.0,
            stage_end: 56.0, // 4.0s shorter than full 60.0s song
            source: Some(PathBuf::from("a.wav")),
            source_index: Some(0),
            source_start: 0.0,
            source_end: 56.0,
            confidence: 0.8,
            enabled: true,
            manual: false,
            speed: 1.0,
        };
        let trimmed = bounded_placement(&cand, Path::new("a.wav"), 0, 1.0, 60.0, 120.0, Some(&seg));
        assert!(
            (trimmed.stage_end - 56.0).abs() < 1e-6,
            "expected early medley cut at 56.0s, got {}",
            trimmed.stage_end
        );
    }

    #[test]
    fn peel_proxy_4k_reduces_dominant_source_energy() {
        let sr = FEATURE_RATE;
        let len = sr as usize * 12;
        let loud = synth_tone_burst(11, len, sr);
        let quiet = synth_tone_burst(97, len, sr);
        let mut mix: Vec<f64> = loud
            .iter()
            .zip(quiet.iter())
            .map(|(l, q)| l + 0.15 * q)
            .collect();
        let before_err: f64 = mix
            .iter()
            .zip(quiet.iter())
            .map(|(m, q)| (m - 0.15 * q).powi(2))
            .sum::<f64>()
            .sqrt();
        let clip = TimelineClip {
            kind: ClipKind::Song,
            stage_start: 0.0,
            stage_end: 12.0,
            source: Some(PathBuf::from("loud.wav")),
            source_index: Some(0),
            source_start: 0.0,
            source_end: 12.0,
            confidence: 0.9,
            enabled: true,
            manual: false,
            speed: 1.0,
        };
        peel_proxy_4k(&mut mix, &loud, &clip);
        let after_err: f64 = mix
            .iter()
            .zip(quiet.iter())
            .map(|(m, q)| (m - 0.15 * q).powi(2))
            .sum::<f64>()
            .sqrt();
        assert!(
            after_err < before_err * 0.25,
            "peeling should suppress dominant source: before={before_err:.3}, after={after_err:.3}"
        );
    }

    #[test]
    fn choose_songs_always_keeps_cross_source_overlaps_and_dedups_same_source() {
        let mk_cand = |start: f64, dur: f64, score: f64| Candidate {
            timeline_start: start,
            source_duration: dur,
            anchor_duration: 10.0,
            hits: vec![
                Hit {
                    anchor_index: 0,
                    source_start: 0.0,
                    timeline_start: start,
                    score,
                },
                Hit {
                    anchor_index: 1,
                    source_start: 10.0,
                    timeline_start: start,
                    score,
                },
            ],
        };
        let cands = vec![
            vec![mk_cand(0.0, 30.0, 0.8), mk_cand(1.0, 30.0, 0.6)],
            vec![mk_cand(0.0, 30.0, 0.7)],
        ];
        let segs = vec![vec![], vec![]];
        let paths = vec![PathBuf::from("a.wav"), PathBuf::from("b.wav")];
        let (songs, missing) = choose_songs(
            &cands,
            &segs,
            &paths,
            &[1.0, 1.0],
            &[30.0, 30.0],
            60.0,
            &HashMap::new(),
        );
        assert!(missing.is_empty());
        assert_eq!(
            songs.len(),
            2,
            "same source deduped, cross-source overlap kept"
        );
    }

    #[test]
    fn anchor_count_scales_for_long_sources() {
        assert_eq!(anchor_count_for_duration(180.0), 7);
        assert_eq!(anchor_count_for_duration(928.8), 31);
        assert_eq!(anchor_count_for_duration(3600.0), 48);
    }

    #[test]
    fn choose_songs_prefers_segment_backed_option_over_higher_vote_same_source_candidate() {
        let false_cand = Candidate {
            timeline_start: 0.0,
            source_duration: 200.0,
            anchor_duration: 20.0,
            hits: vec![
                Hit {
                    anchor_index: 0,
                    source_start: 20.0,
                    timeline_start: 0.0,
                    score: 0.51,
                },
                Hit {
                    anchor_index: 1,
                    source_start: 100.0,
                    timeline_start: 0.0,
                    score: 0.51,
                },
            ],
        };
        let true_cand = Candidate {
            timeline_start: -7.38,
            source_duration: 200.0,
            anchor_duration: 20.0,
            hits: vec![Hit {
                anchor_index: 0,
                source_start: 40.0,
                timeline_start: -7.38,
                score: 0.90,
            }],
        };
        let seg = TimelineClip {
            kind: ClipKind::Song,
            stage_start: 0.0,
            stage_end: 192.62,
            source: Some(PathBuf::from("comp.wav")),
            source_index: Some(0),
            source_start: 7.38,
            source_end: 200.0,
            confidence: 0.71,
            enabled: true,
            manual: false,
            speed: 1.0,
        };
        let cands = vec![vec![false_cand, true_cand]];
        let segs = vec![vec![seg]];
        let paths = vec![PathBuf::from("comp.wav")];
        let (songs, missing) = choose_songs(
            &cands,
            &segs,
            &paths,
            &[1.0],
            &[200.0],
            200.0,
            &HashMap::new(),
        );
        assert!(missing.is_empty());
        assert_eq!(songs.len(), 1);
        assert!(
            (songs[0].source_start - 7.38).abs() < 1e-6,
            "expected Viterbi segment-backed clip starting at source 7.38s, got {}",
            songs[0].source_start
        );
    }
}
