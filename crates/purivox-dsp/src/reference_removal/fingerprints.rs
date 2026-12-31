use std::sync::Arc;

use num_complex::Complex64;
use realfft::{ComplexToReal, RealToComplex};

use crate::reference_removal::dsp::spectral::{next_fast_len, plan_c2r_f64, plan_r2c_f64};

/// Precomputed stage FFT spectra and cumulative frame energy for fast anchor correlation.
pub struct StageSpectra {
    pub length: usize,
    pub size: usize,
    pub bands: usize,
    pub bins: usize,
    /// Band-major `[bands][bins]` rfft spectra of the stage feature matrix.
    pub spectra: Vec<Complex64>,
    /// Cumulative sum of per-frame squared norms across all bands, length `length + 1`.
    pub total_cumulative: Vec<f64>,
    r2c: Arc<dyn RealToComplex<f64>>,
    c2r: Arc<dyn ComplexToReal<f64>>,
}

/// Prepare `stage` (band-major `[bands][length]`) for correlating against queries of `width` frames.
pub fn stage_spectra(stage: &[f64], bands: usize, length: usize, width: usize) -> StageSpectra {
    debug_assert_eq!(stage.len(), bands * length);
    let size = next_fast_len(length.saturating_add(width).saturating_sub(1));
    let bins = size / 2 + 1;

    let mut total_cumulative = vec![0.0f64; length + 1];
    for t in 0..length {
        let mut frame_energy = 0.0f64;
        for b in 0..bands {
            let v = stage[b * length + t];
            frame_energy += v * v;
        }
        total_cumulative[t + 1] = total_cumulative[t] + frame_energy;
    }

    let r2c = plan_r2c_f64(size);
    let c2r = plan_c2r_f64(size);
    let mut in_buf = vec![0.0f64; size];
    let mut scratch = r2c.make_scratch_vec();
    let mut spectra = vec![Complex64::new(0.0, 0.0); bands * bins];

    for b in 0..bands {
        in_buf[..length].copy_from_slice(&stage[b * length..(b + 1) * length]);
        in_buf[length..].fill(0.0);
        let out_slice = &mut spectra[b * bins..(b + 1) * bins];
        r2c.process_with_scratch(&mut in_buf, out_slice, &mut scratch)
            .expect("realfft forward failed");
    }

    StageSpectra {
        length,
        size,
        bands,
        bins,
        spectra,
        total_cumulative,
        r2c,
        c2r,
    }
}

/// Reusable FFT buffers for repeated [`normalized_correlation_window`] calls against a [`StageSpectra`].
pub(crate) struct CorrelationScratch {
    size: usize,
    bins: usize,
    in_buf: Vec<f64>,
    q_spec: Vec<Complex64>,
    combined: Vec<Complex64>,
    fwd_scratch: Vec<Complex64>,
    full: Vec<f64>,
    inv_scratch: Vec<Complex64>,
}

impl CorrelationScratch {
    pub(crate) fn new(stage: &StageSpectra) -> Self {
        Self {
            size: stage.size,
            bins: stage.bins,
            in_buf: vec![0.0f64; stage.size],
            q_spec: vec![Complex64::new(0.0, 0.0); stage.bins],
            combined: vec![Complex64::new(0.0, 0.0); stage.bins],
            fwd_scratch: stage.r2c.make_scratch_vec(),
            full: vec![0.0f64; stage.size],
            inv_scratch: stage.c2r.make_scratch_vec(),
        }
    }

    pub(crate) fn ensure_for(&mut self, stage: &StageSpectra) {
        if self.size != stage.size || self.bins != stage.bins {
            self.size = stage.size;
            self.bins = stage.bins;
            self.in_buf.resize(stage.size, 0.0);
            self.q_spec.resize(stage.bins, Complex64::new(0.0, 0.0));
            self.combined.resize(stage.bins, Complex64::new(0.0, 0.0));
            self.full.resize(stage.size, 0.0);
        }
        let fwd_len = stage.r2c.get_scratch_len();
        if self.fwd_scratch.len() < fwd_len {
            self.fwd_scratch.resize(fwd_len, Complex64::new(0.0, 0.0));
        }
        let inv_len = stage.c2r.get_scratch_len();
        if self.inv_scratch.len() < inv_len {
            self.inv_scratch.resize(inv_len, Complex64::new(0.0, 0.0));
        }
    }
}

/// Normalized cross-correlation of a window `[start..start + width]` in `query_matrix`
/// (band-major `[bands][query_frames]`) across `stage`, reusing `scratch` and `out`.
pub(crate) fn normalized_correlation_window(
    stage: &StageSpectra,
    query_matrix: &[f64],
    query_frames: usize,
    start: usize,
    width: usize,
    scratch: &mut CorrelationScratch,
    out: &mut Vec<f64>,
) {
    out.clear();
    if width == 0 || width > stage.length || stage.bands == 0 || start + width > query_frames {
        return;
    }
    debug_assert_eq!(query_matrix.len(), stage.bands * query_frames);

    scratch.ensure_for(stage);
    let out_len = stage.length - width + 1;
    scratch.combined.fill(Complex64::new(0.0, 0.0));

    let mut query_energy = 0.0f64;
    let r2c = &stage.r2c;
    let c2r = &stage.c2r;

    // Linearity of irfft lets us sum all band cross-spectra first and run one inverse FFT.
    // Correlation at lag k = sum_j stage[k + j] * query[j] corresponds to
    // irfft(rfft(stage) * conj(rfft(query)))[k] for k in 0..out_len (no wrap-around since size >= length + width - 1).
    for b in 0..stage.bands {
        let q_row = &query_matrix[b * query_frames + start..b * query_frames + start + width];
        for (dst, &v) in scratch.in_buf[..width].iter_mut().zip(q_row.iter()) {
            *dst = v;
            query_energy += v * v;
        }
        scratch.in_buf[width..stage.size].fill(0.0);
        r2c.process_with_scratch(
            &mut scratch.in_buf[..stage.size],
            &mut scratch.q_spec[..stage.bins],
            &mut scratch.fwd_scratch,
        )
        .expect("realfft forward failed");
        let s_band = &stage.spectra[b * stage.bins..(b + 1) * stage.bins];
        for k in 0..stage.bins {
            scratch.combined[k] += s_band[k] * scratch.q_spec[k].conj();
        }
    }

    // Enforce real DC and Nyquist bins before c2r.
    scratch.combined[0].im = 0.0;
    if stage.size.is_multiple_of(2) {
        scratch.combined[stage.bins - 1].im = 0.0;
    }

    c2r.process_with_scratch(
        &mut scratch.combined[..stage.bins],
        &mut scratch.full[..stage.size],
        &mut scratch.inv_scratch,
    )
    .expect("realfft inverse failed");

    let inv_size = 1.0 / stage.size as f64;
    out.resize(out_len, 0.0);
    for (i, dst) in out.iter_mut().enumerate() {
        let stage_energy = (stage.total_cumulative[i + width] - stage.total_cumulative[i]).max(0.0);
        let denom = (stage_energy * query_energy).sqrt() + 1e-12;
        *dst = (scratch.full[i] * inv_size) / denom;
    }
}

/// Normalized cross-correlation of `query` (band-major `[bands][width]`) across `stage`.
pub fn normalized_correlation(stage: &StageSpectra, query: &[f64], width: usize) -> Vec<f64> {
    if width == 0 || width > stage.length || stage.bands == 0 {
        return Vec::new();
    }
    debug_assert_eq!(query.len(), stage.bands * width);
    let mut scratch = CorrelationScratch::new(stage);
    let mut result = Vec::with_capacity(stage.length - width + 1);
    normalized_correlation_window(stage, query, width, 0, width, &mut scratch, &mut result);
    result
}

/// Extract a contiguous frame slice `[start..start + width]` from a band-major `[bands][frames]` matrix.
pub(crate) fn slice_bands(
    matrix: &[f64],
    bands: usize,
    frames: usize,
    start: usize,
    width: usize,
) -> Vec<f64> {
    let mut out = Vec::with_capacity(bands * width);
    for b in 0..bands {
        let row = &matrix[b * frames..(b + 1) * frames];
        out.extend_from_slice(&row[start..start + width]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_correlation_finds_exact_offset() {
        let bands = 4;
        let length = 64;
        let width = 12;
        let mut stage = vec![0.0f64; bands * length];
        for b in 0..bands {
            for t in 0..length {
                stage[b * length + t] = ((b as f64 + 1.0) * 0.37 * t as f64).sin();
            }
        }
        let target = 19;
        let query = slice_bands(&stage, bands, length, target, width);
        let prep = stage_spectra(&stage, bands, length, width);
        let scores = normalized_correlation(&prep, &query, width);
        assert_eq!(scores.len(), length - width + 1);
        let (best_idx, &best_val) = scores
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap();
        assert_eq!(best_idx, target);
        assert!((best_val - 1.0).abs() < 1e-6);
    }
}
