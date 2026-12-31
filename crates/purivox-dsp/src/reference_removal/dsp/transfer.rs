use std::sync::Mutex;

use num_complex::Complex32;
use rayon::prelude::*;

use crate::error::Result;
use crate::shared::progress::CancellationToken;

pub const MAX_TRANSFER_GAIN: f32 = 2.0;
pub const TRANSFER_ORDER: usize = 2;
const FRAME_INDEPENDENCE: f64 = 0.125;
const BIN_INDEPENDENCE: f64 = 1.4;
const TRANSFER_FREQ_SIGMA: f64 = 0.75;
const RELATIVE_LOADING: f32 = 2e-4;
const TAIL_RT60_SECONDS: [f64; 4] = [0.15, 0.4, 1.0, 2.0];
const CTF_MAX_TAPS: usize = 8;
const CTF_BIN_GATE_COH: f64 = 0.06;
const CTF_CAUSAL_RATIO: f64 = 2.0;
const CTF_GATE_LOW: f32 = 0.05;
const CTF_GATE_HIGH: f32 = 0.16;
const CTF_EARLY_EXIT_RATIO: f32 = 1.5e-4;

/// `scipy.ndimage` `mode="reflect"` half-sample symmetric index (`d c b a | a b c d | d c b a`).
#[inline]
pub(crate) fn ndimage_reflect(mut idx: isize, len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    let period = 2 * len as isize;
    idx = idx.rem_euclid(period);
    if idx >= len as isize {
        (period - 1 - idx) as usize
    } else {
        idx as usize
    }
}

/// Build a normalized 1D Gaussian kernel matching `scipy.ndimage.gaussian_filter1d` (`truncate=4.0`).
pub(crate) fn gaussian_kernel(sigma: f64) -> Vec<f32> {
    if sigma <= 0.0 {
        return vec![1.0];
    }
    let radius = (4.0 * sigma + 0.5) as isize;
    if radius <= 0 {
        return vec![1.0];
    }
    let mut k = Vec::with_capacity((2 * radius + 1) as usize);
    let inv2s2 = -0.5 / (sigma * sigma);
    let mut sum = 0.0f64;
    for d in -radius..=radius {
        let w = (inv2s2 * (d * d) as f64).exp();
        k.push(w);
        sum += w;
    }
    let inv = 1.0 / sum;
    k.into_iter().map(|w| (w * inv) as f32).collect()
}

/// Reusable scratch buffers for spectral smoothing and transfer estimation across blocks.
#[derive(Default)]
pub struct BlockScratch {
    pub real_a: Vec<f32>,
    pub real_b: Vec<f32>,
    pub cplx_a: Vec<Complex32>,
    pub cplx_b: Vec<Complex32>,
    pub(crate) strip_pool: Mutex<Vec<StripScratch>>,
    multi_strip_pool: Mutex<Vec<MultiStripScratch>>,
}

struct Pooled<'a, T: Default> {
    inner: Option<T>,
    pool: &'a Mutex<Vec<T>>,
}

impl<'a, T: Default> Pooled<'a, T> {
    fn acquire(pool: &'a Mutex<Vec<T>>) -> Self {
        let inner = pool
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop()
            .unwrap_or_default();
        Self {
            inner: Some(inner),
            pool,
        }
    }
}

impl<T: Default> std::ops::Deref for Pooled<'_, T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        self.inner.as_ref().expect("pooled scratch present")
    }
}

impl<T: Default> std::ops::DerefMut for Pooled<'_, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.inner.as_mut().expect("pooled scratch present")
    }
}

impl<T: Default> Drop for Pooled<'_, T> {
    fn drop(&mut self) {
        if let Some(s) = self.inner.take() {
            self.pool.lock().unwrap_or_else(|p| p.into_inner()).push(s);
        }
    }
}

type PooledStrip<'a> = Pooled<'a, StripScratch>;

impl BlockScratch {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn ensure_real(&mut self, len: usize) {
        if self.real_a.len() < len {
            self.real_a.resize(len, 0.0);
        }
        if self.real_b.len() < len {
            self.real_b.resize(len, 0.0);
        }
    }

    #[inline]
    pub fn ensure_cplx(&mut self, len: usize) {
        if self.cplx_a.len() < len {
            self.cplx_a.resize(len, Complex32::new(0.0, 0.0));
        }
        if self.cplx_b.len() < len {
            self.cplx_b.resize(len, Complex32::new(0.0, 0.0));
        }
    }
}

/// O(N) sliding-sum box filter along a 1D slice (`scipy.ndimage.uniform_filter1d(..., mode="reflect")`).
#[inline]
fn fill_prefix_real<F: Fn(usize) -> f32>(n: usize, prefix: &mut [f64], val_fn: F) {
    prefix[0] = 0.0;
    let mut acc = 0.0f64;
    for i in 0..n {
        acc += val_fn(i) as f64;
        prefix[i + 1] = acc;
    }
}

#[inline]
fn fill_prefix_complex<F: Fn(usize) -> Complex32>(
    n: usize,
    pre_re: &mut [f64],
    pre_im: &mut [f64],
    val_fn: F,
) {
    pre_re[0] = 0.0;
    pre_im[0] = 0.0;
    let mut ar = 0.0f64;
    let mut ai = 0.0f64;
    for i in 0..n {
        let v = val_fn(i);
        ar += v.re as f64;
        ai += v.im as f64;
        pre_re[i + 1] = ar;
        pre_im[i + 1] = ai;
    }
}

/// Extract a half-sample reflected box mean of length `window` (clamped to `1..=n`) from an
/// `f64` prefix sum of length `n + 1`. Matches `uniform_filter1d_reflect` without re-reading
/// the source row or carrying a serial loop dependency in the interior.
#[inline]
fn box_mean_from_prefix_real(prefix: &[f64], n: usize, window: usize, out: &mut [f32]) {
    debug_assert_eq!(out.len(), n);
    debug_assert!(prefix.len() > n);
    if n == 0 {
        return;
    }
    let w = window.clamp(1, n);
    if w <= 1 {
        for ((dst, &p1), &p0) in out.iter_mut().zip(&prefix[1..=n]).zip(&prefix[..n]) {
            *dst = (p1 - p0) as f32;
        }
        return;
    }
    let left = w / 2;
    let right = w - 1 - left;
    let inv = 1.0 / w as f64;
    let total = prefix[n];

    let left_end = left.min(n);
    for (i, dst) in out[..left_end].iter_mut().enumerate() {
        let neg = left - i; // 1..=left
        let hi_raw = i + right;
        let hi = hi_raw.min(n - 1);
        let mut sum = prefix[neg] + prefix[hi + 1];
        if hi_raw >= n {
            sum += total - prefix[2 * n - 1 - hi_raw];
        }
        *dst = (sum * inv) as f32;
    }

    let right_start = n.saturating_sub(right).max(left_end);
    let hi_slice = &prefix[left_end + right + 1..right_start + right + 1];
    let lo_slice = &prefix[left_end - left..right_start - left];
    for ((dst, &hi), &lo) in out[left_end..right_start]
        .iter_mut()
        .zip(hi_slice.iter())
        .zip(lo_slice.iter())
    {
        *dst = ((hi - lo) * inv) as f32;
    }

    for (off, dst) in out[right_start..n].iter_mut().enumerate() {
        let i = right_start + off;
        let lo = i - left;
        let hi_raw = i + right;
        let sum = (total - prefix[lo]) + (total - prefix[2 * n - 1 - hi_raw]);
        *dst = (sum * inv) as f32;
    }
}

#[inline]
fn box_mean_from_prefix_complex(
    pre_re: &[f64],
    pre_im: &[f64],
    n: usize,
    window: usize,
    out: &mut [Complex32],
) {
    debug_assert_eq!(out.len(), n);
    debug_assert!(pre_re.len() > n && pre_im.len() > n);
    if n == 0 {
        return;
    }
    let w = window.clamp(1, n);
    if w <= 1 {
        for i in 0..n {
            out[i] = Complex32::new(
                (pre_re[i + 1] - pre_re[i]) as f32,
                (pre_im[i + 1] - pre_im[i]) as f32,
            );
        }
        return;
    }
    let left = w / 2;
    let right = w - 1 - left;
    let inv = 1.0 / w as f64;
    let tot_re = pre_re[n];
    let tot_im = pre_im[n];

    let left_end = left.min(n);
    for (i, dst) in out[..left_end].iter_mut().enumerate() {
        let neg = left - i;
        let hi_raw = i + right;
        let hi = hi_raw.min(n - 1);
        let mut sr = pre_re[neg] + pre_re[hi + 1];
        let mut si = pre_im[neg] + pre_im[hi + 1];
        if hi_raw >= n {
            let ref_idx = 2 * n - 1 - hi_raw;
            sr += tot_re - pre_re[ref_idx];
            si += tot_im - pre_im[ref_idx];
        }
        *dst = Complex32::new((sr * inv) as f32, (si * inv) as f32);
    }

    let right_start = n.saturating_sub(right).max(left_end);
    let hr = &pre_re[left_end + right + 1..right_start + right + 1];
    let lr = &pre_re[left_end - left..right_start - left];
    let hi = &pre_im[left_end + right + 1..right_start + right + 1];
    let li = &pre_im[left_end - left..right_start - left];
    for ((dst, (&r1, &r0)), (&i1, &i0)) in out[left_end..right_start]
        .iter_mut()
        .zip(hr.iter().zip(lr.iter()))
        .zip(hi.iter().zip(li.iter()))
    {
        *dst = Complex32::new(((r1 - r0) * inv) as f32, ((i1 - i0) * inv) as f32);
    }

    for (off, dst) in out[right_start..n].iter_mut().enumerate() {
        let i = right_start + off;
        let lo = i - left;
        let ref_idx = 2 * n - 1 - (i + right);
        let sr = (tot_re - pre_re[lo]) + (tot_re - pre_re[ref_idx]);
        let si = (tot_im - pre_im[lo]) + (tot_im - pre_im[ref_idx]);
        *dst = Complex32::new((sr * inv) as f32, (si * inv) as f32);
    }
}

#[inline]
pub fn uniform_filter1d_reflect(input: &[f32], window: usize, output: &mut [f32]) {
    let n = input.len();
    debug_assert_eq!(n, output.len());
    if n == 0 {
        return;
    }
    if window <= 1 {
        output.copy_from_slice(input);
        return;
    }
    let left = (window / 2) as isize;
    let right = (window - 1) as isize - left;
    let left_u = left as usize;
    let right_u = right as usize;
    let inv = 1.0 / window as f64;

    let mut acc = 0.0f64;
    for k in -left..=right {
        acc += input[ndimage_reflect(k, n)] as f64;
    }
    output[0] = (acc * inv) as f32;

    let left_end = (left_u + 1).min(n);
    for i in 1..left_end {
        let old_idx = ndimage_reflect(i as isize - 1 - left, n);
        let new_idx = ndimage_reflect(i as isize + right, n);
        acc += input[new_idx] as f64 - input[old_idx] as f64;
        output[i] = (acc * inv) as f32;
    }

    let right_start = n.saturating_sub(right_u).max(left_end);
    for i in left_end..right_start {
        acc += input[i + right_u] as f64 - input[i - 1 - left_u] as f64;
        output[i] = (acc * inv) as f32;
    }

    for i in right_start..n {
        let old_idx = ndimage_reflect(i as isize - 1 - left, n);
        let new_idx = ndimage_reflect(i as isize + right, n);
        acc += input[new_idx] as f64 - input[old_idx] as f64;
        output[i] = (acc * inv) as f32;
    }
}

/// Fused O(N) sliding-sum box filter computing means of `v` and `v * v` in one pass.
#[inline]
fn uniform_filter1d_reflect_pair_sq(
    input: &[f32],
    window: usize,
    out_v: &mut [f32],
    out_v2: &mut [f32],
) {
    let n = input.len();
    debug_assert_eq!(n, out_v.len());
    debug_assert_eq!(n, out_v2.len());
    if n == 0 {
        return;
    }
    if window <= 1 {
        for i in 0..n {
            let v = input[i];
            out_v[i] = v;
            out_v2[i] = v * v;
        }
        return;
    }
    let left = (window / 2) as isize;
    let right = (window - 1) as isize - left;
    let left_u = left as usize;
    let right_u = right as usize;
    let inv = 1.0 / window as f64;

    let mut acc1 = 0.0f64;
    let mut acc2 = 0.0f64;
    for k in -left..=right {
        let v = input[ndimage_reflect(k, n)] as f64;
        acc1 += v;
        acc2 += v * v;
    }
    out_v[0] = (acc1 * inv) as f32;
    out_v2[0] = (acc2 * inv) as f32;

    let left_end = (left_u + 1).min(n);
    for i in 1..left_end {
        let vo = input[ndimage_reflect(i as isize - 1 - left, n)] as f64;
        let vn = input[ndimage_reflect(i as isize + right, n)] as f64;
        acc1 += vn - vo;
        acc2 += vn * vn - vo * vo;
        out_v[i] = (acc1 * inv) as f32;
        out_v2[i] = (acc2 * inv) as f32;
    }

    let right_start = n.saturating_sub(right_u).max(left_end);
    for i in left_end..right_start {
        let vo = input[i - 1 - left_u] as f64;
        let vn = input[i + right_u] as f64;
        acc1 += vn - vo;
        acc2 += vn * vn - vo * vo;
        out_v[i] = (acc1 * inv) as f32;
        out_v2[i] = (acc2 * inv) as f32;
    }

    for i in right_start..n {
        let vo = input[ndimage_reflect(i as isize - 1 - left, n)] as f64;
        let vn = input[ndimage_reflect(i as isize + right, n)] as f64;
        acc1 += vn - vo;
        acc2 += vn * vn - vo * vo;
        out_v[i] = (acc1 * inv) as f32;
        out_v2[i] = (acc2 * inv) as f32;
    }
}

/// Fused O(N) sliding-sum box filter computing means of `r`, `r * r`, and `r * m` in one pass.
#[inline]
fn uniform_filter1d_reflect_triple(
    r_row: &[f32],
    m_row: &[f32],
    window: usize,
    out_r: &mut [f32],
    out_r2: &mut [f32],
    out_rm: &mut [f32],
) {
    let n = r_row.len();
    debug_assert_eq!(n, m_row.len());
    debug_assert_eq!(n, out_r.len());
    debug_assert_eq!(n, out_r2.len());
    debug_assert_eq!(n, out_rm.len());
    if n == 0 {
        return;
    }
    if window <= 1 {
        for i in 0..n {
            let rv = r_row[i];
            let mv = m_row[i];
            out_r[i] = rv;
            out_r2[i] = rv * rv;
            out_rm[i] = rv * mv;
        }
        return;
    }
    let left = (window / 2) as isize;
    let right = (window - 1) as isize - left;
    let left_u = left as usize;
    let right_u = right as usize;
    let inv = 1.0 / window as f64;

    let mut acc_r = 0.0f64;
    let mut acc_r2 = 0.0f64;
    let mut acc_rm = 0.0f64;
    for k in -left..=right {
        let idx = ndimage_reflect(k, n);
        let rv = r_row[idx] as f64;
        let mv = m_row[idx] as f64;
        acc_r += rv;
        acc_r2 += rv * rv;
        acc_rm += rv * mv;
    }
    out_r[0] = (acc_r * inv) as f32;
    out_r2[0] = (acc_r2 * inv) as f32;
    out_rm[0] = (acc_rm * inv) as f32;

    let left_end = (left_u + 1).min(n);
    for i in 1..left_end {
        let oi = ndimage_reflect(i as isize - 1 - left, n);
        let ni = ndimage_reflect(i as isize + right, n);
        let ro = r_row[oi] as f64;
        let mo = m_row[oi] as f64;
        let rn = r_row[ni] as f64;
        let mn = m_row[ni] as f64;
        acc_r += rn - ro;
        acc_r2 += rn * rn - ro * ro;
        acc_rm += rn * mn - ro * mo;
        out_r[i] = (acc_r * inv) as f32;
        out_r2[i] = (acc_r2 * inv) as f32;
        out_rm[i] = (acc_rm * inv) as f32;
    }

    let right_start = n.saturating_sub(right_u).max(left_end);
    for i in left_end..right_start {
        let oi = i - 1 - left_u;
        let ni = i + right_u;
        let ro = r_row[oi] as f64;
        let mo = m_row[oi] as f64;
        let rn = r_row[ni] as f64;
        let mn = m_row[ni] as f64;
        acc_r += rn - ro;
        acc_r2 += rn * rn - ro * ro;
        acc_rm += rn * mn - ro * mo;
        out_r[i] = (acc_r * inv) as f32;
        out_r2[i] = (acc_r2 * inv) as f32;
        out_rm[i] = (acc_rm * inv) as f32;
    }

    for i in right_start..n {
        let oi = ndimage_reflect(i as isize - 1 - left, n);
        let ni = ndimage_reflect(i as isize + right, n);
        let ro = r_row[oi] as f64;
        let mo = m_row[oi] as f64;
        let rn = r_row[ni] as f64;
        let mn = m_row[ni] as f64;
        acc_r += rn - ro;
        acc_r2 += rn * rn - ro * ro;
        acc_rm += rn * mn - ro * mo;
        out_r[i] = (acc_r * inv) as f32;
        out_r2[i] = (acc_r2 * inv) as f32;
        out_rm[i] = (acc_rm * inv) as f32;
    }
}

/// Fused O(N) sliding-sum box filter evaluating `val_fn(idx)` on the fly.
#[inline]
fn uniform_filter1d_reflect_fn<F: Fn(usize) -> f32>(
    n: usize,
    window: usize,
    output: &mut [f32],
    val_fn: F,
) {
    debug_assert_eq!(n, output.len());
    if n == 0 {
        return;
    }
    if window <= 1 {
        for i in 0..n {
            output[i] = val_fn(i);
        }
        return;
    }
    let left = (window / 2) as isize;
    let right = (window - 1) as isize - left;
    let left_u = left as usize;
    let right_u = right as usize;
    let inv = 1.0 / window as f64;

    let mut acc = 0.0f64;
    for k in -left..=right {
        acc += val_fn(ndimage_reflect(k, n)) as f64;
    }
    output[0] = (acc * inv) as f32;

    let left_end = (left_u + 1).min(n);
    for i in 1..left_end {
        let old_idx = ndimage_reflect(i as isize - 1 - left, n);
        let new_idx = ndimage_reflect(i as isize + right, n);
        acc += val_fn(new_idx) as f64 - val_fn(old_idx) as f64;
        output[i] = (acc * inv) as f32;
    }

    let right_start = n.saturating_sub(right_u).max(left_end);
    for i in left_end..right_start {
        acc += val_fn(i + right_u) as f64 - val_fn(i - 1 - left_u) as f64;
        output[i] = (acc * inv) as f32;
    }

    for i in right_start..n {
        let old_idx = ndimage_reflect(i as isize - 1 - left, n);
        let new_idx = ndimage_reflect(i as isize + right, n);
        acc += val_fn(new_idx) as f64 - val_fn(old_idx) as f64;
        output[i] = (acc * inv) as f32;
    }
}

/// O(N) sliding-sum box filter on a 1D complex slice.
#[inline]
pub fn uniform_filter1d_reflect_complex(
    input: &[Complex32],
    window: usize,
    output: &mut [Complex32],
) {
    let n = input.len();
    debug_assert_eq!(n, output.len());
    if n == 0 {
        return;
    }
    if window <= 1 {
        output.copy_from_slice(input);
        return;
    }
    let left = (window / 2) as isize;
    let right = (window - 1) as isize - left;
    let left_u = left as usize;
    let right_u = right as usize;
    let inv = 1.0 / window as f64;

    let mut acc_re = 0.0f64;
    let mut acc_im = 0.0f64;
    for k in -left..=right {
        let v = input[ndimage_reflect(k, n)];
        acc_re += v.re as f64;
        acc_im += v.im as f64;
    }
    output[0] = Complex32::new((acc_re * inv) as f32, (acc_im * inv) as f32);

    let left_end = (left_u + 1).min(n);
    for i in 1..left_end {
        let old_v = input[ndimage_reflect(i as isize - 1 - left, n)];
        let new_v = input[ndimage_reflect(i as isize + right, n)];
        acc_re += new_v.re as f64 - old_v.re as f64;
        acc_im += new_v.im as f64 - old_v.im as f64;
        output[i] = Complex32::new((acc_re * inv) as f32, (acc_im * inv) as f32);
    }

    let right_start = n.saturating_sub(right_u).max(left_end);
    for i in left_end..right_start {
        let old_v = input[i - 1 - left_u];
        let new_v = input[i + right_u];
        acc_re += new_v.re as f64 - old_v.re as f64;
        acc_im += new_v.im as f64 - old_v.im as f64;
        output[i] = Complex32::new((acc_re * inv) as f32, (acc_im * inv) as f32);
    }

    for i in right_start..n {
        let old_v = input[ndimage_reflect(i as isize - 1 - left, n)];
        let new_v = input[ndimage_reflect(i as isize + right, n)];
        acc_re += new_v.re as f64 - old_v.re as f64;
        acc_im += new_v.im as f64 - old_v.im as f64;
        output[i] = Complex32::new((acc_re * inv) as f32, (acc_im * inv) as f32);
    }
}

/// Fused O(N) sliding-sum box filter on a 1D complex sequence evaluated via `val_fn(idx)`.
#[inline]
fn uniform_filter1d_reflect_complex_fn<F: Fn(usize) -> Complex32>(
    n: usize,
    window: usize,
    output: &mut [Complex32],
    val_fn: F,
) {
    debug_assert_eq!(n, output.len());
    if n == 0 {
        return;
    }
    if window <= 1 {
        for i in 0..n {
            output[i] = val_fn(i);
        }
        return;
    }
    let left = (window / 2) as isize;
    let right = (window - 1) as isize - left;
    let left_u = left as usize;
    let right_u = right as usize;
    let inv = 1.0 / window as f64;

    let mut acc_re = 0.0f64;
    let mut acc_im = 0.0f64;
    for k in -left..=right {
        let v = val_fn(ndimage_reflect(k, n));
        acc_re += v.re as f64;
        acc_im += v.im as f64;
    }
    output[0] = Complex32::new((acc_re * inv) as f32, (acc_im * inv) as f32);

    let left_end = (left_u + 1).min(n);
    for i in 1..left_end {
        let old_v = val_fn(ndimage_reflect(i as isize - 1 - left, n));
        let new_v = val_fn(ndimage_reflect(i as isize + right, n));
        acc_re += new_v.re as f64 - old_v.re as f64;
        acc_im += new_v.im as f64 - old_v.im as f64;
        output[i] = Complex32::new((acc_re * inv) as f32, (acc_im * inv) as f32);
    }

    let right_start = n.saturating_sub(right_u).max(left_end);
    for i in left_end..right_start {
        let old_v = val_fn(i - 1 - left_u);
        let new_v = val_fn(i + right_u);
        acc_re += new_v.re as f64 - old_v.re as f64;
        acc_im += new_v.im as f64 - old_v.im as f64;
        output[i] = Complex32::new((acc_re * inv) as f32, (acc_im * inv) as f32);
    }

    for i in right_start..n {
        let old_v = val_fn(ndimage_reflect(i as isize - 1 - left, n));
        let new_v = val_fn(ndimage_reflect(i as isize + right, n));
        acc_re += new_v.re as f64 - old_v.re as f64;
        acc_im += new_v.im as f64 - old_v.im as f64;
        output[i] = Complex32::new((acc_re * inv) as f32, (acc_im * inv) as f32);
    }
}

/// Symmetric frequency-axis Gaussian convolution with optional post-multiply `scale` (write-only).
fn freq_gaussian_real_into(
    src: &[f32],
    bins: usize,
    frames: usize,
    kf: &[f32],
    scale: Option<&[f32]>,
    out: &mut [f32],
) {
    let radius = (kf.len() / 2) as isize;
    out[..bins * frames]
        .par_chunks_mut(frames)
        .enumerate()
        .for_each(|(b, out_row)| {
            let s_row = scale.map(|s| &s[b * frames..(b + 1) * frames]);
            let r0 = &src[b * frames..(b + 1) * frames];
            match radius {
                4 => {
                    let w0 = kf[4];
                    let w1 = kf[3];
                    let w2 = kf[2];
                    let w3 = kf[1];
                    let w4 = kf[0];
                    let rm1 = &src[ndimage_reflect(b as isize - 1, bins) * frames..];
                    let rp1 = &src[ndimage_reflect(b as isize + 1, bins) * frames..];
                    let rm2 = &src[ndimage_reflect(b as isize - 2, bins) * frames..];
                    let rp2 = &src[ndimage_reflect(b as isize + 2, bins) * frames..];
                    let rm3 = &src[ndimage_reflect(b as isize - 3, bins) * frames..];
                    let rp3 = &src[ndimage_reflect(b as isize + 3, bins) * frames..];
                    let rm4 = &src[ndimage_reflect(b as isize - 4, bins) * frames..];
                    let rp4 = &src[ndimage_reflect(b as isize + 4, bins) * frames..];
                    if let Some(sc) = s_row {
                        for f in 0..frames {
                            let v = r0[f] * w0
                                + (rm1[f] + rp1[f]) * w1
                                + (rm2[f] + rp2[f]) * w2
                                + (rm3[f] + rp3[f]) * w3
                                + (rm4[f] + rp4[f]) * w4;
                            out_row[f] = v * sc[f];
                        }
                    } else {
                        for f in 0..frames {
                            out_row[f] = r0[f] * w0
                                + (rm1[f] + rp1[f]) * w1
                                + (rm2[f] + rp2[f]) * w2
                                + (rm3[f] + rp3[f]) * w3
                                + (rm4[f] + rp4[f]) * w4;
                        }
                    }
                }
                1 => {
                    let w0 = kf[1];
                    let w1 = kf[0];
                    let rm1 = &src[ndimage_reflect(b as isize - 1, bins) * frames..];
                    let rp1 = &src[ndimage_reflect(b as isize + 1, bins) * frames..];
                    if let Some(sc) = s_row {
                        for f in 0..frames {
                            out_row[f] = (r0[f] * w0 + (rm1[f] + rp1[f]) * w1) * sc[f];
                        }
                    } else {
                        for f in 0..frames {
                            out_row[f] = r0[f] * w0 + (rm1[f] + rp1[f]) * w1;
                        }
                    }
                }
                2 => {
                    let w0 = kf[2];
                    let w1 = kf[1];
                    let w2 = kf[0];
                    let rm1 = &src[ndimage_reflect(b as isize - 1, bins) * frames..];
                    let rp1 = &src[ndimage_reflect(b as isize + 1, bins) * frames..];
                    let rm2 = &src[ndimage_reflect(b as isize - 2, bins) * frames..];
                    let rp2 = &src[ndimage_reflect(b as isize + 2, bins) * frames..];
                    if let Some(sc) = s_row {
                        for f in 0..frames {
                            let v = r0[f] * w0 + (rm1[f] + rp1[f]) * w1 + (rm2[f] + rp2[f]) * w2;
                            out_row[f] = v * sc[f];
                        }
                    } else {
                        for f in 0..frames {
                            out_row[f] =
                                r0[f] * w0 + (rm1[f] + rp1[f]) * w1 + (rm2[f] + rp2[f]) * w2;
                        }
                    }
                }
                _ => {
                    let r_u = radius as usize;
                    let w0 = kf[r_u];
                    for f in 0..frames {
                        out_row[f] = r0[f] * w0;
                    }
                    for d in 1..=r_u {
                        let wd = kf[r_u - d];
                        let rm = &src[ndimage_reflect(b as isize - d as isize, bins) * frames..];
                        let rp = &src[ndimage_reflect(b as isize + d as isize, bins) * frames..];
                        for f in 0..frames {
                            out_row[f] += (rm[f] + rp[f]) * wd;
                        }
                    }
                    if let Some(sc) = s_row {
                        for f in 0..frames {
                            out_row[f] *= sc[f];
                        }
                    }
                }
            }
        });
}

/// Symmetric frequency-axis Gaussian convolution on complex spectra with optional post-multiply `scale`.
fn freq_gaussian_complex_into(
    src: &[Complex32],
    bins: usize,
    frames: usize,
    kf: &[f32],
    scale: Option<&[f32]>,
    out: &mut [Complex32],
) {
    let radius = (kf.len() / 2) as isize;
    out[..bins * frames]
        .par_chunks_mut(frames)
        .enumerate()
        .for_each(|(b, out_row)| {
            let s_row = scale.map(|s| &s[b * frames..(b + 1) * frames]);
            let r0 = &src[b * frames..(b + 1) * frames];
            match radius {
                4 => {
                    let w0 = kf[4];
                    let w1 = kf[3];
                    let w2 = kf[2];
                    let w3 = kf[1];
                    let w4 = kf[0];
                    let rm1 = &src[ndimage_reflect(b as isize - 1, bins) * frames..];
                    let rp1 = &src[ndimage_reflect(b as isize + 1, bins) * frames..];
                    let rm2 = &src[ndimage_reflect(b as isize - 2, bins) * frames..];
                    let rp2 = &src[ndimage_reflect(b as isize + 2, bins) * frames..];
                    let rm3 = &src[ndimage_reflect(b as isize - 3, bins) * frames..];
                    let rp3 = &src[ndimage_reflect(b as isize + 3, bins) * frames..];
                    let rm4 = &src[ndimage_reflect(b as isize - 4, bins) * frames..];
                    let rp4 = &src[ndimage_reflect(b as isize + 4, bins) * frames..];
                    if let Some(sc) = s_row {
                        for f in 0..frames {
                            let re = r0[f].re * w0
                                + (rm1[f].re + rp1[f].re) * w1
                                + (rm2[f].re + rp2[f].re) * w2
                                + (rm3[f].re + rp3[f].re) * w3
                                + (rm4[f].re + rp4[f].re) * w4;
                            let im = r0[f].im * w0
                                + (rm1[f].im + rp1[f].im) * w1
                                + (rm2[f].im + rp2[f].im) * w2
                                + (rm3[f].im + rp3[f].im) * w3
                                + (rm4[f].im + rp4[f].im) * w4;
                            let s = sc[f];
                            out_row[f] = Complex32::new(re * s, im * s);
                        }
                    } else {
                        for f in 0..frames {
                            let re = r0[f].re * w0
                                + (rm1[f].re + rp1[f].re) * w1
                                + (rm2[f].re + rp2[f].re) * w2
                                + (rm3[f].re + rp3[f].re) * w3
                                + (rm4[f].re + rp4[f].re) * w4;
                            let im = r0[f].im * w0
                                + (rm1[f].im + rp1[f].im) * w1
                                + (rm2[f].im + rp2[f].im) * w2
                                + (rm3[f].im + rp3[f].im) * w3
                                + (rm4[f].im + rp4[f].im) * w4;
                            out_row[f] = Complex32::new(re, im);
                        }
                    }
                }
                _ => {
                    let r_u = radius as usize;
                    let w0 = kf[r_u];
                    for f in 0..frames {
                        out_row[f] = Complex32::new(r0[f].re * w0, r0[f].im * w0);
                    }
                    for d in 1..=r_u {
                        let wd = kf[r_u - d];
                        let rm = &src[ndimage_reflect(b as isize - d as isize, bins) * frames..];
                        let rp = &src[ndimage_reflect(b as isize + d as isize, bins) * frames..];
                        for f in 0..frames {
                            out_row[f].re += (rm[f].re + rp[f].re) * wd;
                            out_row[f].im += (rm[f].im + rp[f].im) * wd;
                        }
                    }
                    if let Some(sc) = s_row {
                        for f in 0..frames {
                            let s = sc[f];
                            out_row[f].re *= s;
                            out_row[f].im *= s;
                        }
                    }
                }
            }
        });
}

/// 1D Gaussian filter along a contiguous slice (`mode="reflect"`).
#[inline]
pub fn gaussian_filter1d_reflect(input: &[f32], kernel: &[f32], output: &mut [f32]) {
    let n = input.len();
    debug_assert_eq!(n, output.len());
    if n == 0 {
        return;
    }
    let radius = (kernel.len() / 2) as isize;
    if radius == 0 {
        output.copy_from_slice(input);
        return;
    }
    let r_usize = radius as usize;
    // Left boundary
    let left_end = r_usize.min(n);
    for i in 0..left_end {
        let mut acc = 0.0f32;
        for (ki, &w) in kernel.iter().enumerate() {
            let idx = ndimage_reflect(i as isize + ki as isize - radius, n);
            acc += input[idx] * w;
        }
        output[i] = acc;
    }
    // Interior (no bounds checks)
    let right_start = n.saturating_sub(r_usize).max(left_end);
    for i in left_end..right_start {
        let base = i - r_usize;
        let mut acc = 0.0f32;
        for (ki, &w) in kernel.iter().enumerate() {
            acc += input[base + ki] * w;
        }
        output[i] = acc;
    }
    // Right boundary
    for i in right_start..n {
        let mut acc = 0.0f32;
        for (ki, &w) in kernel.iter().enumerate() {
            let idx = ndimage_reflect(i as isize + ki as isize - radius, n);
            acc += input[idx] * w;
        }
        output[i] = acc;
    }
}

/// 2D Gaussian filter on a bin-major `[bins][frames]` real spectrum (`mode="reflect"`),
/// writing into `out` using `tmp` as scratch.
pub(crate) fn gaussian_filter_2d_reflect_into(
    input: &[f32],
    bins: usize,
    frames: usize,
    sigma_time: f64,
    sigma_freq: f64,
    tmp: &mut [f32],
    out: &mut [f32],
) {
    let total = bins * frames;
    let kt = gaussian_kernel(sigma_time);
    let kf = gaussian_kernel(sigma_freq);

    if kf.len() <= 1 {
        if kt.len() > 1 {
            out[..total]
                .par_chunks_mut(frames)
                .enumerate()
                .for_each(|(b, out_row)| {
                    let in_row = &input[b * frames..(b + 1) * frames];
                    gaussian_filter1d_reflect(in_row, &kt, out_row);
                });
        } else {
            out[..total].copy_from_slice(&input[..total]);
        }
        return;
    }

    if kt.len() > 1 {
        tmp[..total]
            .par_chunks_mut(frames)
            .enumerate()
            .for_each(|(b, out_row)| {
                let in_row = &input[b * frames..(b + 1) * frames];
                gaussian_filter1d_reflect(in_row, &kt, out_row);
            });
        freq_gaussian_real_into(&tmp[..total], bins, frames, &kf, None, &mut out[..total]);
    } else {
        freq_gaussian_real_into(&input[..total], bins, frames, &kf, None, &mut out[..total]);
    }
}

/// 2D Gaussian filter on a bin-major `[bins][frames]` real spectrum (`mode="reflect"`).
pub fn gaussian_filter_2d_reflect(
    input: &[f32],
    bins: usize,
    frames: usize,
    sigma_time: f64,
    sigma_freq: f64,
) -> Vec<f32> {
    let total = bins * frames;
    let mut tmp = vec![0.0f32; total];
    let mut out = vec![0.0f32; total];
    gaussian_filter_2d_reflect_into(
        input, bins, frames, sigma_time, sigma_freq, &mut tmp, &mut out,
    );
    out
}

/// Smooth a bin-major `[bins][frames]` real spectrum into `out` using `tmp` as scratch.
pub(crate) fn spectral_smooth_into(
    values: &[f32],
    bins: usize,
    frames: usize,
    sigma_time: f64,
    sigma_frequency: f64,
    tmp: &mut [f32],
    out: &mut [f32],
) {
    let total = bins * frames;
    let window = ((6.0 * sigma_time).round() as usize).max(1);
    let kf = if sigma_frequency > 0.0 {
        gaussian_kernel(sigma_frequency)
    } else {
        Vec::new()
    };

    if kf.len() <= 1 {
        out[..total]
            .par_chunks_mut(frames)
            .enumerate()
            .for_each(|(b, out_row)| {
                let in_row = &values[b * frames..(b + 1) * frames];
                uniform_filter1d_reflect(in_row, window, out_row);
            });
        return;
    }

    tmp[..total]
        .par_chunks_mut(frames)
        .enumerate()
        .for_each(|(b, out_row)| {
            let in_row = &values[b * frames..(b + 1) * frames];
            uniform_filter1d_reflect(in_row, window, out_row);
        });
    freq_gaussian_real_into(&tmp[..total], bins, frames, &kf, None, &mut out[..total]);
}

/// Smooth a bin-major `[bins][frames]` real spectrum: O(N) box along time + Gaussian along frequency.
pub fn spectral_smooth(
    values: &[f32],
    bins: usize,
    frames: usize,
    sigma_time: f64,
    sigma_frequency: f64,
) -> Vec<f32> {
    let total = bins * frames;
    let mut out = vec![0.0f32; total];
    if sigma_frequency <= 0.0 {
        spectral_smooth_into(values, bins, frames, sigma_time, 0.0, &mut [], &mut out);
        return out;
    }
    let mut tmp = vec![0.0f32; total];
    spectral_smooth_into(
        values,
        bins,
        frames,
        sigma_time,
        sigma_frequency,
        &mut tmp,
        &mut out,
    );
    out
}

/// Smooth a bin-major `[bins][frames]` complex spectrum: O(N) box along time + Gaussian along frequency.
pub fn spectral_smooth_complex(
    values: &[Complex32],
    bins: usize,
    frames: usize,
    sigma_time: f64,
    sigma_frequency: f64,
) -> Vec<Complex32> {
    let window = ((6.0 * sigma_time).round() as usize).max(1);
    let mut time_smoothed = vec![Complex32::new(0.0, 0.0); bins * frames];
    time_smoothed
        .par_chunks_mut(frames)
        .enumerate()
        .for_each(|(b, out_row)| {
            let in_row = &values[b * frames..(b + 1) * frames];
            uniform_filter1d_reflect_complex(in_row, window, out_row);
        });

    if sigma_frequency <= 0.0 {
        return time_smoothed;
    }

    let kf = gaussian_kernel(sigma_frequency);
    if kf.len() <= 1 {
        return time_smoothed;
    }
    let mut out = vec![Complex32::new(0.0, 0.0); bins * frames];
    freq_gaussian_complex_into(&time_smoothed, bins, frames, &kf, None, &mut out);
    out
}

/// Smooth `values * weights` and multiply by precomputed `inverse_denominator = 1 / (smooth(weights) + 1e-12)`.
pub fn weighted_smooth(
    values: &[f32],
    weights: Option<&[f32]>,
    inverse_denominator: Option<&[f32]>,
    bins: usize,
    frames: usize,
    sigma_time: f64,
) -> Vec<f32> {
    let Some(w) = weights else {
        return spectral_smooth(values, bins, frames, sigma_time, 1.0);
    };
    let inv_d = inverse_denominator.expect("inverse_denominator required when weights are Some");
    let total = bins * frames;
    let window = ((6.0 * sigma_time).round() as usize).max(1);
    let kf = gaussian_kernel(1.0);
    let mut tmp = vec![0.0f32; total];
    tmp.par_chunks_mut(frames)
        .enumerate()
        .for_each(|(b, out_row)| {
            let v_row = &values[b * frames..(b + 1) * frames];
            let w_row = &w[b * frames..(b + 1) * frames];
            uniform_filter1d_reflect_fn(frames, window, out_row, |f| v_row[f] * w_row[f]);
        });
    let mut out = vec![0.0f32; total];
    freq_gaussian_real_into(&tmp, bins, frames, &kf, Some(inv_d), &mut out);
    out
}

/// Complex variant of `weighted_smooth`.
pub fn weighted_smooth_complex(
    values: &[Complex32],
    weights: Option<&[f32]>,
    inverse_denominator: Option<&[f32]>,
    bins: usize,
    frames: usize,
    sigma_time: f64,
) -> Vec<Complex32> {
    let Some(w) = weights else {
        return spectral_smooth_complex(values, bins, frames, sigma_time, 1.0);
    };
    let inv_d = inverse_denominator.expect("inverse_denominator required when weights are Some");
    let total = bins * frames;
    let window = ((6.0 * sigma_time).round() as usize).max(1);
    let kf = gaussian_kernel(1.0);
    let mut tmp = vec![Complex32::new(0.0, 0.0); total];
    tmp.par_chunks_mut(frames)
        .enumerate()
        .for_each(|(b, out_row)| {
            let v_row = &values[b * frames..(b + 1) * frames];
            let w_row = &w[b * frames..(b + 1) * frames];
            uniform_filter1d_reflect_complex_fn(frames, window, out_row, |f| {
                let wt = w_row[f];
                let v = v_row[f];
                Complex32::new(v.re * wt, v.im * wt)
            });
        });
    let mut out = vec![Complex32::new(0.0, 0.0); total];
    freq_gaussian_complex_into(&tmp, bins, frames, &kf, Some(inv_d), &mut out);
    out
}

/// Hermite smoothstep `3s^2 - 2s^3` clamped to `[0, 1]`.
#[inline]
pub fn smoothstep_scalar(low: f32, high: f32, value: f32) -> f32 {
    let s = ((value - low) / (high - low)).clamp(0.0, 1.0);
    (s * s) * (3.0 - 2.0 * s)
}

/// Vectorized Hermite smoothstep.
pub fn smoothstep(low: f32, high: f32, values: &[f32]) -> Vec<f32> {
    values
        .par_iter()
        .map(|&v| smoothstep_scalar(low, high, v))
        .collect()
}

/// Independent observations behind one smoothed statistic.
pub fn effective_observations(sigma_frames: f64, frames: usize) -> f64 {
    let window = ((6.0 * sigma_frames).round() as usize).max(1);
    effective_observations_for_window(window, frames, TRANSFER_ORDER + 2)
}

/// Independent observations for an explicit time boxcar `window` (in frames).
#[inline]
pub(crate) fn effective_observations_for_window(
    window: usize,
    frames: usize,
    min_obs: usize,
) -> f64 {
    let w = window.max(1).min(frames.max(1));
    (w as f64 * FRAME_INDEPENDENCE * BIN_INDEPENDENCE).max(min_obs as f64)
}

/// Time-axis boxcar window specification: shared scalar or per-frequency-bin slice.
#[derive(Clone, Copy)]
pub(crate) enum TimeWindow<'a> {
    Uniform(usize),
    #[allow(dead_code)]
    PerBin(&'a [usize]),
}

impl<'a> TimeWindow<'a> {
    #[inline]
    fn at(self, bin: usize) -> usize {
        match self {
            Self::Uniform(w) => w,
            Self::PerBin(ws) => ws[bin],
        }
    }
}

const STRIP_BINS: usize = 32;
const STRIP_BINS_MULTI: usize = 12;
const SUPER_BAND_BINS: usize = 160;

#[derive(Default)]
struct MultiStripScratch {
    prefix_re: Vec<f64>,
    prefix_im: Vec<f64>,
    prefix_re2: Vec<f64>,
    prefix_im2: Vec<f64>,
    scales: Vec<StripScratch>,
    // Per-bin L1-resident Stagewise Causal CTF scratch (length `frames`).
    ctf_inv_d: Vec<f32>,
    ctf_obs: Vec<f32>,
    ctf_r00: Vec<f32>,
    ctf_r11: Vec<f32>,
    ctf_r10: Vec<Complex32>,
    ctf_inv_d0: Vec<f32>,
    ctf_l10: Vec<Complex32>,
    ctf_inv_d1: Vec<f32>,
    ctf_e: Vec<Complex32>,
    ctf_epow: Vec<f32>,
    ctf_c0: Vec<Complex32>,
    ctf_c1: Vec<Complex32>,
}

impl MultiStripScratch {
    fn ensure(
        &mut self,
        n_scales: usize,
        frames: usize,
        halo_total: usize,
        strip_total: usize,
        order: usize,
    ) {
        if self.prefix_re.len() <= frames {
            self.prefix_re.resize(frames + 1, 0.0);
        }
        if self.prefix_im.len() <= frames {
            self.prefix_im.resize(frames + 1, 0.0);
        }
        if self.prefix_re2.len() <= frames {
            self.prefix_re2.resize(frames + 1, 0.0);
        }
        if self.prefix_im2.len() <= frames {
            self.prefix_im2.resize(frames + 1, 0.0);
        }
        if self.scales.len() < n_scales {
            self.scales.resize_with(n_scales, StripScratch::default);
        }
        for s in &mut self.scales[..n_scales] {
            s.ensure_transfer(halo_total, strip_total, order, true, true, true);
            if s.time_real_b.len() < halo_total {
                s.time_real_b.resize(halo_total, 0.0);
            }
        }
        if order == 2 && self.ctf_inv_d.len() < frames {
            let z = Complex32::new(0.0, 0.0);
            self.ctf_inv_d.resize(frames, 0.0);
            self.ctf_obs.resize(frames, 0.0);
            self.ctf_r00.resize(frames, 0.0);
            self.ctf_r11.resize(frames, 0.0);
            self.ctf_r10.resize(frames, z);
            self.ctf_inv_d0.resize(frames, 0.0);
            self.ctf_l10.resize(frames, z);
            self.ctf_inv_d1.resize(frames, 0.0);
            self.ctf_e.resize(frames, z);
            self.ctf_epow.resize(frames, 0.0);
            self.ctf_c0.resize(frames, z);
            self.ctf_c1.resize(frames, z);
        }
    }
}

#[derive(Default)]
pub(crate) struct StripScratch {
    time_real: Vec<f32>,
    time_real_b: Vec<f32>,
    time_real_c: Vec<f32>,
    time_cplx: Vec<Complex32>,
    inv_denom: Vec<f32>,
    local_obs: Vec<f32>,
    diag_cov: Vec<Vec<f32>>,
    off_cov: Vec<Vec<Complex32>>,
    cross: Vec<Vec<Complex32>>,
    mix_p: Vec<f32>,
    mix_mean: Vec<f32>,
    mix_var: Vec<f32>,
    ref_mean: Vec<f32>,
    ref_var: Vec<f32>,
    cov_sm: Vec<f32>,
    tail_halo: Vec<f32>,
    amp_mix_halo: Vec<f32>,
    amp_ref_halo: Vec<f32>,
    l_mat: Vec<Complex32>,
    d_vec: Vec<f32>,
    inv_d_vec: Vec<f32>,
    fwd_vec: Vec<Complex32>,
    h_vec: Vec<Complex32>,
}

impl StripScratch {
    fn ensure_transfer(
        &mut self,
        halo_total: usize,
        strip_total: usize,
        order: usize,
        need_off: bool,
        need_weights: bool,
        need_coherence: bool,
    ) {
        if self.time_real.len() < halo_total {
            self.time_real.resize(halo_total, 0.0);
        }
        if self.time_cplx.len() < halo_total {
            self.time_cplx.resize(halo_total, Complex32::new(0.0, 0.0));
        }
        if need_weights && self.inv_denom.len() < strip_total {
            self.inv_denom.resize(strip_total, 0.0);
        }
        if need_coherence && self.local_obs.len() < strip_total {
            self.local_obs.resize(strip_total, 0.0);
        }
        if need_coherence && self.mix_p.len() < strip_total {
            self.mix_p.resize(strip_total, 0.0);
        }
        if self.diag_cov.len() < order {
            self.diag_cov.resize_with(order, Vec::new);
        }
        for k in 0..order {
            if self.diag_cov[k].len() < strip_total {
                self.diag_cov[k].resize(strip_total, 0.0);
            }
        }
        if self.cross.len() < order {
            self.cross.resize_with(order, Vec::new);
        }
        for k in 0..order {
            if self.cross[k].len() < strip_total {
                self.cross[k].resize(strip_total, Complex32::new(0.0, 0.0));
            }
        }
        if need_off {
            let off_count = order * order;
            if self.off_cov.len() < off_count {
                self.off_cov.resize_with(off_count, Vec::new);
            }
            for row in 1..order {
                for col in 0..row {
                    let idx = row * order + col;
                    if self.off_cov[idx].len() < strip_total {
                        self.off_cov[idx].resize(strip_total, Complex32::new(0.0, 0.0));
                    }
                }
            }
            if order > 3 {
                if self.l_mat.len() < off_count {
                    self.l_mat.resize(off_count, Complex32::new(0.0, 0.0));
                }
                if self.d_vec.len() < order {
                    self.d_vec.resize(order, 0.0);
                    self.inv_d_vec.resize(order, 0.0);
                    self.fwd_vec.resize(order, Complex32::new(0.0, 0.0));
                    self.h_vec.resize(order, Complex32::new(0.0, 0.0));
                }
            }
        }
    }

    fn ensure_power(&mut self, halo_total: usize, strip_total: usize, need_mix: bool) {
        if self.time_real.len() < halo_total {
            self.time_real.resize(halo_total, 0.0);
        }
        if self.time_real_b.len() < halo_total {
            self.time_real_b.resize(halo_total, 0.0);
        }
        if self.time_real_c.len() < halo_total {
            self.time_real_c.resize(halo_total, 0.0);
        }
        if self.ref_mean.len() < strip_total {
            self.ref_mean.resize(strip_total, 0.0);
            self.ref_var.resize(strip_total, 0.0);
            self.cov_sm.resize(strip_total, 0.0);
        }
        if need_mix && self.mix_mean.len() < strip_total {
            self.mix_mean.resize(strip_total, 0.0);
            self.mix_var.resize(strip_total, 0.0);
        }
    }

    fn ensure_reverb_power(&mut self, halo_total: usize, strip_total: usize, need_amp: bool) {
        self.ensure_power(halo_total, strip_total, true);
        if self.tail_halo.len() < halo_total {
            self.tail_halo.resize(halo_total, 0.0);
        }
        if need_amp {
            if self.amp_mix_halo.len() < halo_total {
                self.amp_mix_halo.resize(halo_total, 0.0);
            }
            if self.amp_ref_halo.len() < halo_total {
                self.amp_ref_halo.resize(halo_total, 0.0);
            }
        }
    }
}

/// Convolve `time_buf` (`(strip_bins + 2 * radius) * frames`) along the frequency axis
/// into `out` (`strip_bins * frames`), multiplying optionally by `scale`.
#[inline]
fn convolve_strip_real(
    time_buf: &[f32],
    strip_bins: usize,
    frames: usize,
    kf: &[f32],
    scale: Option<&[f32]>,
    out: &mut [f32],
) {
    let radius = kf.len() / 2;
    if radius == 3 {
        let w0 = kf[3];
        let w1 = kf[2];
        let w2 = kf[1];
        let w3 = kf[0];
        for local_b in 0..strip_bins {
            let c = local_b + 3;
            let r0 = &time_buf[c * frames..(c + 1) * frames];
            let rm1 = &time_buf[(c - 1) * frames..c * frames];
            let rp1 = &time_buf[(c + 1) * frames..(c + 2) * frames];
            let rm2 = &time_buf[(c - 2) * frames..(c - 1) * frames];
            let rp2 = &time_buf[(c + 2) * frames..(c + 3) * frames];
            let rm3 = &time_buf[(c - 3) * frames..(c - 2) * frames];
            let rp3 = &time_buf[(c + 3) * frames..(c + 4) * frames];
            let out_row = &mut out[local_b * frames..(local_b + 1) * frames];
            if let Some(sc_all) = scale {
                let sc = &sc_all[local_b * frames..(local_b + 1) * frames];
                for f in 0..frames {
                    let v = r0[f] * w0
                        + (rm1[f] + rp1[f]) * w1
                        + (rm2[f] + rp2[f]) * w2
                        + (rm3[f] + rp3[f]) * w3;
                    out_row[f] = v * sc[f];
                }
            } else {
                for f in 0..frames {
                    out_row[f] = r0[f] * w0
                        + (rm1[f] + rp1[f]) * w1
                        + (rm2[f] + rp2[f]) * w2
                        + (rm3[f] + rp3[f]) * w3;
                }
            }
        }
        return;
    }
    if radius == 4 {
        let w0 = kf[4];
        let w1 = kf[3];
        let w2 = kf[2];
        let w3 = kf[1];
        let w4 = kf[0];
        for local_b in 0..strip_bins {
            let c = local_b + 4;
            let r0 = &time_buf[c * frames..(c + 1) * frames];
            let rm1 = &time_buf[(c - 1) * frames..c * frames];
            let rp1 = &time_buf[(c + 1) * frames..(c + 2) * frames];
            let rm2 = &time_buf[(c - 2) * frames..(c - 1) * frames];
            let rp2 = &time_buf[(c + 2) * frames..(c + 3) * frames];
            let rm3 = &time_buf[(c - 3) * frames..(c - 2) * frames];
            let rp3 = &time_buf[(c + 3) * frames..(c + 4) * frames];
            let rm4 = &time_buf[(c - 4) * frames..(c - 3) * frames];
            let rp4 = &time_buf[(c + 4) * frames..(c + 5) * frames];
            let out_row = &mut out[local_b * frames..(local_b + 1) * frames];
            if let Some(sc_all) = scale {
                let sc = &sc_all[local_b * frames..(local_b + 1) * frames];
                for f in 0..frames {
                    let v = r0[f] * w0
                        + (rm1[f] + rp1[f]) * w1
                        + (rm2[f] + rp2[f]) * w2
                        + (rm3[f] + rp3[f]) * w3
                        + (rm4[f] + rp4[f]) * w4;
                    out_row[f] = v * sc[f];
                }
            } else {
                for f in 0..frames {
                    out_row[f] = r0[f] * w0
                        + (rm1[f] + rp1[f]) * w1
                        + (rm2[f] + rp2[f]) * w2
                        + (rm3[f] + rp3[f]) * w3
                        + (rm4[f] + rp4[f]) * w4;
                }
            }
        }
        return;
    }

    let w0 = kf[radius];
    for local_b in 0..strip_bins {
        let c = local_b + radius;
        let r0 = &time_buf[c * frames..(c + 1) * frames];
        let out_row = &mut out[local_b * frames..(local_b + 1) * frames];
        for f in 0..frames {
            out_row[f] = r0[f] * w0;
        }
        for d in 1..=radius {
            let wd = kf[radius - d];
            let rm = &time_buf[(c - d) * frames..(c - d + 1) * frames];
            let rp = &time_buf[(c + d) * frames..(c + d + 1) * frames];
            for f in 0..frames {
                out_row[f] += (rm[f] + rp[f]) * wd;
            }
        }
        if let Some(sc_all) = scale {
            let sc = &sc_all[local_b * frames..(local_b + 1) * frames];
            for f in 0..frames {
                out_row[f] *= sc[f];
            }
        }
    }
}

#[inline]
fn convolve_strip_complex(
    time_buf: &[Complex32],
    strip_bins: usize,
    frames: usize,
    kf: &[f32],
    scale: Option<&[f32]>,
    out: &mut [Complex32],
) {
    let radius = kf.len() / 2;
    if radius == 3 {
        let w0 = kf[3];
        let w1 = kf[2];
        let w2 = kf[1];
        let w3 = kf[0];
        for local_b in 0..strip_bins {
            let c = local_b + 3;
            let r0 = &time_buf[c * frames..(c + 1) * frames];
            let rm1 = &time_buf[(c - 1) * frames..c * frames];
            let rp1 = &time_buf[(c + 1) * frames..(c + 2) * frames];
            let rm2 = &time_buf[(c - 2) * frames..(c - 1) * frames];
            let rp2 = &time_buf[(c + 2) * frames..(c + 3) * frames];
            let rm3 = &time_buf[(c - 3) * frames..(c - 2) * frames];
            let rp3 = &time_buf[(c + 3) * frames..(c + 4) * frames];
            let out_row = &mut out[local_b * frames..(local_b + 1) * frames];
            if let Some(sc_all) = scale {
                let sc = &sc_all[local_b * frames..(local_b + 1) * frames];
                for f in 0..frames {
                    let v = r0[f] * w0
                        + (rm1[f] + rp1[f]) * w1
                        + (rm2[f] + rp2[f]) * w2
                        + (rm3[f] + rp3[f]) * w3;
                    out_row[f] = v * sc[f];
                }
            } else {
                for f in 0..frames {
                    out_row[f] = r0[f] * w0
                        + (rm1[f] + rp1[f]) * w1
                        + (rm2[f] + rp2[f]) * w2
                        + (rm3[f] + rp3[f]) * w3;
                }
            }
        }
        return;
    }
    if radius == 4 {
        let w0 = kf[4];
        let w1 = kf[3];
        let w2 = kf[2];
        let w3 = kf[1];
        let w4 = kf[0];
        for local_b in 0..strip_bins {
            let c = local_b + 4;
            let r0 = &time_buf[c * frames..(c + 1) * frames];
            let rm1 = &time_buf[(c - 1) * frames..c * frames];
            let rp1 = &time_buf[(c + 1) * frames..(c + 2) * frames];
            let rm2 = &time_buf[(c - 2) * frames..(c - 1) * frames];
            let rp2 = &time_buf[(c + 2) * frames..(c + 3) * frames];
            let rm3 = &time_buf[(c - 3) * frames..(c - 2) * frames];
            let rp3 = &time_buf[(c + 3) * frames..(c + 4) * frames];
            let rm4 = &time_buf[(c - 4) * frames..(c - 3) * frames];
            let rp4 = &time_buf[(c + 4) * frames..(c + 5) * frames];
            let out_row = &mut out[local_b * frames..(local_b + 1) * frames];
            if let Some(sc_all) = scale {
                let sc = &sc_all[local_b * frames..(local_b + 1) * frames];
                for f in 0..frames {
                    let re = r0[f].re * w0
                        + (rm1[f].re + rp1[f].re) * w1
                        + (rm2[f].re + rp2[f].re) * w2
                        + (rm3[f].re + rp3[f].re) * w3
                        + (rm4[f].re + rp4[f].re) * w4;
                    let im = r0[f].im * w0
                        + (rm1[f].im + rp1[f].im) * w1
                        + (rm2[f].im + rp2[f].im) * w2
                        + (rm3[f].im + rp3[f].im) * w3
                        + (rm4[f].im + rp4[f].im) * w4;
                    let s = sc[f];
                    out_row[f] = Complex32::new(re * s, im * s);
                }
            } else {
                for f in 0..frames {
                    let re = r0[f].re * w0
                        + (rm1[f].re + rp1[f].re) * w1
                        + (rm2[f].re + rp2[f].re) * w2
                        + (rm3[f].re + rp3[f].re) * w3
                        + (rm4[f].re + rp4[f].re) * w4;
                    let im = r0[f].im * w0
                        + (rm1[f].im + rp1[f].im) * w1
                        + (rm2[f].im + rp2[f].im) * w2
                        + (rm3[f].im + rp3[f].im) * w3
                        + (rm4[f].im + rp4[f].im) * w4;
                    out_row[f] = Complex32::new(re, im);
                }
            }
        }
        return;
    }

    let w0 = kf[radius];
    for local_b in 0..strip_bins {
        let c = local_b + radius;
        let r0 = &time_buf[c * frames..(c + 1) * frames];
        let out_row = &mut out[local_b * frames..(local_b + 1) * frames];
        for f in 0..frames {
            out_row[f] = Complex32::new(r0[f].re * w0, r0[f].im * w0);
        }
        for d in 1..=radius {
            let wd = kf[radius - d];
            let rm = &time_buf[(c - d) * frames..(c - d + 1) * frames];
            let rp = &time_buf[(c + d) * frames..(c + d + 1) * frames];
            for f in 0..frames {
                out_row[f].re += (rm[f].re + rp[f].re) * wd;
                out_row[f].im += (rm[f].im + rp[f].im) * wd;
            }
        }
        if let Some(sc_all) = scale {
            let sc = &sc_all[local_b * frames..(local_b + 1) * frames];
            for f in 0..frames {
                let s = sc[f];
                out_row[f].re *= s;
                out_row[f].im *= s;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_strip_covariance(
    reference_spectra: &[&[Complex32]],
    weights: Option<&[f32]>,
    b0: usize,
    strip_bins: usize,
    bins: usize,
    frames: usize,
    time_window: TimeWindow<'_>,
    kf: &[f32],
    diagonal: bool,
    need_obs: bool,
    epsilon: f32,
    ss: &mut StripScratch,
) {
    let order = reference_spectra.len();
    let radius = kf.len() / 2;
    let halo_bins = strip_bins + 2 * radius;
    let halo_total = halo_bins * frames;
    let strip_total = strip_bins * frames;
    let min_obs = order + 2;

    if let Some(w) = weights {
        for r in 0..halo_bins {
            let src_b = ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
            let w_row = &w[src_b * frames..(src_b + 1) * frames];
            let out_row = &mut ss.time_real[r * frames..(r + 1) * frames];
            uniform_filter1d_reflect(w_row, time_window.at(src_b), out_row);
        }
        convolve_strip_real(
            &ss.time_real[..halo_total],
            strip_bins,
            frames,
            kf,
            None,
            &mut ss.inv_denom[..strip_total],
        );
        if need_obs {
            // Kish's effective sample size ratio S1^2 / S2 prevents down-weighted vocal
            // bursts from inflating the apparent degrees of freedom.
            for r in 0..halo_bins {
                let src_b = ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                let w_row = &w[src_b * frames..(src_b + 1) * frames];
                let out_row = &mut ss.time_real[r * frames..(r + 1) * frames];
                uniform_filter1d_reflect_fn(frames, time_window.at(src_b), out_row, |f| {
                    let wt = w_row[f];
                    wt * wt
                });
            }
            convolve_strip_real(
                &ss.time_real[..halo_total],
                strip_bins,
                frames,
                kf,
                None,
                &mut ss.local_obs[..strip_total],
            );
            for local_b in 0..strip_bins {
                let nominal = (time_window.at(b0 + local_b).max(1).min(frames.max(1)) as f64)
                    * FRAME_INDEPENDENCE
                    * BIN_INDEPENDENCE;
                let row_start = local_b * frames;
                for f in 0..frames {
                    let i = row_start + f;
                    let s1 = ss.inv_denom[i];
                    let s2 = ss.local_obs[i];
                    let kish = if s2 > epsilon {
                        ((s1 * s1) / s2).clamp(1e-3, 1.0) as f64
                    } else {
                        1.0
                    };
                    ss.local_obs[i] = (nominal * kish).max(min_obs as f64) as f32;
                    ss.inv_denom[i] = 1.0 / (s1 + epsilon);
                }
            }
        } else {
            for v in &mut ss.inv_denom[..strip_total] {
                *v = 1.0 / (*v + epsilon);
            }
        }
    } else if need_obs {
        for local_b in 0..strip_bins {
            let obs =
                effective_observations_for_window(time_window.at(b0 + local_b), frames, min_obs)
                    as f32;
            let row_start = local_b * frames;
            ss.local_obs[row_start..row_start + frames].fill(obs);
        }
    }
    let inv_d = weights.map(|_| &ss.inv_denom[..strip_total]);

    for k in 0..order {
        let rk = reference_spectra[k];
        if let Some(w) = weights {
            for r in 0..halo_bins {
                let src_b = ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                let r_row = &rk[src_b * frames..(src_b + 1) * frames];
                let w_row = &w[src_b * frames..(src_b + 1) * frames];
                let out_row = &mut ss.time_real[r * frames..(r + 1) * frames];
                uniform_filter1d_reflect_fn(frames, time_window.at(src_b), out_row, |f| {
                    r_row[f].norm_sqr() * w_row[f]
                });
            }
        } else {
            for r in 0..halo_bins {
                let src_b = ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                let r_row = &rk[src_b * frames..(src_b + 1) * frames];
                let out_row = &mut ss.time_real[r * frames..(r + 1) * frames];
                uniform_filter1d_reflect_fn(frames, time_window.at(src_b), out_row, |f| {
                    r_row[f].norm_sqr()
                });
            }
        }
        convolve_strip_real(
            &ss.time_real[..halo_total],
            strip_bins,
            frames,
            kf,
            inv_d,
            &mut ss.diag_cov[k][..strip_total],
        );
    }

    if !diagonal {
        for row in 1..order {
            for col in 0..row {
                let x_row = reference_spectra[row];
                let x_col = reference_spectra[col];
                if let Some(w) = weights {
                    for r in 0..halo_bins {
                        let src_b =
                            ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                        let xr = &x_row[src_b * frames..(src_b + 1) * frames];
                        let xc = &x_col[src_b * frames..(src_b + 1) * frames];
                        let w_row = &w[src_b * frames..(src_b + 1) * frames];
                        let out_row = &mut ss.time_cplx[r * frames..(r + 1) * frames];
                        uniform_filter1d_reflect_complex_fn(
                            frames,
                            time_window.at(src_b),
                            out_row,
                            |f| {
                                let p = xc[f] * xr[f].conj();
                                let wt = w_row[f];
                                Complex32::new(p.re * wt, p.im * wt)
                            },
                        );
                    }
                } else {
                    for r in 0..halo_bins {
                        let src_b =
                            ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                        let xr = &x_row[src_b * frames..(src_b + 1) * frames];
                        let xc = &x_col[src_b * frames..(src_b + 1) * frames];
                        let out_row = &mut ss.time_cplx[r * frames..(r + 1) * frames];
                        uniform_filter1d_reflect_complex_fn(
                            frames,
                            time_window.at(src_b),
                            out_row,
                            |f| xc[f] * xr[f].conj(),
                        );
                    }
                }
                convolve_strip_complex(
                    &ss.time_cplx[..halo_total],
                    strip_bins,
                    frames,
                    kf,
                    inv_d,
                    &mut ss.off_cov[row * order + col][..strip_total],
                );
            }
        }
    }

    let scale_load = RELATIVE_LOADING / order as f32;
    for i in 0..strip_total {
        let mut tr = 0.0f32;
        for k in 0..order {
            tr += ss.diag_cov[k][i];
        }
        let ld = tr * scale_load + epsilon;
        for k in 0..order {
            ss.diag_cov[k][i] += ld;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_strip_mix_cross(
    mix_ch: &[Complex32],
    reference_spectra: &[&[Complex32]],
    weights: Option<&[f32]>,
    b0: usize,
    strip_bins: usize,
    bins: usize,
    frames: usize,
    time_window: TimeWindow<'_>,
    kf: &[f32],
    coherence: bool,
    ss: &mut StripScratch,
) {
    let order = reference_spectra.len();
    let radius = kf.len() / 2;
    let halo_bins = strip_bins + 2 * radius;
    let halo_total = halo_bins * frames;
    let strip_total = strip_bins * frames;
    let inv_d = weights.map(|_| &ss.inv_denom[..strip_total]);

    for k in 0..order {
        let rk = reference_spectra[k];
        if let Some(w) = weights {
            for r in 0..halo_bins {
                let src_b = ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                let m_row = &mix_ch[src_b * frames..(src_b + 1) * frames];
                let r_row = &rk[src_b * frames..(src_b + 1) * frames];
                let w_row = &w[src_b * frames..(src_b + 1) * frames];
                let out_row = &mut ss.time_cplx[r * frames..(r + 1) * frames];
                uniform_filter1d_reflect_complex_fn(frames, time_window.at(src_b), out_row, |f| {
                    let p = m_row[f] * r_row[f].conj();
                    let wt = w_row[f];
                    Complex32::new(p.re * wt, p.im * wt)
                });
            }
        } else {
            for r in 0..halo_bins {
                let src_b = ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                let m_row = &mix_ch[src_b * frames..(src_b + 1) * frames];
                let r_row = &rk[src_b * frames..(src_b + 1) * frames];
                let out_row = &mut ss.time_cplx[r * frames..(r + 1) * frames];
                uniform_filter1d_reflect_complex_fn(frames, time_window.at(src_b), out_row, |f| {
                    m_row[f] * r_row[f].conj()
                });
            }
        }
        convolve_strip_complex(
            &ss.time_cplx[..halo_total],
            strip_bins,
            frames,
            kf,
            inv_d,
            &mut ss.cross[k][..strip_total],
        );
    }

    if coherence {
        if let Some(w) = weights {
            for r in 0..halo_bins {
                let src_b = ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                let m_row = &mix_ch[src_b * frames..(src_b + 1) * frames];
                let w_row = &w[src_b * frames..(src_b + 1) * frames];
                let out_row = &mut ss.time_real[r * frames..(r + 1) * frames];
                uniform_filter1d_reflect_fn(frames, time_window.at(src_b), out_row, |f| {
                    m_row[f].norm_sqr() * w_row[f]
                });
            }
        } else {
            for r in 0..halo_bins {
                let src_b = ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                let m_row = &mix_ch[src_b * frames..(src_b + 1) * frames];
                let out_row = &mut ss.time_real[r * frames..(r + 1) * frames];
                uniform_filter1d_reflect_fn(frames, time_window.at(src_b), out_row, |f| {
                    m_row[f].norm_sqr()
                });
            }
        }
        convolve_strip_real(
            &ss.time_real[..halo_total],
            strip_bins,
            frames,
            kf,
            inv_d,
            &mut ss.mix_p[..strip_total],
        );
    }
}

struct StripPredictionSlice<'a> {
    b0: usize,
    strip_bins: usize,
    pred: Vec<&'a mut [Complex32]>,
    expl: Vec<&'a mut [f32]>,
    n_eff: Option<&'a mut [f32]>,
}

/// Predict reference-correlated spectra per output channel (bin-major `[bins][frames]`),
/// along with adjusted multiple coherence when `coherence == true`.
///
/// Uses L2-resident 32-bin strip tiling with unrolled 2x2 and 3x3 Hermitian LDL^H solvers
/// (plus diagonal fast-path) parallelized across frequency strips via Rayon.
pub fn predict_reference_spectra(
    mix_spectra: &[&[Complex32]],
    reference_spectra: &[&[Complex32]],
    bins: usize,
    frames: usize,
    sigma_frames: f64,
    token: &CancellationToken,
    weights: Option<&[f32]>,
    coherence: bool,
    diagonal: bool,
) -> Result<(Vec<Vec<Complex32>>, Vec<Vec<f32>>)> {
    let mut scratch = BlockScratch::new();
    predict_reference_spectra_with_scratch(
        mix_spectra,
        reference_spectra,
        bins,
        frames,
        sigma_frames,
        token,
        weights,
        coherence,
        diagonal,
        &mut scratch,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn predict_reference_spectra_with_scratch(
    mix_spectra: &[&[Complex32]],
    reference_spectra: &[&[Complex32]],
    bins: usize,
    frames: usize,
    sigma_frames: f64,
    token: &CancellationToken,
    weights: Option<&[f32]>,
    coherence: bool,
    diagonal: bool,
    scratch: &mut BlockScratch,
) -> Result<(Vec<Vec<Complex32>>, Vec<Vec<f32>>)> {
    let window = ((6.0 * sigma_frames).round() as usize).max(1);
    let (pred, expl, _) = predict_reference_spectra_adaptive(
        mix_spectra,
        reference_spectra,
        bins,
        frames,
        TimeWindow::Uniform(window),
        token,
        weights,
        coherence,
        diagonal,
        scratch,
        false,
    )?;
    Ok((pred, expl))
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn predict_reference_spectra_adaptive(
    mix_spectra: &[&[Complex32]],
    reference_spectra: &[&[Complex32]],
    bins: usize,
    frames: usize,
    time_window: TimeWindow<'_>,
    token: &CancellationToken,
    weights: Option<&[f32]>,
    coherence: bool,
    diagonal: bool,
    scratch: &mut BlockScratch,
    want_n_eff: bool,
) -> Result<(Vec<Vec<Complex32>>, Vec<Vec<f32>>, Vec<f32>)> {
    let epsilon = 1e-12f32;
    let order = reference_spectra.len();
    let total = bins * frames;
    let n_ch = mix_spectra.len();
    if order == 0 || n_ch == 0 || total == 0 {
        return Ok((Vec::new(), Vec::new(), Vec::new()));
    }

    let kf = gaussian_kernel(TRANSFER_FREQ_SIGMA);
    let radius = kf.len() / 2;
    let need_obs = coherence || want_n_eff;
    let order_f = order as f32;

    let mut predicted_all: Vec<Vec<Complex32>> = (0..n_ch)
        .map(|_| vec![Complex32::new(0.0, 0.0); total])
        .collect();
    let mut explained_all: Vec<Vec<f32>> = if coherence {
        (0..n_ch).map(|_| vec![0.0f32; total]).collect()
    } else {
        Vec::new()
    };
    let mut n_eff_all: Vec<f32> = if want_n_eff {
        vec![0.0f32; total]
    } else {
        Vec::new()
    };

    let n_strips = bins.div_ceil(STRIP_BINS);
    let mut pred_rest: Vec<&mut [Complex32]> =
        predicted_all.iter_mut().map(|v| v.as_mut_slice()).collect();
    let mut expl_rest: Vec<&mut [f32]> =
        explained_all.iter_mut().map(|v| v.as_mut_slice()).collect();
    let mut n_eff_rest: &mut [f32] = &mut n_eff_all;
    let mut strips = Vec::with_capacity(n_strips);

    for strip_idx in 0..n_strips {
        let b0 = strip_idx * STRIP_BINS;
        let strip_bins = (bins - b0).min(STRIP_BINS);
        let len = strip_bins * frames;
        let mut pred_chunks = Vec::with_capacity(n_ch);
        for ch_slice in &mut pred_rest {
            let tmp = std::mem::take(ch_slice);
            let (head, tail) = tmp.split_at_mut(len);
            *ch_slice = tail;
            pred_chunks.push(head);
        }
        let mut expl_chunks = Vec::with_capacity(if coherence { n_ch } else { 0 });
        if coherence {
            for ch_slice in &mut expl_rest {
                let tmp = std::mem::take(ch_slice);
                let (head, tail) = tmp.split_at_mut(len);
                *ch_slice = tail;
                expl_chunks.push(head);
            }
        }
        let n_eff_chunk = if want_n_eff {
            let tmp = std::mem::take(&mut n_eff_rest);
            let (head, tail) = tmp.split_at_mut(len);
            n_eff_rest = tail;
            Some(head)
        } else {
            None
        };
        strips.push(StripPredictionSlice {
            b0,
            strip_bins,
            pred: pred_chunks,
            expl: expl_chunks,
            n_eff: n_eff_chunk,
        });
    }

    let pool = &scratch.strip_pool;
    strips.into_par_iter().for_each_init(
        || PooledStrip::acquire(pool),
        |ss, mut strip| {
            if token.is_cancelled() {
                return;
            }
            let b0 = strip.b0;
            let strip_bins = strip.strip_bins;
            let strip_total = strip_bins * frames;
            let halo_total = (strip_bins + 2 * radius) * frames;

            ss.ensure_transfer(
                halo_total,
                strip_total,
                order,
                !diagonal,
                weights.is_some(),
                need_obs,
            );

            prepare_strip_covariance(
                reference_spectra,
                weights,
                b0,
                strip_bins,
                bins,
                frames,
                time_window,
                &kf,
                diagonal,
                need_obs,
                epsilon,
                ss,
            );

            if let Some(out_obs) = strip.n_eff.as_deref_mut() {
                out_obs.copy_from_slice(&ss.local_obs[..strip_total]);
            }

            let g0 = b0 * frames;
            let g1 = g0 + strip_total;

            for (c, &mix_ch) in mix_spectra.iter().enumerate() {
                if token.is_cancelled() {
                    return;
                }
                prepare_strip_mix_cross(
                    mix_ch,
                    reference_spectra,
                    weights,
                    b0,
                    strip_bins,
                    bins,
                    frames,
                    time_window,
                    &kf,
                    coherence,
                    ss,
                );

                let pred = &mut strip.pred[c][..strip_total];
                if diagonal {
                    if order == 2 {
                        let d0 = &ss.diag_cov[0][..strip_total];
                        let d1 = &ss.diag_cov[1][..strip_total];
                        let c0 = &ss.cross[0][..strip_total];
                        let c1 = &ss.cross[1][..strip_total];
                        let x0 = &reference_spectra[0][g0..g1];
                        let x1 = &reference_spectra[1][g0..g1];
                        if coherence {
                            let mp = &ss.mix_p[..strip_total];
                            let obs_s = &ss.local_obs[..strip_total];
                            let expl = &mut strip.expl[c][..strip_total];
                            for i in 0..strip_total {
                                let h0 = c0[i] / d0[i];
                                let h1 = c1[i] / d1[i];
                                let row_gain =
                                    h0.norm_sqr().sqrt() + h1.norm_sqr().sqrt() + epsilon;
                                let gs = (MAX_TRANSFER_GAIN / row_gain).min(1.0);
                                pred[i] = (h0 * x0[i] + h1 * x1[i]) * gs;
                                let expl_p = (h0.conj() * c0[i] + h1.conj() * c1[i]).re;
                                let r = (expl_p / (mp[i] + epsilon)).clamp(0.0, 1.0);
                                let obs = obs_s[i];
                                let overfit_scale = obs / (obs - order_f).max(1.0);
                                expl[i] = (1.0 + (r - 1.0) * overfit_scale).clamp(0.0, 1.0);
                            }
                        } else {
                            for i in 0..strip_total {
                                let h0 = c0[i] / d0[i];
                                let h1 = c1[i] / d1[i];
                                let row_gain =
                                    h0.norm_sqr().sqrt() + h1.norm_sqr().sqrt() + epsilon;
                                let gs = (MAX_TRANSFER_GAIN / row_gain).min(1.0);
                                pred[i] = (h0 * x0[i] + h1 * x1[i]) * gs;
                            }
                        }
                    } else if coherence {
                        let mp = &ss.mix_p[..strip_total];
                        let obs_s = &ss.local_obs[..strip_total];
                        let expl = &mut strip.expl[c][..strip_total];
                        for i in 0..strip_total {
                            let mut row_gain = epsilon;
                            let mut comb = Complex32::new(0.0, 0.0);
                            let mut expl_p = 0.0f32;
                            for k in 0..order {
                                let ck = ss.cross[k][i];
                                let h = ck / ss.diag_cov[k][i];
                                row_gain += h.norm_sqr().sqrt();
                                comb += h * reference_spectra[k][g0 + i];
                                expl_p += (h.conj() * ck).re;
                            }
                            let gs = (MAX_TRANSFER_GAIN / row_gain).min(1.0);
                            pred[i] = comb * gs;
                            let r = (expl_p / (mp[i] + epsilon)).clamp(0.0, 1.0);
                            let obs = obs_s[i];
                            let overfit_scale = obs / (obs - order_f).max(1.0);
                            expl[i] = (1.0 + (r - 1.0) * overfit_scale).clamp(0.0, 1.0);
                        }
                    } else {
                        for i in 0..strip_total {
                            let mut row_gain = epsilon;
                            let mut comb = Complex32::new(0.0, 0.0);
                            for k in 0..order {
                                let h = ss.cross[k][i] / ss.diag_cov[k][i];
                                row_gain += h.norm_sqr().sqrt();
                                comb += h * reference_spectra[k][g0 + i];
                            }
                            let gs = (MAX_TRANSFER_GAIN / row_gain).min(1.0);
                            pred[i] = comb * gs;
                        }
                    }
                } else if order == 2 {
                    let r00 = &ss.diag_cov[0][..strip_total];
                    let r11 = &ss.diag_cov[1][..strip_total];
                    let r10 = &ss.off_cov[order][..strip_total];
                    let c0_all = &ss.cross[0][..strip_total];
                    let c1_all = &ss.cross[1][..strip_total];
                    let x0_all = &reference_spectra[0][g0..g1];
                    let x1_all = &reference_spectra[1][g0..g1];
                    if coherence {
                        let mp = &ss.mix_p[..strip_total];
                        let obs_s = &ss.local_obs[..strip_total];
                        let expl = &mut strip.expl[c][..strip_total];
                        for i in 0..strip_total {
                            let d0 = r00[i].max(1e-20);
                            let inv_d0 = 1.0 / d0;
                            let l10 = r10[i] * inv_d0;
                            let d1 = (r11[i] - l10.norm_sqr() * d0).max(1e-20);
                            let inv_d1 = 1.0 / d1;

                            let c0 = c0_all[i];
                            let c1 = c1_all[i];
                            let f1 = c1 - l10 * c0;
                            let h1 = f1 * inv_d1;
                            let h0 = c0 * inv_d0 - l10.conj() * h1;

                            let expl_p = (h0.conj() * c0 + h1.conj() * c1).re;
                            let r = (expl_p / (mp[i] + epsilon)).clamp(0.0, 1.0);
                            let obs = obs_s[i];
                            let overfit_scale = obs / (obs - order_f).max(1.0);
                            expl[i] = (1.0 + (r - 1.0) * overfit_scale).clamp(0.0, 1.0);

                            let row_gain = h0.norm_sqr().sqrt() + h1.norm_sqr().sqrt() + epsilon;
                            let gs = (MAX_TRANSFER_GAIN / row_gain).min(1.0);
                            pred[i] = (h0 * x0_all[i] + h1 * x1_all[i]) * gs;
                        }
                    } else {
                        for i in 0..strip_total {
                            let d0 = r00[i].max(1e-20);
                            let inv_d0 = 1.0 / d0;
                            let l10 = r10[i] * inv_d0;
                            let d1 = (r11[i] - l10.norm_sqr() * d0).max(1e-20);
                            let inv_d1 = 1.0 / d1;

                            let c0 = c0_all[i];
                            let c1 = c1_all[i];
                            let f1 = c1 - l10 * c0;
                            let h1 = f1 * inv_d1;
                            let h0 = c0 * inv_d0 - l10.conj() * h1;

                            let row_gain = h0.norm_sqr().sqrt() + h1.norm_sqr().sqrt() + epsilon;
                            let gs = (MAX_TRANSFER_GAIN / row_gain).min(1.0);
                            pred[i] = (h0 * x0_all[i] + h1 * x1_all[i]) * gs;
                        }
                    }
                } else if order == 3 {
                    let r00 = &ss.diag_cov[0][..strip_total];
                    let r11 = &ss.diag_cov[1][..strip_total];
                    let r22 = &ss.diag_cov[2][..strip_total];
                    let r10 = &ss.off_cov[order][..strip_total];
                    let r20 = &ss.off_cov[2 * order][..strip_total];
                    let r21 = &ss.off_cov[2 * order + 1][..strip_total];
                    let c0_all = &ss.cross[0][..strip_total];
                    let c1_all = &ss.cross[1][..strip_total];
                    let c2_all = &ss.cross[2][..strip_total];
                    let x0_all = &reference_spectra[0][g0..g1];
                    let x1_all = &reference_spectra[1][g0..g1];
                    let x2_all = &reference_spectra[2][g0..g1];

                    if coherence {
                        let mp = &ss.mix_p[..strip_total];
                        let obs_s = &ss.local_obs[..strip_total];
                        let expl = &mut strip.expl[c][..strip_total];
                        for i in 0..strip_total {
                            let d0 = r00[i].max(1e-20);
                            let inv_d0 = 1.0 / d0;
                            let l10 = r10[i] * inv_d0;
                            let l20 = r20[i] * inv_d0;
                            let d1 = (r11[i] - l10.norm_sqr() * d0).max(1e-20);
                            let inv_d1 = 1.0 / d1;
                            let l21 = (r21[i] - l20 * l10.conj() * d0) * inv_d1;
                            let d2 =
                                (r22[i] - l20.norm_sqr() * d0 - l21.norm_sqr() * d1).max(1e-20);
                            let inv_d2 = 1.0 / d2;

                            let c0 = c0_all[i];
                            let c1 = c1_all[i];
                            let c2 = c2_all[i];
                            let f0 = c0;
                            let f1 = c1 - l10 * f0;
                            let f2 = c2 - l20 * f0 - l21 * f1;

                            let h2 = f2 * inv_d2;
                            let h1 = f1 * inv_d1 - l21.conj() * h2;
                            let h0 = f0 * inv_d0 - l10.conj() * h1 - l20.conj() * h2;

                            let expl_p = (h0.conj() * c0 + h1.conj() * c1 + h2.conj() * c2).re;
                            let r = (expl_p / (mp[i] + epsilon)).clamp(0.0, 1.0);
                            let obs = obs_s[i];
                            let overfit_scale = obs / (obs - order_f).max(1.0);
                            expl[i] = (1.0 + (r - 1.0) * overfit_scale).clamp(0.0, 1.0);

                            let row_gain = h0.norm_sqr().sqrt()
                                + h1.norm_sqr().sqrt()
                                + h2.norm_sqr().sqrt()
                                + epsilon;
                            let gs = (MAX_TRANSFER_GAIN / row_gain).min(1.0);
                            pred[i] = (h0 * x0_all[i] + h1 * x1_all[i] + h2 * x2_all[i]) * gs;
                        }
                    } else {
                        for i in 0..strip_total {
                            let d0 = r00[i].max(1e-20);
                            let inv_d0 = 1.0 / d0;
                            let l10 = r10[i] * inv_d0;
                            let l20 = r20[i] * inv_d0;
                            let d1 = (r11[i] - l10.norm_sqr() * d0).max(1e-20);
                            let inv_d1 = 1.0 / d1;
                            let l21 = (r21[i] - l20 * l10.conj() * d0) * inv_d1;
                            let d2 =
                                (r22[i] - l20.norm_sqr() * d0 - l21.norm_sqr() * d1).max(1e-20);
                            let inv_d2 = 1.0 / d2;

                            let f0 = c0_all[i];
                            let f1 = c1_all[i] - l10 * f0;
                            let f2 = c2_all[i] - l20 * f0 - l21 * f1;

                            let h2 = f2 * inv_d2;
                            let h1 = f1 * inv_d1 - l21.conj() * h2;
                            let h0 = f0 * inv_d0 - l10.conj() * h1 - l20.conj() * h2;

                            let row_gain = h0.norm_sqr().sqrt()
                                + h1.norm_sqr().sqrt()
                                + h2.norm_sqr().sqrt()
                                + epsilon;
                            let gs = (MAX_TRANSFER_GAIN / row_gain).min(1.0);
                            pred[i] = (h0 * x0_all[i] + h1 * x1_all[i] + h2 * x2_all[i]) * gs;
                        }
                    }
                } else {
                    let max_gain = MAX_TRANSFER_GAIN * (order as f32 * 0.5).max(1.0).sqrt();
                    let mut expl_opt = if coherence {
                        Some(&mut strip.expl[c][..strip_total])
                    } else {
                        None
                    };
                    for i in 0..strip_total {
                        for col in 0..order {
                            let mut val = ss.diag_cov[col][i];
                            for k in 0..col {
                                val -= ss.l_mat[col * order + k].norm_sqr() * ss.d_vec[k];
                            }
                            ss.d_vec[col] = val.max(1e-20);
                            ss.inv_d_vec[col] = 1.0 / ss.d_vec[col];
                            for row in (col + 1)..order {
                                let mut entry = ss.off_cov[row * order + col][i];
                                for k in 0..col {
                                    entry -= ss.l_mat[row * order + k]
                                        * ss.l_mat[col * order + k].conj()
                                        * ss.d_vec[k];
                                }
                                ss.l_mat[row * order + col] = entry * ss.inv_d_vec[col];
                            }
                        }
                        for row in 0..order {
                            let mut val = ss.cross[row][i];
                            for k in 0..row {
                                val -= ss.l_mat[row * order + k] * ss.fwd_vec[k];
                            }
                            ss.fwd_vec[row] = val;
                        }
                        for row in (0..order).rev() {
                            let mut val = ss.fwd_vec[row] * ss.inv_d_vec[row];
                            for k in (row + 1)..order {
                                val -= ss.l_mat[k * order + row].conj() * ss.h_vec[k];
                            }
                            ss.h_vec[row] = val;
                        }
                        let mut row_gain = epsilon;
                        let mut comb = Complex32::new(0.0, 0.0);
                        let mut expl_p = 0.0f32;
                        let mut df_eff = 0.0f64;
                        for k in 0..order {
                            let hk = ss.h_vec[k];
                            row_gain += hk.norm_sqr().sqrt();
                            comb += hk * reference_spectra[k][g0 + i];
                            if coherence {
                                expl_p += (hk.conj() * ss.cross[k][i]).re;
                                // Schur-complement residual ratio d_k / R_kk measures the exact
                                // independent variance contributed by predictor k (1.0 for
                                // orthogonal noise, ~0 for a collinear reference copy).
                                df_eff += (ss.d_vec[k] / ss.diag_cov[k][i].max(1e-20))
                                    .clamp(0.0, 1.0)
                                    as f64;
                            }
                        }
                        if let Some(expl) = expl_opt.as_deref_mut() {
                            let obs = ss.local_obs[i];
                            let local_denom = (obs - df_eff.max(1.0) as f32).max(1.0);
                            let local_overfit = obs / local_denom;
                            let r = (expl_p / (ss.mix_p[i] + epsilon)).clamp(0.0, 1.0);
                            expl[i] = (1.0 + (r - 1.0) * local_overfit).clamp(0.0, 1.0);
                        }
                        let gs = (max_gain / row_gain).min(1.0);
                        pred[i] = comb * gs;
                    }
                }
            }
        },
    );

    token.check()?;
    Ok((predicted_all, explained_all, n_eff_all))
}

struct MultiStripSlice<'a> {
    b0: usize,
    strip_bins: usize,
    pred: Vec<Vec<&'a mut [Complex32]>>, // [scale][ch]
    w_err: Vec<&'a mut [f32]>,           // [scale]
    fpe: Vec<&'a mut [f32]>,             // [scale]
    w_mix: &'a mut [f32],
}

#[allow(clippy::too_many_arguments)]
fn solve_strip_shrunk(
    ss: &mut StripScratch,
    mix_strip: &[Complex32],
    reference_spectra: &[&[Complex32]],
    g0: usize,
    strip_total: usize,
    order: usize,
    shrink_dof: f32,
    epsilon: f32,
    pred: &mut [Complex32],
    err_accum: &mut [f32],
) {
    let g1 = g0 + strip_total;
    let mp = &ss.mix_p[..strip_total];
    let obs_s = &ss.local_obs[..strip_total];
    let order_f = order as f32;

    if order == 2 {
        let r00 = &ss.diag_cov[0][..strip_total];
        let r11 = &ss.diag_cov[1][..strip_total];
        let r10 = &ss.off_cov[order][..strip_total];
        let c0_all = &ss.cross[0][..strip_total];
        let c1_all = &ss.cross[1][..strip_total];
        let x0_all = &reference_spectra[0][g0..g1];
        let x1_all = &reference_spectra[1][g0..g1];
        for i in 0..strip_total {
            let d0 = r00[i].max(1e-20);
            let inv_d0 = 1.0 / d0;
            let l10 = r10[i] * inv_d0;
            let d1 = (r11[i] - l10.norm_sqr() * d0).max(1e-20);
            let inv_d1 = 1.0 / d1;

            let c0 = c0_all[i];
            let c1 = c1_all[i];
            let h1 = (c1 - l10 * c0) * inv_d1;
            let h0 = c0 * inv_d0 - l10.conj() * h1;

            let expl_p = (h0.conj() * c0 + h1.conj() * c1).re;
            let r = (expl_p / (mp[i] + epsilon)).clamp(0.0, 1.0);
            let obs = obs_s[i];
            let cf = (1.0 + (r - 1.0) * (obs / (obs - order_f).max(1.0))).clamp(0.0, 1.0);
            let vr = shrink_dof / obs.max(1.0);
            let shrink = cf / (cf + vr * (1.0 - cf) + epsilon);

            let row_gain = h0.norm_sqr().sqrt() + h1.norm_sqr().sqrt() + epsilon;
            let gs = (MAX_TRANSFER_GAIN / row_gain).min(1.0) * shrink;
            let pv = (h0 * x0_all[i] + h1 * x1_all[i]) * gs;
            pred[i] = pv;
            err_accum[i] += (mix_strip[i] - pv).norm_sqr();
        }
    } else if order == 3 {
        let r00 = &ss.diag_cov[0][..strip_total];
        let r11 = &ss.diag_cov[1][..strip_total];
        let r22 = &ss.diag_cov[2][..strip_total];
        let r10 = &ss.off_cov[order][..strip_total];
        let r20 = &ss.off_cov[2 * order][..strip_total];
        let r21 = &ss.off_cov[2 * order + 1][..strip_total];
        let c0_all = &ss.cross[0][..strip_total];
        let c1_all = &ss.cross[1][..strip_total];
        let c2_all = &ss.cross[2][..strip_total];
        let x0_all = &reference_spectra[0][g0..g1];
        let x1_all = &reference_spectra[1][g0..g1];
        let x2_all = &reference_spectra[2][g0..g1];
        for i in 0..strip_total {
            let d0 = r00[i].max(1e-20);
            let inv_d0 = 1.0 / d0;
            let l10 = r10[i] * inv_d0;
            let l20 = r20[i] * inv_d0;
            let d1 = (r11[i] - l10.norm_sqr() * d0).max(1e-20);
            let inv_d1 = 1.0 / d1;
            let l21 = (r21[i] - l20 * l10.conj() * d0) * inv_d1;
            let d2 = (r22[i] - l20.norm_sqr() * d0 - l21.norm_sqr() * d1).max(1e-20);
            let inv_d2 = 1.0 / d2;

            let c0 = c0_all[i];
            let c1 = c1_all[i];
            let c2 = c2_all[i];
            let f1 = c1 - l10 * c0;
            let f2 = c2 - l20 * c0 - l21 * f1;
            let h2 = f2 * inv_d2;
            let h1 = f1 * inv_d1 - l21.conj() * h2;
            let h0 = c0 * inv_d0 - l10.conj() * h1 - l20.conj() * h2;

            let expl_p = (h0.conj() * c0 + h1.conj() * c1 + h2.conj() * c2).re;
            let r = (expl_p / (mp[i] + epsilon)).clamp(0.0, 1.0);
            let obs = obs_s[i];
            let cf = (1.0 + (r - 1.0) * (obs / (obs - order_f).max(1.0))).clamp(0.0, 1.0);
            let vr = shrink_dof / obs.max(1.0);
            let shrink = cf / (cf + vr * (1.0 - cf) + epsilon);

            let row_gain =
                h0.norm_sqr().sqrt() + h1.norm_sqr().sqrt() + h2.norm_sqr().sqrt() + epsilon;
            let gs = (MAX_TRANSFER_GAIN / row_gain).min(1.0) * shrink;
            let pv = (h0 * x0_all[i] + h1 * x1_all[i] + h2 * x2_all[i]) * gs;
            pred[i] = pv;
            err_accum[i] += (mix_strip[i] - pv).norm_sqr();
        }
    } else {
        let max_gain = MAX_TRANSFER_GAIN * (order as f32 * 0.5).max(1.0).sqrt();
        for i in 0..strip_total {
            for col in 0..order {
                let mut val = ss.diag_cov[col][i];
                for k in 0..col {
                    val -= ss.l_mat[col * order + k].norm_sqr() * ss.d_vec[k];
                }
                ss.d_vec[col] = val.max(1e-20);
                ss.inv_d_vec[col] = 1.0 / ss.d_vec[col];
                for row in (col + 1)..order {
                    let mut entry = ss.off_cov[row * order + col][i];
                    for k in 0..col {
                        entry -= ss.l_mat[row * order + k]
                            * ss.l_mat[col * order + k].conj()
                            * ss.d_vec[k];
                    }
                    ss.l_mat[row * order + col] = entry * ss.inv_d_vec[col];
                }
            }
            for row in 0..order {
                let mut val = ss.cross[row][i];
                for k in 0..row {
                    val -= ss.l_mat[row * order + k] * ss.fwd_vec[k];
                }
                ss.fwd_vec[row] = val;
            }
            for row in (0..order).rev() {
                let mut val = ss.fwd_vec[row] * ss.inv_d_vec[row];
                for k in (row + 1)..order {
                    val -= ss.l_mat[k * order + row].conj() * ss.h_vec[k];
                }
                ss.h_vec[row] = val;
            }
            let mut row_gain = epsilon;
            let mut comb = Complex32::new(0.0, 0.0);
            let mut expl_p = 0.0f32;
            let mut df_eff = 0.0f64;
            for k in 0..order {
                let hk = ss.h_vec[k];
                row_gain += hk.norm_sqr().sqrt();
                comb += hk * reference_spectra[k][g0 + i];
                expl_p += (hk.conj() * ss.cross[k][i]).re;
                df_eff += (ss.d_vec[k] / ss.diag_cov[k][i].max(1e-20)).clamp(0.0, 1.0) as f64;
            }
            let obs = ss.local_obs[i];
            let local_overfit = obs / (obs - df_eff.max(1.0) as f32).max(1.0);
            let r = (expl_p / (ss.mix_p[i] + epsilon)).clamp(0.0, 1.0);
            let cf = (1.0 + (r - 1.0) * local_overfit).clamp(0.0, 1.0);
            let vr = shrink_dof / obs.max(1.0);
            let shrink = cf / (cf + vr * (1.0 - cf) + epsilon);
            let gs = (max_gain / row_gain).min(1.0) * shrink;
            let pv = comb * gs;
            pred[i] = pv;
            err_accum[i] += (mix_strip[i] - pv).norm_sqr();
        }
    }
}

/// Evaluate multiple per-bin time-window scales in one strip pass, sharing a single `f64`
/// prefix sum per raw covariance / cross-spectrum row and fusing Kish-weighted shrinkage plus
/// weighted residual power accumulation to avoid intermediate full-block coherence buffers.
#[allow(clippy::too_many_arguments)]
fn run_multiscale_bin_range(
    mix_spectra: &[&[Complex32]],
    reference_spectra: &[&[Complex32]],
    bins: usize,
    bin_start: usize,
    bin_end: usize,
    frames: usize,
    windows_per_scale: &[&[usize]],
    weights: &[f32],
    shrink_dof: f32,
    token: &CancellationToken,
    scratch: &mut BlockScratch,
    predicted: &mut [Vec<Vec<Complex32>>],
    weighted_err: &mut [Vec<f32>],
    fpe_mult: &mut [Vec<f32>],
    weighted_mix: &mut [f32],
) -> Result<()> {
    let epsilon = 1e-12f32;
    let n_scales = windows_per_scale.len();
    let order = reference_spectra.len();
    let n_ch = mix_spectra.len();
    let range_bins = bin_end - bin_start;
    if n_scales == 0 || order == 0 || n_ch == 0 || range_bins == 0 || frames == 0 {
        return Ok(());
    }

    let kf = gaussian_kernel(TRANSFER_FREQ_SIGMA);
    let radius = kf.len() / 2;
    let min_obs = order + 2;

    let n_strips = range_bins.div_ceil(STRIP_BINS_MULTI);
    let mut pred_rest: Vec<Vec<&mut [Complex32]>> = predicted
        .iter_mut()
        .map(|sc| {
            sc.iter_mut()
                .map(|v| &mut v[..range_bins * frames])
                .collect()
        })
        .collect();
    let mut err_rest: Vec<&mut [f32]> = weighted_err
        .iter_mut()
        .map(|v| &mut v[..range_bins * frames])
        .collect();
    let mut fpe_rest: Vec<&mut [f32]> = fpe_mult
        .iter_mut()
        .map(|v| &mut v[..range_bins * frames])
        .collect();
    let mut mix_rest: &mut [f32] = &mut weighted_mix[..range_bins * frames];
    let mut strips = Vec::with_capacity(n_strips);

    for strip_idx in 0..n_strips {
        let local_b0 = strip_idx * STRIP_BINS_MULTI;
        let b0 = bin_start + local_b0;
        let strip_bins = (range_bins - local_b0).min(STRIP_BINS_MULTI);
        let len = strip_bins * frames;
        let mut pred_chunks = Vec::with_capacity(n_scales);
        for sc in &mut pred_rest {
            let mut ch_chunks = Vec::with_capacity(n_ch);
            for ch in sc {
                let tmp = std::mem::take(ch);
                let (head, tail) = tmp.split_at_mut(len);
                *ch = tail;
                ch_chunks.push(head);
            }
            pred_chunks.push(ch_chunks);
        }
        let mut err_chunks = Vec::with_capacity(n_scales);
        for er in &mut err_rest {
            let tmp = std::mem::take(er);
            let (head, tail) = tmp.split_at_mut(len);
            *er = tail;
            err_chunks.push(head);
        }
        let mut fpe_chunks = Vec::with_capacity(n_scales);
        for fp in &mut fpe_rest {
            let tmp = std::mem::take(fp);
            let (head, tail) = tmp.split_at_mut(len);
            *fp = tail;
            fpe_chunks.push(head);
        }
        let tmp_m = std::mem::take(&mut mix_rest);
        let (mix_head, mix_tail) = tmp_m.split_at_mut(len);
        mix_rest = mix_tail;

        strips.push(MultiStripSlice {
            b0,
            strip_bins,
            pred: pred_chunks,
            w_err: err_chunks,
            fpe: fpe_chunks,
            w_mix: mix_head,
        });
    }

    let pool = &scratch.multi_strip_pool;
    strips.into_par_iter().for_each_init(
        || Pooled::acquire(pool),
        |ms, mut strip| {
            if token.is_cancelled() {
                return;
            }
            let b0 = strip.b0;
            let strip_bins = strip.strip_bins;
            let strip_total = strip_bins * frames;
            let halo_bins = strip_bins + 2 * radius;
            let halo_total = halo_bins * frames;
            let g0 = b0 * frames;
            let g1 = g0 + strip_total;

            ms.ensure(n_scales, frames, halo_total, strip_total, order);
            let MultiStripScratch {
                prefix_re,
                prefix_im,
                prefix_re2,
                prefix_im2,
                scales,
                ctf_inv_d,
                ctf_obs,
                ctf_r00,
                ctf_r11,
                ctf_r10,
                ctf_inv_d0,
                ctf_l10,
                ctf_inv_d1,
                ctf_e,
                ctf_epow,
                ctf_c0,
                ctf_c1,
            } = &mut **ms;
            let scales = &mut scales[..n_scales];

            // 1. Weights S1 = mean(w) and S2 = mean(w^2) in one pass for Kish effective sample size.
            for r in 0..halo_bins {
                let src_b = ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                let w_row = &weights[src_b * frames..(src_b + 1) * frames];
                prefix_re[0] = 0.0;
                prefix_im[0] = 0.0;
                let mut a1 = 0.0f64;
                let mut a2 = 0.0f64;
                for f in 0..frames {
                    let wt = w_row[f] as f64;
                    a1 += wt;
                    a2 += wt * wt;
                    prefix_re[f + 1] = a1;
                    prefix_im[f + 1] = a2;
                }
                for (s, sc) in scales.iter_mut().enumerate() {
                    let win = windows_per_scale[s][src_b];
                    box_mean_from_prefix_real(
                        prefix_re,
                        frames,
                        win,
                        &mut sc.time_real[r * frames..(r + 1) * frames],
                    );
                    box_mean_from_prefix_real(
                        prefix_im,
                        frames,
                        win,
                        &mut sc.time_real_b[r * frames..(r + 1) * frames],
                    );
                }
            }
            for (s, sc) in scales.iter_mut().enumerate() {
                convolve_strip_real(
                    &sc.time_real[..halo_total],
                    strip_bins,
                    frames,
                    &kf,
                    None,
                    &mut sc.inv_denom[..strip_total],
                );
                convolve_strip_real(
                    &sc.time_real_b[..halo_total],
                    strip_bins,
                    frames,
                    &kf,
                    None,
                    &mut sc.local_obs[..strip_total],
                );
                let fpe_out = &mut strip.fpe[s][..strip_total];
                for local_b in 0..strip_bins {
                    let nominal = (windows_per_scale[s][b0 + local_b].max(1).min(frames.max(1))
                        as f64)
                        * FRAME_INDEPENDENCE
                        * BIN_INDEPENDENCE;
                    let row_start = local_b * frames;
                    for f in 0..frames {
                        let i = row_start + f;
                        let s1 = sc.inv_denom[i];
                        let s2 = sc.local_obs[i];
                        let kish = if s2 > epsilon {
                            ((s1 * s1) / s2).clamp(1e-3, 1.0) as f64
                        } else {
                            1.0
                        };
                        let obs = (nominal * kish).max(min_obs as f64) as f32;
                        sc.local_obs[i] = obs;
                        sc.inv_denom[i] = 1.0 / (s1 + epsilon);
                        let p_ratio = (shrink_dof / obs.max(shrink_dof + 1.0)).clamp(0.0, 0.85);
                        fpe_out[i] = (1.0 + p_ratio) / (1.0 - p_ratio);
                    }
                }
            }

            // 2. Diagonal reference covariance |r_k|^2 * w.
            for (k, &rk) in reference_spectra.iter().enumerate() {
                for r in 0..halo_bins {
                    let src_b = ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                    let r_row = &rk[src_b * frames..(src_b + 1) * frames];
                    let w_row = &weights[src_b * frames..(src_b + 1) * frames];
                    fill_prefix_real(frames, prefix_re, |f| r_row[f].norm_sqr() * w_row[f]);
                    for (s, sc) in scales.iter_mut().enumerate() {
                        box_mean_from_prefix_real(
                            prefix_re,
                            frames,
                            windows_per_scale[s][src_b],
                            &mut sc.time_real[r * frames..(r + 1) * frames],
                        );
                    }
                }
                for sc in scales.iter_mut() {
                    let inv_d = &sc.inv_denom[..strip_total];
                    convolve_strip_real(
                        &sc.time_real[..halo_total],
                        strip_bins,
                        frames,
                        &kf,
                        Some(inv_d),
                        &mut sc.diag_cov[k][..strip_total],
                    );
                }
            }

            // 3. Off-diagonal reference covariance r_col * conj(r_row) * w.
            for row in 1..order {
                let x_row = reference_spectra[row];
                for (col, &x_col) in reference_spectra[..row].iter().enumerate() {
                    for r in 0..halo_bins {
                        let src_b =
                            ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                        let xr = &x_row[src_b * frames..(src_b + 1) * frames];
                        let xc = &x_col[src_b * frames..(src_b + 1) * frames];
                        let w_row = &weights[src_b * frames..(src_b + 1) * frames];
                        fill_prefix_complex(frames, prefix_re, prefix_im, |f| {
                            let p = xc[f] * xr[f].conj();
                            let wt = w_row[f];
                            Complex32::new(p.re * wt, p.im * wt)
                        });
                        for (s, sc) in scales.iter_mut().enumerate() {
                            box_mean_from_prefix_complex(
                                prefix_re,
                                prefix_im,
                                frames,
                                windows_per_scale[s][src_b],
                                &mut sc.time_cplx[r * frames..(r + 1) * frames],
                            );
                        }
                    }
                    let idx = row * order + col;
                    for sc in scales.iter_mut() {
                        let inv_d = &sc.inv_denom[..strip_total];
                        convolve_strip_complex(
                            &sc.time_cplx[..halo_total],
                            strip_bins,
                            frames,
                            &kf,
                            Some(inv_d),
                            &mut sc.off_cov[idx][..strip_total],
                        );
                    }
                }
            }

            // 4. Diagonal loading.
            let scale_load = RELATIVE_LOADING / order as f32;
            for sc in scales.iter_mut() {
                for i in 0..strip_total {
                    let mut tr = 0.0f32;
                    for k in 0..order {
                        tr += sc.diag_cov[k][i];
                    }
                    let ld = tr * scale_load + epsilon;
                    for k in 0..order {
                        sc.diag_cov[k][i] += ld;
                    }
                }
            }

            // 5. Per-channel cross-spectrum, mix power, solve, shrink, and accumulate residual.
            let w_strip = &weights[g0..g1];
            for (c, &mix_ch) in mix_spectra.iter().enumerate() {
                if token.is_cancelled() {
                    return;
                }
                for (k, &rk) in reference_spectra.iter().enumerate() {
                    for r in 0..halo_bins {
                        let src_b =
                            ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                        let m_row = &mix_ch[src_b * frames..(src_b + 1) * frames];
                        let r_row = &rk[src_b * frames..(src_b + 1) * frames];
                        let w_row = &weights[src_b * frames..(src_b + 1) * frames];
                        fill_prefix_complex(frames, prefix_re, prefix_im, |f| {
                            let p = m_row[f] * r_row[f].conj();
                            let wt = w_row[f];
                            Complex32::new(p.re * wt, p.im * wt)
                        });
                        for (s, sc) in scales.iter_mut().enumerate() {
                            box_mean_from_prefix_complex(
                                prefix_re,
                                prefix_im,
                                frames,
                                windows_per_scale[s][src_b],
                                &mut sc.time_cplx[r * frames..(r + 1) * frames],
                            );
                        }
                    }
                    for sc in scales.iter_mut() {
                        let inv_d = &sc.inv_denom[..strip_total];
                        convolve_strip_complex(
                            &sc.time_cplx[..halo_total],
                            strip_bins,
                            frames,
                            &kf,
                            Some(inv_d),
                            &mut sc.cross[k][..strip_total],
                        );
                    }
                }

                for r in 0..halo_bins {
                    let src_b = ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                    let m_row = &mix_ch[src_b * frames..(src_b + 1) * frames];
                    let w_row = &weights[src_b * frames..(src_b + 1) * frames];
                    fill_prefix_real(frames, prefix_re, |f| m_row[f].norm_sqr() * w_row[f]);
                    for (s, sc) in scales.iter_mut().enumerate() {
                        box_mean_from_prefix_real(
                            prefix_re,
                            frames,
                            windows_per_scale[s][src_b],
                            &mut sc.time_real[r * frames..(r + 1) * frames],
                        );
                    }
                }
                let mix_strip = &mix_ch[g0..g1];
                for (dst, &mv) in strip.w_mix.iter_mut().zip(mix_strip.iter()) {
                    *dst += mv.norm_sqr();
                }
                for (s, sc) in scales.iter_mut().enumerate() {
                    let inv_d = &sc.inv_denom[..strip_total];
                    convolve_strip_real(
                        &sc.time_real[..halo_total],
                        strip_bins,
                        frames,
                        &kf,
                        Some(inv_d),
                        &mut sc.mix_p[..strip_total],
                    );
                    solve_strip_shrunk(
                        sc,
                        mix_strip,
                        reference_spectra,
                        g0,
                        strip_total,
                        order,
                        shrink_dof,
                        epsilon,
                        strip.pred[s][c],
                        strip.w_err[s],
                    );
                }
            }

            // 5b. Gated Stagewise Multi-Frame Causal CTF (tau = 1..=8) on slow scale (s = 0)
            // for stereo references. Operates time-only (no cross-bin phase blur) using
            // pre-factored 2x2 LDL^H on lagged reference covariance, gated by a cheap lag-1/2
            // residual dot-product so dry and unrelated signals pay ~0 CPU and zero overfit.
            if order == 2 && frames >= 32 {
                let x0_all = reference_spectra[0];
                let x1_all = reference_spectra[1];
                let scale_load = RELATIVE_LOADING * 0.5;
                let max_taps = CTF_MAX_TAPS.min(frames - 1);

                for local_b in 0..strip_bins {
                    let b = b0 + local_b;
                    let win = windows_per_scale[0][b];
                    if win < 16 {
                        continue;
                    }
                    let row_start = local_b * frames;
                    let b_start = b * frames;
                    let w_row = &weights[b_start..b_start + frames];
                    let x0_row = &x0_all[b_start..b_start + frames];
                    let x1_row = &x1_all[b_start..b_start + frames];

                    // Cheap per-bin lag-1/2 reverb gate on 0-lag residual E_0.
                    let mut x0_pow = 0.0f64;
                    for f in 0..frames {
                        x0_pow += (w_row[f] * x0_row[f].norm_sqr()) as f64;
                    }
                    if x0_pow <= 1e-24 {
                        continue;
                    }
                    let mut pass_gate = false;
                    for (c, &mix_ch) in mix_spectra.iter().enumerate() {
                        let mix_row = &mix_ch[b_start..b_start + frames];
                        let pred_row = &strip.pred[0][c][row_start..row_start + frames];
                        let mut e_pow = 0.0f64;
                        let mut c1_re = 0.0f64;
                        let mut c1_im = 0.0f64;
                        let mut c2_re = 0.0f64;
                        let mut c2_im = 0.0f64;
                        let mut a1_re = 0.0f64;
                        let mut a1_im = 0.0f64;
                        let mut a2_re = 0.0f64;
                        let mut a2_im = 0.0f64;
                        for f in 2..frames.saturating_sub(2) {
                            let wt = w_row[f] as f64;
                            let e = mix_row[f] - pred_row[f];
                            e_pow += wt * e.norm_sqr() as f64;
                            let p1 = e * x0_row[f - 1].conj();
                            let p2 = e * x0_row[f - 2].conj();
                            c1_re += wt * p1.re as f64;
                            c1_im += wt * p1.im as f64;
                            c2_re += wt * p2.re as f64;
                            c2_im += wt * p2.im as f64;
                            let q1 = e * x0_row[f + 1].conj();
                            let q2 = e * x0_row[f + 2].conj();
                            a1_re += wt * q1.re as f64;
                            a1_im += wt * q1.im as f64;
                            a2_re += wt * q2.re as f64;
                            a2_im += wt * q2.im as f64;
                        }
                        let denom = e_pow * x0_pow + 1e-30;
                        let coh = (c1_re * c1_re + c1_im * c1_im)
                            .max(c2_re * c2_re + c2_im * c2_im)
                            / denom;
                        let acausal_coh = (a1_re * a1_re + a1_im * a1_im)
                            .max(a2_re * a2_re + a2_im * a2_im)
                            / denom;
                        if coh >= CTF_BIN_GATE_COH && coh >= CTF_CAUSAL_RATIO * acausal_coh {
                            pass_gate = true;
                            break;
                        }
                    }
                    if !pass_gate {
                        continue;
                    }

                    // Time-only weight moments S1, S2 -> inv_d and Kish obs.
                    fill_prefix_real(frames, prefix_re, |f| w_row[f]);
                    box_mean_from_prefix_real(prefix_re, frames, win, &mut ctf_inv_d[..frames]);
                    fill_prefix_real(frames, prefix_re, |f| {
                        let wt = w_row[f];
                        wt * wt
                    });
                    box_mean_from_prefix_real(prefix_re, frames, win, &mut ctf_obs[..frames]);
                    let nominal = (win.max(1).min(frames) as f64) * FRAME_INDEPENDENCE;
                    for f in 0..frames {
                        let s1 = ctf_inv_d[f];
                        let s2 = ctf_obs[f];
                        let kish = if s2 > epsilon {
                            ((s1 * s1) / s2).clamp(1e-3, 1.0) as f64
                        } else {
                            1.0
                        };
                        ctf_obs[f] = (nominal * kish).max(4.0) as f32;
                        ctf_inv_d[f] = 1.0 / (s1 + epsilon);
                    }

                    // Pre-factor time-only 2x2 reference covariance once per active bin.
                    fill_prefix_real(frames, prefix_re, |f| x0_row[f].norm_sqr() * w_row[f]);
                    box_mean_from_prefix_real(prefix_re, frames, win, &mut ctf_r00[..frames]);
                    fill_prefix_real(frames, prefix_re, |f| x1_row[f].norm_sqr() * w_row[f]);
                    box_mean_from_prefix_real(prefix_re, frames, win, &mut ctf_r11[..frames]);
                    fill_prefix_complex(frames, prefix_re, prefix_im, |f| {
                        let p = x0_row[f] * x1_row[f].conj();
                        let wt = w_row[f];
                        Complex32::new(p.re * wt, p.im * wt)
                    });
                    box_mean_from_prefix_complex(
                        prefix_re,
                        prefix_im,
                        frames,
                        win,
                        &mut ctf_r10[..frames],
                    );

                    for f in 0..frames {
                        let inv_d = ctf_inv_d[f];
                        let mut r00 = ctf_r00[f] * inv_d;
                        let mut r11 = ctf_r11[f] * inv_d;
                        let r10 = ctf_r10[f] * inv_d;
                        let ld = (r00 + r11) * scale_load + epsilon;
                        r00 += ld;
                        r11 += ld;
                        let d0 = r00.max(1e-20);
                        let inv_d0 = 1.0 / d0;
                        let l10 = r10 * inv_d0;
                        let d1 = (r11 - l10.norm_sqr() * d0).max(1e-20);
                        ctf_inv_d0[f] = inv_d0;
                        ctf_l10[f] = l10;
                        ctf_inv_d1[f] = 1.0 / d1;
                    }

                    let mut any_modified = false;
                    for (c, &mix_ch) in mix_spectra.iter().enumerate() {
                        let mix_row = &mix_ch[b_start..b_start + frames];
                        let pred_row = &mut strip.pred[0][c][row_start..row_start + frames];
                        let mut res_energy = 0.0f64;
                        for f in 0..frames {
                            let e = mix_row[f] - pred_row[f];
                            ctf_e[f] = e;
                            res_energy += e.norm_sqr() as f64;
                        }
                        if res_energy <= 1e-24 {
                            continue;
                        }

                        let mut quiet_streak = 0usize;
                        for tau in 1..=max_taps {
                            fill_prefix_real(frames, prefix_re, |f| ctf_e[f].norm_sqr() * w_row[f]);
                            box_mean_from_prefix_real(
                                prefix_re,
                                frames,
                                win,
                                &mut ctf_epow[..frames],
                            );
                            prefix_re[0] = 0.0;
                            prefix_im[0] = 0.0;
                            prefix_re2[0] = 0.0;
                            prefix_im2[0] = 0.0;
                            let mut ar0 = 0.0f64;
                            let mut ai0 = 0.0f64;
                            let mut ar1 = 0.0f64;
                            let mut ai1 = 0.0f64;
                            for f in 0..frames {
                                if f >= tau {
                                    let ev = ctf_e[f];
                                    let wt = w_row[f];
                                    let p0 = ev * x0_row[f - tau].conj();
                                    let p1 = ev * x1_row[f - tau].conj();
                                    ar0 += (p0.re * wt) as f64;
                                    ai0 += (p0.im * wt) as f64;
                                    ar1 += (p1.re * wt) as f64;
                                    ai1 += (p1.im * wt) as f64;
                                }
                                prefix_re[f + 1] = ar0;
                                prefix_im[f + 1] = ai0;
                                prefix_re2[f + 1] = ar1;
                                prefix_im2[f + 1] = ai1;
                            }
                            box_mean_from_prefix_complex(
                                prefix_re,
                                prefix_im,
                                frames,
                                win,
                                &mut ctf_c0[..frames],
                            );
                            box_mean_from_prefix_complex(
                                prefix_re2,
                                prefix_im2,
                                frames,
                                win,
                                &mut ctf_c1[..frames],
                            );

                            let mut tap_energy = 0.0f64;
                            for f in tau..frames {
                                let inv_d = ctf_inv_d[f];
                                let ep = ctf_epow[f] * inv_d;
                                let c0 = ctf_c0[f] * inv_d;
                                let c1 = ctf_c1[f] * inv_d;
                                let fl = f - tau;
                                let h1 = (c1 - ctf_l10[fl] * c0) * ctf_inv_d1[fl];
                                let h0 = c0 * ctf_inv_d0[fl] - ctf_l10[fl].conj() * h1;

                                let expl_p = (h0.conj() * c0 + h1.conj() * c1).re;
                                let r = (expl_p / (ep + epsilon)).clamp(0.0, 1.0);
                                let obs = ctf_obs[f];
                                let cf = (1.0 + (r - 1.0) * (obs / (obs - 2.0).max(1.0)))
                                    .clamp(0.0, 1.0);
                                let gate = smoothstep_scalar(CTF_GATE_LOW, CTF_GATE_HIGH, cf);
                                if gate > 0.0 {
                                    let vr = 2.0 / obs.max(1.0);
                                    let shrink = cf / (cf + vr * (1.0 - cf) + epsilon);
                                    let row_gain =
                                        h0.norm_sqr().sqrt() + h1.norm_sqr().sqrt() + epsilon;
                                    let gs =
                                        (MAX_TRANSFER_GAIN / row_gain).min(1.0) * shrink * gate;
                                    let dp = (h0 * x0_row[fl] + h1 * x1_row[fl]) * gs;
                                    ctf_e[f] -= dp;
                                    pred_row[f] += dp;
                                    tap_energy += dp.norm_sqr() as f64;
                                }
                            }

                            if tap_energy >= CTF_EARLY_EXIT_RATIO as f64 * res_energy {
                                any_modified = true;
                                quiet_streak = 0;
                            } else {
                                quiet_streak += 1;
                                if quiet_streak >= 2 {
                                    break;
                                }
                            }
                        }
                    }
                    if any_modified {
                        let err_row = &mut strip.w_err[0][row_start..row_start + frames];
                        err_row.fill(0.0);
                        for (c, &mix_ch) in mix_spectra.iter().enumerate() {
                            let mix_row = &mix_ch[b_start..b_start + frames];
                            let pred_row = &strip.pred[0][c][row_start..row_start + frames];
                            for f in 0..frames {
                                err_row[f] += (mix_row[f] - pred_row[f]).norm_sqr();
                            }
                        }
                    }
                }
            }

            // Apply IRLS weight once after summing squared power across channels.
            for (dst, &wt) in strip.w_mix.iter_mut().zip(w_strip.iter()) {
                *dst *= wt;
            }
            for err_s in &mut strip.w_err {
                for (dst, &wt) in err_s.iter_mut().zip(w_strip.iter()) {
                    *dst *= wt;
                }
            }
        },
    );

    token.check()
}

/// Super-band chunked multiscale solver that fuses temporal/frequency score smoothing and
/// scale blending into a single `n_ch × (bins * frames)` output, cutting peak memory ~6× while
/// producing results mathematically identical to full-block `predict_reference_spectra_multiscale`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn predict_reference_spectra_multiscale_fused(
    mix_spectra: &[&[Complex32]],
    reference_spectra: &[&[Complex32]],
    bins: usize,
    frames: usize,
    windows_per_scale: &[&[usize]],
    weights: &[f32],
    shrink_dof: f32,
    compare_sigma_frames: f64,
    compare_freq_sigma: f64,
    scale_gain_low: f32,
    scale_gain_high: f32,
    token: &CancellationToken,
    scratch: &mut BlockScratch,
) -> Result<Vec<Vec<Complex32>>> {
    let n_scales = windows_per_scale.len();
    let order = reference_spectra.len();
    let n_ch = mix_spectra.len();
    let total = bins * frames;
    let mut best_pred: Vec<Vec<Complex32>> = (0..n_ch)
        .map(|_| vec![Complex32::new(0.0, 0.0); total])
        .collect();
    if n_scales == 0 || order == 0 || n_ch == 0 || total == 0 {
        return Ok(best_pred);
    }

    let compare_win = ((6.0 * compare_sigma_frames).round() as usize).max(1);
    let compare_kf = if compare_freq_sigma > 0.0 {
        gaussian_kernel(compare_freq_sigma)
    } else {
        vec![1.0]
    };
    let compare_radius = compare_kf.len() / 2;

    let max_ext_bins = if bins <= SUPER_BAND_BINS {
        bins
    } else {
        (SUPER_BAND_BINS + 2 * compare_radius).min(bins)
    };
    let max_ext_total = max_ext_bins * frames;
    let max_sb_total = SUPER_BAND_BINS.min(bins) * frames;

    let mut sb_pred: Vec<Vec<Vec<Complex32>>> = (0..n_scales)
        .map(|_| {
            (0..n_ch)
                .map(|_| vec![Complex32::new(0.0, 0.0); max_ext_total])
                .collect()
        })
        .collect();
    let mut sb_err: Vec<Vec<f32>> = (0..n_scales).map(|_| vec![0.0f32; max_ext_total]).collect();
    let mut sb_fpe: Vec<Vec<f32>> = (0..n_scales).map(|_| vec![0.0f32; max_ext_total]).collect();
    let mut sb_mix = vec![0.0f32; max_ext_total];
    let mut time_tmp = vec![0.0f32; max_ext_total];
    let mut sm_w_mix = vec![0.0f32; max_sb_total];
    let mut sm_w_err = vec![0.0f32; max_sb_total];
    let mut best_score = vec![0.0f32; max_sb_total];

    let smooth_ext_to_sb = |src: &[f32],
                            ext_start: usize,
                            ext_bins: usize,
                            sb_start: usize,
                            sb_bins: usize,
                            tmp: &mut [f32],
                            out: &mut [f32]| {
        let ext_total = ext_bins * frames;
        let sb_total = sb_bins * frames;
        if compare_kf.len() <= 1 {
            let off = (sb_start - ext_start) * frames;
            out[..sb_total]
                .par_chunks_mut(frames)
                .enumerate()
                .for_each(|(lb, out_row)| {
                    let in_row = &src[off + lb * frames..off + (lb + 1) * frames];
                    uniform_filter1d_reflect(in_row, compare_win, out_row);
                });
            return;
        }
        tmp[..ext_total]
            .par_chunks_mut(frames)
            .enumerate()
            .for_each(|(rb, out_row)| {
                let in_row = &src[rb * frames..(rb + 1) * frames];
                uniform_filter1d_reflect(in_row, compare_win, out_row);
            });
        let kf_slice = &compare_kf;
        out[..sb_total]
            .par_chunks_mut(frames)
            .enumerate()
            .for_each(|(lb, out_row)| {
                let gb = (sb_start + lb) as isize;
                let w0 = kf_slice[compare_radius];
                let c_idx = ndimage_reflect(gb, bins) - ext_start;
                let c_row = &tmp[c_idx * frames..(c_idx + 1) * frames];
                for f in 0..frames {
                    out_row[f] = c_row[f] * w0;
                }
                for d in 1..=compare_radius {
                    let wd = kf_slice[compare_radius - d];
                    let rm_idx = ndimage_reflect(gb - d as isize, bins) - ext_start;
                    let rp_idx = ndimage_reflect(gb + d as isize, bins) - ext_start;
                    let rm = &tmp[rm_idx * frames..(rm_idx + 1) * frames];
                    let rp = &tmp[rp_idx * frames..(rp_idx + 1) * frames];
                    for f in 0..frames {
                        out_row[f] += (rm[f] + rp[f]) * wd;
                    }
                }
            });
    };

    let mut sb_start = 0usize;
    while sb_start < bins {
        let mut sb_end = (sb_start + SUPER_BAND_BINS).min(bins);
        if sb_end < bins && bins - sb_end <= compare_radius {
            sb_end = bins;
        }
        let sb_bins = sb_end - sb_start;
        let sb_total = sb_bins * frames;
        let mut ext_start = sb_start.saturating_sub(compare_radius);
        let mut ext_end = (sb_end + compare_radius).min(bins);
        // Ensure reflected boundary taps at 0 and bins-1 always reside in [ext_start, ext_end).
        if sb_start == 0 && compare_radius > 0 {
            ext_end = ext_end.max(compare_radius.min(bins));
        }
        if sb_end == bins && compare_radius > 0 {
            ext_start = ext_start.min(bins.saturating_sub(compare_radius));
        }
        let ext_bins = ext_end - ext_start;
        let ext_total = ext_bins * frames;

        // If merging a tiny tail pushed ext_bins beyond the reusable buffer, grow once.
        if ext_total > sb_mix.len() {
            for sc in &mut sb_pred {
                for ch in sc {
                    ch.resize(ext_total, Complex32::new(0.0, 0.0));
                }
            }
            for er in &mut sb_err {
                er.resize(ext_total, 0.0);
            }
            for fp in &mut sb_fpe {
                fp.resize(ext_total, 0.0);
            }
            sb_mix.resize(ext_total, 0.0);
            time_tmp.resize(ext_total, 0.0);
        }
        if sb_total > sm_w_mix.len() {
            sm_w_mix.resize(sb_total, 0.0);
            sm_w_err.resize(sb_total, 0.0);
            best_score.resize(sb_total, 0.0);
        }

        // Zero only `sb_mix` and `sb_err` which are accumulated into across channels.
        sb_mix[..ext_total].fill(0.0);
        for er in &mut sb_err {
            er[..ext_total].fill(0.0);
        }

        run_multiscale_bin_range(
            mix_spectra,
            reference_spectra,
            bins,
            ext_start,
            ext_end,
            frames,
            windows_per_scale,
            weights,
            shrink_dof,
            token,
            scratch,
            &mut sb_pred,
            &mut sb_err,
            &mut sb_fpe,
            &mut sb_mix,
        )?;

        smooth_ext_to_sb(
            &sb_mix[..ext_total],
            ext_start,
            ext_bins,
            sb_start,
            sb_bins,
            &mut time_tmp[..ext_total],
            &mut sm_w_mix[..sb_total],
        );

        let pred_off = (sb_start - ext_start) * frames;
        let out_off = sb_start * frames;

        // Scale 0 initializes `best_score` and `best_pred` slice.
        smooth_ext_to_sb(
            &sb_err[0][..ext_total],
            ext_start,
            ext_bins,
            sb_start,
            sb_bins,
            &mut time_tmp[..ext_total],
            &mut sm_w_err[..sb_total],
        );
        {
            let fpe0 = &sb_fpe[0][pred_off..pred_off + sb_total];
            best_score[..sb_total]
                .par_iter_mut()
                .zip(
                    sm_w_err[..sb_total]
                        .par_iter()
                        .zip(sm_w_mix[..sb_total].par_iter().zip(fpe0.par_iter())),
                )
                .for_each(|(bs, (&se, (&sm, &fpe_m)))| {
                    *bs = (1.0 - (se / (sm + 1e-20)) * fpe_m).clamp(-1.0, 1.0);
                });
            for c in 0..n_ch {
                best_pred[c][out_off..out_off + sb_total]
                    .copy_from_slice(&sb_pred[0][c][pred_off..pred_off + sb_total]);
            }
        }

        // Subsequent scales blend smoothly directly into `best_pred`.
        for s in 1..n_scales {
            smooth_ext_to_sb(
                &sb_err[s][..ext_total],
                ext_start,
                ext_bins,
                sb_start,
                sb_bins,
                &mut time_tmp[..ext_total],
                &mut sm_w_err[..sb_total],
            );
            let fpe_s = &sb_fpe[s][pred_off..pred_off + sb_total];
            let blend_w = &mut time_tmp[..sb_total];
            blend_w
                .par_iter_mut()
                .zip(best_score[..sb_total].par_iter_mut())
                .zip(
                    sm_w_err[..sb_total]
                        .par_iter()
                        .zip(sm_w_mix[..sb_total].par_iter().zip(fpe_s.par_iter())),
                )
                .for_each(|((bw, bs), (&se, (&sm, &fpe_m)))| {
                    let score_s = (1.0 - (se / (sm + 1e-20)) * fpe_m).clamp(-1.0, 1.0);
                    let gain = score_s - *bs;
                    let w = smoothstep_scalar(scale_gain_low, scale_gain_high, gain);
                    *bw = w;
                    *bs += gain * w;
                });
            for c in 0..n_ch {
                let src_c = &sb_pred[s][c][pred_off..pred_off + sb_total];
                best_pred[c][out_off..out_off + sb_total]
                    .par_iter_mut()
                    .zip(src_c.par_iter().zip(blend_w.par_iter()))
                    .for_each(|(dst, (&src, &w))| {
                        if w > 0.0 {
                            *dst += (src - *dst) * w;
                        }
                    });
            }
        }

        sb_start = sb_end;
    }

    Ok(best_pred)
}

/// Fused diagonal prediction + residual power accumulation into `res_power_out`,
/// eliminating full-block complex prediction buffers in Pass 1.
#[allow(clippy::too_many_arguments)]
pub(crate) fn predict_diagonal_residual_power(
    mix_spectra: &[&[Complex32]],
    reference_spectra: &[&[Complex32]],
    bins: usize,
    frames: usize,
    sigma_frames: f64,
    token: &CancellationToken,
    scratch: &mut BlockScratch,
    res_power_out: &mut [f32],
) -> Result<()> {
    let epsilon = 1e-12f32;
    let order = reference_spectra.len();
    let total = bins * frames;
    if order == 0 || mix_spectra.is_empty() || total == 0 {
        res_power_out.fill(0.0);
        return Ok(());
    }

    let window = ((6.0 * sigma_frames).round() as usize).max(1);
    let kf = gaussian_kernel(TRANSFER_FREQ_SIGMA);
    let radius = kf.len() / 2;

    let pool = &scratch.strip_pool;
    res_power_out[..total]
        .par_chunks_mut(STRIP_BINS * frames)
        .enumerate()
        .for_each_init(
            || PooledStrip::acquire(pool),
            |ss, (strip_idx, res_strip)| {
                if token.is_cancelled() {
                    return;
                }
                let b0 = strip_idx * STRIP_BINS;
                let strip_bins = res_strip.len() / frames;
                let strip_total = strip_bins * frames;
                let halo_total = (strip_bins + 2 * radius) * frames;

                ss.ensure_transfer(halo_total, strip_total, order, false, false, false);
                prepare_strip_covariance(
                    reference_spectra,
                    None,
                    b0,
                    strip_bins,
                    bins,
                    frames,
                    TimeWindow::Uniform(window),
                    &kf,
                    true,
                    false,
                    epsilon,
                    ss,
                );

                res_strip.fill(0.0);
                let g0 = b0 * frames;
                let g1 = g0 + strip_total;

                for &mix_ch in mix_spectra {
                    if token.is_cancelled() {
                        return;
                    }
                    prepare_strip_mix_cross(
                        mix_ch,
                        reference_spectra,
                        None,
                        b0,
                        strip_bins,
                        bins,
                        frames,
                        TimeWindow::Uniform(window),
                        &kf,
                        false,
                        ss,
                    );
                    let mix_strip = &mix_ch[g0..g1];
                    if order == 2 {
                        let d0 = &ss.diag_cov[0][..strip_total];
                        let d1 = &ss.diag_cov[1][..strip_total];
                        let c0 = &ss.cross[0][..strip_total];
                        let c1 = &ss.cross[1][..strip_total];
                        let x0 = &reference_spectra[0][g0..g1];
                        let x1 = &reference_spectra[1][g0..g1];
                        for i in 0..strip_total {
                            let h0 = c0[i] / d0[i];
                            let h1 = c1[i] / d1[i];
                            let row_gain = h0.norm_sqr().sqrt() + h1.norm_sqr().sqrt() + epsilon;
                            let gs = (MAX_TRANSFER_GAIN / row_gain).min(1.0);
                            let pred = (h0 * x0[i] + h1 * x1[i]) * gs;
                            res_strip[i] += (mix_strip[i] - pred).norm_sqr();
                        }
                    } else {
                        for i in 0..strip_total {
                            let mut row_gain = epsilon;
                            let mut comb = Complex32::new(0.0, 0.0);
                            for k in 0..order {
                                let h = ss.cross[k][i] / ss.diag_cov[k][i];
                                row_gain += h.norm_sqr().sqrt();
                                comb += h * reference_spectra[k][g0 + i];
                            }
                            let gs = (MAX_TRANSFER_GAIN / row_gain).min(1.0);
                            let pred = comb * gs;
                            res_strip[i] += (mix_strip[i] - pred).norm_sqr();
                        }
                    }
                }
            },
        );

    token.check()
}

/// Precomputed local mean and variance of a bin-major `[bins][frames]` power spectrum.
pub struct PowerMoments {
    pub mean: Vec<f32>,
    pub variance: Vec<f32>,
}

pub fn power_moments(
    values: &[f32],
    bins: usize,
    frames: usize,
    sigma_frames: f64,
) -> PowerMoments {
    let mut scratch = BlockScratch::new();
    power_moments_with_scratch(values, bins, frames, sigma_frames, &mut scratch)
}

pub(crate) fn power_moments_with_scratch(
    values: &[f32],
    bins: usize,
    frames: usize,
    sigma_frames: f64,
    scratch: &mut BlockScratch,
) -> PowerMoments {
    let total = bins * frames;
    let window = ((6.0 * sigma_frames).round() as usize).max(1);
    let kf = gaussian_kernel(1.0);
    scratch.ensure_real(total);

    let mut mean = vec![0.0f32; total];
    spectral_smooth_into(
        values,
        bins,
        frames,
        sigma_frames,
        1.0,
        &mut scratch.real_a[..total],
        &mut mean,
    );

    let tmp = &mut scratch.real_a[..total];
    tmp.par_chunks_mut(frames)
        .enumerate()
        .for_each(|(b, out_row)| {
            let v_row = &values[b * frames..(b + 1) * frames];
            uniform_filter1d_reflect_fn(frames, window, out_row, |f| v_row[f] * v_row[f]);
        });
    let mut variance = vec![0.0f32; total];
    freq_gaussian_real_into(tmp, bins, frames, &kf, None, &mut variance);
    variance
        .par_iter_mut()
        .zip(mean.par_iter())
        .for_each(|(v, &m)| {
            *v = (*v - m * m).max(0.0);
        });
    PowerMoments { mean, variance }
}

#[allow(clippy::too_many_arguments)]
fn compute_strip_moments(
    values: &[f32],
    b0: usize,
    strip_bins: usize,
    bins: usize,
    frames: usize,
    window: usize,
    kf: &[f32],
    time_buf: &mut [f32],
    time_buf_b: &mut [f32],
    mean_out: &mut [f32],
    var_out: &mut [f32],
) {
    let radius = kf.len() / 2;
    let halo_bins = strip_bins + 2 * radius;
    let halo_total = halo_bins * frames;
    let strip_total = strip_bins * frames;

    for r in 0..halo_bins {
        let src_b = ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
        let v_row = &values[src_b * frames..(src_b + 1) * frames];
        uniform_filter1d_reflect_pair_sq(
            v_row,
            window,
            &mut time_buf[r * frames..(r + 1) * frames],
            &mut time_buf_b[r * frames..(r + 1) * frames],
        );
    }
    convolve_strip_real(
        &time_buf[..halo_total],
        strip_bins,
        frames,
        kf,
        None,
        &mut mean_out[..strip_total],
    );
    convolve_strip_real(
        &time_buf_b[..halo_total],
        strip_bins,
        frames,
        kf,
        None,
        &mut var_out[..strip_total],
    );

    for i in 0..strip_total {
        let m = mean_out[i];
        var_out[i] = (var_out[i] - m * m).max(0.0);
    }
}

/// Phase-free power regression `P_y ~ g P_x + c`.
/// Returns `(explained_power = g * P_x, adjusted_correlation)`.
pub fn power_transfer(
    mixture_power: &[f32],
    reference_power: &[f32],
    bins: usize,
    frames: usize,
    sigma_frames: f64,
    mixture_moments: Option<&PowerMoments>,
) -> (Vec<f32>, Vec<f32>) {
    let mut scratch = BlockScratch::new();
    power_transfer_with_scratch(
        mixture_power,
        reference_power,
        bins,
        frames,
        sigma_frames,
        mixture_moments,
        &mut scratch,
    )
}

pub(crate) fn power_transfer_with_scratch(
    mixture_power: &[f32],
    reference_power: &[f32],
    bins: usize,
    frames: usize,
    sigma_frames: f64,
    mixture_moments: Option<&PowerMoments>,
    scratch: &mut BlockScratch,
) -> (Vec<f32>, Vec<f32>) {
    let total = bins * frames;
    if total == 0 {
        return (Vec::new(), Vec::new());
    }
    let mut explained = vec![0.0f32; total];
    let mut adjusted = vec![0.0f32; total];
    power_transfer_with_scratch_into(
        mixture_power,
        reference_power,
        bins,
        frames,
        sigma_frames,
        mixture_moments,
        scratch,
        &mut explained,
        &mut adjusted,
    );
    (explained, adjusted)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn power_transfer_with_scratch_into(
    mixture_power: &[f32],
    reference_power: &[f32],
    bins: usize,
    frames: usize,
    sigma_frames: f64,
    mixture_moments: Option<&PowerMoments>,
    scratch: &BlockScratch,
    explained_out: &mut [f32],
    adjusted_out: &mut [f32],
) {
    power_transfer_with_pool_into(
        mixture_power,
        reference_power,
        bins,
        frames,
        sigma_frames,
        mixture_moments,
        &scratch.strip_pool,
        explained_out,
        adjusted_out,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn power_transfer_with_pool_into(
    mixture_power: &[f32],
    reference_power: &[f32],
    bins: usize,
    frames: usize,
    sigma_frames: f64,
    mixture_moments: Option<&PowerMoments>,
    pool: &Mutex<Vec<StripScratch>>,
    explained_out: &mut [f32],
    adjusted_out: &mut [f32],
) {
    let epsilon = 1e-20f32;
    let total = bins * frames;
    if total == 0 {
        return;
    }

    let window = ((6.0 * sigma_frames).round() as usize).max(1);
    let kf = gaussian_kernel(1.0);
    let radius = kf.len() / 2;
    let obs = effective_observations(sigma_frames, frames) as f32;
    let obs_denom = (obs - 1.0).max(1.0);

    explained_out[..total]
        .par_chunks_mut(STRIP_BINS * frames)
        .zip(adjusted_out[..total].par_chunks_mut(STRIP_BINS * frames))
        .enumerate()
        .for_each_init(
            || PooledStrip::acquire(pool),
            |ss, (strip_idx, (e_strip, a_strip))| {
                let ss: &mut StripScratch = ss;
                let b0 = strip_idx * STRIP_BINS;
                let strip_bins = e_strip.len() / frames;
                let strip_total = strip_bins * frames;
                let halo_bins = strip_bins + 2 * radius;
                let halo_total = halo_bins * frames;

                ss.ensure_power(halo_total, strip_total, mixture_moments.is_none());

                let (mix_mean_slice, mix_var_slice) = match mixture_moments {
                    Some(m) => (
                        &m.mean[b0 * frames..b0 * frames + strip_total],
                        &m.variance[b0 * frames..b0 * frames + strip_total],
                    ),
                    None => {
                        compute_strip_moments(
                            mixture_power,
                            b0,
                            strip_bins,
                            bins,
                            frames,
                            window,
                            &kf,
                            &mut ss.time_real,
                            &mut ss.time_real_b,
                            &mut ss.mix_mean,
                            &mut ss.mix_var,
                        );
                        (&ss.mix_mean[..strip_total], &ss.mix_var[..strip_total])
                    }
                };

                for r in 0..halo_bins {
                    let src_b = ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                    let r_row = &reference_power[src_b * frames..(src_b + 1) * frames];
                    let m_row = &mixture_power[src_b * frames..(src_b + 1) * frames];
                    uniform_filter1d_reflect_triple(
                        r_row,
                        m_row,
                        window,
                        &mut ss.time_real[r * frames..(r + 1) * frames],
                        &mut ss.time_real_b[r * frames..(r + 1) * frames],
                        &mut ss.time_real_c[r * frames..(r + 1) * frames],
                    );
                }
                convolve_strip_real(
                    &ss.time_real[..halo_total],
                    strip_bins,
                    frames,
                    &kf,
                    None,
                    &mut ss.ref_mean[..strip_total],
                );
                convolve_strip_real(
                    &ss.time_real_b[..halo_total],
                    strip_bins,
                    frames,
                    &kf,
                    None,
                    &mut ss.ref_var[..strip_total],
                );
                convolve_strip_real(
                    &ss.time_real_c[..halo_total],
                    strip_bins,
                    frames,
                    &kf,
                    None,
                    &mut ss.cov_sm[..strip_total],
                );

                let ref_strip = &reference_power[b0 * frames..b0 * frames + strip_total];
                for i in 0..strip_total {
                    let rm = ss.ref_mean[i];
                    let rv = (ss.ref_var[i] - rm * rm).max(0.0);
                    let cov = ss.cov_sm[i] - rm * mix_mean_slice[i];
                    let slope = cov.max(0.0) / (rv + epsilon);
                    e_strip[i] = slope * ref_strip[i];

                    let corr = ((cov * cov) / (rv * mix_var_slice[i] + epsilon)).clamp(0.0, 1.0);
                    let adj = 1.0 + ((corr - 1.0) * obs) / obs_denom;
                    a_strip[i] = adj.clamp(0.0, 1.0);
                }
            },
        );
}

/// Fit leakage against `removed_power` and its causal exponential reverberant tails
/// (RT60 = `{0.4, 1.0, 2.0}` s), with optional amplitude-domain fallback (`try_amplitude`).
pub fn reverberant_power_transfer(
    residual_power: &[f32],
    removed_power: &[f32],
    bins: usize,
    frames: usize,
    sigma_frames: f64,
    hop_seconds: f64,
    try_amplitude: bool,
) -> (Vec<f32>, Vec<f32>) {
    let mut scratch = BlockScratch::new();
    reverberant_power_transfer_with_scratch(
        residual_power,
        removed_power,
        bins,
        frames,
        sigma_frames,
        hop_seconds,
        try_amplitude,
        &mut scratch,
    )
}

#[allow(clippy::too_many_arguments)]
fn compute_halo_moments(
    halo: &[f32],
    strip_bins: usize,
    frames: usize,
    window: usize,
    kf: &[f32],
    time_buf: &mut [f32],
    time_buf_b: &mut [f32],
    mean_out: &mut [f32],
    var_out: &mut [f32],
) {
    let radius = kf.len() / 2;
    let halo_bins = strip_bins + 2 * radius;
    let halo_total = halo_bins * frames;
    let strip_total = strip_bins * frames;

    for r in 0..halo_bins {
        let v_row = &halo[r * frames..(r + 1) * frames];
        uniform_filter1d_reflect_pair_sq(
            v_row,
            window,
            &mut time_buf[r * frames..(r + 1) * frames],
            &mut time_buf_b[r * frames..(r + 1) * frames],
        );
    }
    convolve_strip_real(
        &time_buf[..halo_total],
        strip_bins,
        frames,
        kf,
        None,
        &mut mean_out[..strip_total],
    );
    convolve_strip_real(
        &time_buf_b[..halo_total],
        strip_bins,
        frames,
        kf,
        None,
        &mut var_out[..strip_total],
    );

    for i in 0..strip_total {
        let m = mean_out[i];
        var_out[i] = (var_out[i] - m * m).max(0.0);
    }
}

#[allow(clippy::too_many_arguments)]
fn eval_reverb_candidate_halo(
    cand_halo: &[f32],
    mix_halo: Option<&[f32]>,
    mix_full: &[f32],
    b0: usize,
    strip_bins: usize,
    bins: usize,
    frames: usize,
    window: usize,
    kf: &[f32],
    obs: f32,
    obs_denom: f32,
    first: bool,
    square_out: bool,
    time_buf: &mut [f32],
    time_buf_b: &mut [f32],
    time_buf_c: &mut [f32],
    mix_mean: &[f32],
    mix_var: &[f32],
    ref_mean: &mut [f32],
    ref_var: &mut [f32],
    cov_sm: &mut [f32],
    e_strip: &mut [f32],
    a_strip: &mut [f32],
) {
    let epsilon = 1e-20f32;
    let radius = kf.len() / 2;
    let halo_bins = strip_bins + 2 * radius;
    let halo_total = halo_bins * frames;
    let strip_total = strip_bins * frames;

    if let Some(mh) = mix_halo {
        for r in 0..halo_bins {
            let r_row = &cand_halo[r * frames..(r + 1) * frames];
            let m_row = &mh[r * frames..(r + 1) * frames];
            uniform_filter1d_reflect_triple(
                r_row,
                m_row,
                window,
                &mut time_buf[r * frames..(r + 1) * frames],
                &mut time_buf_b[r * frames..(r + 1) * frames],
                &mut time_buf_c[r * frames..(r + 1) * frames],
            );
        }
    } else {
        for r in 0..halo_bins {
            let src_b = ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
            let r_row = &cand_halo[r * frames..(r + 1) * frames];
            let m_row = &mix_full[src_b * frames..(src_b + 1) * frames];
            uniform_filter1d_reflect_triple(
                r_row,
                m_row,
                window,
                &mut time_buf[r * frames..(r + 1) * frames],
                &mut time_buf_b[r * frames..(r + 1) * frames],
                &mut time_buf_c[r * frames..(r + 1) * frames],
            );
        }
    }
    convolve_strip_real(
        &time_buf[..halo_total],
        strip_bins,
        frames,
        kf,
        None,
        &mut ref_mean[..strip_total],
    );
    convolve_strip_real(
        &time_buf_b[..halo_total],
        strip_bins,
        frames,
        kf,
        None,
        &mut ref_var[..strip_total],
    );
    convolve_strip_real(
        &time_buf_c[..halo_total],
        strip_bins,
        frames,
        kf,
        None,
        &mut cov_sm[..strip_total],
    );

    let center_offset = radius * frames;
    let cand_center = &cand_halo[center_offset..center_offset + strip_total];
    for i in 0..strip_total {
        let rm = ref_mean[i];
        let rv = (ref_var[i] - rm * rm).max(0.0);
        let cov = cov_sm[i] - rm * mix_mean[i];
        let corr = ((cov * cov) / (rv * mix_var[i] + epsilon)).clamp(0.0, 1.0);
        let adj = (1.0 + ((corr - 1.0) * obs) / obs_denom).clamp(0.0, 1.0);
        if first || adj > a_strip[i] {
            let slope = cov.max(0.0) / (rv + epsilon);
            let val = slope * cand_center[i];
            e_strip[i] = if square_out { val * val } else { val };
            a_strip[i] = adj;
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn reverberant_power_transfer_with_scratch(
    residual_power: &[f32],
    removed_power: &[f32],
    bins: usize,
    frames: usize,
    sigma_frames: f64,
    hop_seconds: f64,
    try_amplitude: bool,
    scratch: &mut BlockScratch,
) -> (Vec<f32>, Vec<f32>) {
    let total = bins * frames;
    if total == 0 {
        return (Vec::new(), Vec::new());
    }
    let mut leaked = vec![0.0f32; total];
    let mut confidence = vec![0.0f32; total];
    reverberant_power_transfer_with_scratch_into(
        residual_power,
        removed_power,
        bins,
        frames,
        sigma_frames,
        hop_seconds,
        try_amplitude,
        scratch,
        &mut leaked,
        &mut confidence,
    );
    (leaked, confidence)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn reverberant_power_transfer_with_scratch_into(
    residual_power: &[f32],
    removed_power: &[f32],
    bins: usize,
    frames: usize,
    sigma_frames: f64,
    hop_seconds: f64,
    try_amplitude: bool,
    scratch: &mut BlockScratch,
    leaked_out: &mut [f32],
    confidence_out: &mut [f32],
) {
    let total = bins * frames;
    if total == 0 {
        return;
    }

    let window = ((6.0 * sigma_frames).round() as usize).max(1);
    let kf = gaussian_kernel(1.0);
    let radius = kf.len() / 2;
    let obs = effective_observations(sigma_frames, frames) as f32;
    let obs_denom = (obs - 1.0).max(1.0);

    let pool = &scratch.strip_pool;

    // Single strip-parallel pass over all RT60 tails (and optional amplitude tails) in L2-resident
    // strip scratch, eliminating all full-block temporary buffers (`moments`, `tail`, `cand_l/c`).
    leaked_out[..total]
        .par_chunks_mut(STRIP_BINS * frames)
        .zip(confidence_out[..total].par_chunks_mut(STRIP_BINS * frames))
        .enumerate()
        .for_each_init(
            || PooledStrip::acquire(pool),
            |ss, (strip_idx, (e_strip, a_strip))| {
                let ss: &mut StripScratch = ss;
                let b0 = strip_idx * STRIP_BINS;
                let strip_bins = e_strip.len() / frames;
                let strip_total = strip_bins * frames;
                let halo_bins = strip_bins + 2 * radius;
                let halo_total = halo_bins * frames;

                ss.ensure_reverb_power(halo_total, strip_total, try_amplitude);

                // 1. Power-domain residual moments computed once per strip.
                compute_strip_moments(
                    residual_power,
                    b0,
                    strip_bins,
                    bins,
                    frames,
                    window,
                    &kf,
                    &mut ss.time_real,
                    &mut ss.time_real_b,
                    &mut ss.mix_mean,
                    &mut ss.mix_var,
                );

                // 2. Direct (0-lag) power candidate.
                for r in 0..halo_bins {
                    let src_b = ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                    let src = &removed_power[src_b * frames..(src_b + 1) * frames];
                    ss.tail_halo[r * frames..(r + 1) * frames].copy_from_slice(src);
                }
                eval_reverb_candidate_halo(
                    &ss.tail_halo[..halo_total],
                    None,
                    residual_power,
                    b0,
                    strip_bins,
                    bins,
                    frames,
                    window,
                    &kf,
                    obs,
                    obs_denom,
                    true,
                    false,
                    &mut ss.time_real,
                    &mut ss.time_real_b,
                    &mut ss.time_real_c,
                    &ss.mix_mean[..strip_total],
                    &ss.mix_var[..strip_total],
                    &mut ss.ref_mean,
                    &mut ss.ref_var,
                    &mut ss.cov_sm,
                    e_strip,
                    a_strip,
                );

                // 3. Causal exponential reverberant power tails.
                for rt60 in TAIL_RT60_SECONDS {
                    let decay = 10.0f64.powf(-6.0 * hop_seconds / rt60) as f32;
                    for r in 0..halo_bins {
                        let src_b =
                            ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                        let src = &removed_power[src_b * frames..(src_b + 1) * frames];
                        let dst = &mut ss.tail_halo[r * frames..(r + 1) * frames];
                        dst[0] = src[0];
                        for f in 1..frames {
                            dst[f] = src[f] + decay * dst[f - 1];
                        }
                    }
                    eval_reverb_candidate_halo(
                        &ss.tail_halo[..halo_total],
                        None,
                        residual_power,
                        b0,
                        strip_bins,
                        bins,
                        frames,
                        window,
                        &kf,
                        obs,
                        obs_denom,
                        false,
                        false,
                        &mut ss.time_real,
                        &mut ss.time_real_b,
                        &mut ss.time_real_c,
                        &ss.mix_mean[..strip_total],
                        &ss.mix_var[..strip_total],
                        &mut ss.ref_mean,
                        &mut ss.ref_var,
                        &mut ss.cov_sm,
                        e_strip,
                        a_strip,
                    );
                }

                // 4. Optional amplitude-domain direct + reverberant tails.
                if try_amplitude {
                    for r in 0..halo_bins {
                        let src_b =
                            ndimage_reflect(b0 as isize - radius as isize + r as isize, bins);
                        let res_src = &residual_power[src_b * frames..(src_b + 1) * frames];
                        let rem_src = &removed_power[src_b * frames..(src_b + 1) * frames];
                        let m_dst = &mut ss.amp_mix_halo[r * frames..(r + 1) * frames];
                        let r_dst = &mut ss.amp_ref_halo[r * frames..(r + 1) * frames];
                        for f in 0..frames {
                            m_dst[f] = res_src[f].max(0.0).sqrt();
                            r_dst[f] = rem_src[f].max(0.0).sqrt();
                        }
                    }
                    compute_halo_moments(
                        &ss.amp_mix_halo[..halo_total],
                        strip_bins,
                        frames,
                        window,
                        &kf,
                        &mut ss.time_real,
                        &mut ss.time_real_b,
                        &mut ss.mix_mean,
                        &mut ss.mix_var,
                    );
                    eval_reverb_candidate_halo(
                        &ss.amp_ref_halo[..halo_total],
                        Some(&ss.amp_mix_halo[..halo_total]),
                        residual_power,
                        b0,
                        strip_bins,
                        bins,
                        frames,
                        window,
                        &kf,
                        obs,
                        obs_denom,
                        false,
                        true,
                        &mut ss.time_real,
                        &mut ss.time_real_b,
                        &mut ss.time_real_c,
                        &ss.mix_mean[..strip_total],
                        &ss.mix_var[..strip_total],
                        &mut ss.ref_mean,
                        &mut ss.ref_var,
                        &mut ss.cov_sm,
                        e_strip,
                        a_strip,
                    );
                    for rt60 in TAIL_RT60_SECONDS {
                        // Amplitude decays at half the dB rate of power (-3 dB/s per 6 dB/s).
                        let decay = 10.0f64.powf(-3.0 * hop_seconds / rt60) as f32;
                        for r in 0..halo_bins {
                            let src = &ss.amp_ref_halo[r * frames..(r + 1) * frames];
                            let dst = &mut ss.tail_halo[r * frames..(r + 1) * frames];
                            dst[0] = src[0];
                            for f in 1..frames {
                                dst[f] = src[f] + decay * dst[f - 1];
                            }
                        }
                        eval_reverb_candidate_halo(
                            &ss.tail_halo[..halo_total],
                            Some(&ss.amp_mix_halo[..halo_total]),
                            residual_power,
                            b0,
                            strip_bins,
                            bins,
                            frames,
                            window,
                            &kf,
                            obs,
                            obs_denom,
                            false,
                            true,
                            &mut ss.time_real,
                            &mut ss.time_real_b,
                            &mut ss.time_real_c,
                            &ss.mix_mean[..strip_total],
                            &ss.mix_var[..strip_total],
                            &mut ss.ref_mean,
                            &mut ss.ref_var,
                            &mut ss.cov_sm,
                            e_strip,
                            a_strip,
                        );
                    }
                }
            },
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reverberant_amplitude_tail_recovers_decayed_envelope() {
        let bins = 4usize;
        let frames = 240usize;
        let hop_seconds = 0.01f64;
        let rt60 = 1.0f64;
        let decay = 10.0f64.powf(-3.0 * hop_seconds / rt60) as f32;

        // Impulse-like reference power bursts with a reverberant amplitude tail in the residual.
        let mut ref_power = vec![0.0f32; bins * frames];
        let mut res_power = vec![0.0f32; bins * frames];
        for b in 0..bins {
            let mut tail = 0.0f32;
            for f in 0..frames {
                let amp = if f % 24 == 0 { 1.0 } else { 0.0 };
                tail = amp + decay * tail;
                ref_power[b * frames + f] = amp * amp;
                // Only the decayed tail (no direct zero-lag spike) plus a steady floor.
                let rev_only = (tail - amp).max(0.0);
                res_power[b * frames + f] = (0.5 * rev_only + 0.05).powi(2);
            }
        }

        let (_leaked_no_amp, conf_no_amp) = reverberant_power_transfer(
            &res_power,
            &ref_power,
            bins,
            frames,
            15.0,
            hop_seconds,
            false,
        );
        let (_leaked_amp, conf_amp) = reverberant_power_transfer(
            &res_power,
            &ref_power,
            bins,
            frames,
            15.0,
            hop_seconds,
            true,
        );
        let mean_no_amp = conf_no_amp.iter().sum::<f32>() / conf_no_amp.len() as f32;
        let mean_amp = conf_amp.iter().sum::<f32>() / conf_amp.len() as f32;
        assert!(
            mean_amp > mean_no_amp && mean_amp > 0.5,
            "amplitude tail regression should raise confidence: amp={mean_amp:.3}, no_amp={mean_no_amp:.3}"
        );
    }

    #[test]
    fn prefix_box_mean_matches_uniform_filter1d_reflect() {
        let mut pre_re = vec![0.0f64; 33];
        let mut pre_im = vec![0.0f64; 33];
        for n in 1..=24 {
            let real_in: Vec<f32> = (0..n)
                .map(|i| ((i as f32) * 0.73).sin() * 2.5 - 0.4)
                .collect();
            let cplx_in: Vec<Complex32> = (0..n)
                .map(|i| Complex32::new(((i as f32) * 0.51).cos(), ((i as f32) * 1.13).sin()))
                .collect();
            fill_prefix_complex(n, &mut pre_re, &mut pre_im, |i| cplx_in[i]);
            let mut pre_r_only = vec![0.0f64; n + 1];
            fill_prefix_real(n, &mut pre_r_only, |i| real_in[i]);
            for w in 1..=n {
                let mut ref_r = vec![0.0f32; n];
                let mut got_r = vec![0.0f32; n];
                uniform_filter1d_reflect(&real_in, w, &mut ref_r);
                box_mean_from_prefix_real(&pre_r_only, n, w, &mut got_r);
                for i in 0..n {
                    assert!(
                        (ref_r[i] - got_r[i]).abs() < 1e-5,
                        "real mismatch n={n} w={w} i={i}: ref={} got={}",
                        ref_r[i],
                        got_r[i]
                    );
                }

                let mut ref_c = vec![Complex32::new(0.0, 0.0); n];
                let mut got_c = vec![Complex32::new(0.0, 0.0); n];
                uniform_filter1d_reflect_complex(&cplx_in, w, &mut ref_c);
                box_mean_from_prefix_complex(&pre_re, &pre_im, n, w, &mut got_c);
                for i in 0..n {
                    assert!(
                        (ref_c[i] - got_c[i]).norm() < 1e-5,
                        "cplx mismatch n={n} w={w} i={i}: ref={:?} got={:?}",
                        ref_c[i],
                        got_c[i]
                    );
                }
            }
        }
    }
}
