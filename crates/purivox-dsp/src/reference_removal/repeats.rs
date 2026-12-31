//! Find short, adjacent copies inserted into a reference recording.

use num_complex::Complex32;

use crate::error::Result;
use crate::reference_removal::dsp::spectral::{next_fast_len, plan_c2r_f32, plan_r2c_f32};
use crate::shared::progress::CancellationToken;

const MIN_REPEAT_SECONDS: f64 = 0.10;
pub const MAX_REFERENCE_REPEAT_SECONDS: f64 = 1.8;
const COPY_SCORE: f64 = 0.90;
const COPY_EDGE_SCORE: f64 = 0.82;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReferenceRepeat {
    pub stage_cut: usize,
    pub source_cut: usize,
    pub source_resume: usize,
    pub confidence: f64,
}

#[inline]
fn reflect_index(idx: isize, len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    let period = (2 * len) as isize;
    let mut m = idx.rem_euclid(period);
    if m >= len as isize {
        m = period - 1 - m;
    }
    m as usize
}

/// 1D Gaussian filter with `mode="reflect"` matching `scipy.ndimage.gaussian_filter1d`.
fn gaussian_filter1d_reflect(input: &[f64], sigma: f64) -> Vec<f64> {
    if input.is_empty() || sigma <= 0.0 {
        return input.to_vec();
    }
    let radius = (4.0 * sigma).round() as usize;
    let mut kernel = Vec::with_capacity(2 * radius + 1);
    let inv_2s2 = 1.0 / (2.0 * sigma * sigma);
    let mut sum = 0.0;
    for k in -(radius as isize)..=(radius as isize) {
        let w = (-((k * k) as f64) * inv_2s2).exp();
        kernel.push(w);
        sum += w;
    }
    for w in &mut kernel {
        *w /= sum;
    }

    let n = input.len();
    let mut out = vec![0.0f64; n];
    if n > 2 * radius {
        for i in 0..radius {
            let mut acc = 0.0;
            for (j, &w) in kernel.iter().enumerate() {
                let idx = reflect_index(i as isize + j as isize - radius as isize, n);
                acc += input[idx] * w;
            }
            out[i] = acc;
        }
        for i in radius..(n - radius) {
            let slice = &input[i - radius..=i + radius];
            let mut acc = 0.0;
            for (&v, &w) in slice.iter().zip(kernel.iter()) {
                acc += v * w;
            }
            out[i] = acc;
        }
        for i in (n - radius)..n {
            let mut acc = 0.0;
            for (j, &w) in kernel.iter().enumerate() {
                let idx = reflect_index(i as isize + j as isize - radius as isize, n);
                acc += input[idx] * w;
            }
            out[i] = acc;
        }
    } else {
        for i in 0..n {
            let mut acc = 0.0;
            for (j, &w) in kernel.iter().enumerate() {
                let idx = reflect_index(i as isize + j as isize - radius as isize, n);
                acc += input[idx] * w;
            }
            out[i] = acc;
        }
    }
    out
}

/// 1D box filter with `mode="reflect"` matching `scipy.ndimage.uniform_filter1d`.
fn uniform_filter1d_reflect(input: &[f64], size: usize) -> Vec<f64> {
    if input.is_empty() || size <= 1 {
        return input.to_vec();
    }
    let n = input.len();
    let left = (size / 2) as isize;
    let right = (size - 1) as isize - left;
    let left_u = left as usize;
    let right_u = right as usize;
    let inv_size = 1.0 / size as f64;

    let mut out = vec![0.0f64; n];
    let mut acc = 0.0;
    for k in -left..=right {
        acc += input[reflect_index(k, n)];
    }
    out[0] = acc * inv_size;

    let left_end = (left_u + 1).min(n);
    for i in 1..left_end {
        acc += input[reflect_index(i as isize + right, n)]
            - input[reflect_index(i as isize - 1 - left, n)];
        out[i] = acc * inv_size;
    }

    let right_start = n.saturating_sub(right_u).max(left_end);
    for i in left_end..right_start {
        acc += input[i + right_u] - input[i - 1 - left_u];
        out[i] = acc * inv_size;
    }

    for i in right_start..n {
        acc += input[reflect_index(i as isize + right, n)]
            - input[reflect_index(i as isize - 1 - left, n)];
        out[i] = acc * inv_size;
    }
    out
}

fn diff_f64(input: &[f64]) -> Vec<f64> {
    if input.len() < 2 {
        return Vec::new();
    }
    input.windows(2).map(|w| w[1] - w[0]).collect()
}

/// Normalized valid-mode cross-correlation of `needle` sliding over `haystack`.
pub fn waveform_correlations(haystack: &[f64], needle: &[f64]) -> Vec<f64> {
    let window = needle.len();
    if window == 0 || haystack.len() < window {
        return Vec::new();
    }
    let out_len = haystack.len() - window + 1;

    let cross: Vec<f64> = if out_len <= 16 {
        let mut c = vec![0.0f64; out_len];
        for lag in 0..out_len {
            let mut acc = 0.0f32;
            for j in 0..window {
                acc += (haystack[lag + j] as f32) * (needle[j] as f32);
            }
            c[lag] = acc as f64;
        }
        c
    } else {
        let fft_len = next_fast_len(haystack.len());
        let bins = fft_len / 2 + 1;
        let r2c = plan_r2c_f32(fft_len);
        let c2r = plan_c2r_f32(fft_len);

        let mut h_buf = vec![0.0f32; fft_len];
        for (dst, &src) in h_buf.iter_mut().zip(haystack.iter()) {
            *dst = src as f32;
        }
        let mut n_buf = vec![0.0f32; fft_len];
        for (dst, &src) in n_buf.iter_mut().zip(needle.iter()) {
            *dst = src as f32;
        }

        let mut h_spec = vec![Complex32::new(0.0, 0.0); bins];
        let mut n_spec = vec![Complex32::new(0.0, 0.0); bins];
        let mut fwd_scratch = r2c.make_scratch_vec();
        r2c.process_with_scratch(&mut h_buf, &mut h_spec, &mut fwd_scratch)
            .expect("realfft forward failed");
        r2c.process_with_scratch(&mut n_buf, &mut n_spec, &mut fwd_scratch)
            .expect("realfft forward failed");

        for k in 0..bins {
            h_spec[k] *= n_spec[k].conj();
        }
        h_spec[0].im = 0.0;
        if fft_len.is_multiple_of(2) {
            h_spec[bins - 1].im = 0.0;
        }

        let mut inv_scratch = c2r.make_scratch_vec();
        c2r.process_with_scratch(&mut h_spec, &mut h_buf, &mut inv_scratch)
            .expect("realfft inverse failed");
        let inv_len = 1.0 / fft_len as f64;
        h_buf[..out_len]
            .iter()
            .map(|&v| v as f64 * inv_len)
            .collect()
    };

    let mut energy = vec![0.0f64; haystack.len() + 1];
    for (i, &v) in haystack.iter().enumerate() {
        energy[i + 1] = energy[i] + v * v;
    }
    let needle_norm = needle.iter().map(|&v| v * v).sum::<f64>().sqrt();

    let mut out = vec![0.0f64; out_len];
    for i in 0..out_len {
        let power = (energy[i + window] - energy[i]).max(0.0);
        out[i] = cross[i] / (needle_norm * power.sqrt() + 1e-12);
    }
    out
}

fn copy_end(
    source: &[f64],
    position: usize,
    width: usize,
    shift: usize,
    rate: u32,
) -> Option<usize> {
    let block = ((0.012 * rate as f64).round() as usize).max(1);
    let first = position.saturating_sub(shift);
    let last = (position + width + shift).min(source.len().saturating_sub(shift));
    if last <= first {
        return None;
    }
    let count = (last - first) / block;
    if count == 0 {
        return None;
    }

    let mut similarity = vec![0.0f64; count];
    for idx in 0..count {
        let s0 = first + idx * block;
        let s1 = s0 + shift;
        let mut dot = 0.0;
        let mut n0 = 0.0;
        let mut n1 = 0.0;
        for j in 0..block {
            let l = source[s0 + j];
            let r = source[s1 + j];
            dot += l * r;
            n0 += l * l;
            n1 += r * r;
        }
        similarity[idx] = dot / (n0.sqrt() * n1.sqrt() + 1e-12);
    }

    let center = (position + width / 2).saturating_sub(first) / block;
    if center >= count || similarity[center] < COPY_EDGE_SCORE {
        return None;
    }
    let start = similarity[..center]
        .iter()
        .rposition(|&s| s < COPY_EDGE_SCORE)
        .map(|i| i + 1)
        .unwrap_or(0);
    let end = similarity[center + 1..]
        .iter()
        .position(|&s| s < COPY_EDGE_SCORE)
        .map(|i| center + 1 + i)
        .unwrap_or(count);

    let span = (end - start) * block;
    if span.abs_diff(shift) > 3 * block {
        return None;
    }
    let cut = first + end * block;
    if cut < shift || cut + shift > source.len() {
        return None;
    }

    let margin = 2 * block;
    if shift <= 2 * margin || cut + shift - margin + 1 > source.len() || cut + margin == 0 {
        return None;
    }
    let left_lo = cut - shift + margin;
    let left_hi = cut - margin;
    let lo = cut + margin;
    let hi = cut + shift - margin;
    let seg_len = left_hi - left_lo;
    if seg_len == 0 || hi - lo != seg_len {
        return None;
    }

    let mut diff_slope = 0.0;
    let mut slope_sq = 0.0;
    let mut diff = vec![0.0f64; seg_len];
    let mut slope = vec![0.0f64; seg_len];
    let mut left_sq = 0.0;
    let mut right_sq = 0.0;
    for j in 0..seg_len {
        let l = source[left_lo + j];
        let r = source[lo + j];
        let sl = 0.5 * (source[lo + j + 1] - source[lo + j - 1]);
        let d = l - r;
        diff[j] = d;
        slope[j] = sl;
        diff_slope += d * sl;
        slope_sq += sl * sl;
        left_sq += l * l;
        right_sq += r * r;
    }
    let phase = (diff_slope / (slope_sq + 1e-12)).clamp(-0.5, 0.5);
    let mut err_sq = 0.0;
    for j in 0..seg_len {
        let d = diff[j] - phase * slope[j];
        err_sq += d * d;
    }
    let error = err_sq / (left_sq + right_sq + 1e-12);
    if error < 0.035 { Some(cut) } else { None }
}

fn stage_cut(
    stage: &[f64],
    source: &[f64],
    cut: usize,
    shift: usize,
    rate: u32,
    offsets: &[f64],
) -> Option<ReferenceRepeat> {
    let width = (0.85 * rate as f64).round() as usize;
    let guard = (0.025 * rate as f64).round() as usize;
    let before = (cut as isize) - (shift as isize) - (guard as isize) - (width as isize);
    let after = cut + shift + guard;
    if before < 0 || after + width > source.len() {
        return None;
    }
    let before = before as usize;
    let distance = after - before - shift;
    let reach = ((MAX_REFERENCE_REPEAT_SECONDS + 0.25) * rate as f64).round() as isize;

    let mut best: Option<ReferenceRepeat> = None;
    let mut unchanged = 0.0f64;

    for &offset in offsets {
        let expected = before as isize + (offset * rate as f64).round() as isize;
        let low = (expected - reach).max(0) as usize;
        let high_limit = stage.len() as isize - distance as isize - width as isize;
        let high_signed = (expected + reach).min(high_limit);
        if high_signed < low as isize {
            continue;
        }
        let high = high_signed as usize;
        let left_low = low.saturating_sub(shift);
        let right_low = low.saturating_add(distance);

        let left_end = high.saturating_add(width).min(stage.len());
        let right_end = high
            .saturating_add(distance)
            .saturating_add(shift)
            .saturating_add(width)
            .min(stage.len());
        if left_end <= left_low || right_end <= right_low {
            continue;
        }

        let left: Vec<f64> =
            waveform_correlations(&stage[left_low..left_end], &source[before..before + width])
                .into_iter()
                .map(f64::abs)
                .collect();
        let right: Vec<f64> =
            waveform_correlations(&stage[right_low..right_end], &source[after..after + width])
                .into_iter()
                .map(f64::abs)
                .collect();

        let l_start = low - left_low;
        let l_end = (high - left_low + 1).min(left.len());
        if l_end <= l_start {
            continue;
        }
        let left_at = &left[l_start..l_end];
        let count = left_at.len().min(right.len());
        if count == 0 {
            continue;
        }
        let left_at = &left_at[..count];
        let right_at = &right[..count];

        let mut best_idx = 0usize;
        let mut best_score = f64::NEG_INFINITY;
        for i in 0..count {
            let s = left_at[i].min(right_at[i]);
            if s > best_score {
                best_score = s;
                best_idx = i;
            }
        }

        // Check constant-offset fits: left_same and right_same.
        let pad_left = shift.saturating_sub(low - left_low);
        for i in 0..count {
            let r_same = if i + shift < right.len() {
                right[i + shift]
            } else {
                0.0
            };
            let l_same = if i >= pad_left && (i - pad_left) < left.len() {
                left[i - pad_left]
            } else {
                0.0
            };
            unchanged = unchanged
                .max(left_at[i].min(r_same))
                .max(l_same.min(right_at[i]));
        }

        if best.is_none() || best_score > best.unwrap().confidence {
            best = Some(ReferenceRepeat {
                stage_cut: low + best_idx + cut - before,
                source_cut: cut,
                source_resume: cut + shift,
                confidence: best_score,
            });
        }
    }

    best.filter(|b| b.confidence >= 0.15_f64.max(unchanged + 0.025))
}

/// Return source-only repeats, with cuts on the original source clock.
pub fn find_reference_repeats(
    stage: &[f64],
    source: &[f64],
    rate: u32,
    offsets: &[f64],
    token: &CancellationToken,
) -> Result<Vec<ReferenceRepeat>> {
    if offsets.is_empty() || stage.len().min(source.len()) < rate as usize {
        return Ok(Vec::new());
    }
    let copy_waveform = diff_f64(&gaussian_filter1d_reflect(source, 1.4));
    let copy_f32: Vec<f32> = copy_waveform.iter().map(|&v| v as f32).collect();
    let mut cum_energy = vec![0.0f64; copy_waveform.len() + 1];
    for (i, &v) in copy_waveform.iter().enumerate() {
        cum_energy[i + 1] = cum_energy[i] + v * v;
    }

    let width = (0.060 * rate as f64).round() as usize;
    let step = (0.035 * rate as f64).round() as usize;
    let separation = (0.004 * rate as f64).round() as usize;
    let minimum = (MIN_REPEAT_SECONDS * rate as f64).round() as usize;
    let maximum = (MAX_REFERENCE_REPEAT_SECONDS * rate as f64).round() as usize;
    if width == 0 || step == 0 || maximum <= minimum {
        return Ok(Vec::new());
    }

    let fft_len = next_fast_len(maximum - minimum + width);
    let bins = fft_len / 2 + 1;
    let r2c = plan_r2c_f32(fft_len);
    let c2r = plan_c2r_f32(fft_len);
    let mut fwd_scratch = r2c.make_scratch_vec();
    let mut inv_scratch = c2r.make_scratch_vec();
    let mut cand_buf = vec![0.0f32; fft_len];
    let mut query_buf = vec![0.0f32; fft_len];
    let mut cand_spec = vec![Complex32::new(0.0, 0.0); bins];
    let mut query_spec = vec![Complex32::new(0.0, 0.0); bins];
    let inv_len = 1.0 / fft_len as f64;

    let mut active_offsets = offsets.to_vec();
    let mut position = 0usize;
    let mut repeats = Vec::new();
    let mut paired_waveforms: Option<(Vec<f64>, Vec<f64>)> = None;
    let mut scores = Vec::with_capacity(maximum - minimum + 1);

    while position + minimum + width <= copy_waveform.len() {
        token.check()?;
        let left_norm = (cum_energy[position + width] - cum_energy[position])
            .max(0.0)
            .sqrt();
        if left_norm <= 1e-12 {
            position += step;
            continue;
        }

        let cand_start = position + minimum;
        let cand_end = (position + maximum + width).min(copy_waveform.len());
        let cand_len = cand_end - cand_start;
        let out_len = cand_len - width + 1;

        cand_buf[..cand_len].copy_from_slice(&copy_f32[cand_start..cand_end]);
        cand_buf[cand_len..].fill(0.0);
        query_buf[..width].copy_from_slice(&copy_f32[position..position + width]);
        query_buf[width..].fill(0.0);

        r2c.process_with_scratch(&mut cand_buf, &mut cand_spec, &mut fwd_scratch)
            .expect("realfft forward failed");
        r2c.process_with_scratch(&mut query_buf, &mut query_spec, &mut fwd_scratch)
            .expect("realfft forward failed");
        for k in 0..bins {
            cand_spec[k] *= query_spec[k].conj();
        }
        cand_spec[0].im = 0.0;
        if fft_len.is_multiple_of(2) {
            cand_spec[bins - 1].im = 0.0;
        }
        c2r.process_with_scratch(&mut cand_spec, &mut cand_buf, &mut inv_scratch)
            .expect("realfft inverse failed");

        scores.resize(out_len, 0.0);
        for (i, dst) in scores.iter_mut().enumerate() {
            let power = (cum_energy[cand_start + i + width] - cum_energy[cand_start + i]).max(0.0);
            *dst = (cand_buf[i] as f64 * inv_len) / (left_norm * power.sqrt() + 1e-12);
        }

        for _ in 0..3 {
            let (peak, &peak_val) =
                match scores.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)) {
                    Some(p) => p,
                    None => break,
                };
            if peak_val < COPY_SCORE {
                break;
            }
            let shift = minimum + peak;
            if let Some(cut) = copy_end(&copy_waveform, position, width, shift, rate) {
                let (stg_w, src_w) = paired_waveforms.get_or_insert_with(|| {
                    (
                        diff_f64(&uniform_filter1d_reflect(stage, 5)),
                        diff_f64(&uniform_filter1d_reflect(source, 5)),
                    )
                });
                if let Some(repeat) = stage_cut(stg_w, src_w, cut, shift, rate, &active_offsets) {
                    active_offsets.push(
                        (repeat.stage_cut as f64 - repeat.source_resume as f64) / rate as f64,
                    );
                    repeats.push(repeat);
                    position = position.max(cut);
                    break;
                }
            }
            let lo = peak.saturating_sub(separation);
            let hi = (peak + separation + 1).min(scores.len());
            scores[lo..hi].fill(0.0);
        }
        position += step;
    }

    Ok(repeats)
}

#[cfg(test)]
mod tests {
    use super::stage_cut;

    #[test]
    fn stage_cut_handles_negative_offset_without_overflow() {
        let rate = 1_000u32;
        let stage = vec![0.0f64; 10_000];
        let source = vec![0.0f64; 10_000];
        // before = 3000 - 400 - 25 - 850 = 1725; offset = -10.0s -> expected = -8275,
        // so expected + reach (< 0) previously wrapped to usize::MAX and panicked on `high + width`.
        let res = stage_cut(&stage, &source, 3_000, 400, rate, &[-10.0, -5.0]);
        assert!(res.is_none());
    }
}
