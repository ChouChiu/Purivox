use std::sync::Arc;

use num_complex::Complex32;

use crate::error::{PurivoxError, Result};
use crate::reference_removal::dsp::spectral::{
    hann_window_f32, hann_window_f64, next_fast_len, plan_c2r_f32, plan_r2c_f32,
};
use crate::shared::progress::CancellationToken;

const WINDOW_SECONDS: f64 = 0.064;
const SEARCH_SECONDS: f64 = 0.0075;
const MINIMUM_RATIO: f64 = 0.25;
const MAXIMUM_RATIO: f64 = 4.0;
const IDENTITY_EPSILON: f64 = 1e-6;

struct CorrWorkspace {
    fft_size: usize,
    bins: usize,
    r2c: Arc<dyn realfft::RealToComplex<f32>>,
    c2r: Arc<dyn realfft::ComplexToReal<f32>>,
    seg_buf: Vec<f32>,
    tgt_buf: Vec<f32>,
    seg_spec: Vec<Complex32>,
    tgt_spec: Vec<Complex32>,
    out_buf: Vec<f32>,
    r2c_scratch: Vec<Complex32>,
    c2r_scratch: Vec<Complex32>,
    cum_sq: Vec<f64>,
    scores: Vec<f64>,
}

impl CorrWorkspace {
    fn new(max_seg_len: usize, window: usize) -> Self {
        let fft_size = next_fast_len((max_seg_len + window).max(2));
        let bins = fft_size / 2 + 1;
        let r2c = plan_r2c_f32(fft_size);
        let c2r = plan_c2r_f32(fft_size);
        let r2c_scratch = r2c.make_scratch_vec();
        let c2r_scratch = c2r.make_scratch_vec();
        Self {
            fft_size,
            bins,
            r2c,
            c2r,
            seg_buf: vec![0.0; fft_size],
            tgt_buf: vec![0.0; fft_size],
            seg_spec: vec![Complex32::new(0.0, 0.0); bins],
            tgt_spec: vec![Complex32::new(0.0, 0.0); bins],
            out_buf: vec![0.0; fft_size],
            r2c_scratch,
            c2r_scratch,
            cum_sq: vec![0.0; max_seg_len + 1],
            scores: vec![0.0; max_seg_len + 1],
        }
    }

    fn accumulate_channel(&mut self, seg_len: usize, window: usize, norm: f64, valid_len: usize) {
        let inv_n = 1.0 / self.fft_size as f64;
        self.tgt_buf[window..].fill(0.0);
        self.seg_buf[seg_len..].fill(0.0);

        let _ = self.r2c.process_with_scratch(
            &mut self.seg_buf,
            &mut self.seg_spec,
            &mut self.r2c_scratch,
        );
        let _ = self.r2c.process_with_scratch(
            &mut self.tgt_buf,
            &mut self.tgt_spec,
            &mut self.r2c_scratch,
        );

        for k in 0..self.bins {
            self.seg_spec[k] *= self.tgt_spec[k];
        }
        self.seg_spec[0].im = 0.0;
        self.seg_spec[self.bins - 1].im = 0.0;

        let _ = self.c2r.process_with_scratch(
            &mut self.seg_spec,
            &mut self.out_buf,
            &mut self.c2r_scratch,
        );

        for i in 0..valid_len {
            let cross = self.out_buf[window - 1 + i] as f64 * inv_n;
            let energy = (self.cum_sq[i + window] - self.cum_sq[i]).max(0.0).sqrt();
            self.scores[i] += cross / (energy * norm + 1e-12);
        }
    }

    fn pick_best(&self, low: usize, valid_len: usize) -> usize {
        let mut best_idx = 0usize;
        let mut best_val = f64::NEG_INFINITY;
        for i in 0..valid_len {
            if self.scores[i] > best_val {
                best_val = self.scores[i];
                best_idx = i;
            }
        }
        low + best_idx
    }

    fn continuation_offset_f32(
        &mut self,
        channels: &[&[f32]],
        frames: usize,
        nominal: usize,
        search: usize,
        window: usize,
        target_start: Option<usize>,
    ) -> usize {
        let max_start = frames.saturating_sub(window);
        let low = nominal.saturating_sub(search);
        let high = (nominal + search).min(max_start);
        if high < low {
            return nominal.min(max_start);
        }
        let Some(tgt_pos) = target_start else {
            return low;
        };
        if high == low {
            return low;
        }
        let seg_len = high + window - low;
        let valid_len = seg_len - window + 1;
        self.scores[..valid_len].fill(0.0);

        for &ch in channels {
            let seg = &ch[low..low + seg_len];
            let tgt = &ch[tgt_pos..tgt_pos + window];

            let mut norm_sq = 0.0f64;
            for i in 0..window {
                let v = tgt[i];
                norm_sq += (v as f64) * (v as f64);
                self.tgt_buf[window - 1 - i] = v;
            }
            let norm = norm_sq.sqrt();

            self.seg_buf[..seg_len].copy_from_slice(seg);
            self.cum_sq[0] = 0.0;
            let mut acc = 0.0f64;
            for (i, &v) in seg.iter().enumerate() {
                acc += (v as f64) * (v as f64);
                self.cum_sq[i + 1] = acc;
            }

            self.accumulate_channel(seg_len, window, norm, valid_len);
        }

        self.pick_best(low, valid_len)
    }

    fn continuation_offset_f64(
        &mut self,
        signal: &[f64],
        frames: usize,
        nominal: usize,
        search: usize,
        window: usize,
        target_start: Option<usize>,
    ) -> usize {
        let max_start = frames.saturating_sub(window);
        let low = nominal.saturating_sub(search);
        let high = (nominal + search).min(max_start);
        if high < low {
            return nominal.min(max_start);
        }
        let Some(tgt_pos) = target_start else {
            return low;
        };
        if high == low {
            return low;
        }
        let seg_len = high + window - low;
        let valid_len = seg_len - window + 1;
        self.scores[..valid_len].fill(0.0);

        let seg = &signal[low..low + seg_len];
        let tgt = &signal[tgt_pos..tgt_pos + window];

        let mut norm_sq = 0.0f64;
        for i in 0..window {
            let v = tgt[i];
            norm_sq += v * v;
            self.tgt_buf[window - 1 - i] = v as f32;
        }
        let norm = norm_sq.sqrt();

        self.cum_sq[0] = 0.0;
        let mut acc = 0.0f64;
        for (i, &v) in seg.iter().enumerate() {
            self.seg_buf[i] = v as f32;
            acc += v * v;
            self.cum_sq[i + 1] = acc;
        }

        self.accumulate_channel(seg_len, window, norm, valid_len);
        self.pick_best(low, valid_len)
    }
}

fn validate_stretch(sample_rate: u32, ratio: f64) -> Result<()> {
    if sample_rate == 0 || !ratio.is_finite() || ratio <= 0.0 {
        return Err(PurivoxError::InvalidArgument(
            "time stretch needs a positive sample rate and ratio".into(),
        ));
    }
    if !(MINIMUM_RATIO..=MAXIMUM_RATIO).contains(&ratio) {
        return Err(PurivoxError::InvalidArgument(format!(
            "time stretch ratio must be within [{MINIMUM_RATIO}, {MAXIMUM_RATIO}]"
        )));
    }
    Ok(())
}

/// Pitch-preserving WSOLA time stretch on multi-channel `f32` audio (stereo-linked correlation).
pub fn time_stretch(
    channels: &[&[f32]],
    sample_rate: u32,
    ratio: f64,
    token: &CancellationToken,
) -> Result<Vec<Vec<f32>>> {
    validate_stretch(sample_rate, ratio)?;
    if channels.is_empty() {
        return Ok(Vec::new());
    }
    let frames = channels[0].len();
    for ch in channels {
        if ch.len() != frames {
            return Err(PurivoxError::InvalidArgument(
                "all channels must have the same length".into(),
            ));
        }
    }
    let window = ((WINDOW_SECONDS * sample_rate as f64).round() as usize).max(2);
    if (ratio - 1.0).abs() < IDENTITY_EPSILON || frames < 4 * window {
        return Ok(channels.iter().map(|c| c.to_vec()).collect());
    }
    token.check()?;

    let hop = window / 2;
    let advance = hop as f64 / ratio;
    let search = ((SEARCH_SECONDS * sample_rate as f64).round() as usize).max(1);
    let length = (frames as f64 * ratio).round() as usize;

    let mut output: Vec<Vec<f32>> = (0..channels.len())
        .map(|_| vec![0.0f32; length + window])
        .collect();
    let mut weight = vec![0.0f32; length + window];
    let taper = hann_window_f32(window);

    let max_seg_len = 2 * search + window;
    let mut ws = CorrWorkspace::new(max_seg_len, window);
    let mut target_start: Option<usize> = None;

    let mut position = 0.0f64;
    let mut index = 0usize;
    loop {
        let start = index * hop;
        if start >= length {
            break;
        }
        if index.is_multiple_of(32) {
            token.check()?;
        }
        let nominal = position.round().max(0.0) as usize;
        let offset =
            ws.continuation_offset_f32(channels, frames, nominal, search, window, target_start);
        for c in 0..channels.len() {
            let src = &channels[c][offset..offset + window];
            let dst = &mut output[c][start..start + window];
            for k in 0..window {
                dst[k] += src[k] * taper[k];
            }
        }
        let w_dst = &mut weight[start..start + window];
        for k in 0..window {
            w_dst[k] += taper[k];
        }
        let following = offset + hop;
        if following + window <= frames {
            target_start = Some(following);
        }
        position += advance;
        index += 1;
    }

    for i in 0..length {
        let w = weight[i];
        if w > 1e-8 {
            let inv = 1.0 / w;
            for ch in &mut output {
                ch[i] *= inv;
            }
        }
    }
    for ch in &mut output {
        ch.truncate(length);
    }
    Ok(output)
}

/// Pitch-preserving WSOLA time stretch on mono `f64` proxy signal.
pub fn time_stretch_mono_f64(
    signal: &[f64],
    sample_rate: u32,
    ratio: f64,
    token: &CancellationToken,
) -> Result<Vec<f64>> {
    validate_stretch(sample_rate, ratio)?;
    let frames = signal.len();
    let window = ((WINDOW_SECONDS * sample_rate as f64).round() as usize).max(2);
    if (ratio - 1.0).abs() < IDENTITY_EPSILON || frames < 4 * window {
        return Ok(signal.to_vec());
    }
    token.check()?;

    let hop = window / 2;
    let advance = hop as f64 / ratio;
    let search = ((SEARCH_SECONDS * sample_rate as f64).round() as usize).max(1);
    let length = (frames as f64 * ratio).round() as usize;

    let mut output = vec![0.0f64; length + window];
    let mut weight = vec![0.0f64; length + window];
    let taper = hann_window_f64(window);

    let max_seg_len = 2 * search + window;
    let mut ws = CorrWorkspace::new(max_seg_len, window);
    let mut target_start: Option<usize> = None;

    let mut position = 0.0f64;
    let mut index = 0usize;
    loop {
        let start = index * hop;
        if start >= length {
            break;
        }
        if index.is_multiple_of(32) {
            token.check()?;
        }
        let nominal = position.round().max(0.0) as usize;
        let offset =
            ws.continuation_offset_f64(signal, frames, nominal, search, window, target_start);
        let src = &signal[offset..offset + window];
        let dst = &mut output[start..start + window];
        let w_dst = &mut weight[start..start + window];
        for k in 0..window {
            dst[k] += src[k] * taper[k];
            w_dst[k] += taper[k];
        }
        let following = offset + hop;
        if following + window <= frames {
            target_start = Some(following);
        }
        position += advance;
        index += 1;
    }

    for i in 0..length {
        let w = weight[i];
        if w > 1e-8 {
            output[i] /= w;
        }
    }
    output.truncate(length);
    Ok(output)
}
