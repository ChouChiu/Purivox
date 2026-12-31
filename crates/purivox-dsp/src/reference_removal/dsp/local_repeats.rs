use num_complex::Complex32;
use rayon::prelude::*;

use crate::error::Result;
use crate::reference_removal::dsp::spectral::{
    istft_bin_major, median_f64, next_fast_len, plan_c2r_f32, plan_r2c_f32, stft_bin_major,
};
use crate::reference_removal::dsp::transfer::{
    predict_reference_spectra, uniform_filter1d_reflect,
};
use crate::shared::audio::resample::resample_slices_to_mono_f32;
use crate::shared::progress::CancellationToken;

const PROXY_RATE: u32 = 4_000;
const WINDOW_SECONDS: f64 = 0.10;
const STEP_SECONDS: f64 = 0.04;
const MIN_SHIFT_SECONDS: f64 = 0.10;
const MAX_REPEAT_SECONDS: f64 = 2.5;
const MAX_LAYER_SECONDS: f64 = 2.4;
const SILENT_NEEDLE_NORM: f64 = 1e-6;
const REF_BLOCK_STRIDE: usize = 4_096;

/// A detected secondary time-shifted layer of the reference inside the residual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalRepeat {
    pub start: usize,
    pub end: usize,
    pub shift: isize,
}

fn diff_smoothed_proxy(
    channels: &[&[f32]],
    sample_rate: u32,
    proxy_rate: u32,
    diff_stereo: bool,
    token: &CancellationToken,
) -> Result<Vec<f32>> {
    if channels.is_empty() || channels[0].is_empty() {
        return Ok(Vec::new());
    }
    let len = channels[0].len();
    let resampled =
        resample_slices_to_mono_f32(channels, len, sample_rate, proxy_rate, diff_stereo, token)?;
    if resampled.len() < 2 {
        return Ok(Vec::new());
    }
    let mut smoothed = vec![0.0f32; resampled.len()];
    uniform_filter1d_reflect(&resampled, 3, &mut smoothed);
    let mut diff = Vec::with_capacity(smoothed.len() - 1);
    for i in 1..smoothed.len() {
        diff.push(smoothed[i] - smoothed[i - 1]);
    }
    Ok(diff)
}

fn correlation_at(query: &[f32], source: &[f32], start: isize, slack: usize) -> f64 {
    let q_len = query.len();
    if q_len == 0 || source.len() < q_len {
        return 0.0;
    }
    let low = (start - slack as isize).max(0) as usize;
    let high = ((start + q_len as isize + slack as isize).max(0) as usize).min(source.len());
    if high <= low || high - low < q_len {
        return 0.0;
    }
    let q_norm = query
        .iter()
        .map(|&v| (v as f64) * (v as f64))
        .sum::<f64>()
        .sqrt();
    if q_norm < 1e-12 {
        return 0.0;
    }
    let mut best = 0.0f64;
    for pos in low..=high - q_len {
        let mut dot = 0.0f64;
        let mut s_sq = 0.0f64;
        for k in 0..q_len {
            let s = source[pos + k] as f64;
            dot += s * query[k] as f64;
            s_sq += s * s;
        }
        let c = (dot / (q_norm * s_sq.sqrt() + 1e-12)).abs();
        if c > best {
            best = c;
        }
    }
    best
}

fn shift_runs(
    residual: &[f32],
    reference: &[f32],
    rate: u32,
    token: &CancellationToken,
) -> Result<Vec<Vec<(usize, isize)>>> {
    let rate_f = rate as f64;
    let width = (WINDOW_SECONDS * rate_f).round() as usize;
    let step = ((STEP_SECONDS * rate_f).round() as usize).max(1);
    let reach = (MAX_REPEAT_SECONDS * rate_f).round() as usize;
    let minimum = (MIN_SHIFT_SECONDS * rate_f).round() as usize;
    let slack = (0.004 * rate_f).round() as usize;

    let limit = residual.len().min(reference.len()).saturating_sub(width) + 1;
    if width == 0 || limit == 0 {
        return Ok(Vec::new());
    }

    let mut ref_cum = Vec::with_capacity(reference.len() + 1);
    ref_cum.push(0.0f64);
    let mut acc = 0.0;
    for &v in reference {
        acc += (v as f64) * (v as f64);
        ref_cum.push(acc);
    }

    let starts: Vec<usize> = (0..limit).step_by(step).collect();
    let max_block_cand = (REF_BLOCK_STRIDE + width + 2 * reach).min(reference.len());
    let fft_len = next_fast_len(max_block_cand + width);
    let bins = fft_len / 2 + 1;
    let r2c = plan_r2c_f32(fft_len);
    let c2r = plan_c2r_f32(fft_len);
    let inv_n = 1.0f32 / fft_len as f32;

    struct RefBlockSpec {
        block_low: usize,
        spec: Vec<Complex32>,
    }

    let n_blocks = limit.div_ceil(REF_BLOCK_STRIDE);
    let ref_blocks: Vec<RefBlockSpec> = (0..n_blocks)
        .into_par_iter()
        .map_init(
            || (vec![0.0f32; fft_len], r2c.make_scratch_vec()),
            |(buf, r2c_s), b_idx| {
                let b_start = b_idx * REF_BLOCK_STRIDE;
                let b_end = (b_start + REF_BLOCK_STRIDE).min(limit);
                let block_low = b_start.saturating_sub(reach);
                let block_high = (b_end.saturating_sub(1) + width + reach).min(reference.len());
                let cand_len = block_high.saturating_sub(block_low);
                if cand_len > 0 {
                    buf[..cand_len].copy_from_slice(&reference[block_low..block_high]);
                }
                buf[cand_len..].fill(0.0);
                let mut spec = vec![Complex32::new(0.0, 0.0); bins];
                let _ = r2c.process_with_scratch(buf, &mut spec, r2c_s);
                RefBlockSpec { block_low, spec }
            },
        )
        .collect();

    let hits: Vec<Option<(usize, isize)>> = starts
        .par_iter()
        .map_init(
            || {
                (
                    vec![0.0f32; fft_len],
                    vec![Complex32::new(0.0, 0.0); bins],
                    vec![0.0f32; fft_len],
                    Vec::<f64>::with_capacity(width + 2 * reach),
                    r2c.make_scratch_vec(),
                    c2r.make_scratch_vec(),
                )
            },
            |(buf_n, spec_n, out_buf, scores, r2c_s, c2r_s), &start| {
                if token.is_cancelled() {
                    return None;
                }
                let needle = &residual[start..start + width];
                let norm = needle
                    .iter()
                    .map(|&v| (v as f64) * (v as f64))
                    .sum::<f64>()
                    .sqrt();
                if norm < SILENT_NEEDLE_NORM {
                    return None;
                }
                let low = start.saturating_sub(reach);
                let high = (start + width + reach).min(reference.len());
                if high <= low || high - low < width {
                    return None;
                }
                let cand_len = high - low;
                let valid_len = cand_len - width + 1;

                let ref_blk = &ref_blocks[start / REF_BLOCK_STRIDE];
                let p0 = low - ref_blk.block_low;
                let spec_h = &ref_blk.spec;

                for i in 0..width {
                    buf_n[i] = needle[width - 1 - i];
                }
                buf_n[width..].fill(0.0);

                let _ = r2c.process_with_scratch(buf_n, spec_n, r2c_s);
                for k in 0..bins {
                    spec_n[k] *= spec_h[k];
                }
                spec_n[0].im = 0.0;
                spec_n[bins - 1].im = 0.0;
                let _ = c2r.process_with_scratch(spec_n, out_buf, c2r_s);

                scores.clear();
                for j in 0..valid_len {
                    let cross = (out_buf[width - 1 + p0 + j] * inv_n) as f64;
                    let power = (ref_cum[low + j + width] - ref_cum[low + j]).max(0.0);
                    scores.push((cross / (norm * power.sqrt() + 1e-12)).abs());
                }

                let zero = start - low;
                let sync_lo = zero.saturating_sub(slack);
                let sync_hi = (zero + slack + 1).min(valid_len);
                let synchronous = scores[sync_lo..sync_hi]
                    .iter()
                    .copied()
                    .fold(0.0f64, f64::max);

                let excl_lo = zero.saturating_sub(minimum.saturating_sub(1));
                let excl_hi = (zero + minimum).min(valid_len);
                for s in &mut scores[excl_lo..excl_hi] {
                    *s = 0.0;
                }

                let mut best = 0usize;
                let mut best_score = 0.0f64;
                for (j, &s) in scores.iter().enumerate() {
                    if s > best_score {
                        best_score = s;
                        best = j;
                    }
                }
                let shift = (low + best) as isize - start as isize;
                let mask_lo = best.saturating_sub(slack);
                let mask_hi = (best + slack + 1).min(valid_len);
                for s in &mut scores[mask_lo..mask_hi] {
                    *s = 0.0;
                }
                let runner_up = scores.iter().copied().fold(0.0f64, f64::max);

                let threshold = 0.40f64.max(synchronous + 0.12).max(runner_up + 0.025);
                if best_score >= threshold {
                    Some((start, shift))
                } else {
                    None
                }
            },
        )
        .collect();

    token.check()?;

    let mut runs: Vec<Vec<(usize, isize)>> = Vec::new();
    let mut current: Vec<(usize, isize)> = Vec::new();
    for hit in hits.into_iter().flatten() {
        let (start, shift) = hit;
        if let Some(last) = current.last()
            && (start - last.0 > 2 * step || (shift - current[0].1).unsigned_abs() > slack)
        {
            if current.len() >= 2 {
                runs.push(current);
            }
            current = Vec::new();
        }
        current.push((start, shift));
    }
    if current.len() >= 2 {
        runs.push(current);
    }
    Ok(runs)
}

fn confirmed_repeat(
    reference: &[f32],
    residual: &[f32],
    pairs: &[(&[f32], &[f32])],
    run: &[(usize, isize)],
    rate: u32,
) -> Option<LocalRepeat> {
    let rate_f = rate as f64;
    let start = run[0].0;
    let width = (WINDOW_SECONDS * rate_f).round() as usize;
    let end = run.last()?.0 + width;
    let offsets: Vec<f64> = run.iter().map(|&(_, s)| s as f64).collect();
    let shift = median_f64(&offsets).round() as isize;
    let flank = (0.22 * rate_f).round() as usize;
    let guard = (0.035 * rate_f).round() as usize;
    let slack = (0.006 * rate_f).round() as usize;

    if start < flank + guard
        || end + flank + guard > reference.len()
        || (end - start) as f64 > MAX_LAYER_SECONDS * rate_f
        || (start as isize + shift) < 0
        || (end as isize + shift) as usize > reference.len()
    {
        return None;
    }

    let seed_end = start + shift.unsigned_abs();
    let has_copy = run.iter().any(|&(at, _)| {
        let target = at as isize - shift;
        at < seed_end
            && target >= 0
            && (target as usize) + width <= reference.len()
            && correlation_at(&reference[at..at + width], reference, target, slack) >= 0.70
    });
    if !has_copy {
        return None;
    }

    for &at in &[start - guard - flank, end + guard] {
        let ok = pairs.iter().any(|&(mix, src)| {
            if at + flank > mix.len() {
                return false;
            }
            let unshifted = correlation_at(&mix[at..at + flank], src, at as isize, slack);
            let shifted = correlation_at(&mix[at..at + flank], src, at as isize + shift, slack);
            unshifted >= 0.30f64.max(shifted + 0.10)
        });
        if !ok {
            return None;
        }
    }

    let short_w = (0.025 * rate_f).round() as usize;
    let short_step = ((0.008 * rate_f).round() as usize).max(1);
    let short_slack = ((0.001 * rate_f).round() as usize).max(1);
    let mut support = Vec::new();
    let mut at = start;
    while at + short_w <= end {
        let query = &residual[at..at + short_w];
        let sh = correlation_at(query, reference, at as isize + shift, short_slack);
        let un = correlation_at(query, reference, at as isize, short_slack);
        if sh >= 0.40f64.max(un + 0.10) {
            support.push(at);
        }
        at += short_step;
    }
    let (Some(&first_sup), Some(&last_sup)) = (support.first(), support.last()) else {
        return None;
    };
    if (last_sup - first_sup + short_w) < (0.08 * rate_f).round() as usize {
        return None;
    }
    Some(LocalRepeat {
        start: first_sup,
        end: last_sup + short_w,
        shift,
    })
}

/// Locate short, time-shifted layers left by a repeat in the reference vocal.
pub fn find_local_repeats(
    stage: &[&[f32]],
    reference: &[&[f32]],
    residual: &[&[f32]],
    sample_rate: u32,
    token: &CancellationToken,
) -> Result<Vec<LocalRepeat>> {
    token.check()?;
    if stage.is_empty() || reference.is_empty() || residual.is_empty() || sample_rate == 0 {
        return Ok(Vec::new());
    }
    let length = stage[0]
        .len()
        .min(reference[0].len())
        .min(residual[0].len());
    let rate = PROXY_RATE.min(sample_rate);
    if rate < 1_000 || length < sample_rate as usize {
        return Ok(Vec::new());
    }

    let stage_sub: Vec<&[f32]> = stage.iter().map(|c| &c[..length]).collect();
    let ref_sub: Vec<&[f32]> = reference.iter().map(|c| &c[..length]).collect();
    let res_sub: Vec<&[f32]> = residual.iter().map(|c| &c[..length]).collect();

    let (ref_wave, res_wave) = rayon::join(
        || diff_smoothed_proxy(&ref_sub, sample_rate, rate, false, token),
        || diff_smoothed_proxy(&res_sub, sample_rate, rate, false, token),
    );
    let ref_wave = ref_wave?;
    let res_wave = res_wave?;
    if ref_wave.is_empty() || res_wave.is_empty() {
        return Ok(Vec::new());
    }

    let runs = shift_runs(&res_wave, &ref_wave, rate, token)?;
    if runs.is_empty() {
        return Ok(Vec::new());
    }

    let mix_wave = diff_smoothed_proxy(&stage_sub, sample_rate, rate, false, token)?;
    let mut side_pair: Option<(Vec<f32>, Vec<f32>)> = None;
    if stage.len().min(reference.len()) >= 2 {
        let (st_side_res, rf_side_res) = rayon::join(
            || diff_smoothed_proxy(&stage_sub[..2], sample_rate, rate, true, token),
            || diff_smoothed_proxy(&ref_sub[..2], sample_rate, rate, true, token),
        );
        side_pair = Some((st_side_res?, rf_side_res?));
    }

    let mut pairs: Vec<(&[f32], &[f32])> = vec![(&mix_wave, &ref_wave)];
    if let Some((ref ms, ref rs)) = side_pair {
        pairs.push((ms.as_slice(), rs.as_slice()));
    }

    let scale = sample_rate as f64 / rate as f64;
    let mut intervals: Vec<LocalRepeat> = Vec::new();
    for run in runs {
        token.check()?;
        let Some(rep) = confirmed_repeat(&ref_wave, &res_wave, &pairs, &run, rate) else {
            continue;
        };
        let first = ((rep.start as f64 * scale).round() as usize).min(length);
        let last = ((rep.end as f64 * scale).round() as usize).min(length);
        let offset = (rep.shift as f64 * scale).round() as isize;
        if (first as isize + offset) < 0 || (last as isize + offset) as usize > reference[0].len() {
            continue;
        }
        if intervals.last().is_none_or(|prev| first >= prev.end) {
            intervals.push(LocalRepeat {
                start: first,
                end: last,
                shift: offset,
            });
        }
    }
    Ok(intervals)
}

/// Render a coherent joint estimate (the removed layer) from the main reference and the shifted mid.
pub fn fit_local_repeat(
    mix: &[&[f32]],
    reference: &[&[f32]],
    shifted: &[&[f32]],
    sample_rate: u32,
    n_fft: usize,
    source_level: f32,
    token: &CancellationToken,
) -> Result<Vec<Vec<f32>>> {
    token.check()?;
    if mix.is_empty() || reference.is_empty() || shifted.is_empty() || sample_rate == 0 {
        return Ok(vec![vec![0.0f32; 0]; mix.len()]);
    }
    let length = mix[0].len().min(reference[0].len()).min(shifted[0].len());
    let hop = (n_fft / 4).max(1);

    let mut mix_specs = Vec::with_capacity(mix.len());
    let mut bins = 0usize;
    let mut frames = 0usize;
    for &ch in mix {
        let (sp, b, f) = stft_bin_major(&ch[..length], n_fft, hop);
        bins = b;
        frames = f;
        mix_specs.push(sp);
    }
    if bins == 0 || frames == 0 {
        return Ok(vec![vec![0.0f32; length]; mix.len()]);
    }

    let mut ref0 = stft_bin_major(&reference[0][..length], n_fft, hop).0;
    let mut ref1 = if reference.len() > 1 {
        stft_bin_major(&reference[1][..length], n_fft, hop).0
    } else {
        ref0.clone()
    };

    let sh_ch = shifted.len().min(2);
    let inv_sc = 1.0 / sh_ch as f32;
    let mut shifted_mono = vec![0.0f32; length];
    for &ch in &shifted[..sh_ch] {
        for i in 0..length {
            shifted_mono[i] += ch[i] * inv_sc;
        }
    }
    let mut ref2 = stft_bin_major(&shifted_mono, n_fft, hop).0;

    if (source_level - 1.0).abs() > 1e-7 {
        for s in [&mut ref0, &mut ref1, &mut ref2] {
            s.par_iter_mut().for_each(|c| *c *= source_level);
        }
    }

    let sigma_frames = (length as f64 / (6.0 * hop as f64))
        .max(sample_rate as f64 / (12.0 * hop as f64))
        .max(1.0);
    let mix_refs: Vec<&[Complex32]> = mix_specs.iter().map(|v| v.as_slice()).collect();
    let ref_refs: Vec<&[Complex32]> = vec![ref0.as_slice(), ref1.as_slice(), ref2.as_slice()];

    let (mut prediction, _) = predict_reference_spectra(
        &mix_refs,
        &ref_refs,
        bins,
        frames,
        sigma_frames,
        token,
        None,
        false,
        false,
    )?;

    let total = bins * frames;
    let mut projection = vec![0.0f32; total];
    let mut energy = vec![0.0f32; total];
    for c in 0..mix_specs.len() {
        let m = &mix_specs[c];
        let p = &prediction[c];
        for i in 0..total {
            projection[i] += (m[i] * p[i].conj()).re;
            energy[i] += p[i].norm_sqr();
        }
    }

    let mut removed = Vec::with_capacity(mix_specs.len());
    for p in &mut prediction {
        p.par_iter_mut().enumerate().for_each(|(i, slot)| {
            let weight = (2.0 * projection[i] / (energy[i] + 1e-20)).clamp(0.0, 1.0);
            *slot *= weight;
        });
        removed.push(istft_bin_major(p, bins, frames, hop, Some(length)));
    }

    Ok(removed)
}
