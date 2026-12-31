use std::collections::BTreeMap;

use num_complex::Complex32;
use rayon::prelude::*;

use crate::error::{PurivoxError, Result};
use crate::reference_removal::dsp::spectral::{
    log_flux_bands, next_fast_len, plan_c2r_f32, plan_r2c_f32,
};
use crate::shared::progress::CancellationToken;

const RATE_MINIMUM: f64 = 0.88;
const RATE_MAXIMUM: f64 = 1.15;
const COARSE_STEP: f64 = 0.004;
const FINE_STEP: f64 = 0.0005;
const FINE_RADIUS: f64 = 0.006;
const ULTRA_FINE_STEP: f64 = 0.00005;
const ULTRA_FINE_RADIUS: f64 = 0.0005;
const MINIMUM_SCORE: f64 = 0.25;
const MINIMUM_MARGIN: f64 = 1.10;
const MINIMUM_IMPROVEMENT: f64 = 0.04;
const MINIMUM_CHANGE: f64 = 0.002;
const RIVAL_DISTANCE: f64 = 0.01;
const HOP_SECONDS: f64 = 0.04;
const MINIMUM_SECONDS: f64 = 8.0;
const MINIMUM_FRAMES: usize = 8;
const ANCHOR_MAX_SECONDS: f64 = 32.0;
const MAX_ANCHORS: usize = 5;

/// What one tempo-scale search found, and how much it should be trusted.
/// `ratio` is stage seconds per source second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RateEstimate {
    pub ratio: f64,
    pub score: f64,
    pub rival: f64,
    pub improvement: f64,
}

impl RateEstimate {
    /// Whether acting on this estimate is both safe and worth it.
    pub fn reliable(&self) -> bool {
        self.score >= MINIMUM_SCORE
            && self.score >= MINIMUM_MARGIN * self.rival
            && self.improvement >= MINIMUM_IMPROVEMENT
            && (self.ratio - 1.0).abs() >= MINIMUM_CHANGE
    }
}

struct PreparedStage {
    bands: usize,
    length: usize,
    fft_size: usize,
    bins: usize,
    spectra: Vec<Vec<Complex32>>,
    total_cumulative: Vec<f64>,
}

impl PreparedStage {
    fn new(stage: &[f64], bands: usize, length: usize, widest_query: usize) -> Self {
        let min_len = length + widest_query.min(length).saturating_sub(1);
        let fft_size = next_fast_len(min_len.max(2));
        let bins = fft_size / 2 + 1;

        let r2c = plan_r2c_f32(fft_size);
        let mut scratch = r2c.make_scratch_vec();
        let mut buf = vec![0.0f32; fft_size];

        let mut spectra = Vec::with_capacity(bands);
        let mut total_cumulative = vec![0.0f64; length + 1];

        for b in 0..bands {
            let row = &stage[b * length..(b + 1) * length];
            let mut acc = 0.0;
            for (i, &v) in row.iter().enumerate() {
                acc += v * v;
                total_cumulative[i + 1] += acc;
                buf[i] = v as f32;
            }
            buf[length..].fill(0.0);
            let mut spec = vec![Complex32::new(0.0, 0.0); bins];
            let _ = r2c.process_with_scratch(&mut buf, &mut spec, &mut scratch);
            spectra.push(spec);
        }

        Self {
            bands,
            length,
            fft_size,
            bins,
            spectra,
            total_cumulative,
        }
    }
}

fn round5(v: f64) -> f64 {
    (v.clamp(RATE_MINIMUM, RATE_MAXIMUM) * 100_000.0).round() / 100_000.0
}

fn round6(v: f64) -> f64 {
    (v.clamp(RATE_MINIMUM, RATE_MAXIMUM) * 1_000_000.0).round() / 1_000_000.0
}

fn trial_features_into(
    features: &[f64],
    bands: usize,
    frames: usize,
    ratio: f64,
    max_frames: usize,
    query: &mut Vec<f32>,
) -> Option<(usize, f64)> {
    let width = ((frames as f64 * ratio).round() as usize).min(max_frames);
    if width < MINIMUM_FRAMES {
        return None;
    }
    let total = bands * width;
    query.resize(total, 0.0);
    let last = frames - 1;
    let inv_ratio = 1.0 / ratio;
    let mut query_energy = 0.0f64;
    for b in 0..bands {
        let src_row = &features[b * frames..(b + 1) * frames];
        let dst_row = &mut query[b * width..(b + 1) * width];
        for j in 0..width {
            let pos = j as f64 * inv_ratio;
            let lower = (pos.floor() as isize).clamp(0, last as isize) as usize;
            let frac = pos - lower as f64;
            let upper = (lower + 1).min(last);
            let val = src_row[lower] * (1.0 - frac) + src_row[upper] * frac;
            query_energy += val * val;
            dst_row[j] = val as f32;
        }
    }
    Some((width, query_energy))
}

#[allow(clippy::too_many_arguments)]
fn peak_score(
    stage: &PreparedStage,
    query: &[f32],
    width: usize,
    query_energy: f64,
    r2c: &dyn realfft::RealToComplex<f32>,
    c2r: &dyn realfft::ComplexToReal<f32>,
    in_buf: &mut [f32],
    spec_buf: &mut [Complex32],
    acc_spec: &mut [Complex32],
    out_buf: &mut [f32],
    r2c_scratch: &mut [Complex32],
    c2r_scratch: &mut [Complex32],
) -> Option<f64> {
    if width > stage.length || query_energy <= 0.0 {
        return None;
    }
    let out_len = stage.length - width + 1;

    let inv_n = 1.0 / stage.fft_size as f64;
    acc_spec.fill(Complex32::new(0.0, 0.0));

    for b in 0..stage.bands {
        let q_row = &query[b * width..(b + 1) * width];
        for j in 0..width {
            in_buf[j] = q_row[width - 1 - j];
        }
        in_buf[width..].fill(0.0);

        let _ = r2c.process_with_scratch(in_buf, spec_buf, r2c_scratch);
        let s_spec = &stage.spectra[b];
        for k in 0..stage.bins {
            acc_spec[k] += s_spec[k] * spec_buf[k];
        }
    }

    acc_spec[0].im = 0.0;
    acc_spec[stage.bins - 1].im = 0.0;
    let _ = c2r.process_with_scratch(acc_spec, out_buf, c2r_scratch);

    let cum = &stage.total_cumulative;
    let mut peak = f64::NEG_INFINITY;
    for i in 0..out_len {
        let score = out_buf[width - 1 + i] as f64 * inv_n;
        let stage_energy = (cum[i + width] - cum[i]).max(0.0);
        let denom = (stage_energy * query_energy).sqrt() + 1e-12;
        let val = score / denom;
        if val > peak {
            peak = val;
        }
    }
    if peak.is_finite() { Some(peak) } else { None }
}

fn anchor_slices(
    features: &[f64],
    bands: usize,
    frames: usize,
    hay_frames: usize,
    max_stretch: f64,
    fps: f64,
) -> (Vec<Vec<f64>>, usize) {
    let max_by_seconds = (ANCHOR_MAX_SECONDS * fps).round() as usize;
    let lag_budget = if hay_frames < (20.0 * fps).round() as usize {
        0.75
    } else {
        0.65
    };
    let max_by_haystack = ((hay_frames as f64 * lag_budget) / max_stretch).floor() as usize;
    let anchor_frames = frames
        .min(max_by_seconds)
        .min(max_by_haystack.max(MINIMUM_FRAMES));
    if anchor_frames < MINIMUM_FRAMES || frames < anchor_frames {
        return (Vec::new(), 0);
    }

    let max_start = frames - anchor_frames;
    let count = if max_start == 0 {
        1
    } else {
        ((frames as f64 / (anchor_frames as f64 * 0.7)).ceil() as usize).clamp(2, MAX_ANCHORS)
    };

    let mut starts = Vec::with_capacity(count);
    for i in 0..count {
        let pos = if count > 1 {
            (i as f64 * max_start as f64 / (count - 1) as f64).round() as usize
        } else {
            0
        };
        if starts.last().copied() != Some(pos) {
            starts.push(pos);
        }
    }

    let slices = starts
        .into_iter()
        .map(|start| {
            let mut out = vec![0.0f64; bands * anchor_frames];
            for b in 0..bands {
                let src_row = &features[b * frames + start..b * frames + start + anchor_frames];
                let dst_row = &mut out[b * anchor_frames..(b + 1) * anchor_frames];
                dst_row.copy_from_slice(src_row);
            }
            out
        })
        .collect();
    (slices, anchor_frames)
}

fn aggregate_anchor_scores(scores: &mut [f64]) -> Option<f64> {
    if scores.is_empty() {
        return None;
    }
    scores.sort_by(|a, b| b.total_cmp(a));
    let keep = scores.len().min(2);
    let mean = scores[..keep].iter().sum::<f64>() / keep as f64;
    if mean.is_finite() { Some(mean) } else { None }
}

/// Find the tempo ratio between a stage recording and one source using mono proxies at `feature_rate`.
pub fn estimate_rate(
    stage_proxy: &[f64],
    source_proxy: &[f64],
    feature_rate: u32,
    token: &CancellationToken,
) -> Result<Option<RateEstimate>> {
    if feature_rate == 0 {
        return Err(PurivoxError::InvalidArgument(
            "rate estimation needs a positive feature rate".into(),
        ));
    }
    token.check()?;
    let rate_f = feature_rate as f64;
    if (stage_proxy.len() as f64 / rate_f) < MINIMUM_SECONDS
        || (source_proxy.len() as f64 / rate_f) < MINIMUM_SECONDS
    {
        return Ok(None);
    }

    let hop = ((HOP_SECONDS * rate_f).round() as usize).max(1);
    let fps = rate_f / hop as f64;
    let stage_nfft = 512.min(stage_proxy.len());
    let source_nfft = 512.min(source_proxy.len());
    let Some((stage_features, stage_bands, stage_frames)) =
        log_flux_bands(stage_proxy, stage_nfft, hop, 12, 0.0)
    else {
        return Ok(None);
    };
    let Some((source_features, source_bands, source_frames)) =
        log_flux_bands(source_proxy, source_nfft, hop, 12, 0.0)
    else {
        return Ok(None);
    };
    if stage_bands != source_bands {
        return Ok(None);
    }

    // Use the longer signal as the FFT haystack and take multiple bounded anchors from the shorter
    // signal so lag search always spans intros, outros, and internal cuts (never clamping out_len=1).
    let haystack_is_stage = stage_frames >= source_frames;
    let (hay_features, hay_frames, query_features, query_frames, max_stretch) = if haystack_is_stage
    {
        (
            &stage_features,
            stage_frames,
            &source_features,
            source_frames,
            RATE_MAXIMUM,
        )
    } else {
        (
            &source_features,
            source_frames,
            &stage_features,
            stage_frames,
            1.0 / RATE_MINIMUM,
        )
    };

    let (anchors, anchor_frames) = anchor_slices(
        query_features,
        stage_bands,
        query_frames,
        hay_frames,
        max_stretch,
        fps,
    );
    if anchors.is_empty() {
        return Ok(None);
    }

    let widest_query = ((anchor_frames as f64 * max_stretch).ceil() as usize).min(hay_frames);
    let prepared = PreparedStage::new(hay_features, stage_bands, hay_frames, widest_query);

    let r2c = plan_r2c_f32(prepared.fft_size);
    let c2r = plan_c2r_f32(prepared.fft_size);

    let eval_ratios = |ratios: &[f64]| -> Result<Vec<(f64, Option<f64>)>> {
        let results: Vec<(f64, Option<f64>)> = ratios
            .par_iter()
            .map_init(
                || {
                    (
                        vec![0.0f32; prepared.fft_size],
                        vec![Complex32::new(0.0, 0.0); prepared.bins],
                        vec![Complex32::new(0.0, 0.0); prepared.bins],
                        vec![0.0f32; prepared.fft_size],
                        r2c.make_scratch_vec(),
                        c2r.make_scratch_vec(),
                        Vec::with_capacity(stage_bands * widest_query),
                        Vec::with_capacity(anchors.len()),
                    )
                },
                |(in_buf, spec_buf, acc_spec, out_buf, r2c_s, c2r_s, query_buf, anchor_scores),
                 &ratio| {
                    if token.is_cancelled() {
                        return (ratio, None);
                    }
                    let stretch = if haystack_is_stage {
                        ratio
                    } else {
                        1.0 / ratio
                    };
                    anchor_scores.clear();
                    for anchor in &anchors {
                        if let Some((w, q_energy)) = trial_features_into(
                            anchor,
                            stage_bands,
                            anchor_frames,
                            stretch,
                            hay_frames,
                            query_buf,
                        ) && let Some(p) = peak_score(
                            &prepared,
                            query_buf,
                            w,
                            q_energy,
                            r2c.as_ref(),
                            c2r.as_ref(),
                            in_buf,
                            spec_buf,
                            acc_spec,
                            out_buf,
                            r2c_s,
                            c2r_s,
                        ) {
                            anchor_scores.push(p);
                        }
                    }
                    (ratio, aggregate_anchor_scores(anchor_scores))
                },
            )
            .collect();
        token.check()?;
        Ok(results)
    };

    // Evaluate unit speed (1.0) first: if normalized correlation is already above
    // `1.0 - MINIMUM_IMPROVEMENT`, no stretched ratio can possibly achieve the required
    // improvement margin, so we short-circuit the full grid search.
    let baseline_res = eval_ratios(&[1.0])?;
    let Some(baseline) = baseline_res.first().and_then(|&(_, p)| p) else {
        return Ok(None);
    };
    if baseline > 1.0 - MINIMUM_IMPROVEMENT {
        return Ok(Some(RateEstimate {
            ratio: 1.0,
            score: baseline,
            rival: 0.0,
            improvement: 0.0,
        }));
    }

    // Build coarse grid (excluding 1.0, already evaluated).
    let steps = ((RATE_MAXIMUM - RATE_MINIMUM) / COARSE_STEP).round() as usize;
    let mut coarse_ratios = Vec::with_capacity(steps + 1);
    for idx in 0..=steps {
        let r = round5(RATE_MINIMUM + idx as f64 * COARSE_STEP);
        if (r - 1.0).abs() > 1e-9 {
            coarse_ratios.push(r);
        }
    }

    let coarse_results = eval_ratios(&coarse_ratios)?;
    let mut scores: BTreeMap<i64, (f64, f64)> = BTreeMap::new();
    scores.insert(100_000, (1.0, baseline));
    for (r, peak) in coarse_results {
        if let Some(p) = peak {
            let key = (r * 100_000.0).round() as i64;
            scores.insert(key, (r, p));
        }
    }

    let mut best_ratio = 1.0;
    let mut best_score = baseline;
    for &(r, p) in scores.values() {
        if p > best_score {
            best_ratio = r;
            best_score = p;
        }
    }
    if best_score < MINIMUM_SCORE {
        return Ok(None);
    }

    // Fine grid around best_ratio.
    let fine_steps = (2.0 * FINE_RADIUS / FINE_STEP).round() as usize;
    let mut fine_ratios = Vec::with_capacity(fine_steps + 1);
    for idx in 0..=fine_steps {
        let r = round5(best_ratio - FINE_RADIUS + idx as f64 * FINE_STEP);
        let key = (r * 100_000.0).round() as i64;
        if !scores.contains_key(&key) {
            fine_ratios.push(r);
        }
    }

    let fine_results = eval_ratios(&fine_ratios)?;
    for (r, peak) in fine_results {
        if let Some(p) = peak {
            let key = (r * 100_000.0).round() as i64;
            scores.insert(key, (r, p));
            if p > best_score {
                best_ratio = r;
                best_score = p;
            }
        }
    }

    // Ultra-fine zoom pass + 3-point parabolic refinement around the peak.
    let ultra_steps = (2.0 * ULTRA_FINE_RADIUS / ULTRA_FINE_STEP).round() as usize;
    let mut ultra_ratios = Vec::with_capacity(ultra_steps + 1);
    for idx in 0..=ultra_steps {
        let r = round6(best_ratio - ULTRA_FINE_RADIUS + idx as f64 * ULTRA_FINE_STEP);
        ultra_ratios.push(r);
    }
    let ultra_results = eval_ratios(&ultra_ratios)?;
    let mut ultra_pairs: Vec<(f64, f64)> = Vec::with_capacity(ultra_results.len());
    for (r, peak) in ultra_results {
        if let Some(p) = peak {
            ultra_pairs.push((r, p));
        }
    }
    ultra_pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    if let Some((peak_idx, &(peak_r, peak_p))) = ultra_pairs
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.1.total_cmp(&b.1.1))
        && peak_p >= best_score
    {
        best_score = peak_p;
        best_ratio = peak_r;
        if peak_idx > 0 && peak_idx + 1 < ultra_pairs.len() {
            let (r_l, p_l) = ultra_pairs[peak_idx - 1];
            let (r_r, p_r) = ultra_pairs[peak_idx + 1];
            let denom = p_l - 2.0 * peak_p + p_r;
            if denom.abs() > 1e-12 && denom < 0.0 {
                let delta = (0.5 * (p_l - p_r) / denom).clamp(-1.0, 1.0);
                let step = 0.5 * (r_r - r_l);
                best_ratio = round6(peak_r + delta * step);
            }
        }
    }

    let rival = scores
        .values()
        .filter(|&&(r, _)| (r - best_ratio).abs() > RIVAL_DISTANCE)
        .map(|&(_, p)| p)
        .fold(0.0f64, f64::max);

    Ok(Some(RateEstimate {
        ratio: best_ratio,
        score: best_score,
        rival,
        improvement: best_score - baseline,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic percussion-like broadband signal with distinct rhythmic events
    /// so log-flux bands have rich, non-periodic structure.
    fn synthetic_track(seconds: f64, rate: u32) -> Vec<f64> {
        let len = (seconds * rate as f64).round() as usize;
        let mut out = vec![0.0f64; len];
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next_u64 = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            state
        };
        let mut t = 0usize;
        while t < len {
            let gap = ((0.18 + (next_u64() % 1000) as f64 / 2500.0) * rate as f64) as usize;
            let dur = ((0.06 + (next_u64() % 500) as f64 / 5000.0) * rate as f64) as usize;
            let amp = 0.3 + (next_u64() % 700) as f64 / 1000.0;
            for i in 0..dur.min(len.saturating_sub(t)) {
                let env = (-(i as f64) / (0.02 * rate as f64)).exp();
                let noise = ((next_u64() >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0;
                out[t + i] += amp * env * noise;
            }
            t += gap.max(1);
        }
        out
    }

    fn linear_resample(input: &[f64], ratio: f64) -> Vec<f64> {
        let out_len = (input.len() as f64 * ratio).round() as usize;
        let last = input.len().saturating_sub(1);
        (0..out_len)
            .map(|i| {
                let pos = i as f64 / ratio;
                let lo = (pos.floor() as usize).min(last);
                let hi = (lo + 1).min(last);
                let frac = pos - lo as f64;
                input[lo] * (1.0 - frac) + input[hi] * frac
            })
            .collect()
    }

    #[test]
    fn longer_source_with_lead_in_and_cut_does_not_trigger_bogus_stretch() {
        let rate = 4_000;
        let source = synthetic_track(90.0, rate);
        // Stage has 2.5s silence lead-in, first 40s of source, then skips 20s and plays last 30s.
        let mut stage = vec![0.0f64; (2.5 * rate as f64) as usize];
        stage.extend_from_slice(&source[..(40.0 * rate as f64) as usize]);
        stage.extend_from_slice(&source[(60.0 * rate as f64) as usize..]);

        let est = estimate_rate(&stage, &source, rate, &CancellationToken::new())
            .expect("estimate_rate ok");
        if let Some(e) = est {
            assert!(
                !e.reliable(),
                "expected no reliable tempo stretch for 1.0x cut stage, got {:?}",
                e
            );
        }
    }

    #[test]
    fn cut_stage_with_real_tempo_change_is_detected() {
        let rate = 4_000;
        let source = synthetic_track(90.0, rate);
        let mut raw_stage = vec![0.0f64; (2.0 * rate as f64) as usize];
        raw_stage.extend_from_slice(&source[..(40.0 * rate as f64) as usize]);
        raw_stage.extend_from_slice(&source[(60.0 * rate as f64) as usize..]);
        let stage = linear_resample(&raw_stage, 1.03);

        let est = estimate_rate(&stage, &source, rate, &CancellationToken::new())
            .expect("estimate_rate ok")
            .expect("should detect tempo change");
        assert!(est.reliable(), "expected reliable estimate, got {:?}", est);
        assert!(
            (est.ratio - 1.03).abs() < 0.003,
            "expected ratio near 1.03, got {:?}",
            est
        );
    }

    #[test]
    fn stage_longer_than_source_with_slower_tempo_is_detected() {
        let rate = 4_000;
        let source = synthetic_track(45.0, rate);
        let stretched = linear_resample(&source, 0.96);
        let mut stage = vec![0.0f64; (15.0 * rate as f64) as usize];
        stage.extend_from_slice(&stretched);
        stage.extend(vec![0.0f64; (15.0 * rate as f64) as usize]);

        let est = estimate_rate(&stage, &source, rate, &CancellationToken::new())
            .expect("estimate_rate ok")
            .expect("should detect tempo change");
        assert!(est.reliable(), "expected reliable estimate, got {:?}", est);
        assert!(
            (est.ratio - 0.96).abs() < 0.003,
            "expected ratio near 0.96, got {:?}",
            est
        );
    }
}
