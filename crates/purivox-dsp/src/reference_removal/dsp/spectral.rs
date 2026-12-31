use num_complex::{Complex32, Complex64};
use rayon::prelude::*;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::collections::HashMap;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex, OnceLock};

struct FftCaches {
    f32_planner: Mutex<RealFftPlanner<f32>>,
    f64_planner: Mutex<RealFftPlanner<f64>>,
    hann_f32: Mutex<HashMap<usize, Arc<[f32]>>>,
    hann_f64: Mutex<HashMap<usize, Arc<[f64]>>>,
}

fn fft_caches() -> &'static FftCaches {
    static CACHES: OnceLock<FftCaches> = OnceLock::new();
    CACHES.get_or_init(|| FftCaches {
        f32_planner: Mutex::new(RealFftPlanner::new()),
        f64_planner: Mutex::new(RealFftPlanner::new()),
        hann_f32: Mutex::new(HashMap::new()),
        hann_f64: Mutex::new(HashMap::new()),
    })
}

/// Smallest even 5-smooth length (`2^a * 3^b * 5^c >= n`, `a >= 1`) for fast real FFTs.
pub(crate) fn next_fast_len(n: usize) -> usize {
    let target = n.max(2);
    let mut best = target.next_power_of_two().max(2);
    let mut p5 = 1usize;
    while p5 < best {
        let mut p35 = p5;
        while p35 < best {
            let mut val = p35 * 2;
            while val < target {
                val <<= 1;
            }
            if val < best {
                best = val;
            }
            match p35.checked_mul(3) {
                Some(next) => p35 = next,
                None => break,
            }
        }
        match p5.checked_mul(5) {
            Some(next) => p5 = next,
            None => break,
        }
    }
    best
}

pub(crate) fn plan_r2c_f32(n: usize) -> Arc<dyn RealToComplex<f32>> {
    fft_caches()
        .f32_planner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .plan_fft_forward(n)
}

pub(crate) fn plan_c2r_f32(n: usize) -> Arc<dyn ComplexToReal<f32>> {
    fft_caches()
        .f32_planner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .plan_fft_inverse(n)
}

pub(crate) fn plan_r2c_f64(n: usize) -> Arc<dyn RealToComplex<f64>> {
    fft_caches()
        .f64_planner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .plan_fft_forward(n)
}

pub(crate) fn plan_c2r_f64(n: usize) -> Arc<dyn ComplexToReal<f64>> {
    fft_caches()
        .f64_planner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .plan_fft_inverse(n)
}

pub(crate) fn cached_hann_f32(size: usize) -> Arc<[f32]> {
    let mut map = fft_caches()
        .hann_f32
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(w) = map.get(&size) {
        return Arc::clone(w);
    }
    let w: Arc<[f32]> = hann_window_f32(size).into();
    map.insert(size, Arc::clone(&w));
    w
}

pub(crate) fn cached_hann_f64(size: usize) -> Arc<[f64]> {
    let mut map = fft_caches()
        .hann_f64
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(w) = map.get(&size) {
        return Arc::clone(w);
    }
    let w: Arc<[f64]> = hann_window_f64(size).into();
    map.insert(size, Arc::clone(&w));
    w
}

/// Periodic Hann window (`scipy.signal.get_window("hann", size, fftbins=True)`) in `f32`.
pub fn hann_window_f32(size: usize) -> Vec<f32> {
    if size == 0 {
        return Vec::new();
    }
    let inv = 2.0 * PI / size as f64;
    (0..size)
        .map(|n| (0.5 * (1.0 - (inv * n as f64).cos())) as f32)
        .collect()
}

/// Periodic Hann window (`scipy.signal.get_window("hann", size, fftbins=True)`) in `f64`.
pub fn hann_window_f64(size: usize) -> Vec<f64> {
    if size == 0 {
        return Vec::new();
    }
    let inv = 2.0 * PI / size as f64;
    (0..size)
        .map(|n| 0.5 * (1.0 - (inv * n as f64).cos()))
        .collect()
}

#[inline]
pub(crate) fn reflect_index(mut idx: isize, len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    let period = 2 * (len as isize - 1);
    idx = idx.rem_euclid(period);
    if idx >= len as isize {
        (period - idx) as usize
    } else {
        idx as usize
    }
}

#[inline]
fn centered_padded_len(sig_len: usize, n_fft: usize, hop: usize) -> (usize, usize, usize) {
    let half = n_fft / 2;
    let base_len = sig_len + 2 * half;
    let remainder = (base_len - n_fft) % hop;
    let extra = if remainder != 0 { hop - remainder } else { 0 };
    let padded_len = base_len + extra;
    let frames = (padded_len - n_fft) / hop + 1;
    (half, base_len, frames)
}

#[inline]
fn fill_centered_window<T>(
    signal: &[T],
    start: usize,
    n_fft: usize,
    half: usize,
    base_len: usize,
    window: &[T],
    in_buf: &mut [T],
) where
    T: Copy + std::ops::Mul<Output = T>,
{
    let sig_len = signal.len();
    if sig_len == 1 {
        let val = signal[0];
        for k in 0..n_fft {
            in_buf[k] = val * window[k];
        }
        return;
    }
    if start >= half && start + n_fft <= half + sig_len {
        let slice = &signal[start - half..start - half + n_fft];
        for ((dst, &s), &w) in in_buf.iter_mut().zip(slice.iter()).zip(window.iter()) {
            *dst = s * w;
        }
        return;
    }
    for k in 0..n_fft {
        let p = start + k;
        let p_base = if p >= base_len {
            reflect_index(p as isize, base_len)
        } else {
            p
        };
        let src = reflect_index(p_base as isize - half as isize, sig_len);
        in_buf[k] = signal[src] * window[k];
    }
}

/// librosa-compatible centered reflect-padded Hann (`fftbins=True`) STFT.
/// Returns `(frame_major, frames, bins)` where `bins = n_fft / 2 + 1`.
pub fn stft(signal: &[f32], n_fft: usize, hop: usize) -> (Vec<Complex32>, usize, usize) {
    if signal.is_empty() || n_fft == 0 || !n_fft.is_multiple_of(2) || hop == 0 {
        return (Vec::new(), 0, 0);
    }
    let (half, base_len, frames) = centered_padded_len(signal.len(), n_fft, hop);
    let bins = n_fft / 2 + 1;
    let window = cached_hann_f32(n_fft);
    let r2c = plan_r2c_f32(n_fft);

    let mut output = vec![Complex32::new(0.0, 0.0); frames * bins];
    output.par_chunks_mut(bins).enumerate().for_each_init(
        || (vec![0.0f32; n_fft], r2c.make_scratch_vec()),
        |(in_buf, scratch), (frame_idx, out_row)| {
            let start = frame_idx * hop;
            fill_centered_window(signal, start, n_fft, half, base_len, &window, in_buf);
            let _ = r2c.process_with_scratch(in_buf, out_row, scratch);
        },
    );

    (output, frames, bins)
}

/// Centered STFT written into a reusable bin-major buffer `[bins, frames]`.
/// Returns `(bins, frames)` and uses a cache-tiled transpose to avoid strided misses.
pub(crate) fn stft_bin_major_into(
    signal: &[f32],
    n_fft: usize,
    hop: usize,
    out: &mut Vec<Complex32>,
) -> (usize, usize) {
    if signal.is_empty() || n_fft == 0 || !n_fft.is_multiple_of(2) || hop == 0 {
        out.clear();
        return (0, 0);
    }
    let (half, base_len, frames) = centered_padded_len(signal.len(), n_fft, hop);
    let bins = n_fft / 2 + 1;
    let window = cached_hann_f32(n_fft);
    let r2c = plan_r2c_f32(n_fft);

    const BATCH_FRAMES: usize = 128;
    const B_TILE: usize = 16;
    const F_TILE: usize = 16;
    let total = bins * frames;
    if out.len() < total {
        out.resize(total, Complex32::new(0.0, 0.0));
    } else {
        out.truncate(total);
    }
    let bm = &mut out[..total];
    let mut batch_fm = vec![Complex32::new(0.0, 0.0); BATCH_FRAMES.min(frames) * bins];

    let mut f0 = 0usize;
    while f0 < frames {
        let count = (frames - f0).min(BATCH_FRAMES);
        let fm_slice = &mut batch_fm[..count * bins];
        fm_slice.par_chunks_mut(bins).enumerate().for_each_init(
            || (vec![0.0f32; n_fft], r2c.make_scratch_vec()),
            |(in_buf, scratch), (df, out_row)| {
                let start = (f0 + df) * hop;
                fill_centered_window(signal, start, n_fft, half, base_len, &window, in_buf);
                let _ = r2c.process_with_scratch(in_buf, out_row, scratch);
            },
        );

        bm.par_chunks_mut(B_TILE * frames)
            .enumerate()
            .for_each(|(tile_idx, bm_tile)| {
                let b0 = tile_idx * B_TILE;
                let nb = bm_tile.len() / frames;
                for df0 in (0..count).step_by(F_TILE) {
                    let df_end = (df0 + F_TILE).min(count);
                    for df in df0..df_end {
                        let src = &fm_slice[df * bins + b0..df * bins + b0 + nb];
                        let col = f0 + df;
                        for (lb, &val) in src.iter().enumerate() {
                            bm_tile[lb * frames + col] = val;
                        }
                    }
                }
            });
        f0 += count;
    }

    (bins, frames)
}

/// Centered STFT returned in bin-major layout `(bin_major, bins, frames)`.
/// Processes frames in cache-sized batches to avoid duplicating the full spectrogram.
pub fn stft_bin_major(signal: &[f32], n_fft: usize, hop: usize) -> (Vec<Complex32>, usize, usize) {
    let mut bm = Vec::new();
    let (bins, frames) = stft_bin_major_into(signal, n_fft, hop, &mut bm);
    (bm, bins, frames)
}

/// Double-precision centered STFT `(frame_major, frames, bins)` for alignment scoring.
pub(crate) fn stft_f64(signal: &[f64], n_fft: usize, hop: usize) -> (Vec<Complex64>, usize, usize) {
    if signal.is_empty() || n_fft == 0 || !n_fft.is_multiple_of(2) || hop == 0 {
        return (Vec::new(), 0, 0);
    }
    let (half, base_len, frames) = centered_padded_len(signal.len(), n_fft, hop);
    let bins = n_fft / 2 + 1;
    let window = cached_hann_f64(n_fft);
    let r2c = plan_r2c_f64(n_fft);

    let mut output = vec![Complex64::new(0.0, 0.0); frames * bins];
    output.par_chunks_mut(bins).enumerate().for_each_init(
        || (vec![0.0f64; n_fft], r2c.make_scratch_vec()),
        |(in_buf, scratch), (frame_idx, out_row)| {
            let start = frame_idx * hop;
            fill_centered_window(signal, start, n_fft, half, base_len, &window, in_buf);
            let _ = r2c.process_with_scratch(in_buf, out_row, scratch);
        },
    );

    (output, frames, bins)
}

fn istft_impl_into<S, P, R>(
    frames: usize,
    bins: usize,
    hop: usize,
    length: Option<usize>,
    init_state: S,
    prepare_chunk: P,
    read_spec: R,
    result: &mut Vec<f32>,
) where
    S: Fn() -> Vec<Complex32> + Sync,
    P: Fn(usize, usize, &mut Vec<Complex32>) + Sync,
    R: Fn(usize, usize, &[Complex32], &mut [Complex32]) + Sync,
{
    let n_fft = 2 * (bins - 1);
    let window = cached_hann_f32(n_fft);
    let inv_n = 1.0f32 / n_fft as f32;
    let c2r = plan_c2r_f32(n_fft);

    let output_size = hop * (frames - 1) + n_fft;
    let half = n_fft / 2;
    let trimmed_len = output_size.saturating_sub(half);
    let target = match length {
        None => (hop * (frames - 1)).min(trimmed_len),
        Some(t) => t,
    };
    if target == 0 {
        result.clear();
        return;
    }
    let valid_len = target.min(trimmed_len);

    // Periodic Hann window squared sums to 0.375 * (n_fft / hop) in the interior when
    // n_fft is a multiple of hop and overlap >= 3 (e.g. 1.5 for 4x overlap).
    let cola_const = if n_fft.is_multiple_of(hop) && n_fft / hop >= 3 {
        Some(0.375f32 * (n_fft / hop) as f32)
    } else {
        None
    };
    let interior_start = n_fft.saturating_sub(hop);
    let interior_end = frames * hop;

    let chunk_len = (hop * 128).max(n_fft * 4).max(16_384);
    if result.len() < target {
        result.resize(target, 0.0);
    } else {
        result.truncate(target);
    }
    if valid_len < target {
        result[valid_len..target].fill(0.0);
    }

    result[..valid_len]
        .par_chunks_mut(chunk_len)
        .enumerate()
        .for_each_init(
            || {
                (
                    vec![Complex32::new(0.0, 0.0); bins],
                    vec![0.0f32; n_fft],
                    c2r.make_scratch_vec(),
                    Vec::<f32>::new(),
                    init_state(),
                )
            },
            |(spec_buf, time_buf, scratch, norm_buf, chunk_tile), (chunk_idx, out_chunk)| {
                out_chunk.fill(0.0);
                let c_start = half + chunk_idx * chunk_len;
                let c_end = c_start + out_chunk.len();

                let f_first = if c_start >= n_fft {
                    (c_start - n_fft) / hop + 1
                } else {
                    0
                };
                let f_last = ((c_end - 1) / hop).min(frames - 1);
                if f_first > f_last {
                    return;
                }

                prepare_chunk(f_first, f_last, chunk_tile);

                let is_const_cola =
                    cola_const.is_some() && c_start >= interior_start && c_end <= interior_end;

                if is_const_cola {
                    let inv_cola = 1.0f32 / cola_const.unwrap_or(1.5);
                    let scale = inv_n * inv_cola;
                    for f in f_first..=f_last {
                        read_spec(f, f_first, chunk_tile, spec_buf);
                        spec_buf[0].im = 0.0;
                        spec_buf[bins - 1].im = 0.0;
                        let _ = c2r.process_with_scratch(spec_buf, time_buf, scratch);

                        let f_start = f * hop;
                        let ov_start = f_start.max(c_start);
                        let ov_end = (f_start + n_fft).min(c_end);
                        let out_off = ov_start - c_start;
                        let win_off = ov_start - f_start;
                        let len = ov_end - ov_start;
                        let dst = &mut out_chunk[out_off..out_off + len];
                        let src = &time_buf[win_off..win_off + len];
                        let win = &window[win_off..win_off + len];
                        for ((d, &x), &w) in dst.iter_mut().zip(src.iter()).zip(win.iter()) {
                            *d += x * w * scale;
                        }
                    }
                } else {
                    norm_buf.clear();
                    norm_buf.resize(out_chunk.len(), 0.0);
                    for f in f_first..=f_last {
                        read_spec(f, f_first, chunk_tile, spec_buf);
                        spec_buf[0].im = 0.0;
                        spec_buf[bins - 1].im = 0.0;
                        let _ = c2r.process_with_scratch(spec_buf, time_buf, scratch);

                        let f_start = f * hop;
                        let ov_start = f_start.max(c_start);
                        let ov_end = (f_start + n_fft).min(c_end);
                        let out_off = ov_start - c_start;
                        let win_off = ov_start - f_start;
                        let len = ov_end - ov_start;
                        let dst = &mut out_chunk[out_off..out_off + len];
                        let ndst = &mut norm_buf[out_off..out_off + len];
                        let src = &time_buf[win_off..win_off + len];
                        let win = &window[win_off..win_off + len];
                        for (((d, nd), &x), &w) in dst
                            .iter_mut()
                            .zip(ndst.iter_mut())
                            .zip(src.iter())
                            .zip(win.iter())
                        {
                            *d += x * w * inv_n;
                            *nd += w * w;
                        }
                    }
                    for (d, &nrm) in out_chunk.iter_mut().zip(norm_buf.iter()) {
                        if nrm > f32::EPSILON {
                            *d /= nrm;
                        }
                    }
                }
            },
        );
}

/// Inverse centered STFT from frame-major `[frames, bins]`.
pub fn istft(
    spectra_frame_major: &[Complex32],
    frames: usize,
    bins: usize,
    hop: usize,
    length: Option<usize>,
) -> Vec<f32> {
    if frames == 0 || bins < 2 || hop == 0 || spectra_frame_major.len() < frames * bins {
        return Vec::new();
    }
    let mut result = Vec::new();
    istft_impl_into(
        frames,
        bins,
        hop,
        length,
        Vec::new,
        |_, _, _| {},
        |f, _, _, spec_buf| {
            spec_buf.copy_from_slice(&spectra_frame_major[f * bins..(f + 1) * bins]);
        },
        &mut result,
    );
    result
}

/// Inverse centered STFT from bin-major `[bins, frames]` written into a reusable buffer `out`.
pub(crate) fn istft_bin_major_into(
    spectra_bin_major: &[Complex32],
    bins: usize,
    frames: usize,
    hop: usize,
    length: Option<usize>,
    out: &mut Vec<f32>,
) {
    if frames == 0 || bins < 2 || hop == 0 || spectra_bin_major.len() < bins * frames {
        out.clear();
        return;
    }
    istft_impl_into(
        frames,
        bins,
        hop,
        length,
        Vec::new,
        |f_first, f_last, tile| {
            let nf = f_last - f_first + 1;
            let needed = nf * bins;
            if tile.len() < needed {
                tile.resize(needed, Complex32::new(0.0, 0.0));
            }
            const B_TILE: usize = 32;
            for b0 in (0..bins).step_by(B_TILE) {
                let b_end = (b0 + B_TILE).min(bins);
                for b in b0..b_end {
                    let src = &spectra_bin_major[b * frames + f_first..b * frames + f_first + nf];
                    for (df, &val) in src.iter().enumerate() {
                        tile[df * bins + b] = val;
                    }
                }
            }
        },
        |f, f_first, tile, spec_buf| {
            let df = f - f_first;
            spec_buf.copy_from_slice(&tile[df * bins..(df + 1) * bins]);
        },
        out,
    );
}

/// Inverse centered STFT from bin-major `[bins, frames]`.
/// Transposes each output chunk into a cache-local frame-major tile before inverse FFTs.
pub fn istft_bin_major(
    spectra_bin_major: &[Complex32],
    bins: usize,
    frames: usize,
    hop: usize,
    length: Option<usize>,
) -> Vec<f32> {
    let mut result = Vec::new();
    istft_bin_major_into(spectra_bin_major, bins, frames, hop, length, &mut result);
    result
}

fn geom_band_edges(n_fft: usize, band_count: usize) -> Vec<usize> {
    let start = 2.0f64;
    let stop = (n_fft / 2 + 1) as f64;
    let mut edges = Vec::with_capacity(band_count + 1);
    if band_count == 0 || stop <= start {
        return edges;
    }
    let log_start = start.ln();
    let log_stop = stop.ln();
    for i in 0..=band_count {
        let t = i as f64 / band_count as f64;
        let val = (log_start + t * (log_stop - log_start)).exp() as usize;
        if edges.last().copied() != Some(val) {
            edges.push(val);
        }
    }
    edges
}

pub(crate) fn median_f64(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        0.5 * (sorted[mid - 1] + sorted[mid])
    }
}

fn normalize_bands(
    mut bands: Vec<f64>,
    num_bands: usize,
    num_frames: usize,
    minimum_scale: f64,
) -> Option<(Vec<f64>, usize, usize)> {
    let mut raw_scales = Vec::with_capacity(num_bands);
    for b in 0..num_bands {
        let row = &mut bands[b * num_frames..(b + 1) * num_frames];
        let med = median_f64(row);
        for v in row.iter_mut() {
            *v -= med;
        }
        let abs_vals: Vec<f64> = row.iter().map(|v| v.abs()).collect();
        let scale = median_f64(&abs_vals);
        raw_scales.push(scale);
    }
    if median_f64(&raw_scales) < minimum_scale {
        return None;
    }
    for b in 0..num_bands {
        let denom = raw_scales[b] + 1e-6;
        let row = &mut bands[b * num_frames..(b + 1) * num_frames];
        for v in row.iter_mut() {
            *v = (*v / denom).clamp(-8.0, 8.0);
        }
    }
    Some((bands, num_bands, num_frames))
}

fn compute_log_magnitude_frames(
    signal: &[f64],
    n_fft: usize,
    hop: usize,
) -> (Vec<f64>, usize, usize) {
    let num_frames = (signal.len() - n_fft) / hop + 1;
    let bins = n_fft / 2 + 1;
    let window = cached_hann_f64(n_fft);
    let scale = 1.0 / window.iter().sum::<f64>();
    let r2c = plan_r2c_f64(n_fft);

    let mut mags = vec![0.0f64; num_frames * bins];
    mags.par_chunks_mut(bins).enumerate().for_each_init(
        || {
            (
                vec![0.0f64; n_fft],
                vec![Complex64::new(0.0, 0.0); bins],
                r2c.make_scratch_vec(),
            )
        },
        |(in_buf, spec_buf, scratch), (f, mag_row)| {
            let start = f * hop;
            let slice = &signal[start..start + n_fft];
            for k in 0..n_fft {
                in_buf[k] = slice[k] * window[k];
            }
            let _ = r2c.process_with_scratch(in_buf, spec_buf, scratch);
            for b in 0..bins {
                mag_row[b] = (20.0 * spec_buf[b].norm_sqr().sqrt() * scale).ln_1p();
            }
        },
    );
    (mags, num_frames, bins)
}

/// Positive log-spectral flux in geometrically spaced bands, returned band-major `[bands][frames]`.
pub fn log_flux_bands(
    signal: &[f64],
    n_fft: usize,
    hop: usize,
    band_count: usize,
    minimum_scale: f64,
) -> Option<(Vec<f64>, usize, usize)> {
    if n_fft < 128 || hop == 0 || signal.len() < n_fft {
        return None;
    }
    let edges = geom_band_edges(n_fft, band_count);
    if edges.len() < 3 {
        return None;
    }
    let (mags, num_frames, bins) = compute_log_magnitude_frames(signal, n_fft, hop);
    let num_bands = edges.len() - 1;
    let mut bands = vec![0.0f64; num_bands * num_frames];

    for b in 0..num_bands {
        let lo = edges[b];
        let hi = edges[b + 1];
        let width = (hi - lo) as f64;
        let row = &mut bands[b * num_frames..(b + 1) * num_frames];
        row[0] = 0.0;
        for f in 1..num_frames {
            let cur = &mags[f * bins..(f + 1) * bins];
            let prev = &mags[(f - 1) * bins..f * bins];
            let mut sum = 0.0;
            for k in lo..hi {
                let d = cur[k] - prev[k];
                if d > 0.0 {
                    sum += d;
                }
            }
            row[f] = sum / width;
        }
    }

    normalize_bands(bands, num_bands, num_frames, minimum_scale)
}

fn robust_band_scale(
    bands: &mut [f64],
    num_bands: usize,
    num_frames: usize,
    sparse_fallback: bool,
) -> Vec<f64> {
    let mut scales = Vec::with_capacity(num_bands);
    for b in 0..num_bands {
        let row = &mut bands[b * num_frames..(b + 1) * num_frames];
        let med = median_f64(row);
        for v in row.iter_mut() {
            *v -= med;
        }
        let abs_vals: Vec<f64> = row.iter().map(|v| v.abs()).collect();
        let raw_scale = median_f64(&abs_vals);
        let scale = if sparse_fallback && raw_scale <= 1e-6 {
            abs_vals.iter().sum::<f64>() / abs_vals.len().max(1) as f64
        } else {
            raw_scale
        };
        scales.push(scale);
        let denom = scale + 1e-6;
        for v in row.iter_mut() {
            *v = (*v / denom).clamp(-8.0, 8.0);
        }
    }
    scales
}

fn uniform_filter1d_nearest_f64(input: &[f64], window: usize, output: &mut [f64]) {
    let n = input.len();
    if n == 0 {
        return;
    }
    if window <= 1 {
        output.copy_from_slice(input);
        return;
    }
    let left = (window / 2) as isize;
    let right = (window - 1) as isize - left;
    let inv = 1.0 / window as f64;
    let clamp = |idx: isize| idx.clamp(0, (n - 1) as isize) as usize;

    let mut acc = 0.0;
    for k in -left..=right {
        acc += input[clamp(k)];
    }
    output[0] = acc * inv;
    for i in 1..n {
        acc += input[clamp(i as isize + right)] - input[clamp(i as isize - 1 - left)];
        output[i] = acc * inv;
    }
}

fn median_filter_7_nearest_f64(row: &mut [f64]) {
    let n = row.len();
    if n < 7 {
        return;
    }
    let src = row.to_vec();
    let mut buf = [0.0f64; 7];
    for i in 0..n {
        for (k, d) in (-3isize..=3).enumerate() {
            let idx = (i as isize + d).clamp(0, (n - 1) as isize) as usize;
            buf[k] = src[idx];
        }
        buf.sort_by(|a, b| a.total_cmp(b));
        row[i] = buf[3];
    }
}

/// Reverb-robust onset flux stacked with 0.5x local log-power contrast in geometric bands.
/// Returns `(band_major, 2 * bands, frames)`.
pub fn spectral_contrast_bands(
    signal: &[f64],
    n_fft: usize,
    hop: usize,
    band_count: usize,
    minimum_scale: f64,
    sample_rate: u32,
    contrast_seconds: f64,
) -> Option<(Vec<f64>, usize, usize)> {
    if n_fft < 128 || hop == 0 || signal.len() < n_fft || sample_rate == 0 {
        return None;
    }
    let edges = geom_band_edges(n_fft, band_count);
    if edges.len() < 3 {
        return None;
    }
    let num_bands = edges.len() - 1;
    let num_frames = (signal.len() - n_fft) / hop + 1;
    let rms = (signal.iter().map(|&v| v * v).sum::<f64>() / signal.len() as f64).sqrt();
    if !rms.is_finite() || rms <= 1e-12 {
        if minimum_scale > 0.0 {
            return None;
        }
        return Some((
            vec![0.0f64; 2 * num_bands * num_frames],
            2 * num_bands,
            num_frames,
        ));
    }

    let inv_rms = 1.0 / rms;
    let normalized: Vec<f64> = signal.iter().map(|&v| v * inv_rms).collect();
    let bins = n_fft / 2 + 1;
    let window = cached_hann_f64(n_fft);
    let scale = 1.0 / window.iter().sum::<f64>();
    let r2c = plan_r2c_f64(n_fft);

    let mut abs_spec = vec![0.0f64; num_frames * bins];
    abs_spec.par_chunks_mut(bins).enumerate().for_each_init(
        || {
            (
                vec![0.0f64; n_fft],
                vec![Complex64::new(0.0, 0.0); bins],
                r2c.make_scratch_vec(),
            )
        },
        |(in_buf, spec_buf, scratch), (f, out_row)| {
            let start = f * hop;
            let slice = &normalized[start..start + n_fft];
            for k in 0..n_fft {
                in_buf[k] = slice[k] * window[k];
            }
            let _ = r2c.process_with_scratch(in_buf, spec_buf, scratch);
            for b in 0..bins {
                out_row[b] = spec_buf[b].norm_sqr().sqrt() * scale;
            }
        },
    );

    let mut flux_bands = vec![0.0f64; num_bands * num_frames];
    let mut band_power = vec![0.0f64; num_bands * num_frames];

    for b in 0..num_bands {
        let lo = edges[b];
        let hi = edges[b + 1];
        let width = (hi - lo) as f64;
        let f_row = &mut flux_bands[b * num_frames..(b + 1) * num_frames];
        let p_row = &mut band_power[b * num_frames..(b + 1) * num_frames];
        for f in 0..num_frames {
            let cur = &abs_spec[f * bins..(f + 1) * bins];
            let mut p_sum = 0.0;
            for k in lo..hi {
                p_sum += cur[k] * cur[k];
            }
            p_row[f] = p_sum / width;
            if f == 0 {
                f_row[0] = 0.0;
            } else {
                let prev = &abs_spec[(f - 1) * bins..f * bins];
                let mut fl_sum = 0.0;
                for k in lo..hi {
                    let d = (2.0 * cur[k]).ln_1p() - (2.0 * prev[k]).ln_1p();
                    if d > 0.0 {
                        fl_sum += d;
                    }
                }
                f_row[f] = fl_sum / width;
            }
        }
    }

    let mean_bp = band_power.iter().sum::<f64>() / band_power.len().max(1) as f64;
    let power_floor = 1e-6 * mean_bp + 1e-20;
    let mut log_band: Vec<f64> = band_power.iter().map(|&p| (p + power_floor).ln()).collect();

    let contrast_frames =
        ((contrast_seconds * sample_rate as f64 / hop as f64).round() as usize).max(3);
    let mut contrast_bands = vec![0.0f64; num_bands * num_frames];
    let mut smooth_row = vec![0.0f64; num_frames];
    for b in 0..num_bands {
        let src = &log_band[b * num_frames..(b + 1) * num_frames];
        uniform_filter1d_nearest_f64(src, contrast_frames, &mut smooth_row);
        let dst = &mut contrast_bands[b * num_frames..(b + 1) * num_frames];
        for f in 0..num_frames {
            dst[f] = src[f] - smooth_row[f];
        }
    }
    let _ = &mut log_band;

    let _flux_scales = robust_band_scale(&mut flux_bands, num_bands, num_frames, true);
    let contrast_scales = robust_band_scale(&mut contrast_bands, num_bands, num_frames, false);
    if minimum_scale > 0.0 && median_f64(&contrast_scales) < minimum_scale {
        return None;
    }
    for v in &mut contrast_bands {
        *v *= 0.5;
    }

    let mut stacked = Vec::with_capacity(2 * num_bands * num_frames);
    stacked.extend_from_slice(&flux_bands);
    stacked.extend_from_slice(&contrast_bands);
    Some((stacked, 2 * num_bands, num_frames))
}

/// Normalized log-spectral shape across fine geometric bands, returned band-major `[bands][frames]`.
pub fn tonal_bands(
    signal: &[f64],
    n_fft: usize,
    hop: usize,
    band_count: usize,
    sample_rate: u32,
) -> Option<(Vec<f64>, usize, usize)> {
    if n_fft < 128 || hop == 0 || signal.len() < n_fft || sample_rate == 0 {
        return None;
    }
    let mut low_bin = ((60.0 * n_fft as f64 / sample_rate.max(1) as f64).round() as usize).max(2);
    if low_bin >= n_fft / 2 {
        low_bin = 2;
    }
    let stop = (n_fft / 2 + 1) as f64;
    let start = low_bin as f64;
    let mut edges = Vec::with_capacity(band_count + 1);
    let log_start = start.ln();
    let log_stop = stop.ln();
    for i in 0..=band_count {
        let t = i as f64 / band_count as f64;
        let val = (log_start + t * (log_stop - log_start)).exp() as usize;
        if edges.last().copied() != Some(val) {
            edges.push(val);
        }
    }
    if edges.len() < 3 {
        return None;
    }
    let num_bands = edges.len() - 1;
    let num_frames = (signal.len() - n_fft) / hop + 1;
    let rms = (signal.iter().map(|&v| v * v).sum::<f64>() / signal.len() as f64).sqrt();
    if !rms.is_finite() || rms <= 1e-12 {
        return Some((vec![0.0f64; num_bands * num_frames], num_bands, num_frames));
    }

    let inv_rms = 1.0 / rms;
    let normalized: Vec<f64> = signal.iter().map(|&v| v * inv_rms).collect();
    let bins = n_fft / 2 + 1;
    let window = cached_hann_f64(n_fft);
    let scale = 1.0 / window.iter().sum::<f64>();
    let r2c = plan_r2c_f64(n_fft);

    let mut powers = vec![0.0f64; num_frames * bins];
    powers.par_chunks_mut(bins).enumerate().for_each_init(
        || {
            (
                vec![0.0f64; n_fft],
                vec![Complex64::new(0.0, 0.0); bins],
                r2c.make_scratch_vec(),
            )
        },
        |(in_buf, spec_buf, scratch), (f, out_row)| {
            let start = f * hop;
            let slice = &normalized[start..start + n_fft];
            for k in 0..n_fft {
                in_buf[k] = slice[k] * window[k];
            }
            let _ = r2c.process_with_scratch(in_buf, spec_buf, scratch);
            for b in 0..bins {
                let s = spec_buf[b] * scale;
                out_row[b] = s.norm_sqr();
            }
        },
    );

    let mut band_power = vec![0.0f64; num_bands * num_frames];
    for b in 0..num_bands {
        let lo = edges[b];
        let hi = edges[b + 1];
        let width = (hi - lo) as f64;
        let row = &mut band_power[b * num_frames..(b + 1) * num_frames];
        for f in 0..num_frames {
            let cur = &powers[f * bins..(f + 1) * bins];
            let mut sum = 0.0;
            for k in lo..hi {
                sum += cur[k];
            }
            row[f] = sum / width;
        }
    }

    let mean_bp = band_power.iter().sum::<f64>() / band_power.len().max(1) as f64;
    let power_floor = 1e-6 * mean_bp + 1e-20;
    let mut log_band: Vec<f64> = band_power.iter().map(|&p| (p + power_floor).ln()).collect();

    if num_frames >= 7 {
        for b in 0..num_bands {
            median_filter_7_nearest_f64(&mut log_band[b * num_frames..(b + 1) * num_frames]);
        }
    }

    // Per-frame mean subtraction removes loudness & rhythmic envelopes.
    let inv_b = 1.0 / num_bands as f64;
    for f in 0..num_frames {
        let mut sum = 0.0;
        for b in 0..num_bands {
            sum += log_band[b * num_frames + f];
        }
        let mean = sum * inv_b;
        for b in 0..num_bands {
            log_band[b * num_frames + f] -= mean;
        }
    }

    let _scales = robust_band_scale(&mut log_band, num_bands, num_frames, true);
    Some((log_band, num_bands, num_frames))
}
