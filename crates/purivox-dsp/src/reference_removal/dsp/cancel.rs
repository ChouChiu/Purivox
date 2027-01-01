use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::f32::consts::FRAC_PI_2;
use std::f64::consts::PI;
use std::sync::OnceLock;

use num_complex::Complex32;
use rayon::prelude::*;

use crate::error::{PurivoxError, Result};
use crate::reference_removal::dsp::local_repeats::{find_local_repeats, fit_local_repeat};
use crate::reference_removal::dsp::spectral::{istft_bin_major_into, stft_bin_major_into};
use crate::reference_removal::dsp::transfer::{
    BlockScratch, TimeWindow, gaussian_filter_2d_reflect_into, power_transfer_with_pool_into,
    power_transfer_with_scratch_into, predict_diagonal_residual_power,
    predict_reference_spectra_adaptive, predict_reference_spectra_multiscale_fused,
    reverberant_power_transfer_with_scratch_into, smoothstep_scalar, spectral_smooth_into,
};
use crate::shared::audio::AudioData;
use crate::shared::progress::{AsyncYield, CancellationToken, SyncYield, block_on_ready};

const MASK_FLOOR: f32 = 0.30;
const SIDE_MASK_FLOOR: f32 = 0.25;
const MAX_BACKING_GAIN: f32 = 2.0;
const ROBUST_SCALE: f32 = 7.0;
const POWER_FIT_LOW: f32 = 0.15;
const POWER_FIT_HIGH: f32 = 0.45;
const RESIDUAL_INCOH_LOW: f32 = 0.30;
const RESIDUAL_INCOH_HIGH: f32 = 0.60;
const INCOHERENT_OVERSUBTRACTION: f32 = 1.0;
const INCOHERENT_MAX_SHARE: f32 = 0.35;
const MASK_SMOOTH_TIME: f64 = 3.0;
const MASK_SMOOTH_FREQ: f64 = 3.0;
const MASK_POWER_SMOOTH: f64 = 3.0;
const IRLS_WINDOW_SECONDS: f64 = 1.5;
const POWER_WINDOW_SECONDS: f64 = 6.0;
const BACKING_GAIN_WINDOW_SECONDS: f64 = 2.0;
const PROBE_WINDOW_SECONDS: f64 = 4.0;
const AUTO_SCALES_SECONDS: [f64; 3] = [10.0, 3.0, 1.0];
const AUTO_MAX_WINDOW_SECONDS: f64 = 12.0;
const MIN_TRANSFER_WINDOW_SECONDS: f64 = 0.75;
const MAX_TRANSFER_WINDOW_SECONDS: f64 = 16.0;
const FREQ_SCALE_LOW_HZ: f64 = 200.0;
const FREQ_SCALE_HIGH_HZ: f64 = 8000.0;
const SCALE_COMPARE_SECONDS: f64 = 0.5;
const SCALE_COMPARE_FREQ_SIGMA: f64 = 1.25;
const SCALE_GAIN_LOW: f32 = 0.01;
const SCALE_GAIN_HIGH: f32 = 0.06;
#[cfg(not(target_arch = "wasm32"))]
const SPECTRAL_CELL_BUDGET: usize = 1_500_000;
#[cfg(target_arch = "wasm32")]
const SPECTRAL_CELL_BUDGET: usize = 500_000;

#[cfg(not(target_arch = "wasm32"))]
const MAX_PROCESSING_BLOCK_SECONDS: usize = 24;
#[cfg(target_arch = "wasm32")]
const MAX_PROCESSING_BLOCK_SECONDS: usize = 12;
const LONG_WINDOW_MARGIN: f64 = 0.003;
const WINDOW_PROBES: usize = 3;
const WINDOW_PROBE_SECONDS: f64 = 8.0;
const MULTI_REF_COH_WINDOW_SECONDS: f64 = 0.5;
const MULTI_REF_ANTI_BLEED_LOW_COH: f32 = 0.04;
const MULTI_REF_ANTI_BLEED_HIGH_COH: f32 = 0.20;
const MULTI_REF_ANTI_BLEED_EXCESS: f32 = 2.5;
const MULTI_REF_MASK_LOW_COH: f32 = 0.06;
const MULTI_REF_MASK_HIGH_COH: f32 = 0.28;
const MULTI_REF_MASK_VOCAL_FLOOR: f32 = 0.20;
const MULTI_REF_VOCAL_IN_LOW_HZ: f64 = 200.0;
const MULTI_REF_VOCAL_IN_HIGH_HZ: f64 = 300.0;
const MULTI_REF_VOCAL_OUT_LOW_HZ: f64 = 3800.0;
const MULTI_REF_VOCAL_OUT_HIGH_HZ: f64 = 4500.0;
const ACTIVE_FRAME_ENERGY_FLOOR: f32 = 1e-8;
pub const DEFAULT_TRUE_PEAK_CEILING_DBTP: f32 = -1.05;

/// 4x oversampling Kaiser-windowed sinc polyphase FIR (phases 1/4, 2/4, 3/4; 12 taps each),
/// normalized to exact unit DC gain per phase so peak measurement matches 4x sinc interpolation.
fn true_peak_4x_phases() -> &'static [[f32; 12]; 3] {
    static PHASES: OnceLock<[[f32; 12]; 3]> = OnceLock::new();
    PHASES.get_or_init(|| {
        const RADIUS: usize = 6;
        const BETA: f64 = 5.0;
        let bessel_i0 = |x: f64| -> f64 {
            let h = 0.25 * x * x;
            let mut sum = 1.0f64;
            let mut term = 1.0f64;
            for k in 1..=20 {
                let kf = k as f64;
                term *= h / (kf * kf);
                sum += term;
                if term < 1e-16 * sum {
                    break;
                }
            }
            sum
        };
        let inv_i0 = 1.0 / bessel_i0(BETA);
        let mut table = [[0.0f32; 12]; 3];
        for (p_idx, row) in table.iter_mut().enumerate() {
            let frac = (p_idx + 1) as f64 / 4.0;
            let mut raw = [0.0f64; 12];
            let mut sum = 0.0f64;
            for (t, off) in (-5isize..=6isize).enumerate() {
                let d = frac - off as f64;
                let w = if d.abs() >= RADIUS as f64 {
                    0.0
                } else {
                    let s = if d.abs() < 1e-12 {
                        1.0
                    } else {
                        let px = PI * d;
                        px.sin() / px
                    };
                    let u = d / RADIUS as f64;
                    let k = bessel_i0(BETA * (1.0 - u * u).max(0.0).sqrt()) * inv_i0;
                    s * k
                };
                raw[t] = w;
                sum += w;
            }
            let inv = 1.0 / sum;
            for t in 0..12 {
                row[t] = (raw[t] * inv) as f32;
            }
        }
        table
    })
}

fn true_peak_4x_max_l1() -> f32 {
    static MAX_L1: OnceLock<f32> = OnceLock::new();
    *MAX_L1.get_or_init(|| {
        true_peak_4x_phases()
            .iter()
            .map(|phase| phase.iter().map(|w| w.abs()).sum::<f32>())
            .fold(1.0f32, f32::max)
    })
}

fn analysis_fft_size(sample_rate: u32) -> usize {
    let target = (0.046 * sample_rate as f64).max(1.0);
    let exp = target.log2().round() as i32;
    let size = if exp <= 0 { 1usize } else { 1usize << exp };
    size.clamp(512, 4096)
}

#[allow(clippy::too_many_arguments)]
fn explained_share(
    mix: &[&[f32]],
    references: &[&[&[f32]]],
    sample_rate: u32,
    sigma: f32,
    n_fft: usize,
    token: &CancellationToken,
    mix_specs: &mut Vec<Vec<Complex32>>,
    ref_specs: &mut Vec<Vec<Complex32>>,
    scratch: &mut BlockScratch,
) -> Result<(f64, f64)> {
    let hop = n_fft / 4;
    if mix_specs.len() < mix.len() {
        mix_specs.resize_with(mix.len(), Vec::new);
    }
    let mut bins = 0usize;
    let mut frames = 0usize;
    for (c, &ch) in mix.iter().enumerate() {
        let (b, f) = stft_bin_major_into(ch, n_fft, hop, &mut mix_specs[c]);
        bins = b;
        frames = f;
    }
    if bins == 0 || frames == 0 {
        return Ok((0.0, 0.0));
    }
    let mut ref_idx = 0usize;
    for &reference in references {
        let ref_count = reference.len().min(2);
        if ref_count == 0 {
            continue;
        }
        if ref_specs.len() < ref_idx + 2 {
            ref_specs.resize_with(ref_idx + 2, Vec::new);
        }
        stft_bin_major_into(reference[0], n_fft, hop, &mut ref_specs[ref_idx]);
        if ref_count == 1 {
            let (first, rest) = ref_specs.split_at_mut(ref_idx + 1);
            rest[0].clear();
            rest[0].extend_from_slice(&first[ref_idx]);
        } else {
            stft_bin_major_into(reference[1], n_fft, hop, &mut ref_specs[ref_idx + 1]);
        }
        ref_idx += 2;
    }
    if ref_idx == 0 {
        return Ok((0.0, 0.0));
    }
    let sigma_frames = (sigma as f64 * sample_rate as f64 / hop as f64 / 6.0).max(1.0);
    let window = ((6.0 * sigma_frames).round() as usize).max(1);
    let mix_refs: Vec<&[Complex32]> = mix_specs[..mix.len()]
        .iter()
        .map(|v| v.as_slice())
        .collect();
    let ref_refs: Vec<&[Complex32]> = ref_specs[..ref_idx].iter().map(|v| v.as_slice()).collect();
    let (_pred, explained, _) = predict_reference_spectra_adaptive(
        &mix_refs,
        &ref_refs,
        bins,
        frames,
        TimeWindow::Uniform(window),
        token,
        None,
        true,
        false,
        scratch,
        false,
    )?;

    let mut explained_power = 0.0f64;
    let mut total_power = 0.0f64;
    for (spec, share) in mix_specs[..mix.len()].iter().zip(explained.iter()) {
        for (c, &s) in spec.iter().zip(share.iter()) {
            let p = c.norm_sqr() as f64;
            explained_power += s as f64 * p;
            total_power += p;
        }
    }
    Ok((explained_power, total_power))
}

#[inline]
fn seconds_to_sigma_frames(seconds: f64, sample_rate: u32, hop: usize) -> f64 {
    (seconds * sample_rate as f64 / hop as f64 / 6.0).max(1.0)
}

#[inline]
fn effective_context_seconds(sigma: f32) -> f64 {
    if sigma <= 0.0 {
        AUTO_MAX_WINDOW_SECONDS
    } else {
        sigma as f64
    }
}

/// Build per-bin time boxcar lengths: longer at low frequencies (1.5x, slower phase drift)
/// and shorter at high frequencies (0.5x, faster comb-filter/delay phase rotation).
fn frequency_scaled_windows(
    bins: usize,
    sample_rate: u32,
    n_fft: usize,
    hop: usize,
    frames: usize,
    base_seconds: f64,
) -> Vec<usize> {
    let low_log = FREQ_SCALE_LOW_HZ.log2();
    let span_log = FREQ_SCALE_HIGH_HZ.log2() - low_log;
    let bin_hz = sample_rate as f64 / n_fft as f64;
    let frames_per_sec = sample_rate as f64 / hop as f64;
    let max_win = frames.max(1);
    (0..bins)
        .map(|b| {
            let freq = b as f64 * bin_hz;
            let u = if freq <= FREQ_SCALE_LOW_HZ {
                0.0
            } else {
                smoothstep_scalar(0.0, 1.0, ((freq.log2() - low_log) / span_log) as f32) as f64
            };
            let factor = 1.5 - u;
            let secs = (base_seconds * factor)
                .clamp(MIN_TRANSFER_WINDOW_SECONDS, MAX_TRANSFER_WINDOW_SECONDS);
            ((secs * frames_per_sec).round() as usize).clamp(1, max_win)
        })
        .collect()
}

fn shrink_predictions_in_place(
    predicted: &mut [Vec<Complex32>],
    explained: &[Vec<f32>],
    n_eff: &[f32],
    shrink_dof: f32,
) {
    for (p, conf) in predicted.iter_mut().zip(explained.iter()) {
        p.par_iter_mut()
            .zip(conf.par_iter().zip(n_eff.par_iter()))
            .for_each(|(pv, (&cf, &obs))| {
                let vr = shrink_dof / obs.max(1.0);
                let shrink = cf / (cf + vr * (1.0 - cf) + 1e-12);
                *pv *= shrink;
            });
    }
}

fn capture_fft_size(
    mix: &[&[f32]],
    references: &[&[&[f32]]],
    sample_rate: u32,
    sigma: f32,
    token: &CancellationToken,
) -> Result<usize> {
    let probe_sigma = if sigma <= 0.0 {
        PROBE_WINDOW_SECONDS as f32
    } else {
        sigma.max(3.0)
    };
    let n_fft = analysis_fft_size(sample_rate);
    let mut length = mix[0].len();
    for &r in references {
        if let Some(ch0) = r.first() {
            length = length.min(ch0.len());
        }
    }
    let excerpt = ((WINDOW_PROBE_SECONDS * sample_rate as f64).round() as usize).min(length);
    if excerpt < 4 * n_fft {
        return Ok(n_fft);
    }
    let count = (length / excerpt).clamp(1, WINDOW_PROBES);
    let starts: Vec<usize> = (0..count)
        .map(|i| {
            if count == 1 {
                0
            } else {
                ((length - excerpt) as f64 * i as f64 / (count - 1) as f64) as usize
            }
        })
        .collect();

    let candidates = [n_fft, 2 * n_fft];
    let mut best_n_fft = n_fft;
    let mut best_share = -1.0f64;
    let mut probe_mix_specs: Vec<Vec<Complex32>> = Vec::with_capacity(mix.len());
    let mut probe_ref_specs: Vec<Vec<Complex32>> = Vec::with_capacity(references.len() * 2);
    let mut probe_scratch = BlockScratch::new();
    for &cand in &candidates {
        if excerpt < 4 * cand {
            break;
        }
        let mut expl_sum = 0.0f64;
        let mut tot_sum = 0.0f64;
        for &start in &starts {
            token.check()?;
            let stop = start + excerpt;
            let m_sub: Vec<&[f32]> = mix.iter().map(|c| &c[start..stop]).collect();
            let r_subs: Vec<Vec<&[f32]>> = references
                .iter()
                .map(|r| r.iter().map(|c| &c[start..stop]).collect())
                .collect();
            let r_refs: Vec<&[&[f32]]> = r_subs.iter().map(|v| v.as_slice()).collect();
            let (e, t) = explained_share(
                &m_sub,
                &r_refs,
                sample_rate,
                probe_sigma,
                cand,
                token,
                &mut probe_mix_specs,
                &mut probe_ref_specs,
                &mut probe_scratch,
            )?;
            expl_sum += e;
            tot_sum += t;
        }
        let share = if tot_sum > 0.0 {
            expl_sum / tot_sum
        } else {
            0.0
        };
        if best_share < 0.0 || share > best_share + LONG_WINDOW_MARGIN {
            best_share = share;
            best_n_fft = cand;
        }
    }

    Ok(best_n_fft)
}

fn context_frames(sample_rate: u32, sigma: f32) -> usize {
    let ctx_sec = effective_context_seconds(sigma);
    #[cfg(not(target_arch = "wasm32"))]
    let a = ((1.5 * ctx_sec + 4.0) * sample_rate as f64).round() as usize;
    #[cfg(target_arch = "wasm32")]
    let a = ((ctx_sec + 2.0) * sample_rate as f64).round() as usize;
    let b = 12 * sample_rate as usize;
    a.max(b)
}

fn processing_block_frames(sample_rate: u32, sigma: f32, n_fft: usize) -> usize {
    let ctx = context_frames(sample_rate, sigma);
    let hop = n_fft / 4;
    let bins = n_fft / 2 + 1;
    let budget_stft = (SPECTRAL_CELL_BUDGET / bins).max(2);
    let budget_audio = (budget_stft.saturating_sub(2) * hop).max(1);
    let throughput = (MAX_PROCESSING_BLOCK_SECONDS * sample_rate as usize).min(budget_audio);
    ctx.max(throughput)
}

fn source_level(mix: &[&[f32]], reference: &[&[f32]]) -> f32 {
    let common = mix[0].len().min(reference[0].len());
    let ref_ch = reference.len().min(2);
    let mix_ch = mix.len();
    if common == 0 || ref_ch == 0 || mix_ch == 0 {
        return 1.0;
    }
    let chunk = 65_536;
    let (mix_energy, ref_energy, active_frames) = (0..common)
        .step_by(chunk)
        .collect::<Vec<_>>()
        .into_par_iter()
        .map(|start| {
            let end = (start + chunk).min(common);
            let mut me = 0.0f64;
            let mut re = 0.0f64;
            let mut count = 0usize;
            for i in start..end {
                let mut r_sq = 0.0f32;
                for ch in &reference[..ref_ch] {
                    let v = ch[i];
                    r_sq += v * v;
                }
                if r_sq <= ACTIVE_FRAME_ENERGY_FLOOR {
                    continue;
                }
                let mut m_sq = 0.0f64;
                for ch in mix {
                    let v = ch[i] as f64;
                    m_sq += v * v;
                }
                me += m_sq;
                re += r_sq as f64;
                count += 1;
            }
            (me, re, count)
        })
        .reduce(|| (0.0, 0.0, 0), |a, b| (a.0 + b.0, a.1 + b.1, a.2 + b.2));
    if active_frames == 0 || ref_energy <= 0.0 {
        return 1.0;
    }
    let mix_power = mix_energy / mix_ch as f64;
    let ref_power = ref_energy / ref_ch as f64;
    if ref_power <= 0.0 || mix_power <= ref_power {
        1.0
    } else {
        (mix_power / ref_power).sqrt() as f32
    }
}

/// For multi-reference blocks (e.g. MR + broadcast AR stage), suppress extreme uncorrelated
/// reference bursts that exceed `mix` (preventing ghosting/bleed from Ref B's crowd cheer or
/// ad-libs) and compute per-cell vocal-band incoherent-mask protection weights in `[0, 1]`.
///
/// Outside the vocal band (`< 200 Hz` and `> 4500 Hz`) and on stereo Side (`L - R`), weights
/// stay at `1.0` so sub/bass, air, and wide backing cancellation remain at full depth. Inside
/// the vocal band, cells with low complex coherence smoothly attenuate incoherent power masking
/// so envelope correlation between two singers never over-suppresses the target's live vocal.
#[allow(clippy::too_many_arguments)]
fn prepare_multi_ref_anti_bleed_and_weights(
    mix_specs: &[Vec<Complex32>],
    base_ref_specs: &mut [Vec<Complex32>],
    bins: usize,
    frames: usize,
    sample_rate: u32,
    n_fft: usize,
    hop: usize,
    scratch: &mut BlockScratch,
) -> Vec<Vec<f32>> {
    let n_pairs = base_ref_specs.len() / 2;
    let total = bins * frames;
    if n_pairs <= 1 || total == 0 || mix_specs.is_empty() {
        return Vec::new();
    }

    let win = ((MULTI_REF_COH_WINDOW_SECONDS * sample_rate as f64 / hop as f64).round() as usize)
        .clamp(3, frames.max(1));
    let coh_sigma = (win as f64 / 6.0).max(1.0);
    let bin_hz = sample_rate as f64 / n_fft as f64;
    let vocal_zone: Vec<f32> = (0..bins)
        .map(|b| {
            let f = b as f64 * bin_hz;
            let enter = smoothstep_scalar(
                MULTI_REF_VOCAL_IN_LOW_HZ as f32,
                MULTI_REF_VOCAL_IN_HIGH_HZ as f32,
                f as f32,
            );
            let exit = 1.0
                - smoothstep_scalar(
                    MULTI_REF_VOCAL_OUT_LOW_HZ as f32,
                    MULTI_REF_VOCAL_OUT_HIGH_HZ as f32,
                    f as f32,
                );
            enter * exit
        })
        .collect();

    // Compute time-smoothed mix power once across all pairs.
    scratch.ensure_real(total);
    let mix_p_raw = &mut scratch.real_a[..total];
    let sm_mix_p = &mut scratch.real_b[..total];
    if mix_specs.len() >= 2 {
        mix_p_raw
            .par_iter_mut()
            .zip(mix_specs[0].par_iter().zip(mix_specs[1].par_iter()))
            .for_each(|(dst, (&m0, &m1))| *dst = m0.norm_sqr() + m1.norm_sqr());
    } else {
        mix_p_raw
            .par_iter_mut()
            .zip(mix_specs[0].par_iter())
            .for_each(|(dst, &m0)| *dst = m0.norm_sqr());
    }
    spectral_smooth_into(mix_p_raw, bins, frames, coh_sigma, 0.0, &mut [], sm_mix_p);

    let mut mask_weights = Vec::with_capacity(n_pairs);
    let mut ref_p_raw = vec![0.0f32; total];
    let mut sm_ref_p = vec![0.0f32; total];
    let mut cross_re = vec![0.0f32; total];
    let mut cross_im = vec![0.0f32; total];
    let mut sm_cross_re = vec![0.0f32; total];
    let mut sm_cross_im = vec![0.0f32; total];
    let m0_spec = &mix_specs[0];
    let m1_spec = if mix_specs.len() >= 2 {
        &mix_specs[1]
    } else {
        &mix_specs[0]
    };

    for pair_idx in 0..n_pairs {
        let idx0 = pair_idx * 2;
        let (left_half, right_half) = base_ref_specs.split_at_mut(idx0 + 1);
        let r0_spec = &mut left_half[idx0];
        let r1_spec = &mut right_half[0];

        ref_p_raw
            .par_iter_mut()
            .zip(cross_re.par_iter_mut().zip(cross_im.par_iter_mut()))
            .zip(r0_spec.par_iter().zip(r1_spec.par_iter()))
            .enumerate()
            .for_each(|(i, ((rp, (cr, ci)), (&r0, &r1)))| {
                *rp = r0.norm_sqr() + r1.norm_sqr();
                let c = m0_spec[i] * r0.conj() + m1_spec[i] * r1.conj();
                *cr = c.re;
                *ci = c.im;
            });

        spectral_smooth_into(
            &ref_p_raw,
            bins,
            frames,
            coh_sigma,
            0.0,
            &mut [],
            &mut sm_ref_p,
        );
        spectral_smooth_into(
            &cross_re,
            bins,
            frames,
            coh_sigma,
            0.0,
            &mut [],
            &mut sm_cross_re,
        );
        spectral_smooth_into(
            &cross_im,
            bins,
            frames,
            coh_sigma,
            0.0,
            &mut [],
            &mut sm_cross_im,
        );

        let mut pair_w = vec![1.0f32; total];
        pair_w
            .par_chunks_mut(frames)
            .zip(r0_spec.par_chunks_mut(frames))
            .zip(r1_spec.par_chunks_mut(frames))
            .enumerate()
            .for_each(|(b, ((pw_row, r0_row), r1_row))| {
                let vz = vocal_zone[b];
                let base = b * frames;
                for f in 0..frames {
                    let i = base + f;
                    let srp = sm_ref_p[i];
                    let smp = sm_mix_p[i];
                    let cr = sm_cross_re[i];
                    let ci = sm_cross_im[i];
                    let coh = ((cr * cr + ci * ci) / (smp * srp + 1e-24)).clamp(0.0, 1.0);

                    if vz > 0.0 {
                        let coh_protect = MULTI_REF_MASK_VOCAL_FLOOR
                            + (1.0 - MULTI_REF_MASK_VOCAL_FLOOR)
                                * smoothstep_scalar(
                                    MULTI_REF_MASK_LOW_COH,
                                    MULTI_REF_MASK_HIGH_COH,
                                    coh,
                                );
                        pw_row[f] = 1.0 - vz * (1.0 - coh_protect);
                    }

                    // Per-cell burst anti-bleed: crush extreme low-coherence power spikes while
                    // leaving normal coherent AR/MR cells untouched.
                    if coh < MULTI_REF_ANTI_BLEED_HIGH_COH {
                        let excess = srp / (smp + 1e-20);
                        if excess > MULTI_REF_ANTI_BLEED_EXCESS {
                            let ratio = MULTI_REF_ANTI_BLEED_EXCESS / excess;
                            let burst_att = ratio * ratio;
                            let coh_gate = smoothstep_scalar(
                                MULTI_REF_ANTI_BLEED_LOW_COH,
                                MULTI_REF_ANTI_BLEED_HIGH_COH,
                                coh,
                            );
                            let g = burst_att + (1.0 - burst_att) * coh_gate;
                            r0_row[f] *= g;
                            r1_row[f] *= g;
                        }
                    }
                }
            });

        mask_weights.push(pair_w);
    }

    mask_weights
}

#[derive(Default)]
struct CancelWorkspace {
    mix_specs: Vec<Vec<Complex32>>,
    base_ref_specs: Vec<Vec<Complex32>>,
    wave_v: Vec<Vec<f32>>,
    wave_b: Vec<Vec<f32>>,
    buf_a: Vec<f32>,
    buf_b: Vec<f32>,
    buf_c: Vec<f32>,
    buf_d: Vec<f32>,
    buf_e: Vec<f32>,
    buf_f: Vec<f32>,
    buf_g: Vec<f32>,
    buf_h: Vec<f32>,
    buf_i: Vec<f32>,
    buf_j: Vec<f32>,
}

impl CancelWorkspace {
    fn ensure_real(&mut self, len: usize) {
        for buf in [
            &mut self.buf_a,
            &mut self.buf_b,
            &mut self.buf_c,
            &mut self.buf_d,
            &mut self.buf_e,
            &mut self.buf_f,
            &mut self.buf_g,
            &mut self.buf_h,
            &mut self.buf_i,
            &mut self.buf_j,
        ] {
            if buf.len() < len {
                buf.resize(len, 0.0);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn reference_cancel_block_multi(
    mix: &[&[f32]],
    references: &[&[&[f32]]],
    sample_rate: u32,
    strength: f32,
    sigma: f32,
    token: &CancellationToken,
    want_backing: bool,
    src_levels: &[f32],
    n_fft: usize,
    scratch: &mut BlockScratch,
    ws: &mut CancelWorkspace,
) -> Result<bool> {
    let mut length = mix[0].len();
    for &r in references {
        if let Some(ch0) = r.first() {
            length = length.min(ch0.len());
        }
    }
    let hop = n_fft / 4;
    let n_ch = mix.len();

    if ws.mix_specs.len() < n_ch {
        ws.mix_specs.resize_with(n_ch, Vec::new);
    }
    let mut bins = 0usize;
    let mut frames = 0usize;
    for (c, &ch) in mix.iter().enumerate() {
        let (b, f) = stft_bin_major_into(&ch[..length], n_fft, hop, &mut ws.mix_specs[c]);
        bins = b;
        frames = f;
    }
    token.check()?;
    if bins == 0 || frames == 0 {
        if ws.wave_v.len() < n_ch {
            ws.wave_v.resize_with(n_ch, Vec::new);
        }
        for c in 0..n_ch {
            ws.wave_v[c].clear();
            ws.wave_v[c].extend_from_slice(&mix[c][..length]);
        }
        if want_backing {
            if ws.wave_b.len() < n_ch {
                ws.wave_b.resize_with(n_ch, Vec::new);
            }
            for c in 0..n_ch {
                ws.wave_b[c].clear();
                ws.wave_b[c].resize(length, 0.0);
            }
        }
        return Ok(want_backing);
    }

    let mut ref_spec_count = 0usize;
    for (r_idx, &reference) in references.iter().enumerate() {
        let ref_count = reference.len().min(2);
        if ref_count == 0 {
            continue;
        }
        let lvl = src_levels.get(r_idx).copied().unwrap_or(1.0);
        if ws.base_ref_specs.len() < ref_spec_count + 2 {
            ws.base_ref_specs.resize_with(ref_spec_count + 2, Vec::new);
        }
        stft_bin_major_into(
            &reference[0][..length],
            n_fft,
            hop,
            &mut ws.base_ref_specs[ref_spec_count],
        );
        if (lvl - 1.0).abs() > 1e-7 {
            ws.base_ref_specs[ref_spec_count]
                .par_iter_mut()
                .for_each(|v| *v *= lvl);
        }
        if ref_count == 1 {
            let (first, rest) = ws.base_ref_specs.split_at_mut(ref_spec_count + 1);
            rest[0].clear();
            rest[0].extend_from_slice(&first[ref_spec_count]);
        } else {
            stft_bin_major_into(
                &reference[1][..length],
                n_fft,
                hop,
                &mut ws.base_ref_specs[ref_spec_count + 1],
            );
            if (lvl - 1.0).abs() > 1e-7 {
                ws.base_ref_specs[ref_spec_count + 1]
                    .par_iter_mut()
                    .for_each(|v| *v *= lvl);
            }
        }
        ref_spec_count += 2;
    }
    if ref_spec_count == 0 {
        if ws.wave_v.len() < n_ch {
            ws.wave_v.resize_with(n_ch, Vec::new);
        }
        for c in 0..n_ch {
            ws.wave_v[c].clear();
            ws.wave_v[c].extend_from_slice(&mix[c][..length]);
        }
        return Ok(false);
    }
    let multi_ref = references.len() > 1;
    let total = bins * frames;
    scratch.ensure_real(total);
    ws.ensure_real(total);

    let CancelWorkspace {
        mix_specs: ws_mix_specs,
        base_ref_specs: ws_ref_specs,
        wave_v,
        wave_b,
        buf_a,
        buf_b,
        buf_c,
        buf_d,
        buf_e,
        buf_f,
        buf_g,
        buf_h,
        buf_i,
        buf_j,
    } = ws;
    let base_ref_specs = &mut ws_ref_specs[..ref_spec_count];
    let mix_specs = &ws_mix_specs[..n_ch];

    let is_auto = sigma <= 0.0;
    let irls_sigma_frames = seconds_to_sigma_frames(IRLS_WINDOW_SECONDS, sample_rate, hop);
    let pred_order = base_ref_specs.len();

    let pair_mask_weights: Vec<Vec<f32>> = if multi_ref {
        prepare_multi_ref_anti_bleed_and_weights(
            mix_specs,
            base_ref_specs,
            bins,
            frames,
            sample_rate,
            n_fft,
            hop,
            scratch,
        )
    } else {
        Vec::new()
    };

    let need_freq_blend = (strength - 1.0).abs() >= 1e-6;
    let res_power1 = &mut buf_a[..total];
    {
        let mix_refs: Vec<&[Complex32]> = mix_specs.iter().map(|v| v.as_slice()).collect();
        let ref_refs: Vec<&[Complex32]> = base_ref_specs.iter().map(|v| v.as_slice()).collect();

        // Pass 1: fused diagonal prediction for log-domain geometric-mean robust weights.
        predict_diagonal_residual_power(
            &mix_refs,
            &ref_refs,
            bins,
            frames,
            irls_sigma_frames,
            token,
            scratch,
            res_power1,
        )?;
    }

    let mean_rp1 = res_power1.par_iter().map(|&v| v as f64).sum::<f64>() / total as f64;
    let residual_floor = (1e-10 * mean_rp1 + 1e-30) as f32;
    let log_rp1 = &mut scratch.real_b[..total];
    log_rp1
        .par_iter_mut()
        .zip(res_power1.par_iter())
        .for_each(|(dst, &v)| *dst = (v + residual_floor).ln());
    let robust_weights = &mut buf_b[..total];
    spectral_smooth_into(
        log_rp1,
        bins,
        frames,
        irls_sigma_frames,
        1.0,
        &mut scratch.real_a[..total],
        robust_weights,
    );
    robust_weights
        .par_iter_mut()
        .zip(res_power1.par_iter())
        .for_each(|(w, &rp)| {
            let local = w.exp() * ROBUST_SCALE;
            *w = (local / (rp + 1e-12)).min(1.0);
        });

    // For correlated multi-reference stacks, `explained` already adjusts by local Schur
    // effective rank `df_eff`; scale shrinkage sub-linearly with ref count to avoid
    // over-shrinking correlated stems while remaining conservative on weak cells.
    let shrink_dof = if pred_order <= 2 {
        pred_order as f32
    } else {
        2.0 + (pred_order as f32 - 2.0) * 0.35
    };

    // Pass 2: full D×D Hermitian LDL^H with robust weights and Kish-weighted MSE shrinkage.
    // In auto mode (sigma <= 0), fuse three frequency-scaled windows (slow -> mid -> fast)
    // using an FPE-penalized weighted local residual score so stationary regions stay on
    // the low-variance slow estimate while mic motion or phase shifts transition smoothly.
    let mut predicted = {
        let mix_refs: Vec<&[Complex32]> = mix_specs.iter().map(|v| v.as_slice()).collect();
        let pred_refs: Vec<&[Complex32]> = base_ref_specs.iter().map(|v| v.as_slice()).collect();

        if is_auto {
            let mut scale_windows: Vec<Vec<usize>> = Vec::with_capacity(AUTO_SCALES_SECONDS.len());
            for &base_sec in &AUTO_SCALES_SECONDS {
                let windows =
                    frequency_scaled_windows(bins, sample_rate, n_fft, hop, frames, base_sec);
                if scale_windows.last().map(Vec::as_slice) != Some(windows.as_slice()) {
                    scale_windows.push(windows);
                }
            }
            let win_refs: Vec<&[usize]> = scale_windows.iter().map(Vec::as_slice).collect();
            let compare_sigma = seconds_to_sigma_frames(SCALE_COMPARE_SECONDS, sample_rate, hop);
            predict_reference_spectra_multiscale_fused(
                &mix_refs,
                &pred_refs,
                bins,
                frames,
                &win_refs,
                robust_weights,
                shrink_dof,
                compare_sigma,
                SCALE_COMPARE_FREQ_SIGMA,
                SCALE_GAIN_LOW,
                SCALE_GAIN_HIGH,
                token,
                scratch,
            )?
        } else {
            let win = ((sigma as f64 * sample_rate as f64 / hop as f64).round() as usize)
                .clamp(1, frames.max(1));
            let (mut pred_s, expl_s, n_eff_s) = predict_reference_spectra_adaptive(
                &mix_refs,
                &pred_refs,
                bins,
                frames,
                TimeWindow::Uniform(win),
                token,
                Some(robust_weights),
                true,
                false,
                scratch,
                true,
            )?;
            shrink_predictions_in_place(&mut pred_s, &expl_s, &n_eff_s, shrink_dof);
            pred_s
        }
    };
    token.check()?;

    // Phase-gated energy-non-increasing step + removable/residual/mix powers.
    let removable_power = &mut buf_a[..total];
    let residual_power = &mut buf_b[..total];
    let mix_power = &mut buf_c[..total];
    let mut joint_removed_specs: Option<Vec<Vec<Complex32>>> = if want_backing && multi_ref {
        Some(vec![vec![Complex32::new(0.0, 0.0); total]; n_ch])
    } else {
        None
    };

    if n_ch == 2 && joint_removed_specs.is_none() {
        let m0 = &mix_specs[0];
        let m1 = &mix_specs[1];
        let (p0_slice, p1_slice) = predicted.split_at_mut(1);
        let p0 = &mut p0_slice[0];
        let p1 = &mut p1_slice[0];
        p0.par_iter_mut()
            .zip(p1.par_iter_mut())
            .zip(removable_power.par_iter_mut())
            .zip(residual_power.par_iter_mut())
            .zip(mix_power.par_iter_mut())
            .enumerate()
            .for_each(|(i, ((((pv0, pv1), rem_p), res_p), mx_p))| {
                let mv0 = m0[i];
                let mv1 = m1[i];
                let al = (mv0 * pv0.conj()).re + (mv1 * pv1.conj()).re;
                let pp = pv0.norm_sqr() + pv1.norm_sqr();
                let st = (2.0 * al / (pp + 1e-20)).clamp(0.0, 1.0);
                let r0 = *pv0 * st;
                let r1 = *pv1 * st;
                let res0 = mv0 - r0;
                let res1 = mv1 - r1;
                *mx_p = mv0.norm_sqr() + mv1.norm_sqr();
                *rem_p = r0.norm_sqr() + r1.norm_sqr();
                *res_p = res0.norm_sqr() + res1.norm_sqr();
                *pv0 = res0;
                *pv1 = res1;
            });
    } else {
        let alignment = &mut scratch.real_a[..total];
        let pred_power = &mut scratch.real_b[..total];
        alignment.fill(0.0);
        pred_power.fill(0.0);
        for c in 0..n_ch {
            let m = &mix_specs[c];
            let p = &predicted[c];
            p.par_iter()
                .zip(alignment.par_iter_mut())
                .zip(pred_power.par_iter_mut())
                .enumerate()
                .for_each(|(i, ((&pv, al), pp))| {
                    *al += (m[i] * pv.conj()).re;
                    *pp += pv.norm_sqr();
                });
        }
        alignment
            .par_iter_mut()
            .zip(pred_power.par_iter())
            .for_each(|(a, &pp)| *a = (2.0 * *a / (pp + 1e-20)).clamp(0.0, 1.0));
        let step: &[f32] = &scratch.real_a[..total];

        removable_power.fill(0.0);
        residual_power.fill(0.0);
        mix_power.fill(0.0);
        for c in 0..n_ch {
            let m = &mix_specs[c];
            let p = &mut predicted[c];
            if let Some(ref mut jrem) = joint_removed_specs {
                let jr = &mut jrem[c];
                p.par_iter_mut()
                    .zip(jr.par_iter_mut())
                    .zip(removable_power.par_iter_mut())
                    .zip(residual_power.par_iter_mut())
                    .zip(mix_power.par_iter_mut())
                    .enumerate()
                    .for_each(|(i, ((((pv, jrv), rem_p), res_p), mx_p))| {
                        let mv = m[i];
                        *mx_p += mv.norm_sqr();
                        let removed = *pv * step[i];
                        *jrv = removed;
                        *rem_p += removed.norm_sqr();
                        let res = mv - removed;
                        *res_p += res.norm_sqr();
                        *pv = res;
                    });
            } else {
                p.par_iter_mut()
                    .zip(removable_power.par_iter_mut())
                    .zip(residual_power.par_iter_mut())
                    .zip(mix_power.par_iter_mut())
                    .enumerate()
                    .for_each(|(i, (((pv, rem_p), res_p), mx_p))| {
                        let mv = m[i];
                        *mx_p += mv.norm_sqr();
                        let removed = *pv * step[i];
                        *rem_p += removed.norm_sqr();
                        let res = mv - removed;
                        *res_p += res.norm_sqr();
                        *pv = res;
                    });
            }
        }
    }
    let mut residual_spectra = predicted;
    token.check()?;

    // Reverberant leakage regression against linear removed power.
    // Decoupled from the coherent transfer window so the 2 s RT60 tail regressor always
    // sees enough dynamic range rather than collapsing inside a 1 s fast window.
    let hop_seconds = hop as f64 / sample_rate as f64;
    let power_seconds = if is_auto {
        POWER_WINDOW_SECONDS
    } else {
        (sigma as f64).max(POWER_WINDOW_SECONDS)
    };
    let power_sigma_frames = seconds_to_sigma_frames(power_seconds, sample_rate, hop);
    let leaked_power = &mut buf_f[..total];
    let leakage_conf = &mut buf_g[..total];
    reverberant_power_transfer_with_scratch_into(
        residual_power,
        removable_power,
        bins,
        frames,
        power_sigma_frames,
        hop_seconds,
        false,
        scratch,
        leaked_power,
        leakage_conf,
    );
    leaked_power
        .par_iter_mut()
        .zip(leakage_conf.par_iter())
        .zip(residual_power.par_iter())
        .for_each(|((lp, &cf), &rp)| {
            *lp = (*lp * smoothstep_scalar(POWER_FIT_LOW, POWER_FIT_HIGH, cf)).min(rp);
        });

    // Incoherent + reverberant power and amplitude regression: run per stereo reference and
    // take the cell-wise max of confidence-gated estimates so distinct sources (e.g. clean
    // studio instrumental + broadcast LAR stage) never dilute each other's regression R^2.
    // Reuse workspace buffers across blocks to eliminate per-block multi-MiB allocations.
    let mix_amp = &mut buf_d[..total];
    mix_amp
        .par_iter_mut()
        .zip(mix_power.par_iter())
        .for_each(|(dst, &v)| *dst = v.sqrt());
    let incoh_mix = &mut buf_g[..total];
    let incoh_res = &mut buf_h[..total];
    let rp_scratch = &mut buf_e[..total];
    let tmp_i = &mut buf_i[..total];
    let tmp_j = &mut buf_j[..total];
    let mut has_pair = false;

    for (pair_idx, pair) in base_ref_specs.as_chunks::<2>().0.iter().enumerate() {
        let pair_w_opt = pair_mask_weights.get(pair_idx).map(Vec::as_slice);
        rp_scratch
            .par_iter_mut()
            .zip(pair[0].par_iter().zip(pair[1].par_iter()))
            .for_each(|(dst, (&a, &b))| *dst = a.norm_sqr() + b.norm_sqr());

        let (im_i, im_c) = if has_pair {
            (&mut tmp_i[..total], &mut tmp_j[..total])
        } else {
            (&mut incoh_mix[..total], &mut tmp_j[..total])
        };
        power_transfer_with_scratch_into(
            mix_power,
            rp_scratch,
            bins,
            frames,
            power_sigma_frames,
            None,
            scratch,
            im_i,
            im_c,
        );
        // Reuse `scratch.real_a` / `scratch.real_b` for amplitude transfer outputs via split borrow.
        let ae_buf = &mut scratch.real_a[..total];
        let ac_buf = &mut scratch.real_b[..total];
        let strip_pool = &scratch.strip_pool;
        // On pair 0 `incoh_res` is unused so reuse it for `ref_amp`; on multi-ref pair > 0
        // allocate a temporary `ref_amp` only in the rare multi-reference case.
        if has_pair {
            let ref_amp: Vec<f32> = rp_scratch.par_iter().map(|&v| v.sqrt()).collect();
            power_transfer_with_pool_into(
                mix_amp,
                &ref_amp,
                bins,
                frames,
                power_sigma_frames,
                None,
                strip_pool,
                ae_buf,
                ac_buf,
            );
            incoh_mix
                .par_iter_mut()
                .zip(tmp_i.par_iter().zip(tmp_j.par_iter()))
                .zip(ae_buf.par_iter().zip(ac_buf.par_iter()))
                .enumerate()
                .for_each(|(i, ((dst, (&ip, &ic)), (&ae, &ac)))| {
                    let w = pair_w_opt.map_or(1.0, |pw| pw[i]);
                    let p_val = ip * smoothstep_scalar(POWER_FIT_LOW, POWER_FIT_HIGH, ic) * w;
                    let a_val =
                        (ae * ae) * smoothstep_scalar(POWER_FIT_LOW, POWER_FIT_HIGH, ac) * w;
                    *dst = dst.max(p_val.max(a_val));
                });
        } else {
            incoh_res
                .par_iter_mut()
                .zip(rp_scratch.par_iter())
                .for_each(|(dst, &v)| *dst = v.sqrt());
            power_transfer_with_pool_into(
                mix_amp,
                incoh_res,
                bins,
                frames,
                power_sigma_frames,
                None,
                strip_pool,
                ae_buf,
                ac_buf,
            );
            incoh_mix
                .par_iter_mut()
                .zip(tmp_j.par_iter())
                .zip(ae_buf.par_iter().zip(ac_buf.par_iter()))
                .enumerate()
                .for_each(|(i, ((ip, &ic), (&ae, &ac)))| {
                    let w = pair_w_opt.map_or(1.0, |pw| pw[i]);
                    let p_val = *ip * smoothstep_scalar(POWER_FIT_LOW, POWER_FIT_HIGH, ic) * w;
                    let a_val =
                        (ae * ae) * smoothstep_scalar(POWER_FIT_LOW, POWER_FIT_HIGH, ac) * w;
                    *ip = p_val.max(a_val);
                });
        }

        let (ir_i, ir_c) = if has_pair {
            (&mut tmp_i[..total], &mut tmp_j[..total])
        } else {
            (&mut incoh_res[..total], &mut tmp_j[..total])
        };
        reverberant_power_transfer_with_scratch_into(
            residual_power,
            rp_scratch,
            bins,
            frames,
            power_sigma_frames,
            hop_seconds,
            true,
            scratch,
            ir_i,
            ir_c,
        );
        if has_pair {
            incoh_res
                .par_iter_mut()
                .zip(tmp_i.par_iter().zip(tmp_j.par_iter()))
                .zip(
                    residual_power
                        .par_iter()
                        .zip(removable_power.par_iter().zip(mix_power.par_iter())),
                )
                .enumerate()
                .for_each(|(i, ((dst, (&ip, &ic)), (&rp, (&rmp, &mp))))| {
                    let w = pair_w_opt.map_or(1.0, |pw| pw[i]);
                    let coh_share = (rmp / (mp + 1e-12)).clamp(0.0, 1.0);
                    let gate = smoothstep_scalar(RESIDUAL_INCOH_LOW, RESIDUAL_INCOH_HIGH, ic)
                        * (1.0 - coh_share)
                        * w;
                    *dst = dst.max((ip * gate).min(rp));
                });
        } else {
            incoh_res
                .par_iter_mut()
                .zip(tmp_j.par_iter())
                .zip(
                    residual_power
                        .par_iter()
                        .zip(removable_power.par_iter().zip(mix_power.par_iter())),
                )
                .enumerate()
                .for_each(|(i, ((ip, &ic), (&rp, (&rmp, &mp))))| {
                    let w = pair_w_opt.map_or(1.0, |pw| pw[i]);
                    let coh_share = (rmp / (mp + 1e-12)).clamp(0.0, 1.0);
                    let gate = smoothstep_scalar(RESIDUAL_INCOH_LOW, RESIDUAL_INCOH_HIGH, ic)
                        * (1.0 - coh_share)
                        * w;
                    *ip = (*ip * gate).min(rp);
                });
        }
        has_pair = true;
    }
    drop(pair_mask_weights);
    if !has_pair {
        incoh_mix.fill(0.0);
        incoh_res.fill(0.0);
    }

    let has_backing_power = if want_backing {
        tmp_i
            .par_iter_mut()
            .zip(removable_power.par_iter().zip(leaked_power.par_iter()))
            .zip(incoh_mix.par_iter().zip(incoh_res.par_iter()))
            .zip(mix_power.par_iter())
            .for_each(|(((dst, (&rm, &lk)), (&im, &ir)), &mp)| {
                *dst = (rm + lk.max(ir)).max(im).min(mp);
            });
        true
    } else {
        false
    };

    // Remaining power & shared mask (reusing scratch & workspace buffers).
    let floor_sq = MASK_FLOOR * MASK_FLOOR;
    let remaining_power = &mut scratch.real_a[..total];
    remaining_power
        .par_iter_mut()
        .zip(residual_power.par_iter())
        .zip(leaked_power.par_iter())
        .zip(
            incoh_mix
                .par_iter()
                .zip(incoh_res.par_iter())
                .zip(removable_power.par_iter()),
        )
        .for_each(|(((dst, &rp), &lp), ((&im, &ir), &rmp))| {
            let inc_from_mix = (im - rmp).max(0.0);
            let inc_from_res = (ir - lp).max(0.0);
            let inc = inc_from_mix
                .max(inc_from_res)
                .min(rp * INCOHERENT_MAX_SHARE);
            *dst = (rp - lp - INCOHERENT_OVERSUBTRACTION * inc).max(rp * floor_sq);
        });

    let sm_rem = &mut scratch.real_b[..total];
    spectral_smooth_into(
        remaining_power,
        bins,
        frames,
        MASK_POWER_SMOOTH,
        0.0,
        &mut [],
        sm_rem,
    );
    let sm_res = &mut buf_c[..total];
    spectral_smooth_into(
        residual_power,
        bins,
        frames,
        MASK_POWER_SMOOTH,
        0.0,
        &mut [],
        sm_res,
    );

    // Compute raw mask into `sm_res` in-place, then 2D Gaussian into `mask`.
    sm_res
        .par_iter_mut()
        .zip(sm_rem.par_iter())
        .for_each(|(den, &num)| {
            *den = (num / (*den + 1e-12)).clamp(floor_sq, 1.0).sqrt();
        });
    let mask = &mut buf_d[..total];
    gaussian_filter_2d_reflect_into(
        sm_res,
        bins,
        frames,
        MASK_SMOOTH_TIME,
        MASK_SMOOTH_FREQ,
        &mut scratch.real_a[..total],
        mask,
    );
    mask.par_iter_mut()
        .for_each(|v| *v = v.clamp(MASK_FLOOR, 1.0));

    // Backing gain if requested (reusing `tmp_i` = backing_power, `tmp_j` = sm_bp, `buf_e` = rp0).
    let backing_sigma_frames =
        seconds_to_sigma_frames(BACKING_GAIN_WINDOW_SECONDS, sample_rate, hop);
    let has_backing_gain = if has_backing_power {
        let bp = &tmp_i[..total];
        let sm_bp = &mut tmp_j[..total];
        if multi_ref {
            spectral_smooth_into(
                bp,
                bins,
                frames,
                backing_sigma_frames,
                1.0,
                &mut scratch.real_a[..total],
                sm_bp,
            );
            let sm_rm = &mut scratch.real_b[..total];
            let rem_for_scale = &mut buf_a[..total];
            if let Some(ref jrem) = joint_removed_specs {
                rem_for_scale
                    .par_iter_mut()
                    .enumerate()
                    .for_each(|(i, dst)| {
                        *dst = jrem.iter().map(|ch| ch[i].norm_sqr()).sum::<f32>();
                    });
            } else {
                rem_for_scale.fill(0.0);
            }
            spectral_smooth_into(
                rem_for_scale,
                bins,
                frames,
                backing_sigma_frames,
                1.0,
                &mut scratch.real_a[..total],
                sm_rm,
            );
            sm_bp
                .par_iter_mut()
                .zip(sm_rm.par_iter())
                .for_each(|(b, &r)| {
                    *b = ((*b / (r + 1e-20)).max(0.0).sqrt()).clamp(0.0, MAX_BACKING_GAIN)
                        * strength;
                });
        } else {
            spectral_smooth_into(
                bp,
                bins,
                frames,
                backing_sigma_frames,
                1.0,
                &mut scratch.real_a[..total],
                sm_bp,
            );
            let sm_sp = &mut scratch.real_b[..total];
            spectral_smooth_into(
                &buf_e[..total],
                bins,
                frames,
                backing_sigma_frames,
                1.0,
                &mut scratch.real_a[..total],
                sm_sp,
            );
            sm_bp
                .par_iter_mut()
                .zip(sm_sp.par_iter())
                .for_each(|(b, &s)| {
                    *b = ((*b / (s + 1e-20)).max(0.0).sqrt()).clamp(0.0, MAX_BACKING_GAIN)
                        * strength;
                });
        }
        true
    } else {
        false
    };

    // Mid/side L-R masking for stereo signals (per-reference max of gated leakage).
    if n_ch >= 2 {
        let side_res_power = &mut buf_a[..total];
        side_res_power
            .par_iter_mut()
            .zip(
                residual_spectra[0]
                    .par_iter()
                    .zip(residual_spectra[1].par_iter()),
            )
            .for_each(|(dst, (&l, &r))| *dst = (l - r).norm_sqr());
        let side_ref_power = &mut buf_b[..total];
        let side_leak_gated = &mut buf_f[..total];
        let sl_tmp = &mut buf_g[..total];
        let sc_tmp = &mut buf_h[..total];
        let mut has_side_pair = false;
        for pair in base_ref_specs.as_chunks::<2>().0 {
            side_ref_power
                .par_iter_mut()
                .zip(pair[0].par_iter().zip(pair[1].par_iter()))
                .for_each(|(dst, (&r0, &r1))| *dst = (r0 - r1).norm_sqr());
            let sl_dst = if has_side_pair {
                &mut sl_tmp[..total]
            } else {
                &mut side_leak_gated[..total]
            };
            reverberant_power_transfer_with_scratch_into(
                side_res_power,
                side_ref_power,
                bins,
                frames,
                power_sigma_frames,
                hop_seconds,
                false,
                scratch,
                sl_dst,
                sc_tmp,
            );
            if has_side_pair {
                side_leak_gated
                    .par_iter_mut()
                    .zip(sl_tmp.par_iter().zip(sc_tmp.par_iter()))
                    .for_each(|(dst, (&v, &c))| {
                        *dst = dst.max(v * smoothstep_scalar(POWER_FIT_LOW, POWER_FIT_HIGH, c));
                    });
            } else {
                side_leak_gated
                    .par_iter_mut()
                    .zip(sc_tmp.par_iter())
                    .for_each(|(v, &c)| {
                        *v *= smoothstep_scalar(POWER_FIT_LOW, POWER_FIT_HIGH, c);
                    });
            }
            has_side_pair = true;
        }
        if !has_side_pair {
            side_leak_gated.fill(0.0);
        }
        let side_floor_sq = SIDE_MASK_FLOOR * SIDE_MASK_FLOOR;
        let side_rem = &mut scratch.real_a[..total];
        side_rem
            .par_iter_mut()
            .zip(side_res_power.par_iter())
            .zip(side_leak_gated.par_iter())
            .for_each(|((dst, &srp), &lk)| {
                *dst = (srp - lk.min(srp)).max(srp * side_floor_sq);
            });

        let sm_srem = &mut scratch.real_b[..total];
        spectral_smooth_into(
            side_rem,
            bins,
            frames,
            MASK_POWER_SMOOTH,
            0.0,
            &mut [],
            sm_srem,
        );
        let sm_sres = &mut buf_c[..total];
        spectral_smooth_into(
            side_res_power,
            bins,
            frames,
            MASK_POWER_SMOOTH,
            0.0,
            &mut [],
            sm_sres,
        );

        sm_sres
            .par_iter_mut()
            .zip(sm_srem.par_iter())
            .for_each(|(d, &n)| {
                *d = (n / (*d + 1e-12)).clamp(side_floor_sq, 1.0).sqrt();
            });
        let side_mask = &mut buf_e[..total];
        gaussian_filter_2d_reflect_into(
            sm_sres,
            bins,
            frames,
            MASK_SMOOTH_TIME,
            MASK_SMOOTH_FREQ,
            &mut scratch.real_a[..total],
            side_mask,
        );
        side_mask
            .par_iter_mut()
            .zip(mask.par_iter())
            .for_each(|(sm, &m)| {
                *sm = sm.clamp(SIDE_MASK_FLOOR, 1.0).min(m);
            });

        let (left_slice, right_slice) = residual_spectra.split_at_mut(1);
        let left_res = &mut left_slice[0];
        let right_res = &mut right_slice[0];
        left_res
            .par_iter_mut()
            .zip(right_res.par_iter_mut())
            .enumerate()
            .for_each(|(i, (l, r))| {
                let mid = (*l + *r) * (0.5 * mask[i]);
                let side = (*l - *r) * (0.5 * side_mask[i]);
                *l = mid + side;
                *r = mid - side;
            });
    } else {
        residual_spectra[0]
            .par_iter_mut()
            .zip(mask.par_iter())
            .for_each(|(v, &m)| *v *= m);
    }

    // Strength interpolation + ISTFT into reusable workspace wave buffers.
    if wave_v.len() < n_ch {
        wave_v.resize_with(n_ch, Vec::new);
    }
    for c in 0..n_ch {
        let mut res = std::mem::take(&mut residual_spectra[c]);
        if need_freq_blend {
            let m = &mix_specs[c];
            res.par_iter_mut().enumerate().for_each(|(i, r)| {
                *r = m[i] + (*r - m[i]) * strength;
            });
        }
        istft_bin_major_into(&res, bins, frames, hop, Some(length), &mut wave_v[c]);
    }
    drop(residual_spectra);

    let has_backing = if has_backing_gain {
        let bg = &tmp_j[..total];
        if wave_b.len() < n_ch {
            wave_b.resize_with(n_ch, Vec::new);
        }
        if let Some(mut jrem) = joint_removed_specs {
            for (c, ch_spec) in jrem.iter_mut().take(n_ch).enumerate() {
                ch_spec
                    .par_iter_mut()
                    .zip(bg.par_iter())
                    .for_each(|(v, &g)| *v *= g);
                istft_bin_major_into(ch_spec, bins, frames, hop, Some(length), &mut wave_b[c]);
            }
        } else {
            for c in 0..n_ch {
                let r_idx = c.min(base_ref_specs.len() - 1);
                if c < base_ref_specs.len() {
                    base_ref_specs[c]
                        .par_iter_mut()
                        .zip(bg.par_iter())
                        .for_each(|(v, &g)| *v *= g);
                    istft_bin_major_into(
                        &base_ref_specs[c],
                        bins,
                        frames,
                        hop,
                        Some(length),
                        &mut wave_b[c],
                    );
                } else {
                    scratch.ensure_cplx(total);
                    let scaled = &mut scratch.cplx_a[..total];
                    scaled
                        .par_iter_mut()
                        .zip(base_ref_specs[r_idx].par_iter())
                        .zip(bg.par_iter())
                        .for_each(|((dst, &v), &g)| *dst = v * g);
                    istft_bin_major_into(scaled, bins, frames, hop, Some(length), &mut wave_b[c]);
                }
            }
        }
        true
    } else {
        false
    };

    Ok(has_backing)
}

fn blend_into(
    destination: &mut [&mut [f32]],
    processed: &[Vec<f32>],
    start: usize,
    end: usize,
    overlap: usize,
) {
    let block_len = end - start;
    let fade = if start > 0 { overlap.min(block_len) } else { 0 };
    if fade > 0 {
        let inv = if fade > 1 {
            FRAC_PI_2 / (fade - 1) as f32
        } else {
            0.0
        };
        if destination.len() == 2 {
            let (d0_slice, d1_slice) = destination.split_at_mut(1);
            let dst0 = &mut d0_slice[0][start..start + fade];
            let dst1 = &mut d1_slice[0][start..start + fade];
            let src0 = &processed[0][..fade];
            let src1 = &processed[1][..fade];
            for i in 0..fade {
                let s = (i as f32 * inv).sin();
                let w1 = s * s;
                let w0 = 1.0 - w1;
                dst0[i] = dst0[i] * w0 + src0[i] * w1;
                dst1[i] = dst1[i] * w0 + src1[i] * w1;
            }
        } else {
            for c in 0..destination.len() {
                let dst = &mut destination[c][start..start + fade];
                let src = &processed[c][..fade];
                for i in 0..fade {
                    let s = (i as f32 * inv).sin();
                    let w1 = s * s;
                    let w0 = 1.0 - w1;
                    dst[i] = dst[i] * w0 + src[i] * w1;
                }
            }
        }
    }
    for c in 0..destination.len() {
        destination[c][start + fade..end].copy_from_slice(&processed[c][fade..block_len]);
    }
}

/// Cancel `reference` out of `mix`, writing the live vocal into `output` and optionally
/// rendering the reconstructed backing into `backing`.
pub fn process_audio(
    mix: &[&[f32]],
    reference: &[&[f32]],
    sample_rate: u32,
    strength: f32,
    sigma: f32,
    token: &CancellationToken,
    output: &mut [&mut [f32]],
    backing: Option<&mut [&mut [f32]]>,
) -> Result<()> {
    process_audio_multi(
        mix,
        &[reference],
        sample_rate,
        strength,
        sigma,
        token,
        output,
        backing,
    )
}

/// Jointly cancel one or more aligned `references` out of `mix` using a unified D×D Hermitian
/// MIMO transfer solver (with causal CTF taps) followed by a single soft-masking pass.
#[allow(clippy::too_many_arguments)]
pub fn process_audio_multi(
    mix: &[&[f32]],
    references: &[&[&[f32]]],
    sample_rate: u32,
    strength: f32,
    sigma: f32,
    token: &CancellationToken,
    output: &mut [&mut [f32]],
    backing: Option<&mut [&mut [f32]]>,
) -> Result<()> {
    block_on_ready(process_audio_multi_inner_async(
        mix,
        references,
        sample_rate,
        strength,
        sigma,
        token,
        TrackTarget::Slices(output),
        backing.map(TrackTarget::Slices),
        None,
        None,
        &mut SyncYield,
    ))
}

/// Cooperatively yielding multi-reference cancellation over slice buffers with optional
/// per-block progress reporting `(completed_blocks, total_blocks)`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn process_audio_multi_async<Y: AsyncYield>(
    mix: &[&[f32]],
    references: &[&[&[f32]]],
    sample_rate: u32,
    strength: f32,
    sigma: f32,
    token: &CancellationToken,
    output: &mut [&mut [f32]],
    backing: Option<&mut [&mut [f32]]>,
    on_block_progress: Option<&dyn Fn(usize, usize)>,
    yielder: &mut Y,
) -> Result<()> {
    process_audio_multi_inner_async(
        mix,
        references,
        sample_rate,
        strength,
        sigma,
        token,
        TrackTarget::Slices(output),
        backing.map(TrackTarget::Slices),
        None,
        on_block_progress,
        yielder,
    )
    .await
}

/// Whole-file wrapper over `AudioData` that progressively releases finished mmap pages per block
/// and yields cooperatively between blocks when driven asynchronously.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn process_audio_into_data_async<Y: AsyncYield>(
    stage: &AudioData,
    reference: &AudioData,
    sample_rate: u32,
    strength: f32,
    sigma: f32,
    token: &CancellationToken,
    output: &mut AudioData,
    backing: Option<&mut AudioData>,
    on_block_progress: Option<&dyn Fn(usize, usize)>,
    yielder: &mut Y,
) -> Result<()> {
    let mix = stage.channels_slices();
    let ref_slices = reference.channels_slices();
    let references = [ref_slices.as_slice()];
    let hook = |prev: usize, next: usize| {
        stage.release_range(prev, next);
        reference.release_range(prev, next);
    };
    process_audio_multi_inner_async(
        &mix,
        &references,
        sample_rate,
        strength,
        sigma,
        token,
        TrackTarget::Audio(output),
        backing.map(TrackTarget::Audio),
        Some(&hook),
        on_block_progress,
        yielder,
    )
    .await
}

/// Whole-file wrapper over `AudioData` that progressively releases finished mmap pages per block.
#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
pub(crate) fn process_audio_into_data(
    stage: &AudioData,
    reference: &AudioData,
    sample_rate: u32,
    strength: f32,
    sigma: f32,
    token: &CancellationToken,
    output: &mut AudioData,
    backing: Option<&mut AudioData>,
) -> Result<()> {
    block_on_ready(process_audio_into_data_async(
        stage,
        reference,
        sample_rate,
        strength,
        sigma,
        token,
        output,
        backing,
        None,
        &mut SyncYield,
    ))
}

enum TrackTarget<'a, 'b> {
    Slices(&'a mut [&'b mut [f32]]),
    Audio(&'a mut AudioData),
}

impl TrackTarget<'_, '_> {
    fn channels(&self) -> usize {
        match self {
            Self::Slices(s) => s.len(),
            Self::Audio(a) => a.channels(),
        }
    }

    fn dims_match(&self, n_ch: usize, length: usize) -> bool {
        match self {
            Self::Slices(s) => s.len() == n_ch && s.iter().all(|c| c.len() == length),
            Self::Audio(a) => a.channels() == n_ch && a.frames() == length,
        }
    }

    fn copy_from_mix(&mut self, mix: &[&[f32]]) {
        match self {
            Self::Slices(s) => {
                for (dst, &src) in s.iter_mut().zip(mix.iter()) {
                    dst.copy_from_slice(src);
                }
            }
            Self::Audio(a) => {
                for (c, &src) in mix.iter().enumerate() {
                    a.channel_mut(c).copy_from_slice(src);
                }
            }
        }
    }

    fn fill_zero(&mut self) {
        match self {
            Self::Slices(s) => {
                for dst in s.iter_mut() {
                    dst.fill(0.0);
                }
            }
            Self::Audio(a) => a.as_mut_slice().fill(0.0),
        }
    }

    fn blend_block(&mut self, src: &[Vec<f32>], start: usize, end: usize, overlap: usize) {
        let n_ch = self.channels();
        match self {
            Self::Slices(s) => blend_into(s, &src[..n_ch], start, end, overlap),
            Self::Audio(a) => {
                let frames = a.frames();
                let mut chs: Vec<&mut [f32]> =
                    a.as_mut_slice().chunks_mut(frames).take(n_ch).collect();
                blend_into(&mut chs, &src[..n_ch], start, end, overlap);
            }
        }
    }

    fn release_range(&self, start: usize, end: usize) {
        if let Self::Audio(a) = self {
            a.release_range(start, end);
        }
    }

    fn with_slices<R>(&mut self, f: impl FnOnce(&mut [&mut [f32]]) -> R) -> R {
        match self {
            Self::Slices(s) => f(s),
            Self::Audio(a) => {
                let frames = a.frames();
                let mut chs: Vec<&mut [f32]> = a.as_mut_slice().chunks_mut(frames).collect();
                f(&mut chs)
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn process_audio_multi_inner_async<Y: AsyncYield>(
    mix: &[&[f32]],
    references: &[&[&[f32]]],
    sample_rate: u32,
    strength: f32,
    sigma: f32,
    token: &CancellationToken,
    mut output: TrackTarget<'_, '_>,
    mut backing: Option<TrackTarget<'_, '_>>,
    on_block_done: Option<&dyn Fn(usize, usize)>,
    on_block_progress: Option<&dyn Fn(usize, usize)>,
    yielder: &mut Y,
) -> Result<()> {
    if mix.is_empty()
        || references.is_empty()
        || references.iter().any(|r| r.is_empty())
        || sample_rate == 0
    {
        return Err(PurivoxError::InvalidArgument(
            "audio must have at least one channel and a positive sample rate".into(),
        ));
    }
    let n_ch = mix.len();
    let length = mix[0].len();
    if !output.dims_match(n_ch, length) {
        return Err(PurivoxError::InvalidArgument(
            "output buffer dimensions must match mix".into(),
        ));
    }
    if let Some(ref bkg) = backing
        && !bkg.dims_match(n_ch, length)
    {
        return Err(PurivoxError::InvalidArgument(
            "backing buffer dimensions must match mix".into(),
        ));
    }

    let strength = strength.clamp(0.0, 1.0);
    if strength == 0.0 || length == 0 {
        output.copy_from_mix(mix);
        if let Some(ref mut bkg) = backing {
            bkg.fill_zero();
        }
        return Ok(());
    }

    token.check()?;
    let src_levels: Vec<f32> = references.iter().map(|&r| source_level(mix, r)).collect();
    let n_fft = capture_fft_size(mix, references, sample_rate, sigma, token)?;
    let block = processing_block_frames(sample_rate, sigma, n_fft);
    let overlap_sec = effective_context_seconds(sigma);
    let overlap = (((0.5 * overlap_sec * sample_rate as f64).round() as usize)
        .max(2 * sample_rate as usize))
    .min(block / 3);
    let step = (block - overlap).max(1);

    let mut starts = Vec::new();
    let mut s = 0usize;
    while s < length {
        starts.push(s);
        s += step;
    }

    let want_backing = backing.is_some();
    let total_blocks = starts.len().max(1);
    yielder.yield_now().await;

    let offloaded_concurrency = yielder.block_concurrency();
    if offloaded_concurrency > 1 && starts.len() > 1 {
        let mut in_flight: HashMap<u32, (usize, usize, usize)> =
            HashMap::with_capacity(offloaded_concurrency);
        type ReadyBlock = (usize, usize, Vec<Vec<f32>>, Option<Vec<Vec<f32>>>);
        let mut ready: BTreeMap<usize, ReadyBlock> = BTreeMap::new();
        let mut next_submit = 0usize;
        let mut next_blend = 0usize;
        let mut completed = 0usize;
        let mut released_until = 0usize;

        while next_blend < starts.len() {
            token.check()?;
            while in_flight.len() < offloaded_concurrency && next_submit < starts.len() {
                let start = starts[next_submit];
                let end = (start + block).min(length);
                let payload = encode_cancel_block_request(
                    mix,
                    references,
                    start,
                    end,
                    sample_rate,
                    strength,
                    sigma,
                    &src_levels,
                    n_fft,
                    want_backing,
                );
                let Some(job_id) = yielder.submit_block(payload) else {
                    return Err(PurivoxError::Internal(
                        "web worker pool failed to accept block".into(),
                    ));
                };
                in_flight.insert(job_id, (next_submit, start, end));
                next_submit += 1;
            }

            let Some((job_id, res)) = yielder.next_completed_block().await else {
                token.check()?;
                return Err(PurivoxError::Internal(
                    "web worker pool closed unexpectedly".into(),
                ));
            };
            token.check()?;
            let Some((block_idx, start, end)) = in_flight.remove(&job_id) else {
                continue;
            };
            let bytes = res.map_err(PurivoxError::Internal)?;
            let (wave_v, wave_b) = decode_cancel_block_response(&bytes, n_ch, end - start)?;
            ready.insert(block_idx, (start, end, wave_v, wave_b));
            completed += 1;

            while let Some((b_start, b_end, wv, wb)) = ready.remove(&next_blend) {
                output.blend_block(&wv, b_start, b_end, overlap);
                if let (Some(wb_ch), Some(bkg)) = (wb.as_ref(), backing.as_mut()) {
                    bkg.blend_block(wb_ch, b_start, b_end, overlap);
                }
                if b_start > released_until {
                    if let Some(hook) = on_block_done {
                        hook(released_until, b_start);
                    }
                    output.release_range(released_until, b_start);
                    if let Some(ref bkg) = backing {
                        bkg.release_range(released_until, b_start);
                    }
                    released_until = b_start;
                }
                next_blend += 1;
            }

            if let Some(cb) = on_block_progress {
                cb(completed, total_blocks);
            }
            yielder.yield_now().await;
        }
    } else {
        // Process blocks sequentially with reusable scratch & workspace buffers so inner Rayon
        // bin/frame parallelism saturates all cores without cross-block page-fault churn.
        let mut scratch = BlockScratch::new();
        let mut ws = CancelWorkspace::default();
        let mut released_until = 0usize;
        for (block_idx, &start) in starts.iter().enumerate() {
            token.check()?;
            let end = (start + block).min(length);
            let blen = end - start;
            let mix_sub: Vec<&[f32]> = mix.iter().map(|c| &c[start..end]).collect();
            let mut ref_padded_list: Vec<Option<Vec<Vec<f32>>>> =
                Vec::with_capacity(references.len());
            for &reference in references {
                let ref_len = reference[0].len();
                let ref_end = end.min(ref_len);
                if ref_end < end {
                    let mut padded = vec![vec![0.0f32; blen]; reference.len()];
                    if start < ref_end {
                        let avail = ref_end - start;
                        for c in 0..reference.len() {
                            padded[c][..avail].copy_from_slice(&reference[c][start..ref_end]);
                        }
                    }
                    ref_padded_list.push(Some(padded));
                } else {
                    ref_padded_list.push(None);
                }
            }
            let ref_subs_owned: Vec<Vec<&[f32]>> = references
                .iter()
                .zip(ref_padded_list.iter())
                .map(|(&reference, pad)| match pad {
                    Some(p) => p.iter().map(|c| c.as_slice()).collect(),
                    None => reference.iter().map(|c| &c[start..end]).collect(),
                })
                .collect();
            let ref_subs: Vec<&[&[f32]]> = ref_subs_owned.iter().map(|v| v.as_slice()).collect();
            let has_backing = reference_cancel_block_multi(
                &mix_sub,
                &ref_subs,
                sample_rate,
                strength,
                sigma,
                token,
                want_backing,
                &src_levels,
                n_fft,
                &mut scratch,
                &mut ws,
            )?;
            output.blend_block(&ws.wave_v, start, end, overlap);
            if has_backing && let Some(ref mut bkg) = backing {
                bkg.blend_block(&ws.wave_b, start, end, overlap);
            }
            if start > released_until {
                if let Some(hook) = on_block_done {
                    hook(released_until, start);
                }
                output.release_range(released_until, start);
                if let Some(ref bkg) = backing {
                    bkg.release_range(released_until, start);
                }
                released_until = start;
            }
            if let Some(cb) = on_block_progress {
                cb(block_idx + 1, total_blocks);
            }
            yielder.yield_now().await;
        }
        drop(ws);
        drop(scratch);
    }

    // Secondary shifted-layer cleanup via local_repeats (single-reference path).
    if references.len() == 1 {
        let reference = references[0];
        let src_level = src_levels[0];
        let ref_len = reference[0].len();
        let repeats = output.with_slices(|out_mut| {
            let out_ro: Vec<&[f32]> = out_mut.iter().map(|c| c.as_ref()).collect();
            find_local_repeats(mix, reference, &out_ro, sample_rate, token)
        })?;
        yielder.yield_now().await;
        if !repeats.is_empty() {
            for rep in repeats {
                token.check()?;
                let start = rep.start.min(length);
                let end = rep.end.min(length);
                if end <= start + 64 {
                    continue;
                }
                let span = end - start;
                if (start as isize + rep.shift) < 0 || (end as isize + rep.shift) as usize > ref_len
                {
                    continue;
                }
                let sh_start = (start as isize + rep.shift) as usize;
                let sh_end = (end as isize + rep.shift) as usize;
                let mut ref_buf = vec![vec![0.0f32; span]; reference.len()];
                let avail_end = end.min(ref_len);
                if start < avail_end {
                    let av = avail_end - start;
                    for c in 0..reference.len() {
                        ref_buf[c][..av].copy_from_slice(&reference[c][start..avail_end]);
                    }
                }
                let mix_sub: Vec<&[f32]> = mix.iter().map(|c| &c[start..end]).collect();
                let ref_sub: Vec<&[f32]> = ref_buf.iter().map(|c| c.as_slice()).collect();
                let sh_sub: Vec<&[f32]> = reference.iter().map(|c| &c[sh_start..sh_end]).collect();
                let removed = fit_local_repeat(
                    &mix_sub,
                    &ref_sub,
                    &sh_sub,
                    sample_rate,
                    n_fft,
                    src_level,
                    token,
                )?;
                let fade = ((0.018 * sample_rate as f64).round() as usize).min(span / 2);
                let mut weights = vec![1.0f32; span];
                if fade > 0 {
                    let inv = if fade > 1 {
                        FRAC_PI_2 / (fade - 1) as f32
                    } else {
                        0.0
                    };
                    for i in 0..fade {
                        let s = (i as f32 * inv).sin();
                        let w = s * s;
                        weights[i] = w;
                        weights[span - 1 - i] = w;
                    }
                }
                output.with_slices(|out_mut| {
                    for c in 0..n_ch {
                        let res_slice = &mut out_mut[c][start..end];
                        let mix_slice = &mix[c][start..end];
                        let rem_slice = &removed[c];
                        for i in 0..span {
                            let r = strength * rem_slice[i];
                            res_slice[i] += (mix_slice[i] - r - res_slice[i]) * weights[i];
                        }
                    }
                });
                if let Some(ref mut bkg) = backing {
                    bkg.with_slices(|bkg_mut| {
                        for c in 0..n_ch {
                            let bkg_slice = &mut bkg_mut[c][start..end];
                            let rem_slice = &removed[c];
                            for i in 0..span {
                                let r = strength * rem_slice[i];
                                bkg_slice[i] += (r - bkg_slice[i]) * weights[i];
                            }
                        }
                    });
                }
                yielder.yield_now().await;
            }
        }
    }

    // NaN/Inf scrub & independent -1.0 dBTP (4x oversampled true-peak) ceiling.
    output.with_slices(|out_mut| {
        enforce_true_peak_ceiling(out_mut, DEFAULT_TRUE_PEAK_CEILING_DBTP);
    });

    if let Some(ref mut bkg) = backing {
        bkg.with_slices(|bkg_mut| {
            enforce_true_peak_ceiling(bkg_mut, DEFAULT_TRUE_PEAK_CEILING_DBTP);
        });
    }
    yielder.yield_now().await;

    Ok(())
}

/// Measure 4x oversampled true peak (12-tap Kaiser-sinc polyphase FIR) across all channels,
/// skipping neighborhoods whose L1-norm upper bound cannot exceed `min_threshold` or the
/// running peak (mathematically exact).
fn measure_true_peak_4x_above(channels: &[&[f32]], min_threshold: f32) -> f32 {
    let phases = true_peak_4x_phases();
    let max_l1 = true_peak_4x_max_l1();
    let mut peak = 0.0f32;
    for &ch in channels {
        let n = ch.len();
        if n == 0 {
            continue;
        }
        let ch_peak = ch
            .par_chunks(65_536)
            .enumerate()
            .map(|(chunk_idx, slice)| {
                let start = chunk_idx * 65_536;
                let mut local_peak = 0.0f32;
                for &v in slice {
                    let a = v.abs();
                    if a > local_peak {
                        local_peak = a;
                    }
                }
                let gate_floor = local_peak.max(min_threshold);
                // Quick chunk-level check including 6-sample halo on both ends.
                let halo_lo = start.saturating_sub(5);
                let halo_hi = (start + slice.len() + 6).min(n);
                let mut chunk_halo_max = local_peak;
                for &v in &ch[halo_lo..start] {
                    chunk_halo_max = chunk_halo_max.max(v.abs());
                }
                for &v in &ch[(start + slice.len()).min(n)..halo_hi] {
                    chunk_halo_max = chunk_halo_max.max(v.abs());
                }
                if chunk_halo_max * max_l1 <= gate_floor {
                    return local_peak;
                }

                // Evaluate 4x FIR only on 16-sample mini-blocks that can beat the running peak.
                const MINI: usize = 16;
                let end = start + slice.len();
                let mut b0 = start.max(5);
                let b_limit = n.saturating_sub(6).min(end);
                while b0 < b_limit {
                    let b1 = (b0 + MINI).min(b_limit);
                    let win = &ch[b0 - 5..b1 + 6];
                    let mut win_max = 0.0f32;
                    for &v in win {
                        let a = v.abs();
                        if a > win_max {
                            win_max = a;
                        }
                    }
                    if win_max * max_l1 > local_peak.max(min_threshold) {
                        for idx in b0..b1 {
                            let s = &ch[idx - 5..idx + 7];
                            for phase in phases {
                                let mut acc = 0.0f32;
                                for (&x, &w) in s.iter().zip(phase.iter()) {
                                    acc += x * w;
                                }
                                let pa = acc.abs();
                                if pa > local_peak {
                                    local_peak = pa;
                                }
                            }
                        }
                    }
                    b0 = b1;
                }
                local_peak
            })
            .reduce(|| 0.0f32, f32::max);
        if ch_peak > peak {
            peak = ch_peak;
        }
    }
    peak
}

/// Measure 4x oversampled true peak (12-tap Kaiser-sinc polyphase FIR) across all channels.
pub fn measure_true_peak_4x(channels: &[&[f32]]) -> f32 {
    measure_true_peak_4x_above(channels, 0.0)
}

/// Scrub NaN/Inf and uniformly scale `channels` if either sample peak or 4x oversampled true peak
/// exceeds `ceiling_dbtp` (e.g. `-1.0` dBTP), eliminating both sample and intersample clipping.
pub fn enforce_true_peak_ceiling(channels: &mut [&mut [f32]], ceiling_dbtp: f32) -> f32 {
    for ch in channels.iter_mut() {
        ch.par_iter_mut().for_each(|v| {
            if !v.is_finite() {
                *v = 0.0;
            }
        });
    }
    let ceiling = 10.0f32.powf(ceiling_dbtp / 20.0);
    let ro: Vec<&[f32]> = channels.iter().map(|c| c.as_ref()).collect();
    let peak = measure_true_peak_4x_above(&ro, ceiling);
    if peak > ceiling && peak.is_finite() {
        let scale = ceiling / peak;
        for ch in channels.iter_mut() {
            ch.par_iter_mut().for_each(|v| *v *= scale);
        }
        scale
    } else {
        1.0
    }
}

const CANCEL_BLOCK_REQ_MAGIC: u32 = 0x5056_4231; // "PVB1"
const CANCEL_BLOCK_RES_MAGIC: u32 = 0x5056_5231; // "PVR1"

#[allow(clippy::too_many_arguments)]
fn encode_cancel_block_request(
    mix: &[&[f32]],
    references: &[&[&[f32]]],
    start: usize,
    end: usize,
    sample_rate: u32,
    strength: f32,
    sigma: f32,
    src_levels: &[f32],
    n_fft: usize,
    want_backing: bool,
) -> Vec<u8> {
    let n_ch = mix.len();
    let blen = end - start;
    let n_refs = references.len();
    let ref_total_ch: usize = references.iter().map(|r| r.len()).sum();
    let header_bytes = 36 + n_refs * 8;
    let sample_bytes = (n_ch + ref_total_ch) * blen * 4;
    let mut out = Vec::with_capacity(header_bytes + sample_bytes);

    out.extend_from_slice(&CANCEL_BLOCK_REQ_MAGIC.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&strength.to_le_bytes());
    out.extend_from_slice(&sigma.to_le_bytes());
    out.extend_from_slice(&(n_fft as u32).to_le_bytes());
    out.extend_from_slice(&(u32::from(want_backing)).to_le_bytes());
    out.extend_from_slice(&(n_ch as u32).to_le_bytes());
    out.extend_from_slice(&(blen as u32).to_le_bytes());
    out.extend_from_slice(&(n_refs as u32).to_le_bytes());

    for &lvl in src_levels.iter().take(n_refs) {
        out.extend_from_slice(&lvl.to_le_bytes());
    }
    for &reference in references {
        out.extend_from_slice(&(reference.len() as u32).to_le_bytes());
    }

    let push_f32_slice = |dst: &mut Vec<u8>, src: &[f32]| {
        #[cfg(target_endian = "little")]
        {
            // Safety: `f32` has no padding bytes and target is little-endian.
            let bytes =
                unsafe { std::slice::from_raw_parts(src.as_ptr() as *const u8, src.len() * 4) };
            dst.extend_from_slice(bytes);
        }
        #[cfg(not(target_endian = "little"))]
        {
            for &v in src {
                dst.extend_from_slice(&v.to_le_bytes());
            }
        }
    };

    for ch in mix {
        push_f32_slice(&mut out, &ch[start..end]);
    }
    for &reference in references {
        let ref_len = reference[0].len();
        let ref_end = end.min(ref_len);
        let avail = ref_end.saturating_sub(start).min(blen);
        for ch in reference {
            if avail > 0 {
                push_f32_slice(&mut out, &ch[start..start + avail]);
            }
            if avail < blen {
                out.resize(out.len() + (blen - avail) * 4, 0);
            }
        }
    }

    out
}

fn read_u32_le(bytes: &[u8], off: &mut usize) -> Result<u32> {
    if *off + 4 > bytes.len() {
        return Err(PurivoxError::InvalidArgument(
            "truncated worker wire payload".into(),
        ));
    }
    let val = u32::from_le_bytes([
        bytes[*off],
        bytes[*off + 1],
        bytes[*off + 2],
        bytes[*off + 3],
    ]);
    *off += 4;
    Ok(val)
}

fn read_f32_le(bytes: &[u8], off: &mut usize) -> Result<f32> {
    Ok(f32::from_bits(read_u32_le(bytes, off)?))
}

fn read_f32_vec_le(bytes: &[u8], off: &mut usize, count: usize) -> Result<Vec<f32>> {
    let byte_len = count
        .checked_mul(4)
        .ok_or_else(|| PurivoxError::InvalidArgument("worker payload length overflow".into()))?;
    if *off + byte_len > bytes.len() {
        return Err(PurivoxError::InvalidArgument(
            "truncated worker sample buffer".into(),
        ));
    }
    let slice = &bytes[*off..*off + byte_len];
    *off += byte_len;
    let mut out = vec![0.0f32; count];
    #[cfg(target_endian = "little")]
    {
        // Safety: `out` is valid writable memory of `count * 4` bytes and target is little-endian.
        unsafe {
            std::ptr::copy_nonoverlapping(slice.as_ptr(), out.as_mut_ptr() as *mut u8, byte_len);
        }
    }
    #[cfg(not(target_endian = "little"))]
    {
        for (dst, chunk) in out.iter_mut().zip(slice.chunks_exact(4)) {
            *dst = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
    }
    Ok(out)
}

fn decode_cancel_block_response(
    bytes: &[u8],
    expected_ch: usize,
    expected_blen: usize,
) -> Result<(Vec<Vec<f32>>, Option<Vec<Vec<f32>>>)> {
    let mut off = 0usize;
    let magic = read_u32_le(bytes, &mut off)?;
    if magic != CANCEL_BLOCK_RES_MAGIC {
        return Err(PurivoxError::Internal(
            "invalid worker block response magic".into(),
        ));
    }
    let has_backing = read_u32_le(bytes, &mut off)? != 0;
    let n_ch = read_u32_le(bytes, &mut off)? as usize;
    let blen = read_u32_le(bytes, &mut off)? as usize;
    if n_ch != expected_ch || blen != expected_blen {
        return Err(PurivoxError::Internal(
            "worker block response dimensions mismatch".into(),
        ));
    }
    let mut wave_v = Vec::with_capacity(n_ch);
    for _ in 0..n_ch {
        wave_v.push(read_f32_vec_le(bytes, &mut off, blen)?);
    }
    let wave_b = if has_backing {
        let mut wb = Vec::with_capacity(n_ch);
        for _ in 0..n_ch {
            wb.push(read_f32_vec_le(bytes, &mut off, blen)?);
        }
        Some(wb)
    } else {
        None
    };
    Ok((wave_v, wave_b))
}

thread_local! {
    static WORKER_BLOCK_STATE: RefCell<(BlockScratch, CancelWorkspace)> =
        RefCell::new((BlockScratch::new(), CancelWorkspace::default()));
}

/// Executes a single serialized cancel-block request inside a Web Worker (or test harness),
/// reusing thread-local `BlockScratch` and `CancelWorkspace` allocations across blocks.
pub fn cancel_block_wire(req: &[u8]) -> Result<Vec<u8>> {
    let mut off = 0usize;
    let magic = read_u32_le(req, &mut off)?;
    if magic != CANCEL_BLOCK_REQ_MAGIC {
        return Err(PurivoxError::InvalidArgument(
            "invalid worker block request magic".into(),
        ));
    }
    let sample_rate = read_u32_le(req, &mut off)?;
    let strength = read_f32_le(req, &mut off)?;
    let sigma = read_f32_le(req, &mut off)?;
    let n_fft = read_u32_le(req, &mut off)? as usize;
    let want_backing = read_u32_le(req, &mut off)? != 0;
    let n_ch = read_u32_le(req, &mut off)? as usize;
    let blen = read_u32_le(req, &mut off)? as usize;
    let n_refs = read_u32_le(req, &mut off)? as usize;

    let mut src_levels = Vec::with_capacity(n_refs);
    for _ in 0..n_refs {
        src_levels.push(read_f32_le(req, &mut off)?);
    }
    let mut ref_ch_counts = Vec::with_capacity(n_refs);
    for _ in 0..n_refs {
        ref_ch_counts.push(read_u32_le(req, &mut off)? as usize);
    }

    let mut mix_owned = Vec::with_capacity(n_ch);
    for _ in 0..n_ch {
        mix_owned.push(read_f32_vec_le(req, &mut off, blen)?);
    }
    let mut refs_owned: Vec<Vec<Vec<f32>>> = Vec::with_capacity(n_refs);
    for &rc in &ref_ch_counts {
        let mut r = Vec::with_capacity(rc);
        for _ in 0..rc {
            r.push(read_f32_vec_le(req, &mut off, blen)?);
        }
        refs_owned.push(r);
    }

    let mix_slices: Vec<&[f32]> = mix_owned.iter().map(|v| v.as_slice()).collect();
    let ref_slices_owned: Vec<Vec<&[f32]>> = refs_owned
        .iter()
        .map(|r| r.iter().map(|c| c.as_slice()).collect())
        .collect();
    let ref_slices: Vec<&[&[f32]]> = ref_slices_owned.iter().map(|v| v.as_slice()).collect();
    let token = CancellationToken::new();

    WORKER_BLOCK_STATE.with(|cell| {
        let mut state = cell.borrow_mut();
        let (scratch, ws) = &mut *state;
        let has_backing = reference_cancel_block_multi(
            &mix_slices,
            &ref_slices,
            sample_rate,
            strength,
            sigma,
            &token,
            want_backing,
            &src_levels,
            n_fft,
            scratch,
            ws,
        )?;
        let emit_backing = has_backing && want_backing;
        let tracks = if emit_backing { 2 } else { 1 };
        let mut out = Vec::with_capacity(16 + tracks * n_ch * blen * 4);
        out.extend_from_slice(&CANCEL_BLOCK_RES_MAGIC.to_le_bytes());
        out.extend_from_slice(&(u32::from(emit_backing)).to_le_bytes());
        out.extend_from_slice(&(n_ch as u32).to_le_bytes());
        out.extend_from_slice(&(blen as u32).to_le_bytes());

        let push_f32_slice = |dst: &mut Vec<u8>, src: &[f32]| {
            #[cfg(target_endian = "little")]
            {
                let bytes =
                    unsafe { std::slice::from_raw_parts(src.as_ptr() as *const u8, src.len() * 4) };
                dst.extend_from_slice(bytes);
            }
            #[cfg(not(target_endian = "little"))]
            {
                for &v in src {
                    dst.extend_from_slice(&v.to_le_bytes());
                }
            }
        };

        for ch in &ws.wave_v[..n_ch] {
            push_f32_slice(&mut out, &ch[..blen]);
        }
        if emit_backing {
            for ch in &ws.wave_b[..n_ch] {
                push_f32_slice(&mut out, &ch[..blen]);
            }
        }
        Ok(out)
    })
}

#[cfg(test)]
mod tests {
    use super::{process_audio, process_audio_multi};
    use crate::shared::progress::CancellationToken;

    fn pseudo_noise(seed: u64, len: usize) -> Vec<f32> {
        let mut s = seed;
        (0..len)
            .map(|_| {
                s = s
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let u = ((s >> 33) as f32) / (i32::MAX as f32) * 2.0 - 1.0;
                u * 0.15
            })
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|&v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    #[test]
    fn multi_ref_preserves_signal_with_unrelated_references() {
        let sr = 48_000u32;
        let len = sr as usize * 4;
        let vocal_l = pseudo_noise(11, len);
        let vocal_r = pseudo_noise(12, len);
        let ref1_l = pseudo_noise(21, len);
        let ref1_r = pseudo_noise(22, len);
        let ref2_l = pseudo_noise(31, len);
        let ref2_r = pseudo_noise(32, len);

        let mix = [vocal_l.as_slice(), vocal_r.as_slice()];
        let r1 = [ref1_l.as_slice(), ref1_r.as_slice()];
        let r2 = [ref2_l.as_slice(), ref2_r.as_slice()];
        let refs = [&r1[..], &r2[..]];

        let mut out_l = vec![0.0f32; len];
        let mut out_r = vec![0.0f32; len];
        let mut out = [out_l.as_mut_slice(), out_r.as_mut_slice()];

        process_audio_multi(
            &mix,
            &refs,
            sr,
            1.0,
            3.0,
            &CancellationToken::new(),
            &mut out,
            None,
        )
        .expect("multi-ref cancel");

        let ratio = rms(&out_l) / rms(&vocal_l);
        assert!(
            ratio > 0.99,
            "unrelated multi-ref overfit: preserved ratio = {ratio:.5}"
        );
    }

    #[test]
    fn multi_ref_cancels_complementary_stems_deeper_than_single_ref() {
        let sr = 48_000u32;
        let len = sr as usize * 4;
        let inst_l = pseudo_noise(101, len);
        let inst_r = pseudo_noise(102, len);
        let lar_l = pseudo_noise(201, len);
        let lar_r = pseudo_noise(202, len);
        let stud_v_l = pseudo_noise(301, len);
        let stud_v_r = pseudo_noise(302, len);
        let live_l = pseudo_noise(401, len);
        let live_r = pseudo_noise(402, len);

        // Stage carries instrumental + LAR + live vocal; ref1 is studio (inst + studio_v);
        // ref2 is another broadcast (inst + LAR + another_live).
        let other_l = pseudo_noise(501, len);
        let other_r = pseudo_noise(502, len);

        let stage_l: Vec<f32> = (0..len)
            .map(|i| 0.8 * inst_l[i] + 0.7 * lar_l[i] + 0.25 * live_l[i])
            .collect();
        let stage_r: Vec<f32> = (0..len)
            .map(|i| 0.8 * inst_r[i] + 0.7 * lar_r[i] + 0.25 * live_r[i])
            .collect();
        let ref1_l: Vec<f32> = (0..len).map(|i| inst_l[i] + 0.8 * stud_v_l[i]).collect();
        let ref1_r: Vec<f32> = (0..len).map(|i| inst_r[i] + 0.8 * stud_v_r[i]).collect();
        let ref2_l: Vec<f32> = (0..len)
            .map(|i| 0.7 * inst_l[i] + 0.9 * lar_l[i] + 0.2 * other_l[i])
            .collect();
        let ref2_r: Vec<f32> = (0..len)
            .map(|i| 0.7 * inst_r[i] + 0.9 * lar_r[i] + 0.2 * other_r[i])
            .collect();

        let mix = [stage_l.as_slice(), stage_r.as_slice()];
        let r1 = [ref1_l.as_slice(), ref1_r.as_slice()];
        let r2 = [ref2_l.as_slice(), ref2_r.as_slice()];
        let token = CancellationToken::new();

        let mut s1_l = vec![0.0f32; len];
        let mut s1_r = vec![0.0f32; len];
        let mut s1 = [s1_l.as_mut_slice(), s1_r.as_mut_slice()];
        process_audio(&mix, &r1, sr, 1.0, 3.0, &token, &mut s1, None).expect("single ref1");

        let mut s2_l = vec![0.0f32; len];
        let mut s2_r = vec![0.0f32; len];
        let mut s2 = [s2_l.as_mut_slice(), s2_r.as_mut_slice()];
        process_audio(&mix, &r2, sr, 1.0, 3.0, &token, &mut s2, None).expect("single ref2");

        let mut m_l = vec![0.0f32; len];
        let mut m_r = vec![0.0f32; len];
        let mut multi = [m_l.as_mut_slice(), m_r.as_mut_slice()];
        process_audio_multi(
            &mix,
            &[&r1[..], &r2[..]],
            sr,
            1.0,
            3.0,
            &token,
            &mut multi,
            None,
        )
        .expect("joint multi");

        let err = |out: &[f32]| -> f32 {
            let sq: f32 = out
                .iter()
                .zip(live_l.iter())
                .map(|(&o, &v)| {
                    let d = o - 0.25 * v;
                    d * d
                })
                .sum();
            (sq / len as f32).sqrt()
        };
        let e1 = err(&s1_l);
        let e2 = err(&s2_l);
        let em = err(&m_l);
        assert!(
            em < e1.min(e2) * 0.85,
            "joint MIMO should beat both single refs: multi={em:.5} vs ref1={e1:.5}, ref2={e2:.5}"
        );
    }

    #[test]
    fn frequency_scaled_windows_decrease_with_frequency() {
        let ws = super::frequency_scaled_windows(1025, 44_100, 2048, 512, 2000, 4.0);
        assert_eq!(ws.len(), 1025);
        assert!(ws[0] > ws[500]);
        assert!(ws[500] >= ws[1024]);
        for pair in ws.windows(2) {
            assert!(pair[0] >= pair[1], "windows should be non-increasing");
        }
    }

    #[test]
    fn auto_sigma_adapts_to_stationary_and_step_change_and_preserves_unrelated() {
        let sr = 16_000u32;
        let len = sr as usize * 10;
        let trim = sr as usize / 2;
        let token = CancellationToken::new();

        let r0 = pseudo_noise(701, len);
        let r1 = pseudo_noise(702, len);
        let live = pseudo_noise(703, len);

        // Unrelated reference preservation in auto mode (sigma = 0).
        let un_l = pseudo_noise(704, len);
        let un_r = pseudo_noise(705, len);
        let mut out_l = vec![0.0f32; len];
        let mut out_r = vec![0.0f32; len];
        {
            let mut out = [out_l.as_mut_slice(), out_r.as_mut_slice()];
            process_audio(
                &[&live, &live],
                &[&un_l, &un_r],
                sr,
                1.0,
                0.0,
                &token,
                &mut out,
                None,
            )
            .expect("auto unrelated");
        }
        assert!(rms(&out_l[trim..len - trim]) / rms(&live[trim..len - trim]) > 0.99);

        // Sudden channel flip at midpoint: auto should substantially beat slow sigma=8.
        let mid = len / 2;
        let mut mix_l = vec![0.0f32; len];
        let mut mix_r = vec![0.0f32; len];
        for i in 0..len {
            let (a0, a1) = if i < mid {
                (0.8 * r0[i] + 0.3 * r1[i], -0.2 * r0[i] + 0.8 * r1[i])
            } else {
                (-0.5 * r0[i] + 0.7 * r1[i], 0.6 * r0[i] - 0.4 * r1[i])
            };
            mix_l[i] = a0 + 0.25 * live[i];
            mix_r[i] = a1 + 0.25 * live[i];
        }
        let mut auto_l = vec![0.0f32; len];
        let mut auto_r = vec![0.0f32; len];
        let mut slow_l = vec![0.0f32; len];
        let mut slow_r = vec![0.0f32; len];
        {
            let mut out = [auto_l.as_mut_slice(), auto_r.as_mut_slice()];
            process_audio(
                &[&mix_l, &mix_r],
                &[&r0, &r1],
                sr,
                1.0,
                0.0,
                &token,
                &mut out,
                None,
            )
            .expect("auto step");
        }
        {
            let mut out = [slow_l.as_mut_slice(), slow_r.as_mut_slice()];
            process_audio(
                &[&mix_l, &mix_r],
                &[&r0, &r1],
                sr,
                1.0,
                8.0,
                &token,
                &mut out,
                None,
            )
            .expect("slow step");
        }
        let err_rms = |o: &[f32]| -> f32 {
            let sq: f32 = o[trim..len - trim]
                .iter()
                .zip(live[trim..len - trim].iter())
                .map(|(&ov, &lv)| {
                    let d = ov - 0.25 * lv;
                    d * d
                })
                .sum();
            (sq / (len - 2 * trim) as f32).sqrt()
        };
        let e_auto = err_rms(&auto_l);
        let e_slow = err_rms(&slow_l);
        assert!(
            e_auto < e_slow * 0.85,
            "auto should beat slow sigma=8 on step change: auto={e_auto:.5} vs slow={e_slow:.5}"
        );
    }

    #[test]
    fn offloaded_out_of_order_blocks_match_sequential_bit_for_bit() {
        use super::{cancel_block_wire, process_audio_multi_async};
        use crate::shared::progress::{AsyncYield, block_on_ready};
        let sr = 16_000u32;
        // 30s at 16 kHz -> spans multiple 12..24s blocks so the offloaded path runs >=2 blocks.
        let len = sr as usize * 30;
        let mut r0 = vec![0.0f32; len];
        let mut r1 = vec![0.0f32; len];
        let mut mix_l = vec![0.0f32; len];
        let mut mix_r = vec![0.0f32; len];
        for i in 0..len {
            let t = i as f32 / sr as f32;
            let acc = 0.25 * (2.0 * std::f32::consts::PI * 180.0 * t).sin()
                + 0.15 * (2.0 * std::f32::consts::PI * 330.0 * t).sin();
            let voc = 0.20 * (2.0 * std::f32::consts::PI * 523.25 * t).sin();
            r0[i] = acc;
            r1[i] = 0.9 * acc;
            mix_l[i] = 0.85 * acc + voc;
            mix_r[i] = 0.80 * acc + 0.95 * voc;
        }

        let token = CancellationToken::new();
        let mut seq_v0 = vec![0.0f32; len];
        let mut seq_v1 = vec![0.0f32; len];
        let mut seq_b0 = vec![0.0f32; len];
        let mut seq_b1 = vec![0.0f32; len];
        {
            let mut v = [seq_v0.as_mut_slice(), seq_v1.as_mut_slice()];
            let mut b = [seq_b0.as_mut_slice(), seq_b1.as_mut_slice()];
            process_audio(
                &[&mix_l, &mix_r],
                &[&r0, &r1],
                sr,
                0.85,
                3.0,
                &token,
                &mut v,
                Some(&mut b),
            )
            .expect("sequential");
        }

        struct OutOfOrderWorkerYield {
            next_id: u32,
            pending: Vec<(u32, Vec<u8>)>,
            dispatched: usize,
        }
        impl AsyncYield for OutOfOrderWorkerYield {
            fn yield_now(&mut self) -> impl std::future::Future<Output = ()> + '_ {
                std::future::ready(())
            }
            fn block_concurrency(&self) -> usize {
                4
            }
            fn submit_block(&mut self, payload: Vec<u8>) -> Option<u32> {
                let id = self.next_id;
                self.next_id += 1;
                self.dispatched += 1;
                self.pending.push((id, payload));
                Some(id)
            }
            fn next_completed_block(
                &mut self,
            ) -> impl std::future::Future<
                Output = Option<(u32, std::result::Result<Vec<u8>, String>)>,
            > + '_ {
                // Pop from the back to deliberately complete blocks out of order.
                let item = self.pending.pop().map(|(id, req)| {
                    let res = cancel_block_wire(&req).map_err(|e| e.to_string());
                    (id, res)
                });
                std::future::ready(item)
            }
        }

        let mut par_v0 = vec![0.0f32; len];
        let mut par_v1 = vec![0.0f32; len];
        let mut par_b0 = vec![0.0f32; len];
        let mut par_b1 = vec![0.0f32; len];
        let mut yielder = OutOfOrderWorkerYield {
            next_id: 1,
            pending: Vec::new(),
            dispatched: 0,
        };
        {
            let mut v = [par_v0.as_mut_slice(), par_v1.as_mut_slice()];
            let mut b = [par_b0.as_mut_slice(), par_b1.as_mut_slice()];
            block_on_ready(process_audio_multi_async(
                &[&mix_l, &mix_r],
                &[&[&r0, &r1]],
                sr,
                0.85,
                3.0,
                &token,
                &mut v,
                Some(&mut b),
                None,
                &mut yielder,
            ))
            .expect("offloaded");
        }
        assert!(
            yielder.dispatched >= 2,
            "expected multi-block worker dispatch, got {}",
            yielder.dispatched
        );
        assert_eq!(seq_v0, par_v0);
        assert_eq!(seq_v1, par_v1);
        assert_eq!(seq_b0, par_b0);
        assert_eq!(seq_b1, par_b1);
    }
}
