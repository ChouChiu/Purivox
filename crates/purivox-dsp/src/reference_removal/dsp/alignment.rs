use std::f64::consts::PI;
use std::sync::{Arc, OnceLock};

use num_complex::{Complex32, Complex64};
use rayon::prelude::*;
use realfft::{ComplexToReal, RealToComplex};

use crate::error::Result;
use crate::reference_removal::dsp::rate::estimate_rate;
use crate::reference_removal::dsp::spectral::{
    log_flux_bands, median_f64, next_fast_len, plan_c2r_f32, plan_c2r_f64, plan_r2c_f32,
    plan_r2c_f64, stft_f64,
};
use crate::reference_removal::dsp::stretch::time_stretch;
use crate::shared::audio::resample::resample_slices_to_mono_f64;
use crate::shared::progress::CancellationToken;

const PROXY_RATE: u32 = 16_000;
const RATE_PROXY_RATE: u32 = 4_000;
const RATE_SEARCH_SECONDS: f64 = 120.0;
const SINC_RADIUS: usize = 8;
const SINC_TAPS: usize = 2 * SINC_RADIUS;
const SINC_PHASES: usize = 2048;
const KAISER_BETA: f64 = 10.0;
const NATIVE_REFINE_ANCHORS: usize = 24;
const NATIVE_REFINE_MAX_LAG_SECONDS: f64 = 0.025;
const NATIVE_REFINE_MIN_PSR: f64 = 4.5;
const NATIVE_REFINE_DIRECT_PSR: f64 = 8.0;
const NATIVE_REFINE_DIRECT_MAD: f64 = 1.0;
// Exclude sub-60 Hz rumble and >14 kHz lossy-codec brickwall / 20 ms Opus frame-edge
// artifacts that create phantom zero-lag correlation spikes across encoded recordings.
const ALIGN_MIN_HZ: f64 = 60.0;
const ALIGN_MAX_HZ: f64 = 14_000.0;

#[inline]
fn align_bin_bounds(fft_size: usize, sample_rate: u32) -> (usize, usize) {
    let bins = fft_size / 2 + 1;
    let max_bin = bins.saturating_sub(2).max(1);
    let sr = sample_rate.max(1) as f64;
    let f_hi = ALIGN_MAX_HZ.min(0.42 * sr);
    let k_lo = ((ALIGN_MIN_HZ * fft_size as f64 / sr).floor() as usize).clamp(1, max_bin);
    let k_hi = ((f_hi * fft_size as f64 / sr).ceil() as usize).clamp(k_lo, max_bin);
    (k_lo, k_hi)
}
const MINIMUM_FLUX_SCALE: f64 = 1e-4;
const TRACK_MINIMUM_CORRELATION: f64 = 0.08;
const TRACK_SMOOTHING_SECONDS: f64 = 3.0;
const TRACK_ROBUST_PASSES: usize = 3;
const SCORE_EXCERPT_SECONDS: f64 = 6.0;
const SCORE_EXCERPTS: usize = 8;
const SCORE_FFT_SECONDS: f64 = 0.032;
const LINE_SEARCH_SECONDS: f64 = 0.048;
const LINE_EXCERPT_SPACING_SECONDS: f64 = 10.0;
const LINE_MAXIMUM_EXCERPTS: usize = 12;
const LINE_MINIMUM_EXCERPTS: usize = 3;
const LINE_RELATIVE_MARGIN: f64 = 1.02;
const LINE_ABSOLUTE_MARGIN: f64 = 0.002;

struct SincTables {
    /// Pre-normalized interior taps in `f32` (`[phase][tap]`, taps = -5..=6, `SINC_PHASES + 1` rows).
    norm_f32: Vec<[f32; SINC_TAPS]>,
    /// Raw unnormalized taps in `f64` for boundary handling.
    raw_f64: Vec<[f64; SINC_TAPS]>,
}

static SINC_TABLES: OnceLock<SincTables> = OnceLock::new();

#[inline]
fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-12 {
        1.0
    } else {
        let px = PI * x;
        px.sin() / px
    }
}

#[inline]
fn bessel_i0(x: f64) -> f64 {
    let half_x2 = 0.25 * x * x;
    let mut sum = 1.0f64;
    let mut term = 1.0f64;
    for k in 1..=25 {
        let kf = k as f64;
        term *= half_x2 / (kf * kf);
        sum += term;
        if term < 1e-16 * sum {
            break;
        }
    }
    sum
}

fn sinc_tables() -> &'static SincTables {
    SINC_TABLES.get_or_init(|| {
        let r = SINC_RADIUS as f64;
        let inv_i0 = 1.0 / bessel_i0(KAISER_BETA);
        let rows = SINC_PHASES + 1;
        let mut norm_f32 = Vec::with_capacity(rows);
        let mut raw_f64 = Vec::with_capacity(rows);
        for p in 0..rows {
            let frac = p as f64 / SINC_PHASES as f64;
            let mut taps = [0.0f64; SINC_TAPS];
            let mut sum = 0.0f64;
            for (idx, off) in (-(SINC_RADIUS as isize - 1)..=(SINC_RADIUS as isize)).enumerate() {
                let d = frac - off as f64;
                let w = if d.abs() >= r {
                    0.0
                } else {
                    let u = d / r;
                    let arg = (1.0 - u * u).max(0.0).sqrt();
                    sinc(d) * bessel_i0(KAISER_BETA * arg) * inv_i0
                };
                taps[idx] = w;
                sum += w;
            }
            let inv = if sum.abs() > 1e-12 { 1.0 / sum } else { 0.0 };
            let mut nf = [0.0f32; SINC_TAPS];
            for idx in 0..SINC_TAPS {
                nf[idx] = (taps[idx] * inv) as f32;
            }
            norm_f32.push(nf);
            raw_f64.push(taps);
        }
        SincTables { norm_f32, raw_f64 }
    })
}

fn mono_f64(channels: &[&[f32]], length: usize) -> Vec<f64> {
    if channels.is_empty() || length == 0 {
        return Vec::new();
    }
    let inv = 1.0 / channels.len() as f64;
    let mut out = vec![0.0f64; length];
    for &ch in channels {
        for i in 0..length {
            out[i] += ch[i] as f64;
        }
    }
    for v in &mut out {
        *v *= inv;
    }
    out
}

fn proxy_mono(
    channels: &[&[f32]],
    length: usize,
    source_rate: u32,
    target_rate: u32,
) -> Result<Vec<f64>> {
    resample_slices_to_mono_f64(
        channels,
        length,
        source_rate,
        target_rate,
        true,
        &CancellationToken::new(),
    )
}

/// Fast 4:1 anti-aliased decimation (16 kHz -> 4 kHz) using a 15-tap Hann-windowed sinc filter.
fn decimate_4x_f64(input: &[f64]) -> Vec<f64> {
    if input.len() < 4 {
        return Vec::new();
    }
    const HALF: isize = 7;
    const TAPS: usize = 15;
    let mut kernel = [0.0f64; TAPS];
    let mut sum = 0.0f64;
    for (idx, off) in (-HALF..=HALF).enumerate() {
        let x = off as f64;
        let s = sinc(0.25 * x);
        let w = 0.5 * (1.0 + (PI * x / (HALF as f64 + 1.0)).cos());
        let v = s * w;
        kernel[idx] = v;
        sum += v;
    }
    let inv = 1.0 / sum;
    for k in &mut kernel {
        *k *= inv;
    }

    let n = input.len();
    let out_len = n / 4;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let center = (i * 4) as isize;
        let mut acc = 0.0f64;
        if center >= HALF && (center + HALF) < n as isize {
            let base = (center - HALF) as usize;
            for t in 0..TAPS {
                acc += input[base + t] * kernel[t];
            }
        } else {
            for (t, off) in (-HALF..=HALF).enumerate() {
                let pos = (center + off).clamp(0, n as isize - 1) as usize;
                acc += input[pos] * kernel[t];
            }
        }
        out.push(acc);
    }
    out
}

/// Fast boxcar-integrated downsampler for coarse onset log-flux extraction.
fn boxcar_downsample_f64(input: &[f32], source_rate: u32, target_rate: u32) -> Vec<f64> {
    if input.is_empty() || source_rate == 0 || target_rate == 0 {
        return Vec::new();
    }
    if source_rate <= target_rate {
        return input.iter().map(|&v| v as f64).collect();
    }
    let ratio = source_rate as f64 / target_rate as f64;
    let out_len = ((input.len() as f64) / ratio).floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    let n = input.len();
    for i in 0..out_len {
        let start = (i as f64 * ratio) as usize;
        let end = (((i + 1) as f64 * ratio) as usize).min(n).max(start + 1);
        let mut acc = 0.0f64;
        for &v in &input[start..end] {
            acc += v as f64;
        }
        out.push(acc / (end - start) as f64);
    }
    out
}

fn normalize_in_place(values: &mut [f64]) -> bool {
    if values.is_empty() {
        return false;
    }
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let var = values.iter().map(|&v| (v - mean).powi(2)).sum::<f64>() / n;
    let scale = var.sqrt();
    if !scale.is_finite() || scale < 1e-8 {
        return false;
    }
    let inv = 1.0 / scale;
    for v in values.iter_mut() {
        *v = (*v - mean) * inv;
    }
    true
}

#[inline]
fn parabolic_offset(scores: &[f64], index: usize) -> f64 {
    if index == 0 || index + 1 >= scores.len() {
        return 0.0;
    }
    let left = scores[index - 1];
    let center = scores[index];
    let right = scores[index + 1];
    let denom = left - 2.0 * center + right;
    if denom.abs() <= 1e-12 {
        return 0.0;
    }
    (0.5 * (left - right) / denom).clamp(-1.0, 1.0)
}

struct CorrWorkspace {
    fft_size: usize,
    bins: usize,
    r2c: Arc<dyn RealToComplex<f32>>,
    c2r: Arc<dyn ComplexToReal<f32>>,
    buf_a: Vec<f32>,
    buf_b: Vec<f32>,
    spec_a: Vec<Complex32>,
    spec_b: Vec<Complex32>,
    out_f32: Vec<f32>,
    out_f64: Vec<f64>,
    r2c_s: Vec<Complex32>,
    c2r_s: Vec<Complex32>,
}

impl CorrWorkspace {
    fn new(min_out_len: usize) -> Self {
        let fft_size = next_fast_len(min_out_len.max(2));
        let bins = fft_size / 2 + 1;
        let r2c = plan_r2c_f32(fft_size);
        let c2r = plan_c2r_f32(fft_size);
        let r2c_s = r2c.make_scratch_vec();
        let c2r_s = c2r.make_scratch_vec();
        Self {
            fft_size,
            bins,
            r2c,
            c2r,
            buf_a: vec![0.0f32; fft_size],
            buf_b: vec![0.0f32; fft_size],
            spec_a: vec![Complex32::new(0.0, 0.0); bins],
            spec_b: vec![Complex32::new(0.0, 0.0); bins],
            out_f32: vec![0.0f32; fft_size],
            out_f64: vec![0.0f64; fft_size],
            r2c_s,
            c2r_s,
        }
    }

    fn correlate_valid(&mut self, a: &[f64], b: &[f64]) -> &[f64] {
        let na = a.len();
        let nb = b.len();
        if na < nb || nb == 0 {
            return &[];
        }
        let out_len = na + nb - 1;
        if out_len > self.fft_size {
            *self = Self::new(out_len);
        }
        for i in 0..na {
            self.buf_a[i] = a[i] as f32;
        }
        self.buf_a[na..].fill(0.0);
        for i in 0..nb {
            self.buf_b[i] = b[nb - 1 - i] as f32;
        }
        self.buf_b[nb..].fill(0.0);

        let _ = self
            .r2c
            .process_with_scratch(&mut self.buf_a, &mut self.spec_a, &mut self.r2c_s);
        let _ = self
            .r2c
            .process_with_scratch(&mut self.buf_b, &mut self.spec_b, &mut self.r2c_s);
        for k in 0..self.bins {
            self.spec_a[k] *= self.spec_b[k];
        }
        self.spec_a[0].im = 0.0;
        self.spec_a[self.bins - 1].im = 0.0;

        let _ = self
            .c2r
            .process_with_scratch(&mut self.spec_a, &mut self.out_f32, &mut self.c2r_s);
        let inv_n = 1.0 / self.fft_size as f64;
        let valid_len = na - nb + 1;
        for j in 0..valid_len {
            self.out_f64[j] = self.out_f32[nb - 1 + j] as f64 * inv_n;
        }
        &self.out_f64[..valid_len]
    }
}

/// Full FFT cross-correlation `correlate(a, b, mode="full")` of length `a.len() + b.len() - 1`.
/// Element `k` corresponds to lag `k as isize - (b.len() as isize - 1)`.
fn fft_correlate_full(a: &[f64], b: &[f64]) -> Vec<f64> {
    let na = a.len();
    let nb = b.len();
    if na == 0 || nb == 0 {
        return Vec::new();
    }
    let out_len = na + nb - 1;
    let fft_size = next_fast_len(out_len.max(2));
    let bins = fft_size / 2 + 1;

    let r2c = plan_r2c_f64(fft_size);
    let c2r = plan_c2r_f64(fft_size);
    let mut r2c_s = r2c.make_scratch_vec();
    let mut c2r_s = c2r.make_scratch_vec();

    let mut buf_a = vec![0.0f64; fft_size];
    buf_a[..na].copy_from_slice(a);
    let mut buf_b = vec![0.0f64; fft_size];
    for i in 0..nb {
        buf_b[i] = b[nb - 1 - i];
    }

    let mut spec_a = vec![Complex64::new(0.0, 0.0); bins];
    let mut spec_b = vec![Complex64::new(0.0, 0.0); bins];
    let _ = r2c.process_with_scratch(&mut buf_a, &mut spec_a, &mut r2c_s);
    let _ = r2c.process_with_scratch(&mut buf_b, &mut spec_b, &mut r2c_s);

    for k in 0..bins {
        spec_a[k] *= spec_b[k];
    }
    spec_a[0].im = 0.0;
    spec_a[bins - 1].im = 0.0;

    let mut out = vec![0.0f64; fft_size];
    let _ = c2r.process_with_scratch(&mut spec_a, &mut out, &mut c2r_s);
    let inv_n = 1.0 / fft_size as f64;
    out.truncate(out_len);
    for v in &mut out {
        *v *= inv_n;
    }
    out
}

fn gcc_phat_lag(mix: &[f64], reference: &[f64], sample_rate: u32, max_lag: usize) -> Option<f64> {
    let out_len = mix.len() + reference.len() - 1;
    let size = next_fast_len(out_len.max(2));
    let bins = size / 2 + 1;
    let max_lag = max_lag.min(size / 2);
    let (k_lo, k_hi) = align_bin_bounds(size, sample_rate);

    let r2c = plan_r2c_f64(size);
    let c2r = plan_c2r_f64(size);
    let mut r2c_s = r2c.make_scratch_vec();
    let mut c2r_s = c2r.make_scratch_vec();

    let mut buf_m = vec![0.0f64; size];
    buf_m[..mix.len()].copy_from_slice(mix);
    let mut buf_r = vec![0.0f64; size];
    buf_r[..reference.len()].copy_from_slice(reference);

    let mut spec_m = vec![Complex64::new(0.0, 0.0); bins];
    let mut spec_r = vec![Complex64::new(0.0, 0.0); bins];
    let _ = r2c.process_with_scratch(&mut buf_m, &mut spec_m, &mut r2c_s);
    let _ = r2c.process_with_scratch(&mut buf_r, &mut spec_r, &mut r2c_s);

    let mut any_valid = false;
    spec_m[..k_lo].fill(Complex64::new(0.0, 0.0));
    if k_hi + 1 < bins {
        spec_m[k_hi + 1..].fill(Complex64::new(0.0, 0.0));
    }
    for k in k_lo..=k_hi {
        let cross = spec_m[k] * spec_r[k].conj();
        let mag = cross.norm_sqr().sqrt();
        if mag > f64::EPSILON {
            spec_m[k] = cross / mag;
            any_valid = true;
        } else {
            spec_m[k] = Complex64::new(0.0, 0.0);
        }
    }
    if !any_valid {
        return None;
    }
    spec_m[0].im = 0.0;
    spec_m[bins - 1].im = 0.0;

    let mut corr = vec![0.0f64; size];
    let _ = c2r.process_with_scratch(&mut spec_m, &mut corr, &mut c2r_s);
    let inv_n = 1.0 / size as f64;

    let mut score = Vec::with_capacity(2 * max_lag + 1);
    for i in (size - max_lag)..size {
        score.push((corr[i] * inv_n).abs());
    }
    for i in 0..=max_lag {
        score.push((corr[i] * inv_n).abs());
    }

    let mut best_idx = 0usize;
    let mut best_val = f64::NEG_INFINITY;
    for (i, &v) in score.iter().enumerate() {
        if v > best_val {
            best_val = v;
            best_idx = i;
        }
    }
    if !best_val.is_finite() || best_val < 1e-5 {
        return None;
    }
    Some((best_idx as isize - max_lag as isize) as f64 + parabolic_offset(&score, best_idx))
}

fn raw_lag(mix: &[f64], reference: &[f64], max_lag: usize) -> Option<f64> {
    let raw = fft_correlate_full(mix, reference);
    if raw.is_empty() {
        return None;
    }
    let score: Vec<f64> = raw.iter().map(|v| v.abs()).collect();
    let offset = reference.len() as isize - 1;
    let mut best_idx: Option<usize> = None;
    let mut best_val = 1e-5f64;

    for (i, &v) in score.iter().enumerate() {
        let lag = i as isize - offset;
        if lag.unsigned_abs() <= max_lag && v > best_val {
            best_val = v;
            best_idx = Some(i);
        }
    }
    let idx = best_idx?;
    let lag = (idx as isize - offset) as f64;
    Some(lag + parabolic_offset(&score, idx))
}

fn spectral_flux_lag(
    mix: &[&[f32]],
    reference: &[&[f32]],
    sample_rate: u32,
    max_lag_seconds: f64,
) -> Option<f64> {
    let feature_rate = 8000u32.min(sample_rate);
    let common = mix[0]
        .len()
        .min(reference[0].len())
        .min((sample_rate as usize) * 60);
    if common < (sample_rate as usize / 2).max(2048) {
        return None;
    }
    let hop = ((0.02 * feature_rate as f64).round() as usize).max(1);

    let extract_ch = |ch: &[f32]| -> Option<(Vec<f64>, usize, usize)> {
        let resampled = boxcar_downsample_f64(&ch[..common], sample_rate, feature_rate);
        if resampled.len() < 64 {
            return None;
        }
        let n_fft = 1024.min(resampled.len());
        log_flux_bands(&resampled, n_fft, hop, 12, MINIMUM_FLUX_SCALE)
    };

    let extract = |chans: &[&[f32]]| -> Option<(Vec<f64>, usize, usize)> {
        let count = chans.len().min(2);
        let per_ch: Vec<Option<(Vec<f64>, usize, usize)>> = if count == 2 {
            let (a, b) = rayon::join(|| extract_ch(chans[0]), || extract_ch(chans[1]));
            vec![a, b]
        } else {
            vec![extract_ch(chans[0])]
        };
        let mut all_bands = Vec::new();
        let mut total_bands = 0usize;
        let mut n_frames = 0usize;
        for item in per_ch {
            let (bands, nb, nf) = item?;
            if total_bands == 0 {
                n_frames = nf;
            } else if nf != n_frames {
                return None;
            }
            all_bands.extend_from_slice(&bands);
            total_bands += nb;
        }
        Some((all_bands, total_bands, n_frames))
    };

    let (mix_res, ref_res) = rayon::join(|| extract(mix), || extract(reference));
    let (mix_f, mb, mf) = mix_res?;
    let (ref_f, rb, rf) = ref_res?;
    if mb != rb || mf == 0 || rf == 0 {
        return None;
    }

    let out_len = mf + rf - 1;
    let fft_size = next_fast_len(out_len.max(2));
    let bins = fft_size / 2 + 1;
    let r2c = plan_r2c_f64(fft_size);
    let c2r = plan_c2r_f64(fft_size);
    let mut r2c_s = r2c.make_scratch_vec();
    let mut c2r_s = c2r.make_scratch_vec();
    let mut buf_m = vec![0.0f64; fft_size];
    let mut buf_r = vec![0.0f64; fft_size];
    let mut spec_m = vec![Complex64::new(0.0, 0.0); bins];
    let mut spec_r = vec![Complex64::new(0.0, 0.0); bins];
    let mut acc_spec = vec![Complex64::new(0.0, 0.0); bins];
    for b in 0..mb {
        let m_row = &mix_f[b * mf..(b + 1) * mf];
        let r_row = &ref_f[b * rf..(b + 1) * rf];
        buf_m[..mf].copy_from_slice(m_row);
        buf_m[mf..].fill(0.0);
        for i in 0..rf {
            buf_r[i] = r_row[rf - 1 - i];
        }
        buf_r[rf..].fill(0.0);
        let _ = r2c.process_with_scratch(&mut buf_m, &mut spec_m, &mut r2c_s);
        let _ = r2c.process_with_scratch(&mut buf_r, &mut spec_r, &mut r2c_s);
        for k in 0..bins {
            acc_spec[k] += spec_m[k] * spec_r[k];
        }
    }
    acc_spec[0].im = 0.0;
    acc_spec[bins - 1].im = 0.0;
    let mut scores = vec![0.0f64; fft_size];
    let _ = c2r.process_with_scratch(&mut acc_spec, &mut scores, &mut c2r_s);
    let inv_n = 1.0 / fft_size as f64;
    scores.truncate(out_len);
    for s in &mut scores {
        *s *= inv_n;
    }

    let hop_seconds = hop as f64 / feature_rate as f64;
    let max_lag_frames = (max_lag_seconds / hop_seconds).round() as isize;
    let lag_offset = rf as isize - 1;

    let mut best_lag = 0isize;
    let mut peak = f64::NEG_INFINITY;
    for (i, &s) in scores.iter().enumerate() {
        let lag = i as isize - lag_offset;
        if lag.abs() <= max_lag_frames && s > peak {
            peak = s;
            best_lag = lag;
        }
    }
    let separation = ((0.4 / hop_seconds).round() as isize).max(1);
    let mut runner_up = 0.0f64;
    for (i, &s) in scores.iter().enumerate() {
        let lag = i as isize - lag_offset;
        if lag.abs() <= max_lag_frames && (lag - best_lag).abs() > separation && s > runner_up {
            runner_up = s;
        }
    }
    if !peak.is_finite() || peak <= 0.0 || peak < 1.08 * runner_up.max(1e-12) {
        return None;
    }
    Some(best_lag as f64 * hop_seconds * sample_rate as f64)
}

/// `scipy.ndimage.correlate1d(signal, weights, mode="constant", cval=0.0)`
fn correlate1d_constant(signal: &[f64], weights: &[f64]) -> Vec<f64> {
    let n = signal.len();
    let radius = (weights.len() / 2) as isize;
    let mut out = vec![0.0f64; n];
    for i in 0..n {
        let mut acc = 0.0;
        for (wi, &w) in weights.iter().enumerate() {
            let idx = i as isize + wi as isize - radius;
            if idx >= 0 && (idx as usize) < n {
                acc += signal[idx as usize] * w;
            }
        }
        out[i] = acc;
    }
    out
}

fn local_linear(values: &[f64], weights: &[f64], width: f64) -> (Vec<f64>, Vec<f64>, Vec<bool>) {
    let n = values.len();
    let radius = ((4.0 * width).round() as isize).max(1);
    let len = (2 * radius + 1) as usize;
    let mut k0 = Vec::with_capacity(len);
    let mut k1 = Vec::with_capacity(len);
    let mut k2 = Vec::with_capacity(len);
    for off in -radius..=radius {
        let o = off as f64;
        let g = (-0.5 * (o / width).powi(2)).exp();
        k0.push(g);
        k1.push(g * o);
        k2.push(g * o * o);
    }

    let weighted: Vec<f64> = values
        .iter()
        .zip(weights.iter())
        .map(|(&v, &w)| v * w)
        .collect();
    let s0 = correlate1d_constant(weights, &k0);
    let s1 = correlate1d_constant(weights, &k1);
    let s2 = correlate1d_constant(weights, &k2);
    let b0 = correlate1d_constant(&weighted, &k0);
    let b1 = correlate1d_constant(&weighted, &k1);

    let mut level = vec![0.0f64; n];
    let mut slope = vec![0.0f64; n];
    let mut supported = vec![false; n];
    for i in 0..n {
        let sup = s0[i] > 1e-3;
        supported[i] = sup;
        let det = s0[i] * s2[i] - s1[i] * s1[i];
        if sup && det > 1e-6 * s0[i] * s2[i] {
            level[i] = (s2[i] * b0[i] - s1[i] * b1[i]) / det;
            slope[i] = (s0[i] * b1[i] - s1[i] * b0[i]) / det;
        } else if sup {
            level[i] = b0[i] / s0[i];
            slope[i] = 0.0;
        }
    }
    (level, slope, supported)
}

fn fit_track(peaks: &[f64], confidence: &[f64], width: f64) -> (Vec<f64>, Vec<f64>, Vec<bool>) {
    let n = peaks.len();
    let mut weights = confidence.to_vec();
    for _ in 0..TRACK_ROBUST_PASSES {
        let (level, _slope, supported) = local_linear(peaks, &weights, width);
        let mut judged_abs = Vec::new();
        for i in 0..n {
            if confidence[i] > 0.0 && supported[i] {
                judged_abs.push((peaks[i] - level[i]).abs());
            }
        }
        if judged_abs.is_empty() {
            break;
        }
        let scale = (6.0 * median_f64(&judged_abs)).max(1.0);
        for i in 0..n {
            let b = ((peaks[i] - level[i]) / scale).clamp(-1.0, 1.0);
            let t = 1.0 - b * b;
            weights[i] = confidence[i] * t * t;
        }
    }
    local_linear(peaks, &weights, width)
}

fn median_filter_3_nearest(values: &[f64]) -> Vec<f64> {
    let n = values.len();
    if n < 3 {
        return values.to_vec();
    }
    let mut out = vec![0.0; n];
    for i in 0..n {
        let a = values[i.saturating_sub(1)];
        let b = values[i];
        let c = values[(i + 1).min(n - 1)];
        let mut t = [a, b, c];
        t.sort_by(|x, y| x.total_cmp(y));
        out[i] = t[1];
    }
    out
}

fn local_track(mix: &[f64], reference: &[f64], rate: u32, initial: f64) -> (Vec<f64>, Vec<f64>) {
    let step = ((rate as usize) / 10).max(1);
    let half_window = ((rate as usize) / 20).max(1);
    let search = ((rate as usize) / 16).max(2);
    let limit = mix.len().min(reference.len());

    let centers: Vec<usize> = (half_window..limit).step_by(step).collect();
    let mut peaks = vec![0.0f64; centers.len()];
    let mut confidence = vec![0.0f64; centers.len()];
    let mut tracked: Vec<usize> = Vec::new();
    let mut positions = vec![0.0f64];
    let mut lags = vec![initial];
    let mut predicted = initial;

    let max_seg = 2 * half_window;
    let max_cand = max_seg + 2 * search + 2;
    let mut ws = CorrWorkspace::new(max_cand + max_seg);
    let mut similarities = Vec::with_capacity(2 * search + 4);
    let mut cand_cum = Vec::with_capacity(max_cand + 1);
    let inv_search = 0.25 / search.max(1) as f64;

    let mut pending_jump: Option<(f64, usize)> = None;
    let mut step_splits: Vec<usize> = Vec::new();

    for (index, &center) in centers.iter().enumerate() {
        let begin = center.saturating_sub(half_window);
        let end = (center + half_window).min(mix.len());
        let segment = &mix[begin..end];
        let low = ((begin as f64 - predicted - search as f64).round() as isize).max(0) as usize;
        let high = ((end as f64 - predicted + search as f64).round() as isize)
            .clamp(0, reference.len() as isize) as usize;
        if segment.len() < 64 || high <= low || (high - low) < segment.len() {
            continue;
        }
        let candidate = &reference[low..high];
        let seg_len = segment.len();
        let scores = ws.correlate_valid(candidate, segment);
        let seg_norm = segment.iter().map(|&v| v * v).sum::<f64>().sqrt();

        cand_cum.clear();
        cand_cum.push(0.0);
        let mut acc = 0.0;
        for &v in candidate {
            acc += v * v;
            cand_cum.push(acc);
        }

        similarities.clear();
        let mut best_idx = 0usize;
        let mut best_ranked = f64::NEG_INFINITY;

        for (j, &sc) in scores.iter().enumerate() {
            let energy = (cand_cum[j + seg_len] - cand_cum[j]).max(0.0);
            let sim = (sc / (seg_norm * energy.sqrt() + 1e-12)).abs();
            similarities.push(sim);
            let cand_lag = begin as f64 - (low + j) as f64;
            let ranked = sim - inv_search * (cand_lag - predicted).abs();
            if ranked > best_ranked {
                best_ranked = ranked;
                best_idx = j;
            }
        }

        let best_corr = similarities[best_idx];
        let raw_lag = begin as f64 - (low + best_idx) as f64;
        peaks[index] = raw_lag - parabolic_offset(&similarities, best_idx);
        if best_corr >= TRACK_MINIMUM_CORRELATION {
            confidence[index] = best_corr * best_corr;
        }

        let pred_idx = ((begin as f64 - predicted - low as f64).round() as isize)
            .clamp(0, (scores.len() - 1) as isize) as usize;
        let predicted_corr = similarities[pred_idx];
        let mut lag = raw_lag;
        let prev_pos = positions.last().copied().unwrap_or(0.0);
        let max_change = (0.02 * (center as f64 - prev_pos)).max(2.0);

        let mut snapped = false;
        if best_corr >= 0.25
            && best_corr >= predicted_corr + 0.15
            && (raw_lag - predicted).abs() > max_change
        {
            match pending_jump {
                Some((cand, cnt)) if (raw_lag - cand).abs() <= 4.0 => {
                    if cnt + 1 >= 2 {
                        snapped = true;
                        lag = raw_lag;
                        let split_at = index.saturating_sub(1);
                        if step_splits.last().copied() != Some(split_at) {
                            step_splits.push(split_at);
                        }
                        pending_jump = None;
                    } else {
                        pending_jump = Some((0.5 * (cand + raw_lag), cnt + 1));
                    }
                }
                _ => {
                    pending_jump = Some((raw_lag, 1));
                }
            }
        } else {
            pending_jump = None;
        }

        if !snapped {
            if best_corr < TRACK_MINIMUM_CORRELATION || best_corr < predicted_corr + 0.02 {
                lag = predicted;
            }
            lag = lag.clamp(predicted - max_change, predicted + max_change);
        }
        positions.push(center as f64);
        lags.push(lag);
        tracked.push(index);
        predicted = lag;
    }

    if step_splits.is_empty() && lags.len() >= 3 {
        lags = median_filter_3_nearest(&lags);
    }
    let last_pos = (mix.len().saturating_sub(1)) as f64;
    positions.push(last_pos);
    let last_lag = lags.last().copied().unwrap_or(initial);
    lags.push(last_lag);

    if tracked.len() >= 4
        && let Some(&last_tracked) = tracked.last()
    {
        let width = TRACK_SMOOTHING_SECONDS * rate as f64 / step as f64;
        let mut level = vec![0.0f64; centers.len()];
        let mut slope = vec![0.0f64; centers.len()];
        let mut supported = vec![false; centers.len()];

        if step_splits.is_empty() {
            let (lv, sl, sup) = fit_track(&peaks, &confidence, width);
            level = lv;
            slope = sl;
            supported = sup;
        } else {
            let mut bounds = Vec::with_capacity(step_splits.len() + 2);
            bounds.push(0usize);
            for &s in &step_splits {
                if s > 0 && s < centers.len() {
                    bounds.push(s);
                }
            }
            bounds.push(centers.len());
            for win_b in bounds.windows(2) {
                let lo = win_b[0];
                let hi = win_b[1];
                if hi <= lo {
                    continue;
                }
                let seg_w = width.min(((hi - lo) as f64 * 0.5).max(1.0));
                let (lv, sl, sup) = fit_track(&peaks[lo..hi], &confidence[lo..hi], seg_w);
                level[lo..hi].copy_from_slice(&lv);
                slope[lo..hi].copy_from_slice(&sl);
                supported[lo..hi].copy_from_slice(&sup);
            }
        }

        let mut at = Vec::with_capacity(tracked.len() + 2);
        at.push(0usize);
        at.extend_from_slice(&tracked);
        at.push(last_tracked);

        let mut offset = vec![0.0f64; at.len()];
        offset[0] = -(half_window as f64) / step as f64;
        offset[at.len() - 1] = (last_pos - centers[last_tracked] as f64) / step as f64;

        for i in 0..at.len() {
            let idx = at[i];
            if supported[idx] {
                lags[i] = level[idx] + slope[idx] * offset[i];
            }
        }
    }

    (positions, lags)
}

#[inline]
fn interp_1d(x: f64, xp: &[f64], fp: &[f64]) -> f64 {
    if xp.is_empty() {
        return 0.0;
    }
    if x <= xp[0] {
        return fp[0];
    }
    let last = xp.len() - 1;
    if x >= xp[last] {
        return fp[last];
    }
    let pos = xp.partition_point(|&v| v < x);
    let i1 = pos.min(last);
    let i0 = i1.saturating_sub(1);
    let dx = xp[i1] - xp[i0];
    if dx <= 0.0 {
        return fp[i0];
    }
    let t = (x - xp[i0]) / dx;
    fp[i0] * (1.0 - t) + fp[i1] * t
}

fn kaiser_sinc_sample_f64(values: &[f64], source: &[f64]) -> Vec<f64> {
    let tables = sinc_tables();
    let n = values.len();
    let r = SINC_RADIUS as isize;
    let mut out = vec![0.0f64; source.len()];
    if n == 0 {
        return out;
    }
    for (idx, &src) in source.iter().enumerate() {
        let base_f = src.floor();
        let base = base_f as isize;
        let pos_p =
            ((src - base_f) * SINC_PHASES as f64).clamp(0.0, (SINC_PHASES - 1) as f64 + 0.999_999);
        let p0 = (pos_p.floor() as usize).min(SINC_PHASES - 1);
        let alpha = pos_p - p0 as f64;
        if base >= r - 1 && base <= (n as isize) - 1 - r {
            let t0 = &tables.norm_f32[p0];
            let t1 = &tables.norm_f32[p0 + 1];
            let b0 = (base - (r - 1)) as usize;
            let mut acc = 0.0f64;
            let a = alpha;
            for t in 0..SINC_TAPS {
                let w = t0[t] as f64 + a * (t1[t] as f64 - t0[t] as f64);
                acc += values[b0 + t] * w;
            }
            out[idx] = acc;
        } else {
            let t0 = &tables.raw_f64[p0];
            let t1 = &tables.raw_f64[p0 + 1];
            let mut num = 0.0f64;
            let mut den = 0.0f64;
            for (t, off) in (-(r - 1)..=r).enumerate() {
                let pos = base + off;
                if pos >= 0 && (pos as usize) < n {
                    let w = t0[t] + alpha * (t1[t] - t0[t]);
                    num += values[pos as usize] * w;
                    den += w;
                }
            }
            if den.abs() > 1e-12 {
                out[idx] = num / den;
            }
        }
    }
    out
}

fn share_from_sums(cross: &[Complex64], ref_power: &[f64], mix_energy: f64) -> f64 {
    if mix_energy <= 1e-20 || ref_power.is_empty() {
        return 0.0;
    }
    let mean_ref = ref_power.iter().sum::<f64>() / ref_power.len() as f64;
    let loading = 2e-4 * mean_ref + 1e-20;
    let mut sum = 0.0f64;
    for b in 0..ref_power.len() {
        sum += cross[b].norm_sqr() / (ref_power[b] + loading);
    }
    sum / mix_energy
}

struct MixExcerpt {
    start: usize,
    spec: Vec<Complex64>,
    frames: usize,
    bins: usize,
    energy: f64,
}

fn prepare_mix_excerpts(mix: &[f64], length: usize, rate: u32) -> (usize, usize, Vec<MixExcerpt>) {
    let exp = ((SCORE_FFT_SECONDS * rate as f64).log2().round() as i32).max(6) as u32;
    let n_fft = 1usize << exp;
    let hop = n_fft / 4;
    let excerpt = ((SCORE_EXCERPT_SECONDS * rate as f64).round() as usize).min(length);
    if excerpt < 2 * n_fft {
        return (n_fft, excerpt, Vec::new());
    }
    let count = (length / excerpt).clamp(1, SCORE_EXCERPTS);
    let starts: Vec<usize> = (0..count)
        .map(|i| {
            if count == 1 {
                0
            } else {
                ((length - excerpt) as f64 * i as f64 / (count - 1) as f64) as usize
            }
        })
        .collect();
    let excerpts = starts
        .par_iter()
        .map(|&start| {
            let (spec, frames, bins) = stft_f64(&mix[start..start + excerpt], n_fft, hop);
            let energy = spec.iter().map(|c| c.norm_sqr()).sum::<f64>();
            MixExcerpt {
                start,
                spec,
                frames,
                bins,
                energy,
            }
        })
        .collect();
    (n_fft, excerpt, excerpts)
}

fn excerpt_share_with_mix(mix_ex: &MixExcerpt, reference: &[f64], n_fft: usize) -> f64 {
    let hop = n_fft / 4;
    let (r_spec, rf, _) = stft_f64(reference, n_fft, hop);
    let frames = mix_ex.frames.min(rf);
    let bins = mix_ex.bins;
    if frames == 0 || bins == 0 {
        return 0.0;
    }
    let mut cross = vec![Complex64::new(0.0, 0.0); bins];
    let mut ref_power = vec![0.0f64; bins];
    let mix_energy = if frames == mix_ex.frames {
        mix_ex.energy
    } else {
        let mut e = 0.0f64;
        for f in 0..frames {
            let base = f * bins;
            for b in 0..bins {
                e += mix_ex.spec[base + b].norm_sqr();
            }
        }
        e
    };
    for f in 0..frames {
        let base = f * bins;
        for b in 0..bins {
            let m = mix_ex.spec[base + b];
            let r = r_spec[base + b];
            cross[b] += m.conj() * r;
            ref_power[b] += r.norm_sqr();
        }
    }
    share_from_sums(&cross, &ref_power, mix_energy)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AlignmentScore {
    pub median: f64,
    pub local: f64,
}

fn local_excerpt_score(scores: &[f64]) -> f64 {
    if scores.is_empty() {
        return 0.0;
    }
    if scores.len() <= 2 {
        return median_f64(scores);
    }
    let mut sorted = scores.to_vec();
    sorted.sort_by(|a, b| b.total_cmp(a));
    // Require at least two 6 s excerpts to corroborate the match so a single
    // coincidental window cannot pass while partial stage rearrangements still do.
    sorted[1]
}

fn explained_share_scores_cached(
    excerpts: &[MixExcerpt],
    n_fft: usize,
    excerpt_len: usize,
    reference: &[f64],
    track: Option<(&[f64], &[f64])>,
) -> Vec<f64> {
    if excerpts.is_empty() {
        return Vec::new();
    }
    excerpts
        .par_iter()
        .map(|ex| {
            let placed = match track {
                None => reference[ex.start..ex.start + excerpt_len].to_vec(),
                Some((pos, lags)) => {
                    let src: Vec<f64> = (ex.start..ex.start + excerpt_len)
                        .map(|d| d as f64 - interp_1d(d as f64, pos, lags))
                        .collect();
                    kaiser_sinc_sample_f64(reference, &src)
                }
            };
            excerpt_share_with_mix(ex, &placed, n_fft)
        })
        .collect()
}

fn explained_share_cached(
    excerpts: &[MixExcerpt],
    n_fft: usize,
    excerpt_len: usize,
    reference: &[f64],
    track: Option<(&[f64], &[f64])>,
) -> f64 {
    let scores = explained_share_scores_cached(excerpts, n_fft, excerpt_len, reference, track);
    if scores.is_empty() {
        0.0
    } else {
        median_f64(&scores)
    }
}

fn explained_share_summary(
    mix: &[f64],
    reference: &[f64],
    rate: u32,
    track: Option<(&[f64], &[f64])>,
) -> AlignmentScore {
    let length = mix.len().min(reference.len());
    let (n_fft, excerpt, excerpts) = prepare_mix_excerpts(mix, length, rate);
    let scores = explained_share_scores_cached(&excerpts, n_fft, excerpt, reference, track);
    if scores.is_empty() {
        AlignmentScore {
            median: 0.0,
            local: 0.0,
        }
    } else {
        AlignmentScore {
            median: median_f64(&scores),
            local: local_excerpt_score(&scores),
        }
    }
}

fn line_track(
    mix: &[f64],
    reference: &[f64],
    rate: u32,
    positions: &[f64],
    lags: &[f64],
) -> Option<(Vec<f64>, Vec<f64>)> {
    let length = mix.len().min(reference.len());
    let excerpt = (SCORE_EXCERPT_SECONDS * rate as f64).round() as usize;
    let exp = ((SCORE_FFT_SECONDS * rate as f64).log2().round() as i32).max(6) as u32;
    let n_fft = 1usize << exp;
    let hop = n_fft / 4;
    let step = hop / 2;
    if step == 0 || excerpt == 0 {
        return None;
    }
    let reach = ((LINE_SEARCH_SECONDS * rate as f64 / step as f64).round() as usize) * step;
    if length <= excerpt + 2 * reach {
        return None;
    }
    let count = ((length as f64 / (LINE_EXCERPT_SPACING_SECONDS * rate as f64)).round() as usize)
        .min((length - 2 * reach) / excerpt)
        .min(LINE_MAXIMUM_EXCERPTS);
    if count < LINE_MINIMUM_EXCERPTS {
        return None;
    }

    let n_offsets = (2 * reach) / step + 1;
    let offsets: Vec<isize> = (0..n_offsets)
        .map(|i| -(reach as isize) + (i * step) as isize)
        .collect();

    let span_start = reach as f64;
    let span_end = (length - excerpt - reach) as f64;

    let measured: Vec<(f64, f64, f64)> = (0..count)
        .into_par_iter()
        .filter_map(|i| {
            let start = if count == 1 {
                span_start as usize
            } else {
                (span_start + (span_end - span_start) * i as f64 / (count - 1) as f64) as usize
            };
            let center_lag =
                interp_1d(start as f64 + excerpt as f64 * 0.5, positions, lags).round() as isize;
            let base = start as isize - center_lag - reach as isize;
            if base < 0 || (base as usize) + excerpt + 2 * reach > reference.len() {
                return None;
            }
            let base_u = base as usize;
            let (mix_spec, mf, bins) = stft_f64(&mix[start..start + excerpt], n_fft, hop);
            let (span, sf, _) = stft_f64(
                &reference[base_u..base_u + excerpt + 2 * reach],
                n_fft,
                step,
            );
            let max_span_frames = sf.saturating_sub(1 + (2 * reach) / step) / 2 + 1;
            let frames = mf.min(max_span_frames);
            if frames == 0 || bins == 0 {
                return None;
            }

            let mut mix_energy = 0.0f64;
            for f in 0..frames {
                for b in 0..bins {
                    mix_energy += mix_spec[f * bins + b].norm_sqr();
                }
            }
            let span_power: Vec<f64> = span.iter().map(|c| c.norm_sqr()).collect();

            let mut cross = vec![Complex64::new(0.0, 0.0); bins];
            let mut power = vec![0.0f64; bins];
            let scores: Vec<f64> = offsets
                .iter()
                .map(|&off| {
                    let row0 = ((reach as isize - off) / step as isize) as usize;
                    cross.fill(Complex64::new(0.0, 0.0));
                    power.fill(0.0);
                    for f in 0..frames {
                        let s_row = row0 + 2 * f;
                        if s_row >= sf {
                            break;
                        }
                        let m_base = f * bins;
                        let s_base = s_row * bins;
                        for b in 0..bins {
                            cross[b] += mix_spec[m_base + b].conj() * span[s_base + b];
                            power[b] += span_power[s_base + b];
                        }
                    }
                    share_from_sums(&cross, &power, mix_energy)
                })
                .collect();

            let mut best_idx = 0usize;
            let mut best_val = 0.0f64;
            for (idx, &v) in scores.iter().enumerate() {
                if v > best_val {
                    best_val = v;
                    best_idx = idx;
                }
            }
            if best_val <= 0.0 {
                return None;
            }
            Some((
                start as f64 + excerpt as f64 * 0.5,
                center_lag as f64
                    + offsets[best_idx] as f64
                    + step as f64 * parabolic_offset(&scores, best_idx),
                best_val,
            ))
        })
        .collect();

    let mut centers = Vec::with_capacity(measured.len());
    let mut peaks = Vec::with_capacity(measured.len());
    let mut weights = Vec::with_capacity(measured.len());
    for (c, p, w) in measured {
        centers.push(c);
        peaks.push(p);
        weights.push(w);
    }

    if centers.len() < LINE_MINIMUM_EXCERPTS {
        return None;
    }

    let times: Vec<f64> = centers.iter().map(|&c| c / rate as f64).collect();
    let mut weight = weights.clone();
    let mut c0 = 0.0f64;
    let mut c1 = 0.0f64;

    for _ in 0..=TRACK_ROBUST_PASSES {
        let mut sw = 0.0;
        let mut swt = 0.0;
        let mut swt2 = 0.0;
        let mut swy = 0.0;
        let mut swty = 0.0;
        for i in 0..times.len() {
            let w = weight[i];
            let t = times[i];
            let y = peaks[i];
            sw += w;
            swt += w * t;
            swt2 += w * t * t;
            swy += w * y;
            swty += w * t * y;
        }
        let det = sw * swt2 - swt * swt;
        if det.abs() <= 1e-18 {
            return None;
        }
        c0 = (swt2 * swy - swt * swty) / det;
        c1 = (sw * swty - swt * swy) / det;

        let res_abs: Vec<f64> = times
            .iter()
            .zip(peaks.iter())
            .map(|(&t, &y)| (y - (c0 + c1 * t)).abs())
            .collect();
        let scale = (6.0 * median_f64(&res_abs)).max(1.0);
        let mut any_pos = false;
        for i in 0..times.len() {
            let b = ((peaks[i] - (c0 + c1 * times[i])) / scale).clamp(-1.0, 1.0);
            let t = 1.0 - b * b;
            weight[i] = weights[i] * t * t;
            if weight[i] > 0.0 {
                any_pos = true;
            }
        }
        if !any_pos {
            return None;
        }
    }

    let end_pos = (mix.len().saturating_sub(1)) as f64;
    let ends = vec![0.0, end_pos];
    let line_lags = vec![c0, c0 + c1 * end_pos / rate as f64];
    Some((ends, line_lags))
}

fn chosen_track(
    mix: &[f64],
    reference: &[f64],
    rate: u32,
    positions: Vec<f64>,
    lags: Vec<f64>,
    token: &CancellationToken,
) -> Result<(Vec<f64>, Vec<f64>)> {
    let Some((line_pos, line_lags)) = line_track(mix, reference, rate, &positions, &lags) else {
        return Ok((positions, lags));
    };
    token.check()?;
    let length = mix.len().min(reference.len());
    let (n_fft, excerpt, mix_excerpts) = prepare_mix_excerpts(mix, length, rate);
    let track_score = explained_share_cached(
        &mix_excerpts,
        n_fft,
        excerpt,
        reference,
        Some((&positions, &lags)),
    );
    let line_score = explained_share_cached(
        &mix_excerpts,
        n_fft,
        excerpt,
        reference,
        Some((&line_pos, &line_lags)),
    );
    if line_score > LINE_RELATIVE_MARGIN * track_score + LINE_ABSOLUTE_MARGIN {
        Ok((line_pos, line_lags))
    } else {
        Ok((positions, lags))
    }
}

fn warp_into(
    reference: &[&[f32]],
    positions: &[f64],
    lags: &[f64],
    length: usize,
    token: &CancellationToken,
    output: &mut [&mut [f32]],
) -> Result<()> {
    let tables = sinc_tables();
    let r = SINC_RADIUS as isize;
    let chunk = 65_536usize;
    let n_knots = positions.len().min(lags.len());

    for (c, &ref_ch) in reference.iter().enumerate() {
        if c >= output.len() {
            break;
        }
        token.check()?;
        let n = ref_ch.len();
        let out_ch = &mut output[c][..length];
        out_ch
            .par_chunks_mut(chunk)
            .enumerate()
            .for_each(|(chunk_idx, dst)| {
                let start = chunk_idx * chunk;
                let mut k = if n_knots >= 2 {
                    let pos = positions.partition_point(|&v| v < start as f64);
                    pos.saturating_sub(1).min(n_knots - 2)
                } else {
                    0
                };
                let (mut x0, mut x1, mut y0, mut slope) = if n_knots >= 2 {
                    let dx = positions[k + 1] - positions[k];
                    let sl = if dx > 0.0 {
                        (lags[k + 1] - lags[k]) / dx
                    } else {
                        0.0
                    };
                    (positions[k], positions[k + 1], lags[k], sl)
                } else {
                    let y = lags.first().copied().unwrap_or(0.0);
                    (0.0, 0.0, y, 0.0)
                };
                let first_x = positions.first().copied().unwrap_or(0.0);
                let first_y = lags.first().copied().unwrap_or(0.0);
                let last_x = positions.last().copied().unwrap_or(0.0);
                let last_y = lags.last().copied().unwrap_or(0.0);

                // Bit-exact fast path when the entire chunk has a constant integer lag.
                let chunk_end = (start + dst.len().saturating_sub(1)) as f64;
                let const_lag = if n_knots == 0 {
                    Some(0.0)
                } else if chunk_end <= first_x {
                    Some(first_y)
                } else if start as f64 >= last_x {
                    Some(last_y)
                } else if n_knots >= 2 && slope == 0.0 && start as f64 >= x0 && chunk_end <= x1 {
                    Some(y0)
                } else {
                    None
                };
                if let Some(cl) = const_lag
                    && (cl - cl.round()).abs() < 1e-6
                {
                    let lag_i = cl.round() as isize;
                    let dst_len = dst.len();
                    let src_start = start as isize - lag_i;
                    let src_end = src_start + dst_len as isize;
                    if src_start >= 0 && (src_end as usize) <= n {
                        let s0 = src_start as usize;
                        dst.copy_from_slice(&ref_ch[s0..s0 + dst_len]);
                    } else {
                        for (i, slot) in dst.iter_mut().enumerate() {
                            let s = src_start + i as isize;
                            *slot = if s >= 0 && (s as usize) < n {
                                ref_ch[s as usize]
                            } else {
                                0.0
                            };
                        }
                    }
                    return;
                }

                for (i, slot) in dst.iter_mut().enumerate() {
                    let dest = (start + i) as f64;
                    let lag = if n_knots == 0 {
                        0.0
                    } else if dest <= first_x {
                        first_y
                    } else if dest >= last_x {
                        last_y
                    } else {
                        while k + 1 < n_knots - 1 && dest > x1 {
                            k += 1;
                            x0 = positions[k];
                            x1 = positions[k + 1];
                            y0 = lags[k];
                            let dx = x1 - x0;
                            slope = if dx > 0.0 {
                                (lags[k + 1] - y0) / dx
                            } else {
                                0.0
                            };
                        }
                        y0 + (dest - x0) * slope
                    };
                    let src = dest - lag;
                    let base_f = src.floor();
                    let base = base_f as isize;
                    let pos_p = ((src - base_f) * SINC_PHASES as f64)
                        .clamp(0.0, (SINC_PHASES - 1) as f64 + 0.999_999);
                    let p0 = (pos_p.floor() as usize).min(SINC_PHASES - 1);
                    let alpha = (pos_p - p0 as f64) as f32;
                    if base >= r - 1 && base <= (n as isize) - 1 - r {
                        let t0 = &tables.norm_f32[p0];
                        let t1 = &tables.norm_f32[p0 + 1];
                        let b0 = (base - (r - 1)) as usize;
                        let mut acc = 0.0f32;
                        for t in 0..SINC_TAPS {
                            let w = t0[t] + alpha * (t1[t] - t0[t]);
                            acc += ref_ch[b0 + t] * w;
                        }
                        *slot = acc;
                    } else {
                        let t0 = &tables.raw_f64[p0];
                        let t1 = &tables.raw_f64[p0 + 1];
                        let mut num = 0.0f64;
                        let mut den = 0.0f64;
                        let alpha64 = alpha as f64;
                        for (t, off) in (-(r - 1)..=r).enumerate() {
                            let pos = base + off;
                            if pos >= 0 && (pos as usize) < n {
                                let w = t0[t] + alpha64 * (t1[t] - t0[t]);
                                num += ref_ch[pos as usize] as f64 * w;
                                den += w;
                            }
                        }
                        *slot = if den.abs() > 1e-12 {
                            (num / den) as f32
                        } else {
                            0.0
                        };
                    }
                }
            });
    }

    Ok(())
}

fn fit_robust_line(
    centers: &[f64],
    lags: &[f64],
    weights: &[f64],
    max_pos: f64,
) -> Option<(Vec<f64>, Vec<f64>)> {
    if centers.len() < 3 {
        return None;
    }
    let scale = centers.last().copied().unwrap_or(1.0).max(1.0);
    let ts: Vec<f64> = centers.iter().map(|&c| c / scale).collect();
    let mut w = weights.to_vec();
    let mut c0 = 0.0f64;
    let mut c1 = 0.0f64;

    for _ in 0..=TRACK_ROBUST_PASSES {
        let mut sw = 0.0;
        let mut swt = 0.0;
        let mut swt2 = 0.0;
        let mut swy = 0.0;
        let mut swty = 0.0;
        for i in 0..ts.len() {
            let wi = w[i];
            let ti = ts[i];
            let yi = lags[i];
            sw += wi;
            swt += wi * ti;
            swt2 += wi * ti * ti;
            swy += wi * yi;
            swty += wi * ti * yi;
        }
        let det = sw * swt2 - swt * swt;
        if det.abs() <= 1e-18 {
            return None;
        }
        c0 = (swt2 * swy - swt * swty) / det;
        c1 = (sw * swty - swt * swy) / det;

        let res_abs: Vec<f64> = ts
            .iter()
            .zip(lags.iter())
            .map(|(&t, &y)| (y - (c0 + c1 * t)).abs())
            .collect();
        let r_scale = (6.0 * median_f64(&res_abs)).max(0.05);
        let mut any_pos = false;
        for i in 0..ts.len() {
            let b = ((lags[i] - (c0 + c1 * ts[i])) / r_scale).clamp(-1.0, 1.0);
            let t = 1.0 - b * b;
            w[i] = weights[i] * t * t;
            if w[i] > 0.0 {
                any_pos = true;
            }
        }
        if !any_pos {
            return None;
        }
    }

    Some((vec![0.0, max_pos], vec![c0, c0 + c1 * max_pos / scale]))
}

#[allow(clippy::too_many_arguments)]
fn measure_native_anchors(
    mix: &[&[f32]],
    reference: &[&[f32]],
    sample_rate: u32,
    positions: &[f64],
    lags: &[f64],
    centers: &[usize],
    win: usize,
    sub_win: usize,
    max_ref: usize,
    token: &CancellationToken,
) -> Result<Vec<(f64, f64, f64)>> {
    let half_w = win / 2;
    let sub_hop = (sub_win / 4).max(256);
    let hann: Vec<f64> = (0..sub_win)
        .map(|i| {
            let phase = 2.0 * PI * i as f64 / sub_win as f64;
            0.5 * (1.0 - phase.cos())
        })
        .collect();
    let n_sub = (win - sub_win) / sub_hop + 1;
    let r2c = plan_r2c_f64(sub_win);
    let c2r = plan_c2r_f64(sub_win);
    let bins = sub_win / 2 + 1;
    let (k_lo, k_hi) = align_bin_bounds(sub_win, sample_rate);
    let ch_pairs = mix.len().min(reference.len()).clamp(1, 2);
    let inv_sub = 1.0 / sub_win as f64;

    let anchors: Vec<Option<(f64, f64, f64)>> = centers
        .par_iter()
        .map_init(
            || {
                (
                    vec![0.0f64; sub_win],
                    vec![0.0f64; sub_win],
                    vec![Complex64::new(0.0, 0.0); bins],
                    vec![Complex64::new(0.0, 0.0); bins],
                    vec![Complex64::new(0.0, 0.0); bins],
                    vec![0.0f64; bins],
                    vec![0.0f64; bins],
                    vec![0.0f64; sub_win],
                    r2c.make_scratch_vec(),
                    c2r.make_scratch_vec(),
                )
            },
            |(buf_m, buf_r, spec_m, spec_r, s_mr, s_mm, s_rr, corr, r2c_s, c2r_s), &center| {
                if token.is_cancelled() {
                    return None;
                }
                let base_lag = interp_1d(center as f64, positions, lags).round() as isize;
                let m0 = center.checked_sub(half_w)?;
                if m0 + win > mix[0].len() {
                    return None;
                }
                let r0_signed = m0 as isize - base_lag;
                if r0_signed < 0 || (r0_signed as usize) + win > reference[0].len() {
                    return None;
                }
                let r0 = r0_signed as usize;

                s_mr.fill(Complex64::new(0.0, 0.0));
                s_mm.fill(0.0);
                s_rr.fill(0.0);

                for c in 0..ch_pairs {
                    for s_idx in 0..n_sub {
                        let s_off = s_idx * sub_hop;
                        let m_sl = &mix[c][m0 + s_off..m0 + s_off + sub_win];
                        let r_sl = &reference[c][r0 + s_off..r0 + s_off + sub_win];
                        let mut m_e = 0.0f64;
                        let mut r_e = 0.0f64;
                        for i in 0..sub_win {
                            let w = hann[i];
                            let mv = m_sl[i] as f64 * w;
                            let rv = r_sl[i] as f64 * w;
                            buf_m[i] = mv;
                            buf_r[i] = rv;
                            m_e += mv * mv;
                            r_e += rv * rv;
                        }
                        if m_e <= 1e-18 || r_e <= 1e-18 {
                            continue;
                        }
                        let _ = r2c.process_with_scratch(buf_m, spec_m, r2c_s);
                        let _ = r2c.process_with_scratch(buf_r, spec_r, r2c_s);
                        for k in k_lo..=k_hi {
                            let mc = spec_m[k];
                            let rc = spec_r[k];
                            s_mr[k] += mc * rc.conj();
                            s_mm[k] += mc.norm_sqr();
                            s_rr[k] += rc.norm_sqr();
                        }
                    }
                }

                let mut mean_mag = 0.0f64;
                for k in k_lo..=k_hi {
                    mean_mag += s_mr[k].norm_sqr().sqrt();
                }
                mean_mag /= (k_hi - k_lo + 1).max(1) as f64;
                if !mean_mag.is_finite() || mean_mag <= 1e-18 {
                    return None;
                }
                let eps = 0.02 * mean_mag;
                s_mr[..k_lo].fill(Complex64::new(0.0, 0.0));
                if k_hi + 1 < bins {
                    s_mr[k_hi + 1..].fill(Complex64::new(0.0, 0.0));
                }
                for k in k_lo..=k_hi {
                    let cross = s_mr[k];
                    let mag = cross.norm_sqr().sqrt();
                    let denom = (s_mm[k] * s_rr[k]).max(1e-24);
                    let coh = (cross.norm_sqr() / denom).clamp(0.0, 0.999);
                    let w_ml = coh / ((1.0 - coh) + 0.05);
                    s_mr[k] = cross * (w_ml / (mag + eps));
                }

                spec_m.copy_from_slice(s_mr);
                let _ = c2r.process_with_scratch(spec_m, corr, c2r_s);

                let mut best_signed = 0isize;
                let mut best_abs = -1.0f64;
                let mut best_signed_val = 0.0f64;
                for d in -(max_ref as isize)..=(max_ref as isize) {
                    let idx = (d.rem_euclid(sub_win as isize)) as usize;
                    let v = corr[idx] * inv_sub;
                    if v.abs() > best_abs {
                        best_abs = v.abs();
                        best_signed = d;
                        best_signed_val = v;
                    }
                }
                if !best_abs.is_finite() || best_abs <= 1e-8 {
                    return None;
                }

                let mut side_sq = 0.0f64;
                let mut side_cnt = 0usize;
                for d in -(max_ref as isize)..=(max_ref as isize) {
                    if (d - best_signed).abs() > 4 {
                        let idx = (d.rem_euclid(sub_win as isize)) as usize;
                        let v = corr[idx] * inv_sub;
                        side_sq += v * v;
                        side_cnt += 1;
                    }
                }
                let side_rms = (side_sq / side_cnt.max(1) as f64).sqrt();
                let psr = best_abs / (side_rms + 1e-12);
                if psr < NATIVE_REFINE_MIN_PSR {
                    return None;
                }

                let polarity = if best_signed_val < 0.0 { -1.0 } else { 1.0 };

                // Analytical Sinc-Newton maximization of ML objective J(tau).
                let mut tau = best_signed as f64;
                let domega = 2.0 * PI / sub_win as f64;
                for _ in 0..10 {
                    let (sin_d, cos_d) = (domega * tau).sin_cos();
                    let step_rot = Complex64::new(cos_d, sin_d);
                    let (sin_0, cos_0) = (domega * tau * k_lo as f64).sin_cos();
                    let mut rot = Complex64::new(cos_0, sin_0);
                    let mut grad = 0.0f64;
                    let mut hess = 0.0f64;
                    for k in k_lo..=k_hi {
                        let wk = domega * k as f64;
                        let prod = s_mr[k] * polarity * rot;
                        grad -= wk * prod.im;
                        hess -= wk * wk * prod.re;
                        rot *= step_rot;
                    }
                    if hess >= -1e-20 || !hess.is_finite() {
                        break;
                    }
                    let delta = (-grad / hess).clamp(-0.5, 0.5);
                    tau += delta;
                    if delta.abs() < 1e-8 {
                        break;
                    }
                }

                if (tau - best_signed as f64).abs() > 1.5 {
                    tau = best_signed as f64;
                }
                Some((center as f64, base_lag as f64 + tau, psr * psr))
            },
        )
        .collect();

    token.check()?;
    Ok(anchors.into_iter().flatten().collect())
}

/// Pinpoint a step jump between `t_lo` and `t_hi` by comparing short-window correlation at
/// `lag_before` vs `lag_after`.
fn localize_step(
    mix: &[f32],
    reference: &[f32],
    t_lo: usize,
    t_hi: usize,
    lag_before: f64,
    lag_after: f64,
    sample_rate: u32,
) -> usize {
    let block = ((0.025 * sample_rate as f64).round() as usize).clamp(256, 2048);
    if t_hi <= t_lo + 2 * block {
        return (t_lo + t_hi) / 2;
    }
    let lb = lag_before.round() as isize;
    let la = lag_after.round() as isize;
    let n_ref = reference.len();
    let n_mix = mix.len();

    let corr_at = |pos: usize, lag: isize| -> f64 {
        let r0 = pos as isize - lag;
        if r0 < 0 || (r0 as usize) + block > n_ref || pos + block > n_mix {
            return 0.0;
        }
        let ru = r0 as usize;
        let mut dot = 0.0f64;
        let mut nm = 0.0f64;
        let mut nr = 0.0f64;
        for k in 0..block {
            let m = mix[pos + k] as f64;
            let r = reference[ru + k] as f64;
            dot += m * r;
            nm += m * m;
            nr += r * r;
        }
        dot.abs() / ((nm * nr).sqrt() + 1e-12)
    };

    let n_blocks = (t_hi - t_lo) / block;
    let mut diffs = Vec::with_capacity(n_blocks);
    for b in 0..n_blocks {
        let pos = t_lo + b * block;
        let cb = corr_at(pos, lb);
        let ca = corr_at(pos, la);
        diffs.push(cb - ca);
    }
    // Find split index maximizing sum(before: cb - ca) + sum(after: ca - cb).
    let mut prefix = 0.0f64;
    let total: f64 = diffs.iter().sum();
    let mut best_b = n_blocks / 2;
    let mut best_score = f64::NEG_INFINITY;
    for (b, &d) in diffs.iter().enumerate() {
        let score = prefix - (total - prefix);
        if score > best_score {
            best_score = score;
            best_b = b;
        }
        prefix += d;
    }
    (t_lo + best_b * block).clamp(t_lo + 1, t_hi.saturating_sub(1))
}

fn fit_piecewise_linear_drops(
    mix: &[f32],
    reference: &[f32],
    centers: &[f64],
    lags: &[f64],
    weights: &[f64],
    sample_rate: u32,
    max_pos: f64,
) -> Option<(Vec<f64>, Vec<f64>)> {
    let n = centers.len();
    if n < 4 {
        return None;
    }
    let jump_thresh = (0.0015 * sample_rate as f64).max(16.0);
    let min_w = 36.0; // PSR >= 6.0
    let mut splits = Vec::new();
    for i in 1..n {
        if weights[i - 1] >= min_w
            && weights[i] >= min_w
            && (lags[i] - lags[i - 1]).abs() >= jump_thresh
        {
            let prev_start = splits.last().copied().unwrap_or(0);
            if i - prev_start >= 2 && n - i >= 2 {
                splits.push(i);
            }
        }
    }
    if splits.is_empty() {
        return None;
    }

    let mut bounds = Vec::with_capacity(splits.len() + 2);
    bounds.push(0usize);
    bounds.extend_from_slice(&splits);
    bounds.push(n);

    // Fit each segment as a line (if >= 3 anchors) or weighted constant (if 2 anchors).
    let mut seg_lines: Vec<(Vec<f64>, Vec<f64>)> = Vec::with_capacity(bounds.len() - 1);
    for w in bounds.windows(2) {
        let lo = w[0];
        let hi = w[1];
        if let Some(line) =
            fit_robust_line(&centers[lo..hi], &lags[lo..hi], &weights[lo..hi], max_pos)
        {
            seg_lines.push(line);
        } else {
            let mut sw = 0.0;
            let mut swy = 0.0;
            for idx in lo..hi {
                sw += weights[idx];
                swy += weights[idx] * lags[idx];
            }
            let c = if sw > 0.0 { swy / sw } else { lags[lo] };
            seg_lines.push((vec![0.0, max_pos], vec![c, c]));
        }
    }

    let mut out_pos = Vec::with_capacity(seg_lines.len() * 2);
    let mut out_lags = Vec::with_capacity(seg_lines.len() * 2);
    out_pos.push(0.0);
    out_lags.push(interp_1d(0.0, &seg_lines[0].0, &seg_lines[0].1));

    for (s_idx, &split) in splits.iter().enumerate() {
        let t_lo = centers[split - 1] as usize;
        let t_hi = centers[split] as usize;
        let mid = 0.5 * (centers[split - 1] + centers[split]);
        let lag_before = interp_1d(mid, &seg_lines[s_idx].0, &seg_lines[s_idx].1);
        let lag_after = interp_1d(mid, &seg_lines[s_idx + 1].0, &seg_lines[s_idx + 1].1);
        let step_pos = localize_step(
            mix,
            reference,
            t_lo,
            t_hi,
            lag_before,
            lag_after,
            sample_rate,
        ) as f64;
        let t_prev = (step_pos - 1.0).max(out_pos.last().copied().unwrap_or(0.0) + 1.0);
        let t_next = t_prev + 1.0;
        out_pos.push(t_prev);
        out_lags.push(interp_1d(t_prev, &seg_lines[s_idx].0, &seg_lines[s_idx].1));
        out_pos.push(t_next);
        out_lags.push(interp_1d(
            t_next,
            &seg_lines[s_idx + 1].0,
            &seg_lines[s_idx + 1].1,
        ));
    }

    let last_line = seg_lines.last()?;
    out_pos.push(max_pos);
    out_lags.push(interp_1d(max_pos, &last_line.0, &last_line.1));
    Some((out_pos, out_lags))
}

fn detect_coherent_wobble(
    centers: &[f64],
    lags: &[f64],
    weights: &[f64],
    line_p: &[f64],
    line_l: &[f64],
) -> bool {
    let mut residuals = Vec::new();
    for i in 0..centers.len() {
        if weights[i] >= 36.0 {
            residuals.push(lags[i] - interp_1d(centers[i], line_p, line_l));
        }
    }
    if residuals.len() < 6 {
        return false;
    }
    let abs_res: Vec<f64> = residuals.iter().map(|v| v.abs()).collect();
    let mad = median_f64(&abs_res);
    if mad < 0.5 {
        return false;
    }
    let mut num = 0.0f64;
    let mut den = 0.0f64;
    for i in 1..residuals.len() {
        num += residuals[i] * residuals[i - 1];
        den += residuals[i] * residuals[i];
    }
    let rho1 = num / (den + 1e-12);
    rho1 >= 0.30
}

/// Refine a coarse/16kHz-tracked lag curve at native sample rate using
/// Hannan-Thomson (ML coherence-weighted) GCC + analytical Sinc-Newton sub-sample maximization.
fn refine_track_native(
    mix: &[&[f32]],
    reference: &[&[f32]],
    sample_rate: u32,
    positions: Vec<f64>,
    lags: Vec<f64>,
    token: &CancellationToken,
) -> Result<(Vec<f64>, Vec<f64>)> {
    let common = mix[0].len().min(reference[0].len());
    let win = (((0.4 * sample_rate as f64) as usize).next_power_of_two()).clamp(2048, 16_384);
    let sub_win = (win / 2).max(1024);
    if common < win + 128 || positions.is_empty() || lags.is_empty() {
        return Ok((positions, lags));
    }

    let half_w = win / 2;
    let max_ref =
        ((NATIVE_REFINE_MAX_LAG_SECONDS * sample_rate as f64).round() as usize).min(sub_win / 4);
    let min_center = half_w + max_ref;
    let max_center = common.saturating_sub(half_w + max_ref);
    if max_center <= min_center + 64 {
        return Ok((positions, lags));
    }

    let n_anchors = (common / (win / 2)).clamp(3, NATIVE_REFINE_ANCHORS);
    let centers: Vec<usize> = (0..n_anchors)
        .map(|i| {
            if n_anchors == 1 {
                (min_center + max_center) / 2
            } else {
                min_center + ((max_center - min_center) * i) / (n_anchors - 1)
            }
        })
        .collect();

    let measured = measure_native_anchors(
        mix,
        reference,
        sample_rate,
        &positions,
        &lags,
        &centers,
        win,
        sub_win,
        max_ref,
        token,
    )?;

    let mut valid_centers = Vec::with_capacity(measured.len());
    let mut valid_lags = Vec::with_capacity(measured.len());
    let mut valid_weights = Vec::with_capacity(measured.len());
    for (c, l, w) in measured {
        valid_centers.push(c);
        valid_lags.push(l);
        valid_weights.push(w);
    }
    if valid_centers.len() < 3 {
        return Ok((positions, lags));
    }

    let max_pos = (mix[0].len().saturating_sub(1)) as f64;
    let Some((line_p, line_l)) =
        fit_robust_line(&valid_centers, &valid_lags, &valid_weights, max_pos)
    else {
        return Ok((positions, lags));
    };
    let res_abs: Vec<f64> = valid_centers
        .iter()
        .zip(valid_lags.iter())
        .map(|(&c, &l)| (l - interp_1d(c, &line_p, &line_l)).abs())
        .collect();
    let mad = median_f64(&res_abs);
    let median_psr = median_f64(&valid_weights).sqrt();
    let strong_direct_line = valid_centers.len() >= 4
        && mad < NATIVE_REFINE_DIRECT_MAD
        && median_psr >= NATIVE_REFINE_DIRECT_PSR;
    let nonlinear = positions.len() > 2 && mad >= 0.25 && !strong_direct_line;

    // Build optional nonlinear native candidates only when the global line does not already
    // explain the anchors tightly (zero overhead on constant/linear-drift tracks).
    let mut extra_candidates: Vec<(Vec<f64>, Vec<f64>)> = Vec::new();
    if !strong_direct_line {
        if let Some(pw) = fit_piecewise_linear_drops(
            mix[0],
            reference[0],
            &valid_centers,
            &valid_lags,
            &valid_weights,
            sample_rate,
            max_pos,
        ) {
            extra_candidates.push(pw);
        } else if detect_coherent_wobble(
            &valid_centers,
            &valid_lags,
            &valid_weights,
            &line_p,
            &line_l,
        ) {
            let dense_win =
                (((0.093 * sample_rate as f64) as usize).next_power_of_two()).clamp(1024, 4096);
            let dense_sub = (dense_win / 2).max(1024);
            let dense_max_ref = ((NATIVE_REFINE_MAX_LAG_SECONDS * sample_rate as f64).round()
                as usize)
                .min(dense_sub / 4);
            let d_min = dense_win / 2 + dense_max_ref;
            let d_max = common.saturating_sub(dense_win / 2 + dense_max_ref);
            let step_samples = ((0.125 * sample_rate as f64).round() as usize).max(dense_sub / 2);
            if d_max > d_min + step_samples {
                let raw_n = ((d_max - d_min) / step_samples + 1).clamp(8, 320);
                let dense_centers: Vec<usize> = (0..raw_n)
                    .map(|i| d_min + ((d_max - d_min) * i) / (raw_n - 1))
                    .collect();
                if let Ok(dense_m) = measure_native_anchors(
                    mix,
                    reference,
                    sample_rate,
                    &positions,
                    &lags,
                    &dense_centers,
                    dense_win,
                    dense_sub,
                    dense_max_ref,
                    token,
                ) && dense_m.len() >= 6
                {
                    let d_pos: Vec<f64> = dense_m.iter().map(|v| v.0).collect();
                    let d_lags: Vec<f64> = dense_m.iter().map(|v| v.1).collect();
                    let d_w: Vec<f64> = dense_m.iter().map(|v| v.2).collect();
                    let (lv, sl, sup) = fit_track(&d_lags, &d_w, 0.8);
                    let mut smooth_pos = Vec::with_capacity(d_pos.len() + 2);
                    let mut smooth_lags = Vec::with_capacity(d_pos.len() + 2);
                    let spacing =
                        (d_pos[d_pos.len() - 1] - d_pos[0]) / (d_pos.len() - 1).max(1) as f64;
                    if sup[0] {
                        let off0 = (0.0 - d_pos[0]) / spacing.max(1.0);
                        smooth_pos.push(0.0);
                        smooth_lags.push(lv[0] + sl[0] * off0.clamp(-1.0, 0.0));
                    }
                    for i in 0..d_pos.len() {
                        if sup[i] {
                            smooth_pos.push(d_pos[i]);
                            smooth_lags.push(lv[i]);
                        }
                    }
                    let last_i = d_pos.len() - 1;
                    if sup[last_i] {
                        let off_end = (max_pos - d_pos[last_i]) / spacing.max(1.0);
                        smooth_pos.push(max_pos);
                        smooth_lags.push(lv[last_i] + sl[last_i] * off_end.clamp(0.0, 1.0));
                    }
                    if smooth_pos.len() >= 4 {
                        extra_candidates.push((smooth_pos, smooth_lags));
                    }
                }
            }
        }
    }

    let line_candidate = (line_p, line_l);

    // Safety gate: verify refined track preserves or improves coherent explained share
    // across native anchor windows (guards multipath polarity cancellation scenes).
    // Evaluate near the canceller's analysis window (~64 ms) using stereo-averaged audio
    // so direct-path alignment is not penalized against a reflection-centroid coarse track.
    let n_fft = (((0.064 * sample_rate as f64) as usize).next_power_of_two()).clamp(512, 4096);
    let hop = n_fft / 4;
    let eval_len = (win / 2).max(2 * n_fft);
    let eval_step = (valid_centers.len() / 6).max(1);
    let mut coarse_sum = 0.0f64;
    let mut line_sum = 0.0f64;
    let mut extra_sums = vec![0.0f64; extra_candidates.len()];
    let mut eval_cnt = 0usize;

    let mix_ch = mix.len().min(2);
    let ref_ch = reference.len().min(2);
    let ref_len = reference[0].len();
    for idx in (0..valid_centers.len()).step_by(eval_step) {
        let c = valid_centers[idx] as usize;
        let m_start = c.saturating_sub(eval_len / 2);
        if m_start + eval_len > mix[0].len() {
            continue;
        }
        let mut mix_seg = vec![0.0f64; eval_len];
        let inv_m = 1.0 / mix_ch as f64;
        for ch in &mix[..mix_ch] {
            for (dst, &v) in mix_seg.iter_mut().zip(&ch[m_start..m_start + eval_len]) {
                *dst += v as f64 * inv_m;
            }
        }
        let (m_spec, mf, bins) = stft_f64(&mix_seg, n_fft, hop);
        let m_energy: f64 = m_spec.iter().map(|v| v.norm_sqr()).sum();
        if m_energy <= 1e-20 || mf == 0 || bins == 0 {
            continue;
        }
        let eval_one = |p: &[f64], l: &[f64]| -> f64 {
            let mut src = Vec::with_capacity(eval_len);
            let mut min_s = f64::INFINITY;
            let mut max_s = f64::NEG_INFINITY;
            for d in m_start..m_start + eval_len {
                let s = d as f64 - interp_1d(d as f64, p, l);
                if s < min_s {
                    min_s = s;
                }
                if s > max_s {
                    max_s = s;
                }
                src.push(s);
            }
            let lo = (min_s.floor() as isize - SINC_RADIUS as isize - 1).max(0) as usize;
            let hi =
                ((max_s.ceil() as isize + SINC_RADIUS as isize + 2).max(0) as usize).min(ref_len);
            if hi <= lo {
                return 0.0;
            }
            let mut ref_local = vec![0.0f64; hi - lo];
            let inv_r = 1.0 / ref_ch as f64;
            for ch in &reference[..ref_ch] {
                for (dst, &v) in ref_local.iter_mut().zip(&ch[lo..hi]) {
                    *dst += v as f64 * inv_r;
                }
            }
            for s in &mut src {
                *s -= lo as f64;
            }
            let aligned_seg = kaiser_sinc_sample_f64(&ref_local, &src);
            let (r_spec, rf, _) = stft_f64(&aligned_seg, n_fft, hop);
            let frames = mf.min(rf);
            let mut cross = vec![Complex64::new(0.0, 0.0); bins];
            let mut rp = vec![0.0f64; bins];
            for f in 0..frames {
                let base = f * bins;
                for b in 0..bins {
                    cross[b] += m_spec[base + b].conj() * r_spec[base + b];
                    rp[b] += r_spec[base + b].norm_sqr();
                }
            }
            share_from_sums(&cross, &rp, m_energy)
        };
        coarse_sum += eval_one(&positions, &lags);
        line_sum += eval_one(&line_candidate.0, &line_candidate.1);
        for (ei, cand) in extra_candidates.iter().enumerate() {
            extra_sums[ei] += eval_one(&cand.0, &cand.1);
        }
        eval_cnt += 1;
    }

    if eval_cnt == 0 {
        return Ok((positions, lags));
    }

    // Check if a nonlinear native candidate (piecewise micro-drop or smooth wobble) clearly
    // beats both the coarse track and the global linear fit.
    let margin = 0.002 * eval_cnt as f64;
    if let Some((best_ei, &best_esum)) = extra_sums
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        && best_esum > coarse_sum + margin
        && best_esum > line_sum + margin
    {
        return Ok(extra_candidates.swap_remove(best_ei));
    }

    // Accept a razor-sharp direct-path linear clock fit (high PSR, sub-sample MAD) unless
    // coherent share collapses (multipath polarity cancellation); otherwise require parity/gain.
    let accept_line = if strong_direct_line {
        line_sum >= 0.92 * coarse_sum
    } else if nonlinear {
        line_sum > coarse_sum + margin
    } else {
        line_sum >= coarse_sum - 1e-5
    };
    if accept_line {
        Ok(line_candidate)
    } else {
        Ok((positions, lags))
    }
}

fn rate_corrected_from_proxies(
    mix_proxy: &[f64],
    ref_proxy: &[f64],
    proxy_rate: u32,
    mix: &[&[f32]],
    reference: &[&[f32]],
    sample_rate: u32,
    token: &CancellationToken,
) -> Result<Option<Vec<Vec<f32>>>> {
    let rate_proxy = RATE_PROXY_RATE.min(sample_rate);
    let (mix_p, ref_p) = if proxy_rate == rate_proxy * 4 {
        let max_proxy = ((proxy_rate as f64 * RATE_SEARCH_SECONDS).round() as usize)
            .min(mix_proxy.len())
            .min(ref_proxy.len());
        rayon::join(
            || decimate_4x_f64(&mix_proxy[..max_proxy]),
            || decimate_4x_f64(&ref_proxy[..max_proxy]),
        )
    } else {
        let common = mix[0]
            .len()
            .min(reference[0].len())
            .min((sample_rate as f64 * RATE_SEARCH_SECONDS).round() as usize);
        let (mix_res, ref_res) = rayon::join(
            || proxy_mono(mix, common, sample_rate, rate_proxy),
            || proxy_mono(reference, common, sample_rate, rate_proxy),
        );
        (mix_res?, ref_res?)
    };
    let Some(estimate) = estimate_rate(&mix_p, &ref_p, rate_proxy, token)? else {
        return Ok(None);
    };
    if !estimate.reliable() {
        return Ok(None);
    }
    let stretched = time_stretch(reference, sample_rate, estimate.ratio, token)?;
    Ok(Some(stretched))
}

/// Median and local-excerpt explained-share summary for placement gating.
pub(crate) fn alignment_score_summary(
    mix: &[&[f32]],
    reference: &[&[f32]],
    sample_rate: u32,
) -> AlignmentScore {
    let zero = AlignmentScore {
        median: 0.0,
        local: 0.0,
    };
    if mix.is_empty() || reference.is_empty() || sample_rate == 0 {
        return zero;
    }
    let length = mix[0].len().min(reference[0].len());
    if length < 64 {
        return zero;
    }
    let rate = PROXY_RATE.min(sample_rate);
    let (mix_res, ref_res) = rayon::join(
        || proxy_mono(mix, length, sample_rate, rate),
        || proxy_mono(reference, length, sample_rate, rate),
    );
    let (Ok(mix_p), Ok(ref_p)) = (mix_res, ref_res) else {
        return zero;
    };
    explained_share_summary(&mix_p, &ref_p, rate, None)
}

/// How much of the stage an aligned stereo reference explains, bin by bin.
pub fn alignment_score(mix: &[&[f32]], reference: &[&[f32]], sample_rate: u32) -> f64 {
    alignment_score_summary(mix, reference, sample_rate).median
}

fn copy_fallback(reference: &[&[f32]], output: &mut [&mut [f32]]) {
    for (c, dst) in output.iter_mut().enumerate() {
        if let Some(src) = reference.get(c) {
            let common = dst.len().min(src.len());
            dst[..common].copy_from_slice(&src[..common]);
            if common < dst.len() {
                dst[common..].fill(0.0);
            }
        } else {
            dst.fill(0.0);
        }
    }
}

/// Align `reference` onto `mix`'s timeline, writing the warped channels directly into `output`
/// (avoiding an intermediate full-track heap copy).
pub fn align_audio_into(
    mix: &[&[f32]],
    reference: &[&[f32]],
    sample_rate: u32,
    token: &CancellationToken,
    detect_speed: bool,
    output: &mut [&mut [f32]],
) -> Result<()> {
    if mix.is_empty() || reference.is_empty() || sample_rate == 0 {
        copy_fallback(reference, output);
        return Ok(());
    }
    token.check()?;
    let mut common = mix[0].len().min(reference[0].len());
    if common < 64 {
        copy_fallback(reference, output);
        return Ok(());
    }

    let proxy_rate = PROXY_RATE.min(sample_rate);
    let (mix_res, ref_res) = rayon::join(
        || proxy_mono(mix, common, sample_rate, proxy_rate),
        || proxy_mono(reference, common, sample_rate, proxy_rate),
    );
    let mut mix_norm = mix_res?;
    let mut ref_norm = ref_res?;

    let stretched_owner: Option<Vec<Vec<f32>>> = if detect_speed {
        rate_corrected_from_proxies(
            &mix_norm,
            &ref_norm,
            proxy_rate,
            mix,
            reference,
            sample_rate,
            token,
        )?
    } else {
        None
    };
    let ref_slices: Vec<&[f32]> = match &stretched_owner {
        Some(v) => v.iter().map(|c| c.as_slice()).collect(),
        None => reference.to_vec(),
    };

    common = mix[0].len().min(ref_slices[0].len());
    if common < 64 {
        copy_fallback(&ref_slices, output);
        return Ok(());
    }

    if stretched_owner.is_some() {
        ref_norm = proxy_mono(&ref_slices, common, sample_rate, proxy_rate)?;
        let target_proxy = ref_norm.len().min(mix_norm.len());
        mix_norm.truncate(target_proxy);
        ref_norm.truncate(target_proxy);
    }

    if !normalize_in_place(&mut mix_norm) || !normalize_in_place(&mut ref_norm) {
        copy_fallback(&ref_slices, output);
        return Ok(());
    }

    let full_check = common.min(sample_rate as usize * 8);
    let mut full_mix = mono_f64(mix, full_check);
    let mut full_ref = mono_f64(&ref_slices, full_check);
    if !normalize_in_place(&mut full_mix) || !normalize_in_place(&mut full_ref) {
        copy_fallback(&ref_slices, output);
        return Ok(());
    }

    let max_lag = (sample_rate as usize * 20).min(full_check.saturating_sub(1));
    let near_limit = (sample_rate as usize / 2).min(max_lag);

    let mut lag_samples = spectral_flux_lag(mix, &ref_slices, sample_rate, 20.0);
    if lag_samples.is_none() {
        lag_samples = gcc_phat_lag(&full_mix, &full_ref, sample_rate, near_limit);
        if let Some(lag) = lag_samples
            && lag.abs() >= 0.95 * near_limit as f64
        {
            lag_samples = gcc_phat_lag(&full_mix, &full_ref, sample_rate, max_lag);
        }
    }
    if lag_samples.is_none() {
        lag_samples = raw_lag(&full_mix, &full_ref, max_lag);
    }
    drop(full_mix);
    drop(full_ref);
    let Some(lag_samples) = lag_samples else {
        copy_fallback(&ref_slices, output);
        return Ok(());
    };

    let scale = sample_rate as f64 / proxy_rate as f64;
    let (pos, lags) = local_track(&mix_norm, &ref_norm, proxy_rate, lag_samples / scale);
    let (pos, lags) = chosen_track(&mix_norm, &ref_norm, proxy_rate, pos, lags, token)?;
    drop(mix_norm);
    drop(ref_norm);
    token.check()?;

    let scaled_pos: Vec<f64> = pos.iter().map(|&p| p * scale).collect();
    let scaled_lags: Vec<f64> = lags.iter().map(|&l| l * scale).collect();
    let (refined_pos, refined_lags) = refine_track_native(
        mix,
        &ref_slices,
        sample_rate,
        scaled_pos,
        scaled_lags,
        token,
    )?;
    let target_len = output
        .first()
        .map(|s| s.len())
        .unwrap_or(0)
        .min(mix[0].len());
    warp_into(
        &ref_slices,
        &refined_pos,
        &refined_lags,
        target_len,
        token,
        output,
    )
}

/// Align `reference` onto `mix`'s timeline (optional tempo correction, coarse lag,
/// 16 kHz local drift tracking + bisquare LOWESS, 32 ms narrowband line candidate,
/// and 8192-phase Lanczos-3 warp).
pub fn align_audio(
    mix: &[&[f32]],
    reference: &[&[f32]],
    sample_rate: u32,
    token: &CancellationToken,
    detect_speed: bool,
) -> Result<Vec<Vec<f32>>> {
    if mix.is_empty() || reference.is_empty() || sample_rate == 0 {
        return Ok(reference.iter().map(|c| c.to_vec()).collect());
    }
    let length = mix[0].len();
    let mut owned: Vec<Vec<f32>> = vec![vec![0.0f32; length]; reference.len()];
    let mut slices: Vec<&mut [f32]> = owned.iter_mut().map(|v| v.as_mut_slice()).collect();
    align_audio_into(
        mix,
        reference,
        sample_rate,
        token,
        detect_speed,
        &mut slices,
    )?;
    Ok(owned)
}

#[cfg(test)]
mod tests {
    use std::f64::consts::PI;

    use super::{align_audio, gcc_phat_lag};
    use crate::shared::progress::CancellationToken;

    fn synth_broadband(seed: u64, len: usize, sr: u32, tones: &[f64]) -> Vec<f32> {
        let mut s = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407)
            | 1;
        let mut next = || -> f64 {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            ((s >> 11) as f64) / ((1u64 << 53) as f64)
        };
        let mut out = vec![0.0f64; len];
        let phases: Vec<f64> = tones.iter().map(|_| next() * 2.0 * PI).collect();
        let scale = 0.6 / tones.len().max(1) as f64;
        for (i, slot) in out.iter_mut().enumerate() {
            let t = i as f64 / sr as f64;
            let mut v = 0.0;
            for (&f, &p) in tones.iter().zip(phases.iter()) {
                v += scale * (2.0 * PI * f * t + p).sin();
            }
            *slot = 0.7 * v + 0.25 * (next() * 2.0 - 1.0);
        }
        out.into_iter().map(|v| v as f32).collect()
    }

    fn corr_f32(a: &[f32], b: &[f32]) -> f64 {
        let mut dot = 0.0f64;
        let mut na = 0.0f64;
        let mut nb = 0.0f64;
        for (&x, &y) in a.iter().zip(b.iter()) {
            let xf = x as f64;
            let yf = y as f64;
            dot += xf * yf;
            na += xf * xf;
            nb += yf * yf;
        }
        dot / ((na * nb).sqrt() + 1e-20)
    }

    #[test]
    fn align_tracks_handheld_delay_wobble() {
        let sr = 44_100u32;
        let len = (sr as usize) * 10;
        let r0 = synth_broadband(904, len, sr, &[110.0, 440.0, 1760.0, 5000.0]);
        let r1 = synth_broadband(905, len, sr, &[98.0, 392.0, 1568.0, 4500.0]);
        let live = synth_broadband(906, len, sr, &[431.0, 862.0, 1293.0]);
        let amp_samples = 0.00035 * sr as f64; // ±0.35 ms @ 0.2 Hz
        let mut acc0 = vec![0.0f32; len];
        let mut acc1 = vec![0.0f32; len];
        for i in 0..len {
            let t = i as f64 / sr as f64;
            let d = amp_samples * (2.0 * PI * 0.2 * t).sin();
            let pos = (i as f64 - d).clamp(0.0, (len - 2) as f64);
            let idx = pos.floor() as usize;
            let frac = (pos - idx as f64) as f32;
            acc0[i] = r0[idx] * (1.0 - frac) + r0[idx + 1] * frac;
            acc1[i] = r1[idx] * (1.0 - frac) + r1[idx + 1] * frac;
        }
        let mix0: Vec<f32> = (0..len).map(|i| 0.25 * live[i] + 0.85 * acc0[i]).collect();
        let mix1: Vec<f32> = (0..len).map(|i| 0.25 * live[i] + 0.80 * acc1[i]).collect();

        let token = CancellationToken::new();
        let aligned =
            align_audio(&[&mix0, &mix1], &[&r0, &r1], sr, &token, false).expect("align ok");
        let s0 = sr as usize;
        let e0 = len - sr as usize;
        let raw_c = corr_f32(&r0[s0..e0], &acc0[s0..e0]);
        let aln_c = corr_f32(&aligned[0][s0..e0], &acc0[s0..e0]);
        assert!(
            aln_c > 0.95 && aln_c > raw_c + 0.30,
            "wobble alignment failed: raw_corr={raw_c:.4}, aligned_corr={aln_c:.4}"
        );
    }

    #[test]
    fn align_recovers_stream_micro_drop() {
        let sr = 44_100u32;
        let len = (sr as usize) * 10;
        let r0 = synth_broadband(711, len, sr, &[110.0, 220.0, 440.0, 880.0]);
        let r1 = synth_broadband(712, len, sr, &[98.0, 196.0, 392.0, 784.0]);
        let live = synth_broadband(713, len, sr, &[431.0, 862.0, 1293.0]);
        let drop_at = len / 2;
        let drop_samples = (0.020 * sr as f64).round() as usize; // 20 ms micro-drop

        let mut acc0 = vec![0.0f32; len];
        let mut acc1 = vec![0.0f32; len];
        for i in 0..len {
            let src = if i < drop_at { i } else { i + drop_samples };
            if src < len {
                acc0[i] = r0[src];
                acc1[i] = r1[src];
            }
        }
        let mix0: Vec<f32> = (0..len).map(|i| 0.20 * live[i] + 0.85 * acc0[i]).collect();
        let mix1: Vec<f32> = (0..len).map(|i| 0.20 * live[i] + 0.80 * acc1[i]).collect();

        let token = CancellationToken::new();
        let aligned =
            align_audio(&[&mix0, &mix1], &[&r0, &r1], sr, &token, false).expect("align ok");

        let pre_c = corr_f32(
            &aligned[0][sr as usize..drop_at - sr as usize / 2],
            &acc0[sr as usize..drop_at - sr as usize / 2],
        );
        let post_c = corr_f32(
            &aligned[0][drop_at + sr as usize / 2..len - sr as usize],
            &acc0[drop_at + sr as usize / 2..len - sr as usize],
        );
        assert!(
            pre_c > 0.99 && post_c > 0.99,
            "micro-drop alignment failed: pre_corr={pre_c:.4}, post_corr={post_c:.4}"
        );
    }

    #[test]
    fn band_limited_gcc_phat_ignores_ultrasonic_codec_zero_lag_spike() {
        let sr = 48_000u32;
        let len = sr as usize * 2;
        let true_lag = 192usize; // +4.0 ms

        let mut s = 987654321u64;
        let mut base = vec![0.0f64; len];
        for x in &mut base {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            *x = (((s >> 33) as f64) / (u32::MAX as f64 * 0.5) - 1.0) * 0.2;
        }

        // Inject a strong identical >19.5 kHz carrier at lag 0 (simulating Opus 20 ms edge).
        let mut reference = base.clone();
        let mut mix = vec![0.0f64; len];
        for i in 0..len {
            let hf = 0.5 * (2.0 * PI * 20_500.0 * i as f64 / sr as f64).sin()
                + 0.5 * (2.0 * PI * 21_750.0 * i as f64 / sr as f64).sin();
            reference[i] += hf;
            let delayed = if i >= true_lag {
                base[i - true_lag]
            } else {
                0.0
            };
            mix[i] = delayed + hf;
        }

        let est = gcc_phat_lag(&mix, &reference, sr, 2000).expect("lag estimate");
        assert!(
            (est - true_lag as f64).abs() < 1.0,
            "expected true lag {true_lag}, got {est:.2} (hijacked by ultrasonic spike?)"
        );
    }

    #[test]
    fn local_excerpt_score_requires_two_corroborated_excerpts() {
        use super::{local_excerpt_score, median_f64};

        assert_eq!(local_excerpt_score(&[]), 0.0);
        assert!((local_excerpt_score(&[0.05]) - 0.05).abs() < 1e-12);
        // Two excerpts use the median so a single noisy blip cannot carry a short clip.
        assert!((local_excerpt_score(&[0.12, 0.02]) - 0.07).abs() < 1e-12);
        // Single spike in a long clip still fails (< 0.08).
        assert!(
            (local_excerpt_score(&[0.14, 0.036, 0.025, 0.024, 0.022, 0.013]) - 0.036).abs() < 1e-12
        );
        // Two corroborated excerpts pass even when rearranged middle drags median below 0.08.
        let scores = [0.134, 0.029, 0.019, 0.066, 0.064, 0.061, 0.038, 0.097];
        assert!(median_f64(&scores) < 0.08);
        assert!((local_excerpt_score(&scores) - 0.097).abs() < 1e-12);
    }
}
