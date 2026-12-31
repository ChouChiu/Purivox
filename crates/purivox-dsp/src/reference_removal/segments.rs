//! Recover piecewise source positions without dragging an offset through a cut.

use std::sync::{Arc, OnceLock};

use num_complex::Complex32;
use realfft::{ComplexToReal, RealToComplex};

use crate::error::Result;
use crate::reference_removal::dsp::spectral::{next_fast_len, plan_c2r_f32, plan_r2c_f32, stft};
use crate::reference_removal::fingerprints::{
    CorrelationScratch, normalized_correlation_window, stage_spectra,
};
use crate::shared::progress::CancellationToken;

const WINDOW_SECONDS: f64 = 4.0;
const STEP_SECONDS: f64 = 1.0;
pub const DEFAULT_MINIMUM_SCORE: f64 = 0.4;
const SWITCH_COST: f64 = 0.8;
const MAX_POSITIONS: usize = 32;
const NARROWBAND_FFT_SECONDS: f64 = 0.064;
const NARROWBAND_MINIMUM: f64 = 0.02;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub offset: f64,
    pub confidence: f64,
}

/// Find local maxima separated by at least `distance` (matches `scipy.signal.find_peaks`).
pub(crate) fn find_peaks_with_distance(values: &[f64], distance: usize) -> Vec<usize> {
    let n = values.len();
    if n < 3 {
        return Vec::new();
    }
    let mut peaks = Vec::new();
    let mut i = 1usize;
    while i < n - 1 {
        if values[i - 1] < values[i] {
            let mut ahead = i + 1;
            while ahead < n - 1 && values[ahead] == values[i] {
                ahead += 1;
            }
            if values[ahead] < values[i] {
                peaks.push((i + ahead - 1) / 2);
                i = ahead;
                continue;
            }
        }
        i += 1;
    }

    let dist = distance.max(1);
    if dist <= 1 || peaks.len() <= 1 {
        return peaks;
    }

    let mut order: Vec<usize> = (0..peaks.len()).collect();
    order.sort_by(|&a, &b| {
        values[peaks[b]]
            .total_cmp(&values[peaks[a]])
            .then_with(|| peaks[a].cmp(&peaks[b]))
    });

    let mut keep = vec![true; peaks.len()];
    for &idx in &order {
        if !keep[idx] {
            continue;
        }
        let pos = peaks[idx];
        // Suppress neighbors to the left
        let mut j = idx;
        while j > 0 {
            j -= 1;
            if pos - peaks[j] < dist {
                keep[j] = false;
            } else {
                break;
            }
        }
        // Suppress neighbors to the right
        let mut j = idx + 1;
        while j < peaks.len() {
            if peaks[j] - pos < dist {
                keep[j] = false;
            } else {
                break;
            }
            j += 1;
        }
    }

    peaks
        .into_iter()
        .enumerate()
        .filter_map(|(i, p)| if keep[i] { Some(p) } else { None })
        .collect()
}

fn uniform_filter1d_nearest(input: &[f64], size: usize) -> Vec<f64> {
    let n = input.len();
    if n == 0 || size <= 1 {
        return input.to_vec();
    }
    let left = (size / 2) as isize;
    let right = (size - 1) as isize - left;
    let left_u = left as usize;
    let right_u = right as usize;
    let inv = 1.0 / size as f64;
    let clamp = |idx: isize| idx.clamp(0, (n - 1) as isize) as usize;

    let mut out = vec![0.0f64; n];
    let mut acc = 0.0;
    for k in -left..=right {
        acc += input[clamp(k)];
    }
    out[0] = acc * inv;

    let left_end = (left_u + 1).min(n);
    for i in 1..left_end {
        acc += input[clamp(i as isize + right)] - input[clamp(i as isize - 1 - left)];
        out[i] = acc * inv;
    }

    let right_start = n.saturating_sub(right_u).max(left_end);
    for i in left_end..right_start {
        acc += input[i + right_u] - input[i - 1 - left_u];
        out[i] = acc * inv;
    }

    for i in right_start..n {
        acc += input[clamp(i as isize + right)] - input[clamp(i as isize - 1 - left)];
        out[i] = acc * inv;
    }
    out
}

pub(crate) fn median_f64(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.total_cmp(b));
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        values[mid]
    } else {
        0.5 * (values[mid - 1] + values[mid])
    }
}

fn positions(mut hits: Vec<(isize, f64)>, tolerance: isize) -> Vec<isize> {
    hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let mut clusters: Vec<Vec<(isize, f64)>> = Vec::new();
    for hit in hits {
        if let Some(last) = clusters.last_mut()
            && hit.0 - last[0].0 <= 2 * tolerance
        {
            last.push(hit);
            continue;
        }
        clusters.push(vec![hit]);
    }

    let mut ranked: Vec<Vec<(isize, f64)>> =
        clusters.into_iter().filter(|g| g.len() >= 2).collect();
    ranked.sort_by(|a, b| {
        let sa: f64 = a.iter().map(|h| h.1).sum();
        let sb: f64 = b.iter().map(|h| h.1).sum();
        sb.total_cmp(&sa)
    });

    ranked
        .into_iter()
        .take(MAX_POSITIONS)
        .map(|g| {
            let mut vals: Vec<f64> = g.iter().map(|h| h.0 as f64).collect();
            median_f64(&mut vals).round() as isize
        })
        .collect()
}

fn viterbi_path(
    emissions: &[f64],
    steps: usize,
    states: usize,
    token: &CancellationToken,
) -> Result<Vec<usize>> {
    let mut scores = emissions[..states].to_vec();
    let mut next_scores = vec![0.0f64; states];
    let mut back = vec![0usize; steps * states];
    let gap_state = states - 1;

    for index in 1..steps {
        token.check()?;
        let mut best = 0usize;
        let mut best_val = scores[0];
        for s in 1..states {
            if scores[s] > best_val {
                best_val = scores[s];
                best = s;
            }
        }
        let switch = best_val - SWITCH_COST;
        let from_gap = scores[gap_state] - 0.1;

        let row = &emissions[index * states..(index + 1) * states];
        let back_row = &mut back[index * states..(index + 1) * states];

        for s in 0..gap_state {
            let (mut prev, mut upd) = if scores[s] >= switch {
                (s, scores[s])
            } else {
                (best, switch)
            };
            if from_gap > upd {
                prev = gap_state;
                upd = from_gap;
            }
            back_row[s] = prev;
            next_scores[s] = upd + row[s];
        }

        if best_val - 0.1 > scores[gap_state] {
            back_row[gap_state] = best;
            next_scores[gap_state] = (best_val - 0.1) + row[gap_state];
        } else {
            back_row[gap_state] = gap_state;
            next_scores[gap_state] = scores[gap_state] + row[gap_state];
        }
        std::mem::swap(&mut scores, &mut next_scores);
    }

    let mut path = vec![0usize; steps];
    let mut last_best = 0usize;
    let mut last_val = scores[0];
    for s in 1..states {
        if scores[s] > last_val {
            last_val = scores[s];
            last_best = s;
        }
    }
    path[steps - 1] = last_best;
    for index in (1..steps).rev() {
        path[index - 1] = back[index * states + path[index]];
    }
    Ok(path)
}

pub(crate) struct DiffCache {
    size: usize,
    diff: Vec<f32>,
    cum_energy: Vec<f64>,
}

impl DiffCache {
    pub(crate) fn build(proxy: &[f64]) -> Self {
        let size = proxy.len();
        if size < 2 {
            return Self {
                size,
                diff: Vec::new(),
                cum_energy: vec![0.0],
            };
        }
        let mut diff = Vec::with_capacity(size - 1);
        let mut cum_energy = Vec::with_capacity(size);
        cum_energy.push(0.0);
        let mut acc = 0.0;
        for w in proxy.windows(2) {
            let d = w[1] - w[0];
            diff.push(d as f32);
            acc += d * d;
            cum_energy.push(acc);
        }
        Self {
            size,
            diff,
            cum_energy,
        }
    }
}

pub(crate) struct NarrowbandCache {
    size: usize,
    n_fft: usize,
    step: usize,
    frames: usize,
    bins: usize,
    spec: Vec<Complex32>,
    even_power_cum: Vec<f64>,
    odd_power_cum: Vec<f64>,
}

impl NarrowbandCache {
    pub(crate) fn build(proxy: &[f64], rate: u32) -> Self {
        let log2_fft = ((NARROWBAND_FFT_SECONDS * rate as f64).max(64.0))
            .log2()
            .round() as u32;
        let n_fft = 1usize << log2_fft.max(6);
        let step = (n_fft / 4).max(1);
        let proxy_f32: Vec<f32> = proxy.iter().map(|&v| v as f32).collect();
        let (spec, frames, bins) = stft(&proxy_f32, n_fft, step);

        let even_count = frames.div_ceil(2);
        let odd_count = frames / 2;
        let mut even_power_cum = vec![0.0f64; (even_count + 1) * bins];
        let mut odd_power_cum = vec![0.0f64; (odd_count + 1) * bins];

        for e in 0..even_count {
            let f = 2 * e;
            for b in 0..bins {
                let c = spec[f * bins + b];
                let p = (c.re as f64) * (c.re as f64) + (c.im as f64) * (c.im as f64);
                even_power_cum[(e + 1) * bins + b] = even_power_cum[e * bins + b] + p;
            }
        }
        for o in 0..odd_count {
            let f = 2 * o + 1;
            for b in 0..bins {
                let c = spec[f * bins + b];
                let p = (c.re as f64) * (c.re as f64) + (c.im as f64) * (c.im as f64);
                odd_power_cum[(o + 1) * bins + b] = odd_power_cum[o * bins + b] + p;
            }
        }

        Self {
            size: proxy.len(),
            n_fft,
            step,
            frames,
            bins,
            spec,
            even_power_cum,
            odd_power_cum,
        }
    }
}

fn narrowband_score_cached(
    stage_nb: &NarrowbandCache,
    source_nb: &NarrowbandCache,
    start: isize,
    source_start: isize,
    width: usize,
    rate: u32,
    search_seconds: f64,
) -> f64 {
    let n_fft = stage_nb.n_fft;
    let step = stage_nb.step;
    let bins = stage_nb.bins;
    let reach_steps = (search_seconds * rate as f64 / step as f64).round() as isize;
    let reach = reach_steps * step as isize;

    let s0 = start.max(0) as usize;
    let s1 = (start + width as isize).min(stage_nb.size as isize).max(0) as usize;
    if s1 <= s0 {
        return 0.0;
    }
    let left_len = s1 - s0;
    let low = (source_start - reach).max(0) as usize;
    let high = (source_start + width as isize + reach)
        .min(source_nb.size as isize)
        .max(0) as usize;
    if high <= low {
        return 0.0;
    }
    let right_len = high - low;
    if left_len < 2 * n_fft || right_len < left_len {
        return 0.0;
    }

    let f_stage = (s0 as f64 / step as f64).round() as usize;
    let f_low = (low as f64 / step as f64).round() as usize;
    let steps = (2 * reach_steps + 1).max(1) as usize;
    let target_frames = left_len / (2 * step) + 1;

    if stage_nb.frames <= f_stage || source_nb.frames < f_low + steps {
        return 0.0;
    }
    let max_stage_frames = (stage_nb.frames - 1 - f_stage) / 2 + 1;
    let max_src_frames = (source_nb.frames - 1 - f_low - (steps - 1)) / 2 + 1;
    let frames = target_frames.min(max_stage_frames).min(max_src_frames);
    if frames < 4 {
        return 0.0;
    }

    let mut left_energy = 0.0f64;
    for f in 0..frames {
        let row = &stage_nb.spec[(f_stage + 2 * f) * bins..(f_stage + 2 * f + 1) * bins];
        for c in row {
            left_energy += (c.re as f64) * (c.re as f64) + (c.im as f64) * (c.im as f64);
        }
    }
    if left_energy <= 1e-20 {
        return 0.0;
    }

    let mut best_score = 0.0f64;
    let mut ref_power = vec![0.0f64; bins];
    let mut cross_re = vec![0.0f64; bins];
    let mut cross_im = vec![0.0f64; bins];
    for l in 0..steps {
        let lag_f = f_low + l;
        let idx = lag_f >> 1;
        let cum = if (lag_f & 1) == 0 {
            &source_nb.even_power_cum
        } else {
            &source_nb.odd_power_cum
        };
        let mut mean_ref = 0.0f64;
        let hi_row = &cum[(idx + frames) * bins..(idx + frames + 1) * bins];
        let lo_row = &cum[idx * bins..(idx + 1) * bins];
        for b in 0..bins {
            let p = (hi_row[b] - lo_row[b]).max(0.0);
            ref_power[b] = p;
            mean_ref += p;
        }
        let loading = 2e-4 * (mean_ref / bins as f64) + 1e-20;

        cross_re.fill(0.0);
        cross_im.fill(0.0);
        for f in 0..frames {
            let l_row = &stage_nb.spec[(f_stage + 2 * f) * bins..(f_stage + 2 * f + 1) * bins];
            let r_row = &source_nb.spec[(lag_f + 2 * f) * bins..(lag_f + 2 * f + 1) * bins];
            for b in 0..bins {
                let lc = l_row[b];
                let rc = r_row[b];
                // conj(lc) * rc
                let lre = lc.re as f64;
                let lim = lc.im as f64;
                let rre = rc.re as f64;
                let rim = rc.im as f64;
                cross_re[b] += lre * rre + lim * rim;
                cross_im[b] += lre * rim - lim * rre;
            }
        }
        let mut score_sum = 0.0f64;
        for b in 0..bins {
            let cross_power = cross_re[b] * cross_re[b] + cross_im[b] * cross_im[b];
            score_sum += cross_power / (ref_power[b] + loading);
        }
        let s = score_sum / left_energy;
        if s > best_score {
            best_score = s;
        }
    }
    best_score
}

/// Per-bin STFT coherence over a window, tolerant to hall phase scrambling.
pub fn narrowband_score(
    stage: &[f64],
    source: &[f64],
    start: isize,
    source_start: isize,
    width: usize,
    rate: u32,
    search_seconds: f64,
) -> f64 {
    let log2_fft = ((NARROWBAND_FFT_SECONDS * rate as f64).max(64.0))
        .log2()
        .round() as u32;
    let n_fft = 1usize << log2_fft.max(6);
    let step = (n_fft / 4).max(1);
    let reach_steps = (search_seconds * rate as f64 / step as f64).round() as isize;
    let reach = reach_steps * step as isize;

    let s0 = start.max(0) as usize;
    let s1 = (start + width as isize).min(stage.len() as isize).max(0) as usize;
    if s1 <= s0 {
        return 0.0;
    }
    let low = (source_start - reach).max(0) as usize;
    let high = (source_start + width as isize + reach)
        .min(source.len() as isize)
        .max(0) as usize;
    if high <= low {
        return 0.0;
    }
    let left_len = s1 - s0;
    let right_len = high - low;
    if left_len < 2 * n_fft || right_len < left_len {
        return 0.0;
    }

    let left_f32: Vec<f32> = stage[s0..s1].iter().map(|&v| v as f32).collect();
    let right_f32: Vec<f32> = source[low..high].iter().map(|&v| v as f32).collect();
    let (left_spec, left_frames, bins) = stft(&left_f32, n_fft, 2 * step);
    let (span_spec, span_frames, span_bins) = stft(&right_f32, n_fft, step);
    if bins == 0 || bins != span_bins {
        return 0.0;
    }

    let steps = (2 * reach_steps + 1).max(1) as usize;
    if span_frames < steps {
        return 0.0;
    }
    let frames = left_frames.min((span_frames - 1 - (steps - 1)) / 2 + 1);
    if frames < 4 {
        return 0.0;
    }

    let mut left_energy = 0.0f64;
    for f in 0..frames {
        for b in 0..bins {
            let c = left_spec[f * bins + b];
            left_energy += (c.re as f64) * (c.re as f64) + (c.im as f64) * (c.im as f64);
        }
    }
    if left_energy <= 1e-20 {
        return 0.0;
    }

    let mut best_score = 0.0f64;
    let mut ref_power = vec![0.0f64; bins];
    let mut cross_re = vec![0.0f64; bins];
    let mut cross_im = vec![0.0f64; bins];
    for l in 0..steps {
        ref_power.fill(0.0);
        cross_re.fill(0.0);
        cross_im.fill(0.0);
        for f in 0..frames {
            let l_row = &left_spec[f * bins..(f + 1) * bins];
            let r_row = &span_spec[(l + 2 * f) * bins..(l + 2 * f + 1) * bins];
            for b in 0..bins {
                let lc = l_row[b];
                let rc = r_row[b];
                let lre = lc.re as f64;
                let lim = lc.im as f64;
                let rre = rc.re as f64;
                let rim = rc.im as f64;
                ref_power[b] += rre * rre + rim * rim;
                cross_re[b] += lre * rre + lim * rim;
                cross_im[b] += lre * rim - lim * rre;
            }
        }
        let mean_ref: f64 = ref_power.iter().sum::<f64>() / bins as f64;
        let loading = 2e-4 * mean_ref + 1e-20;

        let mut score_sum = 0.0f64;
        for b in 0..bins {
            let cross_power = cross_re[b] * cross_re[b] + cross_im[b] * cross_im[b];
            score_sum += cross_power / (ref_power[b] + loading);
        }
        let s = score_sum / left_energy;
        if s > best_score {
            best_score = s;
        }
    }
    best_score
}

struct WaveformScratch {
    fft_len: usize,
    r2c: Option<Arc<dyn RealToComplex<f32>>>,
    c2r: Option<Arc<dyn ComplexToReal<f32>>>,
    fwd_scratch: Vec<Complex32>,
    inv_scratch: Vec<Complex32>,
    r_buf: Vec<f32>,
    l_buf: Vec<f32>,
    r_spec: Vec<Complex32>,
    l_spec: Vec<Complex32>,
    /// Cache key `(adj_start, left_len, fft_len)` for `l_spec` so multiple offsets at the
    /// same stage window reuse the forward FFT of `left`.
    cached_left: Option<(usize, usize, usize)>,
}

impl WaveformScratch {
    fn new() -> Self {
        Self {
            fft_len: 0,
            r2c: None,
            c2r: None,
            fwd_scratch: Vec::new(),
            inv_scratch: Vec::new(),
            r_buf: Vec::new(),
            l_buf: Vec::new(),
            r_spec: Vec::new(),
            l_spec: Vec::new(),
            cached_left: None,
        }
    }

    fn ensure(&mut self, fft_len: usize) {
        if self.fft_len == fft_len && self.r2c.is_some() {
            return;
        }
        let r2c = plan_r2c_f32(fft_len);
        let c2r = plan_c2r_f32(fft_len);
        let bins = fft_len / 2 + 1;
        let fwd_len = r2c.get_scratch_len();
        let inv_len = c2r.get_scratch_len();
        if self.fwd_scratch.len() < fwd_len {
            self.fwd_scratch.resize(fwd_len, Complex32::new(0.0, 0.0));
        }
        if self.inv_scratch.len() < inv_len {
            self.inv_scratch.resize(inv_len, Complex32::new(0.0, 0.0));
        }
        self.r_buf.resize(fft_len, 0.0);
        self.l_buf.resize(fft_len, 0.0);
        self.r_spec.resize(bins, Complex32::new(0.0, 0.0));
        self.l_spec.resize(bins, Complex32::new(0.0, 0.0));
        self.fft_len = fft_len;
        self.r2c = Some(r2c);
        self.c2r = Some(c2r);
        self.cached_left = None;
    }
}

fn waveform_score_cached(
    stage_diff: &DiffCache,
    source_diff: &DiffCache,
    start: isize,
    source_start: isize,
    width: usize,
    rate: u32,
    scratch: &mut WaveformScratch,
) -> f64 {
    let lead = 0isize.max(-start).max(-source_start);
    let tail = 0isize
        .max(start + width as isize - stage_diff.size as isize)
        .max(source_start + width as isize - source_diff.size as isize);
    let adj_start = (start + lead) as usize;
    let adj_src_start = (source_start + lead) as usize;
    let adj_width = (width as isize - lead - tail).max(0) as usize;
    if adj_width < (rate / 4) as usize {
        return 0.0;
    }

    let left_len = adj_width - 1;
    let margin = (0.12 * rate as f64).round() as isize;
    let low = (adj_src_start as isize - margin).max(0) as usize;
    let high = ((adj_src_start + adj_width) as isize + margin)
        .min(source_diff.size as isize)
        .max(0) as usize;
    if high <= low + 1 {
        return 0.0;
    }
    let right_len = high - low - 1;
    if left_len < (rate / 4) as usize || right_len < left_len {
        return 0.0;
    }

    let left = &stage_diff.diff[adj_start..adj_start + left_len];
    let right = &source_diff.diff[low..low + right_len];
    let out_len = right_len - left_len + 1;
    let fft_len = next_fast_len(right_len);
    let bins = fft_len / 2 + 1;

    scratch.ensure(fft_len);
    let r2c = scratch.r2c.as_ref().unwrap();
    let c2r = scratch.c2r.as_ref().unwrap();

    scratch.r_buf[..right_len].copy_from_slice(right);
    scratch.r_buf[right_len..fft_len].fill(0.0);
    r2c.process_with_scratch(
        &mut scratch.r_buf[..fft_len],
        &mut scratch.r_spec[..bins],
        &mut scratch.fwd_scratch,
    )
    .expect("realfft forward failed");

    let left_key = (adj_start, left_len, fft_len);
    if scratch.cached_left != Some(left_key) {
        scratch.l_buf[..left_len].copy_from_slice(left);
        scratch.l_buf[left_len..fft_len].fill(0.0);
        r2c.process_with_scratch(
            &mut scratch.l_buf[..fft_len],
            &mut scratch.l_spec[..bins],
            &mut scratch.fwd_scratch,
        )
        .expect("realfft forward failed");
        scratch.cached_left = Some(left_key);
    }

    for k in 0..bins {
        scratch.r_spec[k] *= scratch.l_spec[k].conj();
    }
    scratch.r_spec[0].im = 0.0;
    if fft_len.is_multiple_of(2) {
        scratch.r_spec[bins - 1].im = 0.0;
    }
    c2r.process_with_scratch(
        &mut scratch.r_spec[..bins],
        &mut scratch.r_buf[..fft_len],
        &mut scratch.inv_scratch,
    )
    .expect("realfft inverse failed");

    let left_energy =
        (stage_diff.cum_energy[adj_start + left_len] - stage_diff.cum_energy[adj_start]).max(0.0);
    let inv_len = 1.0 / fft_len as f64;
    let mut best = 0.0f64;
    for i in 0..out_len {
        let right_energy =
            (source_diff.cum_energy[low + i + left_len] - source_diff.cum_energy[low + i]).max(0.0);
        let energy = (right_energy * left_energy).sqrt();
        let val = (scratch.r_buf[i] as f64 * inv_len).abs() / (energy + 1e-12);
        if val > best {
            best = val;
        }
    }
    best
}

/// Diff-waveform normalized cross-correlation over a single window.
pub fn waveform_score(
    stage: &[f64],
    source: &[f64],
    start: isize,
    source_start: isize,
    width: usize,
    rate: u32,
) -> f64 {
    let lead = 0isize.max(-start).max(-source_start);
    let tail = 0isize
        .max(start + width as isize - stage.len() as isize)
        .max(source_start + width as isize - source.len() as isize);
    let adj_start = (start + lead) as usize;
    let adj_src_start = (source_start + lead) as usize;
    let adj_width = (width as isize - lead - tail).max(0) as usize;
    if adj_width < (rate / 4) as usize {
        return 0.0;
    }

    let left_slice = &stage[adj_start..adj_start + adj_width];
    let margin = (0.12 * rate as f64).round() as isize;
    let low = (adj_src_start as isize - margin).max(0) as usize;
    let high = ((adj_src_start + adj_width) as isize + margin)
        .min(source.len() as isize)
        .max(0) as usize;
    if high <= low + 1 {
        return 0.0;
    }
    let right_slice = &source[low..high];
    let left_len = left_slice.len().saturating_sub(1);
    let right_len = right_slice.len().saturating_sub(1);
    if left_len < (rate / 4) as usize || right_len < left_len {
        return 0.0;
    }

    let mut left_energy = 0.0f64;
    let fft_len = next_fast_len(right_len);
    let bins = fft_len / 2 + 1;
    let mut l_buf = vec![0.0f32; fft_len];
    for (i, w) in left_slice.windows(2).enumerate() {
        let d = w[1] - w[0];
        l_buf[i] = d as f32;
        left_energy += d * d;
    }

    let mut r_buf = vec![0.0f32; fft_len];
    let mut cum = vec![0.0f64; right_len + 1];
    for (i, w) in right_slice.windows(2).enumerate() {
        let d = w[1] - w[0];
        r_buf[i] = d as f32;
        cum[i + 1] = cum[i] + d * d;
    }

    let r2c = plan_r2c_f32(fft_len);
    let c2r = plan_c2r_f32(fft_len);
    let mut fwd_scratch = r2c.make_scratch_vec();
    let mut inv_scratch = c2r.make_scratch_vec();
    let mut r_spec = vec![Complex32::new(0.0, 0.0); bins];
    let mut l_spec = vec![Complex32::new(0.0, 0.0); bins];

    r2c.process_with_scratch(&mut r_buf, &mut r_spec, &mut fwd_scratch)
        .expect("realfft forward failed");
    r2c.process_with_scratch(&mut l_buf, &mut l_spec, &mut fwd_scratch)
        .expect("realfft forward failed");
    for k in 0..bins {
        r_spec[k] *= l_spec[k].conj();
    }
    r_spec[0].im = 0.0;
    if fft_len.is_multiple_of(2) {
        r_spec[bins - 1].im = 0.0;
    }
    c2r.process_with_scratch(&mut r_spec, &mut r_buf, &mut inv_scratch)
        .expect("realfft inverse failed");

    let out_len = right_len - left_len + 1;
    let inv_len = 1.0 / fft_len as f64;
    let mut best = 0.0f64;
    for i in 0..out_len {
        let right_energy = (cum[i + left_len] - cum[i]).max(0.0);
        let energy = (right_energy * left_energy).sqrt();
        let val = (r_buf[i] as f64 * inv_len).abs() / (energy + 1e-12);
        if val > best {
            best = val;
        }
    }
    best
}

#[allow(clippy::too_many_arguments)]
fn local_scores(
    stage: &[f64],
    source: &[f64],
    bands: usize,
    stage_frames: usize,
    source_frames: usize,
    offset: isize,
    fps: f64,
    stage_diff: &DiffCache,
    source_diff: &DiffCache,
    rate: u32,
    low: usize,
    high: usize,
    minimum_score: f64,
    stage_nb: Option<&NarrowbandCache>,
    source_nb: Option<&NarrowbandCache>,
    wf_scratch: &mut WaveformScratch,
) -> Vec<f64> {
    let mut score = vec![-minimum_score; high.saturating_sub(low)];
    let start = (low as isize).max(offset).max(0) as usize;
    let end = (high as isize)
        .min(stage_frames as isize)
        .min(source_frames as isize + offset)
        .max(0) as usize;
    if end <= start {
        return score;
    }

    let span = end - start;
    let mut cross = vec![0.0f64; span];
    let mut energy = vec![0.0f64; span];
    for i in 0..span {
        let st = start + i;
        let sr = (st as isize - offset) as usize;
        let mut c = 0.0;
        let mut e_l = 0.0;
        let mut e_r = 0.0;
        for b in 0..bands {
            let lv = stage[b * stage_frames + st];
            let rv = source[b * source_frames + sr];
            c += lv * rv;
            e_l += lv * lv;
            e_r += rv * rv;
        }
        cross[i] = c;
        energy[i] = (e_l * e_r).sqrt();
    }

    let filter_w = (fps.round() as usize).max(1);
    let cross_s = uniform_filter1d_nearest(&cross, filter_w);
    let energy_s = uniform_filter1d_nearest(&energy, filter_w);
    let mut values: Vec<f64> = cross_s
        .iter()
        .zip(energy_s.iter())
        .map(|(&c, &e)| c / (e + 1e-12) - minimum_score)
        .collect();

    let offset_samples = (offset as f64 / fps * rate as f64).round() as isize;
    let mut similarities = vec![0.0f64; span];
    let mut max_sim = 0.0f64;
    for i in 0..span {
        let frame = start + i;
        let at = ((frame as f64 / fps - 0.5) * rate as f64).round() as isize;
        let sim = waveform_score_cached(
            stage_diff,
            source_diff,
            at,
            at - offset_samples,
            rate as usize,
            rate,
            wf_scratch,
        );
        similarities[i] = sim;
        if sim > max_sim {
            max_sim = sim;
        }
    }

    let mut reverb_verified = false;
    if let (Some(s_nb), Some(r_nb)) = (stage_nb, source_nb)
        && max_sim < 0.12
    {
        let win_start = (start as f64 / fps * rate as f64).round() as isize;
        let win_src = ((start as isize - offset) as f64 / fps * rate as f64).round() as isize;
        let win_width = ((span as f64 / fps * rate as f64).round() as usize)
            .max((WINDOW_SECONDS * rate as f64).round() as usize);
        reverb_verified =
            narrowband_score_cached(s_nb, r_nb, win_start, win_src, win_width, rate, 0.12)
                >= NARROWBAND_MINIMUM;
    }

    for i in 0..span {
        let sim = similarities[i];
        if sim < 0.12 {
            if !reverb_verified {
                values[i] = values[i].min(sim - 0.12);
            }
        } else {
            values[i] = 0.5 * values[i] + sim - 0.12;
        }
        score[start - low + i] = values[i];
    }
    score
}

/// Find persistent source positions, then split where evidence changes position.
#[allow(clippy::too_many_arguments)]
pub fn match_segments(
    stage: &[f64],
    source: &[f64],
    bands: usize,
    stage_frames: usize,
    source_frames: usize,
    fps: f64,
    duration: f64,
    source_duration: f64,
    token: &CancellationToken,
    stage_proxy: &[f64],
    source_proxy: &[f64],
    proxy_rate: u32,
    preferred_offset: Option<f64>,
    minimum_score: f64,
) -> Result<Vec<Segment>> {
    let stage_diff = DiffCache::build(stage_proxy);
    let stage_nb_cell: OnceLock<NarrowbandCache> = OnceLock::new();
    match_segments_cached(
        stage,
        source,
        bands,
        stage_frames,
        source_frames,
        fps,
        duration,
        source_duration,
        token,
        stage_proxy,
        source_proxy,
        proxy_rate,
        preferred_offset,
        minimum_score,
        &stage_diff,
        &stage_nb_cell,
    )
}

/// Variant of [`match_segments`] sharing precomputed stage diff & lazy narrowband caches across sources.
#[allow(clippy::too_many_arguments)]
pub(crate) fn match_segments_cached(
    stage: &[f64],
    source: &[f64],
    bands: usize,
    stage_frames: usize,
    source_frames: usize,
    fps: f64,
    duration: f64,
    source_duration: f64,
    token: &CancellationToken,
    stage_proxy: &[f64],
    source_proxy: &[f64],
    proxy_rate: u32,
    preferred_offset: Option<f64>,
    minimum_score: f64,
    stage_diff: &DiffCache,
    stage_nb_cell: &OnceLock<NarrowbandCache>,
) -> Result<Vec<Segment>> {
    let width = (WINDOW_SECONDS * fps).round() as usize;
    let step = (STEP_SECONDS * fps).round() as usize;
    if width == 0 || step == 0 || stage_frames.min(source_frames) < width + step {
        return Ok(Vec::new());
    }

    let starts: Vec<usize> = (0..=stage_frames - width).step_by(step).collect();
    let prepared = stage_spectra(source, bands, source_frames, width);
    let peak_dist = ((0.48 * fps).round() as usize).max(1);
    let mut hits: Vec<(isize, f64)> = Vec::new();
    let mut corr_scratch = CorrelationScratch::new(&prepared);
    let mut scores = Vec::with_capacity(source_frames.saturating_sub(width) + 1);

    for &start in &starts {
        token.check()?;
        normalized_correlation_window(
            &prepared,
            stage,
            stage_frames,
            start,
            width,
            &mut corr_scratch,
            &mut scores,
        );
        if scores.is_empty() {
            continue;
        }
        let mut peaks = find_peaks_with_distance(&scores, peak_dist);
        let argmax = scores
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i)
            .unwrap_or(0);
        if !peaks.contains(&argmax) {
            peaks.push(argmax);
        }
        peaks.sort_by(|&a, &b| scores[a].total_cmp(&scores[b]));
        let keep_from = peaks.len().saturating_sub(3);
        for &peak in &peaks[keep_from..] {
            if scores[peak] >= minimum_score {
                hits.push((start as isize - peak as isize, scores[peak]));
            }
        }
    }

    let offsets = positions(hits, ((0.12 * fps).round() as isize).max(1));
    if offsets.is_empty() {
        return Ok(Vec::new());
    }

    let max_pos = source_frames - width + 1;
    let mut stage_energy_cum = vec![0.0f64; stage_frames + 1];
    for t in 0..stage_frames {
        let mut e = 0.0;
        for b in 0..bands {
            let v = stage[b * stage_frames + t];
            e += v * v;
        }
        stage_energy_cum[t + 1] = stage_energy_cum[t] + e;
    }

    // Frame-major copies for fast dot products across bands.
    let mut stage_t = vec![0.0f64; stage_frames * bands];
    for b in 0..bands {
        for t in 0..stage_frames {
            stage_t[t * bands + b] = stage[b * stage_frames + t];
        }
    }
    let mut source_t = vec![0.0f64; source_frames * bands];
    for b in 0..bands {
        for t in 0..source_frames {
            source_t[t * bands + b] = source[b * source_frames + t];
        }
    }
    let src_energy_cum = &prepared.total_cumulative;

    let n_offsets = offsets.len();
    let n_states = n_offsets + 1;
    let n_starts = starts.len();
    let mut emissions = vec![0.0f64; n_starts * n_states];

    for (index, &start) in starts.iter().enumerate() {
        token.check()?;
        let q_flat = &stage_t[start * bands..(start + width) * bands];
        let q_energy = (stage_energy_cum[start + width] - stage_energy_cum[start]).max(0.0);
        for (pos, &offset) in offsets.iter().enumerate() {
            let at = start as isize - offset;
            if at >= 0 && (at as usize) < max_pos {
                let at_u = at as usize;
                let k_lo = at_u.saturating_sub(1);
                let k_hi = (at_u + 2).min(max_pos);
                let mut best_score = f64::NEG_INFINITY;
                for k in k_lo..k_hi {
                    let s_energy = (src_energy_cum[k + width] - src_energy_cum[k]).max(0.0);
                    let s_flat = &source_t[k * bands..(k + width) * bands];
                    let dot: f64 = q_flat.iter().zip(s_flat.iter()).map(|(&a, &b)| a * b).sum();
                    let val = dot / ((s_energy * q_energy).sqrt() + 1e-12);
                    if val > best_score {
                        best_score = val;
                    }
                }
                emissions[index * n_states + pos] = best_score - minimum_score;
            } else {
                emissions[index * n_states + pos] = -1.0;
            }
        }
    }

    let source_diff = DiffCache::build(source_proxy);
    let win_samples = (WINDOW_SECONDS * proxy_rate as f64).round() as usize;
    let mut wf_scores = vec![-1.0f64; n_starts * n_offsets];
    let mut passing_wf = 0usize;
    let mut need_narrowband = false;
    let mut wf_scratch = WaveformScratch::new();

    for (index, &start) in starts.iter().enumerate() {
        token.check()?;
        let at = (start as f64 / fps * proxy_rate as f64).round() as isize;
        for (pos, &offset) in offsets.iter().enumerate() {
            if emissions[index * n_states + pos] <= -0.5 * minimum_score {
                continue;
            }
            let src_at =
                ((start as isize - offset) as f64 / fps * proxy_rate as f64).round() as isize;
            let sim = waveform_score_cached(
                stage_diff,
                &source_diff,
                at,
                src_at,
                win_samples,
                proxy_rate,
                &mut wf_scratch,
            );
            wf_scores[index * n_offsets + pos] = sim;
            if sim >= 0.06 {
                passing_wf += 1;
            } else {
                need_narrowband = true;
            }
        }
    }

    // Build narrowband coherence cache whenever any candidate window fails broadband waveform
    // correlation, so rearranged or reverberant sections inside an otherwise clean song do not
    // punch unmatched holes in the timeline. Use a stricter threshold when the song already has
    // broadband hits to avoid spurious matches on quiet/unmatched intros.
    let nb_threshold = if passing_wf < 2 {
        NARROWBAND_MINIMUM
    } else {
        NARROWBAND_MINIMUM * 2.0
    };
    let (stage_nb, source_nb): (Option<&NarrowbandCache>, Option<NarrowbandCache>) =
        if need_narrowband {
            (
                Some(stage_nb_cell.get_or_init(|| NarrowbandCache::build(stage_proxy, proxy_rate))),
                Some(NarrowbandCache::build(source_proxy, proxy_rate)),
            )
        } else {
            (None, None)
        };

    for (index, &start) in starts.iter().enumerate() {
        token.check()?;
        let at = (start as f64 / fps * proxy_rate as f64).round() as isize;
        let max_wf_at_step = (0..n_offsets)
            .map(|pos| wf_scores[index * n_offsets + pos])
            .fold(0.0f64, f64::max);
        for (pos, &offset) in offsets.iter().enumerate() {
            let similarity = wf_scores[index * n_offsets + pos];
            if similarity < 0.0 {
                continue;
            }
            if similarity < 0.06 {
                // Only use narrowband coherence as a fallback when no offset at this step has a
                // clear broadband waveform match; otherwise a repeated chorus at the wrong offset
                // can outscore the true broadband match.
                if max_wf_at_step >= 0.12 {
                    emissions[index * n_states + pos] = -minimum_score;
                } else if let (Some(s_nb), Some(r_nb)) = (stage_nb, source_nb.as_ref()) {
                    let src_at = ((start as isize - offset) as f64 / fps * proxy_rate as f64)
                        .round() as isize;
                    let coherence = narrowband_score_cached(
                        s_nb,
                        r_nb,
                        at,
                        src_at,
                        win_samples,
                        proxy_rate,
                        0.12,
                    );
                    if coherence < nb_threshold {
                        emissions[index * n_states + pos] = -minimum_score;
                    } else {
                        let nb_boost = (0.5 * (coherence - nb_threshold)).min(0.20);
                        emissions[index * n_states + pos] =
                            emissions[index * n_states + pos].max(nb_boost);
                    }
                } else {
                    emissions[index * n_states + pos] = -minimum_score;
                }
            } else {
                let waveform_margin = similarity - 0.12;
                let cur = emissions[index * n_states + pos];
                emissions[index * n_states + pos] =
                    cur.max(waveform_margin) + 0.5 * waveform_margin.max(0.0);
            }
        }
    }

    let mut bonuses = vec![0.0f64; n_states];
    if let Some(pref) = preferred_offset {
        for (pos, &offset) in offsets.iter().enumerate() {
            if (offset as f64 / fps - pref).abs() <= 0.16 {
                bonuses[pos] = 0.15 * minimum_score;
            }
        }
    }
    for index in 0..n_starts {
        for s in 0..n_states {
            emissions[index * n_states + s] += bonuses[s];
        }
    }

    let path = viterbi_path(&emissions, n_starts, n_states, token)?;
    let mut changes = Vec::new();
    for i in 1..path.len() {
        if path[i] != path[i - 1] {
            changes.push(i);
        }
    }

    let mut boundaries = vec![0usize];
    for &change in &changes {
        token.check()?;
        let left = path[change - 1];
        let right = path[change];
        let center = (starts[change - 1] + starts[change] + width) / 2;
        let low = (*boundaries.last().unwrap()).max(center.saturating_sub(width / 2));
        let high = stage_frames.min(center + width / 2);

        let curve_for = |state: usize, wf_scratch: &mut WaveformScratch| -> Vec<f64> {
            if state < n_offsets {
                local_scores(
                    stage,
                    source,
                    bands,
                    stage_frames,
                    source_frames,
                    offsets[state],
                    fps,
                    stage_diff,
                    &source_diff,
                    proxy_rate,
                    low,
                    high,
                    minimum_score,
                    stage_nb,
                    source_nb.as_ref(),
                    wf_scratch,
                )
            } else {
                vec![0.0f64; high.saturating_sub(low)]
            }
        };
        let c0 = curve_for(left, &mut wf_scratch);
        let c1 = curve_for(right, &mut wf_scratch);
        let mut best_adv = 0.0f64;
        let mut best_idx = 0usize;
        let mut acc = 0.0f64;
        for i in 0..c0.len() {
            acc += c0[i] - c1[i];
            if acc > best_adv {
                best_adv = acc;
                best_idx = i + 1;
            }
        }
        boundaries.push(low + best_idx);
    }
    boundaries.push(stage_frames);

    let mut firsts = vec![0usize];
    firsts.extend_from_slice(&changes);
    let mut lasts = changes.clone();
    lasts.push(path.len());

    let mut segments = Vec::new();
    for seg_i in 0..firsts.len() {
        let first = firsts[seg_i];
        let last = lasts[seg_i];
        let low = boundaries[seg_i];
        let high = boundaries[seg_i + 1];
        let state = path[first];
        if state == n_offsets {
            continue;
        }
        let offset_sec = offsets[state] as f64 / fps;
        let mut start_sec = (low as f64 / fps).max(offset_sec).max(0.0);
        let mut end_sec = (high as f64 / fps)
            .min(offset_sec + source_duration)
            .min(duration);
        if end_sec - start_sec < WINDOW_SECONDS {
            continue;
        }

        let edge = width / 2;
        let first_frame = (start_sec * fps).round() as usize;
        let last_frame = (end_sec * fps).round() as usize;
        let head_end = (first_frame + edge).min(last_frame);
        let tail_start = first_frame.max(last_frame.saturating_sub(edge));

        let head = local_scores(
            stage,
            source,
            bands,
            stage_frames,
            source_frames,
            offsets[state],
            fps,
            stage_diff,
            &source_diff,
            proxy_rate,
            first_frame,
            head_end,
            minimum_score,
            stage_nb,
            source_nb.as_ref(),
            &mut wf_scratch,
        );
        let tail = local_scores(
            stage,
            source,
            bands,
            stage_frames,
            source_frames,
            offsets[state],
            fps,
            stage_diff,
            &source_diff,
            proxy_rate,
            tail_start,
            last_frame,
            minimum_score,
            stage_nb,
            source_nb.as_ref(),
            &mut wf_scratch,
        );

        let first_sup = head.iter().position(|&v| v > 0.0);
        let last_sup = tail.iter().rposition(|&v| v > 0.0);
        start_sec = start_sec.max(match first_sup {
            Some(idx) => (first_frame + idx) as f64 / fps,
            None => head_end as f64 / fps,
        });
        end_sec = end_sec.min(match last_sup {
            Some(idx) => (tail_start + idx + 1) as f64 / fps,
            None => tail_start as f64 / fps,
        });
        if end_sec - start_sec < WINDOW_SECONDS {
            continue;
        }

        let mut em_vals: Vec<f64> = (first..last)
            .map(|row| emissions[row * n_states + state])
            .collect();
        let conf = (median_f64(&mut em_vals) + minimum_score - bonuses[state]).clamp(0.0, 1.0);
        segments.push(Segment {
            start: start_sec,
            end: end_sec,
            offset: offset_sec,
            confidence: conf,
        });
    }

    // Bridge short gaps between consecutive segments at the same playback offset when
    // narrowband coherence confirms the source is still underneath (e.g. a brief rearranged
    // fill or vocal swell that temporarily dropped broadband flux correlation).
    if segments.len() >= 2 {
        let mut bridged: Vec<Segment> = Vec::with_capacity(segments.len());
        let mut lazy_source_nb: Option<NarrowbandCache> = None;
        for seg in segments {
            let mut merged = false;
            if let Some(prev) = bridged.last_mut() {
                let gap = seg.start - prev.end;
                if gap > 0.0 && gap <= 6.0 && (seg.offset - prev.offset).abs() <= 0.25 {
                    let s_nb = stage_nb.unwrap_or_else(|| {
                        stage_nb_cell
                            .get_or_init(|| NarrowbandCache::build(stage_proxy, proxy_rate))
                    });
                    let r_nb = match &source_nb {
                        Some(r) => r,
                        None => lazy_source_nb.get_or_insert_with(|| {
                            NarrowbandCache::build(source_proxy, proxy_rate)
                        }),
                    };
                    let mid_offset = 0.5 * (prev.offset + seg.offset);
                    let gap_mid = 0.5 * (prev.end + seg.start);
                    let win_sec = gap.max(WINDOW_SECONDS);
                    let win_start =
                        ((gap_mid - 0.5 * win_sec).max(0.0) * proxy_rate as f64).round() as isize;
                    let win_src = ((gap_mid - 0.5 * win_sec - mid_offset).max(0.0)
                        * proxy_rate as f64)
                        .round() as isize;
                    let win_len = (win_sec * proxy_rate as f64).round() as usize;
                    let coh = narrowband_score_cached(
                        s_nb, r_nb, win_start, win_src, win_len, proxy_rate, 0.12,
                    );
                    if coh >= NARROWBAND_MINIMUM {
                        let prev_dur = (prev.end - prev.start).max(0.0);
                        let seg_dur = (seg.end - seg.start).max(0.0);
                        let total_dur = (prev_dur + seg_dur).max(1e-6);
                        prev.end = seg.end;
                        prev.offset = (prev.offset * prev_dur + seg.offset * seg_dur) / total_dur;
                        prev.confidence =
                            (prev.confidence * prev_dur + seg.confidence * seg_dur) / total_dur;
                        merged = true;
                    }
                }
            }
            if !merged {
                bridged.push(seg);
            }
        }
        segments = bridged;
    }

    Ok(segments)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reference_removal::dsp::spectral::log_flux_bands;

    fn burst_signal(seconds: f64, rate: u32, seed: u64) -> Vec<f64> {
        let len = (seconds * rate as f64).round() as usize;
        let mut out = vec![0.0f64; len];
        let mut state = seed;
        let mut next_u64 = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            state
        };
        let mut t = 0usize;
        while t < len {
            let gap = ((0.16 + (next_u64() % 1000) as f64 / 3000.0) * rate as f64) as usize;
            let dur = ((0.05 + (next_u64() % 500) as f64 / 5000.0) * rate as f64) as usize;
            let amp = 0.4 + (next_u64() % 600) as f64 / 1000.0;
            for i in 0..dur.min(len.saturating_sub(t)) {
                let env = (-(i as f64) / (0.02 * rate as f64)).exp();
                let noise = ((next_u64() >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0;
                out[t + i] += amp * env * noise;
            }
            t += gap.max(1);
        }
        out
    }

    #[test]
    fn repeated_chorus_does_not_split_true_continuous_segment() {
        // Source: [verse_a (16s)] [chorus_1 (16s)] [bridge (16s)] [chorus_2 (16s, phase-shifted copy)] [outro (8s)]
        let rate = 4_000;
        let verse_a = burst_signal(16.0, rate, 0x1111);
        let chorus_1 = burst_signal(16.0, rate, 0x2222);
        let bridge = burst_signal(16.0, rate, 0x3333);
        let outro = burst_signal(8.0, rate, 0x4444);

        // chorus_2 shares the same rhythmic envelope / harmonic content as chorus_1, plus distinct detail.
        let detail = burst_signal(16.0, rate, 0x5555);
        let chorus_2: Vec<f64> = chorus_1
            .iter()
            .zip(detail.iter())
            .map(|(&c, &d)| 0.65 * c + 0.35 * d)
            .collect();

        let mut source = Vec::new();
        source.extend_from_slice(&verse_a);
        source.extend_from_slice(&chorus_1);
        source.extend_from_slice(&bridge);
        source.extend_from_slice(&chorus_2);
        source.extend_from_slice(&outro);

        // Stage skips bridge: [verse_a (16s)] [chorus_2 (16s)] [outro (8s)] -> 2 true segments!
        let mut stage = Vec::new();
        stage.extend_from_slice(&verse_a);
        stage.extend_from_slice(&chorus_2);
        stage.extend_from_slice(&outro);

        let hop = (0.04 * rate as f64).round() as usize;
        let fps = rate as f64 / hop as f64;
        let (s_feat, bands, s_frames) = log_flux_bands(&stage, 512, hop, 12, 0.0).unwrap();
        let (r_feat, _, r_frames) = log_flux_bands(&source, 512, hop, 12, 0.0).unwrap();

        let segs = match_segments(
            &s_feat,
            &r_feat,
            bands,
            s_frames,
            r_frames,
            fps,
            stage.len() as f64 / rate as f64,
            source.len() as f64 / rate as f64,
            &CancellationToken::new(),
            &stage,
            &source,
            rate,
            Some(0.0),
            0.25,
        )
        .expect("match_segments ok");

        assert_eq!(
            segs.len(),
            2,
            "expected exactly 2 continuous segments (verse_a, then chorus_2+outro), got {:?}",
            segs
        );
        assert!(
            segs[1].end > 38.0,
            "second segment should cover outro through ~40s, got {:?}",
            segs[1]
        );
    }
}
