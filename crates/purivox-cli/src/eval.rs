use std::f64::consts::PI;
use std::time::Instant;

use purivox_dsp::reference_removal::{align_audio, process_audio, process_audio_multi};
use purivox_dsp::shared::CancellationToken;

use crate::exit_code_for_error;
use crate::rng::Rng;

const SR: u32 = 16_000;

fn synth_music(rng: &mut Rng, len: usize, sr: u32, tones: &[f64]) -> Vec<f32> {
    let mut out = vec![0.0f64; len];
    let phases: Vec<f64> = tones.iter().map(|_| rng.uniform() * 2.0 * PI).collect();
    let scale = 0.6 / tones.len() as f64;
    for (i, slot) in out.iter_mut().enumerate() {
        let t = i as f64 / sr as f64;
        let mut s = 0.0;
        for (&f, &p) in tones.iter().zip(phases.iter()) {
            s += scale * (2.0 * PI * f * t + p).sin();
        }
        *slot = 0.7 * s;
    }
    let noise: Vec<f64> = (0..len).map(|_| rng.normal()).collect();
    for i in 0..len {
        let mut avg = 0.0;
        for k in 0..4 {
            avg += noise[i.saturating_sub(k)];
        }
        out[i] += 0.25 * (avg * 0.25);
    }
    out.into_iter().map(|v| v as f32).collect()
}

fn convolve_trunc(sig: &[f32], ir: &[f32]) -> Vec<f32> {
    let n = sig.len();
    let m = ir.len();
    let mut out = vec![0.0f32; n];
    for i in 0..n {
        let kmax = m.min(i + 1);
        let mut acc = 0.0f32;
        for k in 0..kmax {
            acc += sig[i - k] * ir[k];
        }
        out[i] = acc;
    }
    out
}

fn room_ir(rng: &mut Rng, rt60_ms: f64, sr: u32) -> Vec<f32> {
    let len = ((sr as f64 * rt60_ms / 1000.0) as usize).max(1);
    let mut ir = vec![0.0f64; len];
    let denom = (len.saturating_sub(1)).max(1) as f64;
    for (i, slot) in ir.iter_mut().enumerate() {
        let decay = (-6.9078 * i as f64 / denom).exp();
        *slot = rng.normal() * decay;
    }
    ir[0] += 1.0;
    let norm = ir.iter().map(|&v| v * v).sum::<f64>().sqrt().max(1e-12);
    ir.into_iter().map(|v| (v / norm) as f32).collect()
}

fn corr(a: &[f32], b: &[f32]) -> f64 {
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

fn rms(a: &[f32]) -> f64 {
    let s: f64 = a.iter().map(|&v| (v as f64) * (v as f64)).sum();
    (s / a.len().max(1) as f64).sqrt()
}

#[inline]
fn sinc_kaiser(x: f64) -> f64 {
    let r = 12.0f64;
    if x.abs() >= r {
        return 0.0;
    }
    let s = if x.abs() < 1e-12 {
        1.0
    } else {
        let px = PI * x;
        px.sin() / px
    };
    let u = x / r;
    let w = 0.54 + 0.46 * (PI * u).cos();
    s * w
}

fn shift_fractional(sig: &[f32], delay: f64) -> Vec<f32> {
    let n = sig.len();
    let mut out = vec![0.0f32; n];
    for (i, slot) in out.iter_mut().enumerate() {
        let src = i as f64 - delay;
        if src < 0.0 || src >= (n - 1) as f64 {
            continue;
        }
        let center = src.floor() as isize;
        let mut num = 0.0f64;
        let mut den = 0.0f64;
        for off in -11isize..=12 {
            let pos = center + off;
            if pos >= 0 && (pos as usize) < n {
                let w = sinc_kaiser(src - pos as f64);
                num += sig[pos as usize] as f64 * w;
                den += w;
            }
        }
        *slot = if den.abs() > 1e-12 {
            (num / den) as f32
        } else {
            0.0
        };
    }
    out
}

fn warp_drift(sig: &[f32], offset: f64, ppm: f64) -> Vec<f32> {
    let n = sig.len();
    let drift = ppm * 1e-6;
    let mut out = vec![0.0f32; n];
    for (i, slot) in out.iter_mut().enumerate() {
        let lag = offset + drift * i as f64;
        let src = i as f64 - lag;
        if src < 0.0 || src >= (n - 1) as f64 {
            continue;
        }
        let center = src.floor() as isize;
        let mut num = 0.0f64;
        let mut den = 0.0f64;
        for off in -11isize..=12 {
            let pos = center + off;
            if pos >= 0 && (pos as usize) < n {
                let w = sinc_kaiser(src - pos as f64);
                num += sig[pos as usize] as f64 * w;
                den += w;
            }
        }
        *slot = if den.abs() > 1e-12 {
            (num / den) as f32
        } else {
            0.0
        };
    }
    out
}

fn subsample_residual_samples(aligned: &[f32], truth: &[f32], start: usize, end: usize) -> f64 {
    let seg_a = &aligned[start..end];
    let eval_tau = |tau: f64| -> f64 {
        let mut dot = 0.0f64;
        let mut na = 0.0f64;
        let mut nb = 0.0f64;
        for (idx, &av) in seg_a.iter().enumerate() {
            let i = start + idx;
            let src = i as f64 - tau;
            let center = src.floor() as isize;
            let mut tv = 0.0f64;
            let mut den = 0.0f64;
            for off in -7isize..=8 {
                let pos = center + off;
                if pos >= 0 && (pos as usize) < truth.len() {
                    let w = sinc_kaiser(src - pos as f64);
                    tv += truth[pos as usize] as f64 * w;
                    den += w;
                }
            }
            if den.abs() > 1e-12 {
                tv /= den;
            }
            let af = av as f64;
            dot += af * tv;
            na += af * af;
            nb += tv * tv;
        }
        dot / ((na * nb).sqrt() + 1e-20)
    };

    let mut best_d = 0isize;
    let mut best_c = f64::NEG_INFINITY;
    for d in -4isize..=4 {
        let c = eval_tau(d as f64);
        if c > best_c {
            best_c = c;
            best_d = d;
        }
    }
    let phi = 0.5 * (5.0f64.sqrt() - 1.0);
    let mut lo = (best_d - 1) as f64;
    let mut hi = (best_d + 1) as f64;
    let mut x1 = hi - phi * (hi - lo);
    let mut x2 = lo + phi * (hi - lo);
    let mut f1 = eval_tau(x1);
    let mut f2 = eval_tau(x2);
    for _ in 0..24 {
        if f1 < f2 {
            lo = x1;
            x1 = x2;
            f1 = f2;
            x2 = lo + phi * (hi - lo);
            f2 = eval_tau(x2);
        } else {
            hi = x2;
            x2 = x1;
            f2 = f1;
            x1 = hi - phi * (hi - lo);
            f1 = eval_tau(x1);
        }
    }
    0.5 * (lo + hi)
}

pub fn run_eval(strength_pct: u32, sigma: u32, token: &CancellationToken) -> i32 {
    let strength = (strength_pct as f32 / 100.0).clamp(0.0, 1.0);
    let sigma_f = sigma as f32;
    let t0 = Instant::now();

    let sigma_label = if sigma == 0 {
        "auto".to_string()
    } else {
        sigma.to_string()
    };
    println!("=== Purivox Rust DSP Eval (strength={strength_pct}%, sigma={sigma_label}) ===");
    let trim = (SR as usize) / 4;

    // 1. Room scenes (25ms, 60ms, 250ms)
    for &rt60_ms in &[25.0f64, 60.0, 250.0] {
        if token.is_cancelled() {
            return 130;
        }
        let mut rng = Rng::new(rt60_ms as u64 + 1000);
        let len = (SR as usize) * 6;
        let mut r0 = synth_music(&mut rng, len, SR, &[110.0, 220.0, 330.0, 660.0]);
        let mut r1 = synth_music(&mut rng, len, SR, &[98.0, 196.0, 294.0, 588.0]);
        let peak = r0
            .iter()
            .chain(r1.iter())
            .map(|v| v.abs())
            .fold(0.0f32, f32::max)
            .max(1e-6);
        let scale = 0.25 / peak;
        for v in &mut r0 {
            *v *= scale;
        }
        for v in &mut r1 {
            *v *= scale;
        }

        let ir00 = room_ir(&mut rng, rt60_ms, SR);
        let ir01 = room_ir(&mut rng, rt60_ms, SR);
        let ir10 = room_ir(&mut rng, rt60_ms, SR);
        let ir11 = room_ir(&mut rng, rt60_ms, SR);
        let c00 = convolve_trunc(&r0, &ir00);
        let c01 = convolve_trunc(&r1, &ir01);
        let c10 = convolve_trunc(&r0, &ir10);
        let c11 = convolve_trunc(&r1, &ir11);
        let center = synth_music(&mut rng, len, SR, &[431.0, 862.0, 1293.0]);

        let mut acc0 = vec![0.0f32; len];
        let mut live0 = vec![0.0f32; len];
        let mut mix0 = vec![0.0f32; len];
        let mut mix1 = vec![0.0f32; len];
        for i in 0..len {
            let a0 = 0.85 * c00[i] + 0.30 * c01[i];
            let a1 = -0.22 * c10[i] + 0.78 * c11[i];
            let l0 = 0.30 * center[i];
            let l1 = 0.28 * center[i];
            acc0[i] = a0;
            live0[i] = l0;
            mix0[i] = l0 + a0;
            mix1[i] = l1 + a1;
        }

        let mut out0 = vec![0.0f32; len];
        let mut out1 = vec![0.0f32; len];
        let mut bkg0 = vec![0.0f32; len];
        let mut bkg1 = vec![0.0f32; len];
        {
            let mut out_s: [&mut [f32]; 2] = [&mut out0, &mut out1];
            let mut bkg_s: [&mut [f32]; 2] = [&mut bkg0, &mut bkg1];
            if let Err(e) = process_audio(
                &[&mix0, &mix1],
                &[&r0, &r1],
                SR,
                strength,
                sigma_f,
                token,
                &mut out_s,
                Some(&mut bkg_s),
            ) {
                eprintln!("eval failed on room_{rt60_ms:.0}ms: {e}");
                return i32::from(exit_code_for_error(&e));
            }
        }
        let err: Vec<f32> = out0[trim..len - trim]
            .iter()
            .zip(live0[trim..len - trim].iter())
            .map(|(&o, &l)| o - l)
            .collect();
        let depth_db = 20.0 * (rms(&acc0[trim..len - trim]) / (rms(&err) + 1e-12)).log10();
        let fidelity = corr(&out0[trim..len - trim], &live0[trim..len - trim]);
        println!(
            "  {:<26} depth_db={depth_db:7.2}  fidelity={fidelity:.4}",
            format!("room_{:.0}ms", rt60_ms)
        );
    }

    // 2. Dry phase-correlated stereo + hot playback (+12 dB)
    for (name, gain) in [
        ("phase_correlated_stereo", 1.0f32),
        ("hot_playback_12db", 4.0f32),
    ] {
        if token.is_cancelled() {
            return 130;
        }
        let mut rng = Rng::new(42);
        let len = (SR as usize) * 6;
        let r0 = synth_music(&mut rng, len, SR, &[110.0, 220.0, 330.0, 660.0]);
        let r1 = synth_music(&mut rng, len, SR, &[98.0, 196.0, 294.0, 588.0]);
        let center = synth_music(&mut rng, len, SR, &[431.0, 862.0, 1293.0]);
        let mut acc0 = vec![0.0f32; len];
        let mut live0 = vec![0.0f32; len];
        let mut mix0 = vec![0.0f32; len];
        let mut mix1 = vec![0.0f32; len];
        for i in 0..len {
            let a0 = gain * (0.85 * r0[i] + 0.30 * r1[i]);
            let a1 = gain * (-0.22 * r0[i] + 0.78 * r1[i]);
            let l0 = gain * 0.30 * center[i];
            let l1 = gain * 0.28 * center[i];
            acc0[i] = a0;
            live0[i] = l0;
            mix0[i] = l0 + a0;
            mix1[i] = l1 + a1;
        }
        let mut out0 = vec![0.0f32; len];
        let mut out1 = vec![0.0f32; len];
        {
            let mut out_s: [&mut [f32]; 2] = [&mut out0, &mut out1];
            if let Err(e) = process_audio(
                &[&mix0, &mix1],
                &[&r0, &r1],
                SR,
                strength,
                sigma_f,
                token,
                &mut out_s,
                None,
            ) {
                eprintln!("eval failed on {name}: {e}");
                return i32::from(exit_code_for_error(&e));
            }
        }
        let err: Vec<f32> = out0[trim..len - trim]
            .iter()
            .zip(live0[trim..len - trim].iter())
            .map(|(&o, &l)| o - l)
            .collect();
        let depth_db = 20.0 * (rms(&acc0[trim..len - trim]) / (rms(&err) + 1e-12)).log10();
        let fidelity = corr(&out0[trim..len - trim], &live0[trim..len - trim]);
        println!("  {name:<26} depth_db={depth_db:7.2}  fidelity={fidelity:.4}");
    }

    // 3. Unrelated reference bypass
    {
        if token.is_cancelled() {
            return 130;
        }
        let mut rng = Rng::new(131);
        let len = (SR as usize) * 4;
        let m0: Vec<f32> = (0..len).map(|_| (0.1 * rng.normal()) as f32).collect();
        let m1: Vec<f32> = (0..len).map(|_| (0.1 * rng.normal()) as f32).collect();
        let u0: Vec<f32> = (0..len).map(|_| (0.1 * rng.normal()) as f32).collect();
        let u1: Vec<f32> = (0..len).map(|_| (0.1 * rng.normal()) as f32).collect();
        let mut out0 = vec![0.0f32; len];
        let mut out1 = vec![0.0f32; len];
        {
            let mut out_s: [&mut [f32]; 2] = [&mut out0, &mut out1];
            if let Err(e) = process_audio(
                &[&m0, &m1],
                &[&u0, &u1],
                SR,
                strength,
                sigma_f,
                token,
                &mut out_s,
                None,
            ) {
                eprintln!("eval failed on unrelated_reference: {e}");
                return i32::from(exit_code_for_error(&e));
            }
        }
        let preserved = corr(&out0[trim..len - trim], &m0[trim..len - trim]);
        println!("  {:<26} preserved={preserved:.6}", "unrelated_reference");
    }

    // 4. Drift alignment (50 ms shift)
    {
        if token.is_cancelled() {
            return 130;
        }
        let mut rng = Rng::new(99);
        let len = (SR as usize) * 8;
        let r0 = synth_music(&mut rng, len, SR, &[110.0, 220.0, 330.0]);
        let r1 = synth_music(&mut rng, len, SR, &[123.0, 246.0, 369.0]);
        let shift = 800usize;
        let mut m0 = vec![0.0f32; len];
        let mut m1 = vec![0.0f32; len];
        for i in shift..len {
            m0[i] = 0.8 * r0[i - shift];
            m1[i] = 0.8 * r1[i - shift];
        }
        match align_audio(&[&m0, &m1], &[&r0, &r1], SR, token, false) {
            Ok(aligned) => {
                let c = corr(&aligned[0][shift..len - 200], &m0[shift..len - 200]);
                println!("  {:<26} align_corr={c:.6}", "offset_50ms_align");
            }
            Err(e) => {
                eprintln!("eval failed on offset_50ms_align: {e}");
                return i32::from(exit_code_for_error(&e));
            }
        }
    }

    // 5. Fractional sub-sample delay alignment at 44.1 kHz
    {
        if token.is_cancelled() {
            return 130;
        }
        let sr44 = 44_100u32;
        let len = (sr44 as usize) * 6;
        let mut rng = Rng::new(701);
        let r0 = synth_music(&mut rng, len, sr44, &[110.0, 220.0, 330.0, 660.0, 1320.0]);
        let r1 = synth_music(&mut rng, len, sr44, &[98.0, 196.0, 294.0, 588.0, 1176.0]);
        let live_raw = synth_music(&mut rng, len, sr44, &[431.0, 862.0, 1293.0]);
        let delay = 137.375f64;
        let acc0 = shift_fractional(&r0, delay);
        let acc1 = shift_fractional(&r1, delay);
        let mut m0 = vec![0.0f32; len];
        let mut m1 = vec![0.0f32; len];
        for i in 0..len {
            m0[i] = 0.85 * acc0[i] + 0.25 * live_raw[i];
            m1[i] = 0.80 * acc1[i] + 0.25 * live_raw[i];
        }
        match align_audio(&[&m0, &m1], &[&r0, &r1], sr44, token, false) {
            Ok(aligned) => {
                let s0 = (sr44 as usize) / 2;
                let e0 = len - (sr44 as usize) / 2;
                let mut acc0_scaled = vec![0.0f32; len];
                for i in 0..len {
                    acc0_scaled[i] = 0.85 * acc0[i];
                }
                let c = corr(&aligned[0][s0..e0], &acc0_scaled[s0..e0]);
                let err_samples = subsample_residual_samples(
                    &aligned[0],
                    &acc0_scaled,
                    sr44 as usize,
                    sr44 as usize + 8192,
                )
                .abs();
                println!(
                    "  {:<26} align_corr={c:.6}  err_samples={err_samples:.4}",
                    "frac_delay_44k_align"
                );
            }
            Err(e) => {
                eprintln!("eval failed on frac_delay_44k_align: {e}");
                return i32::from(exit_code_for_error(&e));
            }
        }
    }

    // 6. Linear clock drift (200 ppm + 40 ms offset) alignment + cancellation at 44.1 kHz
    {
        if token.is_cancelled() {
            return 130;
        }
        let sr44 = 44_100u32;
        let len = (sr44 as usize) * 8;
        let mut rng = Rng::new(802);
        let r0 = synth_music(&mut rng, len, sr44, &[110.0, 220.0, 330.0, 660.0]);
        let r1 = synth_music(&mut rng, len, sr44, &[98.0, 196.0, 294.0, 588.0]);
        let live_raw = synth_music(&mut rng, len, sr44, &[431.0, 862.0, 1293.0]);
        let offset = 1764.0f64;
        let acc0 = warp_drift(&r0, offset, 200.0);
        let acc1 = warp_drift(&r1, offset, 200.0);
        let mut m0 = vec![0.0f32; len];
        let mut m1 = vec![0.0f32; len];
        let mut l0 = vec![0.0f32; len];
        for i in 0..len {
            let lv = 0.25 * live_raw[i];
            l0[i] = lv;
            m0[i] = 0.85 * acc0[i] + lv;
            m1[i] = 0.80 * acc1[i] + lv;
        }
        match align_audio(&[&m0, &m1], &[&r0, &r1], sr44, token, false) {
            Ok(aligned) => {
                let s0 = (sr44 as usize) / 2;
                let e0 = len - (sr44 as usize) / 2;
                let mut acc0_scaled = vec![0.0f32; len];
                for i in 0..len {
                    acc0_scaled[i] = 0.85 * acc0[i];
                }
                let ac = corr(&aligned[0][s0..e0], &acc0_scaled[s0..e0]);
                let mut out0 = vec![0.0f32; len];
                let mut out1 = vec![0.0f32; len];
                let mut out_s: [&mut [f32]; 2] = [&mut out0, &mut out1];
                if let Err(e) = process_audio(
                    &[&m0, &m1],
                    &[&aligned[0], &aligned[1]],
                    sr44,
                    strength,
                    sigma_f,
                    token,
                    &mut out_s,
                    None,
                ) {
                    eprintln!("eval failed on drift_200ppm_44k_align cancel: {e}");
                    return i32::from(exit_code_for_error(&e));
                }
                let err: Vec<f32> = out0[s0..e0]
                    .iter()
                    .zip(l0[s0..e0].iter())
                    .map(|(&o, &l)| o - l)
                    .collect();
                let depth_db = 20.0 * (rms(&acc0_scaled[s0..e0]) / (rms(&err) + 1e-12)).log10();
                let fidelity = corr(&out0[s0..e0], &l0[s0..e0]);
                println!(
                    "  {:<26} align_corr={ac:.6}  depth_db={depth_db:6.2}  fidelity={fidelity:.4}",
                    "drift_200ppm_44k_align"
                );
            }
            Err(e) => {
                eprintln!("eval failed on drift_200ppm_44k_align: {e}");
                return i32::from(exit_code_for_error(&e));
            }
        }
    }

    // 7. Sudden channel step change (mic/PA move at midpoint of a 12 s clip)
    {
        if token.is_cancelled() {
            return 130;
        }
        let mut rng = Rng::new(903);
        let len = (SR as usize) * 12;
        let mid = len / 2;
        let r0 = synth_music(&mut rng, len, SR, &[110.0, 220.0, 440.0, 880.0, 1760.0]);
        let r1 = synth_music(&mut rng, len, SR, &[98.0, 196.0, 392.0, 784.0, 1568.0]);
        let center = synth_music(&mut rng, len, SR, &[431.0, 862.0, 1293.0]);
        let mut acc0 = vec![0.0f32; len];
        let mut live0 = vec![0.0f32; len];
        let mut mix0 = vec![0.0f32; len];
        let mut mix1 = vec![0.0f32; len];
        for i in 0..len {
            let (a0, a1) = if i < mid {
                (0.85 * r0[i] + 0.30 * r1[i], -0.22 * r0[i] + 0.78 * r1[i])
            } else {
                // Polarity flip + pan shift simulating sudden mic/PA change.
                (-0.45 * r0[i] + 0.75 * r1[i], 0.65 * r0[i] - 0.35 * r1[i])
            };
            let l0 = 0.25 * center[i];
            let l1 = 0.25 * center[i];
            acc0[i] = a0;
            live0[i] = l0;
            mix0[i] = l0 + a0;
            mix1[i] = l1 + a1;
        }
        let mut out0 = vec![0.0f32; len];
        let mut out1 = vec![0.0f32; len];
        let mut out_s: [&mut [f32]; 2] = [&mut out0, &mut out1];
        if let Err(e) = process_audio(
            &[&mix0, &mix1],
            &[&r0, &r1],
            SR,
            strength,
            sigma_f,
            token,
            &mut out_s,
            None,
        ) {
            eprintln!("eval failed on channel_step_change: {e}");
            return i32::from(exit_code_for_error(&e));
        }
        let err: Vec<f32> = out0[trim..len - trim]
            .iter()
            .zip(live0[trim..len - trim].iter())
            .map(|(&o, &l)| o - l)
            .collect();
        let depth_db = 20.0 * (rms(&acc0[trim..len - trim]) / (rms(&err) + 1e-12)).log10();
        let fidelity = corr(&out0[trim..len - trim], &live0[trim..len - trim]);
        println!(
            "  {:<26} depth_db={depth_db:7.2}  fidelity={fidelity:.4}",
            "channel_step_change"
        );
    }

    // 8. Handheld delay wobble (±0.35 ms @ 0.2 Hz at 44.1 kHz, stressing high-freq tracking)
    {
        if token.is_cancelled() {
            return 130;
        }
        let sr44 = 44_100u32;
        let len = (sr44 as usize) * 10;
        let mut rng = Rng::new(904);
        let r0 = synth_music(&mut rng, len, sr44, &[110.0, 440.0, 1760.0, 5000.0]);
        let r1 = synth_music(&mut rng, len, sr44, &[98.0, 392.0, 1568.0, 4500.0]);
        let center = synth_music(&mut rng, len, sr44, &[431.0, 862.0, 1293.0]);
        let amp_samples = 0.00035 * sr44 as f64;
        let mut acc0 = vec![0.0f32; len];
        let mut acc1 = vec![0.0f32; len];
        for i in 0..len {
            let t = i as f64 / sr44 as f64;
            let d = amp_samples * (2.0 * std::f64::consts::PI * 0.2 * t).sin();
            let pos = (i as f64 - d).clamp(0.0, (len - 2) as f64);
            let idx = pos.floor() as usize;
            let frac = (pos - idx as f64) as f32;
            acc0[i] = r0[idx] * (1.0 - frac) + r0[idx + 1] * frac;
            acc1[i] = r1[idx] * (1.0 - frac) + r1[idx + 1] * frac;
        }
        let mut mix0 = vec![0.0f32; len];
        let mut mix1 = vec![0.0f32; len];
        let mut live0 = vec![0.0f32; len];
        for i in 0..len {
            let l0 = 0.25 * center[i];
            live0[i] = l0;
            mix0[i] = l0 + 0.85 * acc0[i];
            mix1[i] = l0 + 0.80 * acc1[i];
        }
        let mut out0 = vec![0.0f32; len];
        let mut out1 = vec![0.0f32; len];
        let mut out_s: [&mut [f32]; 2] = [&mut out0, &mut out1];
        if let Err(e) = process_audio(
            &[&mix0, &mix1],
            &[&r0, &r1],
            sr44,
            strength,
            sigma_f,
            token,
            &mut out_s,
            None,
        ) {
            eprintln!("eval failed on delay_wobble_handheld: {e}");
            return i32::from(exit_code_for_error(&e));
        }
        let s0 = (sr44 as usize) / 2;
        let e0 = len - s0;
        let err: Vec<f32> = out0[s0..e0]
            .iter()
            .zip(live0[s0..e0].iter())
            .map(|(&o, &l)| o - l)
            .collect();
        let depth_db = 20.0 * (0.85 * rms(&acc0[s0..e0]) / (rms(&err) + 1e-12)).log10();
        let fidelity = corr(&out0[s0..e0], &live0[s0..e0]);
        println!(
            "  {:<26} depth_db={depth_db:7.2}  fidelity={fidelity:.4}",
            "delay_wobble_handheld"
        );
    }

    // 9. Loud live vocal burst on stationary channel (checks Kish N_eff & slow preference)
    {
        if token.is_cancelled() {
            return 130;
        }
        let mut rng = Rng::new(905);
        let len = (SR as usize) * 10;
        let r0 = synth_music(&mut rng, len, SR, &[110.0, 220.0, 330.0, 660.0]);
        let r1 = synth_music(&mut rng, len, SR, &[98.0, 196.0, 294.0, 588.0]);
        let center = synth_music(&mut rng, len, SR, &[431.0, 862.0, 1293.0]);
        let b0 = (SR as usize) * 4;
        let b1 = (SR as usize) * 6;
        let mut acc0 = vec![0.0f32; len];
        let mut live0 = vec![0.0f32; len];
        let mut mix0 = vec![0.0f32; len];
        let mut mix1 = vec![0.0f32; len];
        for i in 0..len {
            let a0 = 0.85 * r0[i] + 0.30 * r1[i];
            let a1 = -0.22 * r0[i] + 0.78 * r1[i];
            let env = if i >= b0 && i < b1 { 2.5 } else { 0.05 };
            let l0 = env * center[i];
            acc0[i] = a0;
            live0[i] = l0;
            mix0[i] = l0 + a0;
            mix1[i] = l0 + a1;
        }
        let mut out0 = vec![0.0f32; len];
        let mut out1 = vec![0.0f32; len];
        let mut out_s: [&mut [f32]; 2] = [&mut out0, &mut out1];
        if let Err(e) = process_audio(
            &[&mix0, &mix1],
            &[&r0, &r1],
            SR,
            strength,
            sigma_f,
            token,
            &mut out_s,
            None,
        ) {
            eprintln!("eval failed on burst_vocal_stationary: {e}");
            return i32::from(exit_code_for_error(&e));
        }
        let err: Vec<f32> = out0[b0..b1]
            .iter()
            .zip(live0[b0..b1].iter())
            .map(|(&o, &l)| o - l)
            .collect();
        let depth_db = 20.0 * (rms(&acc0[b0..b1]) / (rms(&err) + 1e-12)).log10();
        let fidelity = corr(&out0[b0..b1], &live0[b0..b1]);
        println!(
            "  {:<26} depth_db={depth_db:7.2}  fidelity={fidelity:.4}",
            "burst_vocal_stationary"
        );
    }

    // 10. MR + AR live broadcast stage (shared syllable envelope between Live A & Live B)
    {
        if token.is_cancelled() {
            return 130;
        }
        let mut rng = Rng::new(1001);
        let len = (SR as usize) * 8;
        let mr0 = synth_music(&mut rng, len, SR, &[110.0, 220.0, 330.0, 660.0]);
        let mr1 = synth_music(&mut rng, len, SR, &[98.0, 196.0, 294.0, 588.0]);
        let ar0 = synth_music(&mut rng, len, SR, &[261.6, 523.2, 784.8, 1046.4]);
        let ar1 = synth_music(&mut rng, len, SR, &[293.7, 587.3, 880.0, 1174.6]);
        let va = synth_music(&mut rng, len, SR, &[431.0, 862.0, 1293.0]);
        let vb = synth_music(&mut rng, len, SR, &[437.0, 874.0, 1311.0]);
        let crowd = synth_music(&mut rng, len, SR, &[710.0, 1120.0, 1650.0, 2340.0]);

        let mut acc0 = vec![0.0f32; len];
        let mut live_a = vec![0.0f32; len];
        let mut mix0 = vec![0.0f32; len];
        let mut mix1 = vec![0.0f32; len];
        let mut ref2_0 = vec![0.0f32; len];
        let mut ref2_1 = vec![0.0f32; len];
        for i in 0..len {
            // Shared phrase envelope so phase-incoherent Live A & Live B strongly correlate in power.
            let t = i as f64 / SR as f64;
            let env = (0.5 + 0.5 * (2.0 * PI * 0.75 * t).sin()).powi(2) as f32;
            let la = 0.65 * env * va[i];
            let lb = 0.55 * env * vb[i] + 0.15 * crowd[i];
            let a0 = 0.80 * mr0[i] + 0.70 * ar0[i];
            let a1 = 0.80 * mr1[i] + 0.70 * ar1[i];
            acc0[i] = a0;
            live_a[i] = la;
            mix0[i] = la + a0;
            mix1[i] = la + a1;
            ref2_0[i] = 0.70 * mr0[i] + 0.90 * ar0[i] + lb;
            ref2_1[i] = 0.70 * mr1[i] + 0.90 * ar1[i] + lb;
        }
        let mut out0 = vec![0.0f32; len];
        let mut out1 = vec![0.0f32; len];
        let mut out_s: [&mut [f32]; 2] = [&mut out0, &mut out1];
        let r1: [&[f32]; 2] = [&mr0, &mr1];
        let r2: [&[f32]; 2] = [&ref2_0, &ref2_1];
        if let Err(e) = process_audio_multi(
            &[&mix0, &mix1],
            &[&r1[..], &r2[..]],
            SR,
            strength,
            sigma_f,
            token,
            &mut out_s,
            None,
        ) {
            eprintln!("eval failed on mr_plus_ar_live_ref: {e}");
            return i32::from(exit_code_for_error(&e));
        }
        let s0 = trim;
        let e0 = len - trim;
        let err: Vec<f32> = out0[s0..e0]
            .iter()
            .zip(live_a[s0..e0].iter())
            .map(|(&o, &l)| o - l)
            .collect();
        let depth_db = 20.0 * (rms(&acc0[s0..e0]) / (rms(&err) + 1e-12)).log10();
        let fidelity = corr(&out0[s0..e0], &live_a[s0..e0]);
        let live_ratio = rms(&out0[s0..e0]) / (rms(&live_a[s0..e0]) + 1e-12);
        println!(
            "  {:<26} depth_db={depth_db:7.2}  fidelity={fidelity:.4}  live_ratio={live_ratio:.3}",
            "mr_plus_ar_live_ref"
        );
    }

    // 11. MR + 2 noisy broadcast AR stages
    {
        if token.is_cancelled() {
            return 130;
        }
        let mut rng = Rng::new(1102);
        let len = (SR as usize) * 8;
        let mr0 = synth_music(&mut rng, len, SR, &[110.0, 220.0, 330.0, 660.0]);
        let mr1 = synth_music(&mut rng, len, SR, &[98.0, 196.0, 294.0, 588.0]);
        let ar0 = synth_music(&mut rng, len, SR, &[261.6, 523.2, 784.8, 1046.4]);
        let ar1 = synth_music(&mut rng, len, SR, &[293.7, 587.3, 880.0, 1174.6]);
        let va = synth_music(&mut rng, len, SR, &[431.0, 862.0, 1293.0]);
        let vb = synth_music(&mut rng, len, SR, &[439.0, 878.0, 1317.0]);
        let vc = synth_music(&mut rng, len, SR, &[445.0, 890.0, 1335.0]);
        let mut acc0 = vec![0.0f32; len];
        let mut live_a = vec![0.0f32; len];
        let mut mix0 = vec![0.0f32; len];
        let mut mix1 = vec![0.0f32; len];
        let mut ref2_0 = vec![0.0f32; len];
        let mut ref2_1 = vec![0.0f32; len];
        let mut ref3_0 = vec![0.0f32; len];
        let mut ref3_1 = vec![0.0f32; len];
        for i in 0..len {
            let t = i as f64 / SR as f64;
            let env = (0.5 + 0.5 * (2.0 * PI * 0.75 * t).sin()).powi(2) as f32;
            let la = 0.65 * env * va[i];
            let a0 = 0.80 * mr0[i] + 0.70 * ar0[i];
            let a1 = 0.80 * mr1[i] + 0.70 * ar1[i];
            acc0[i] = a0;
            live_a[i] = la;
            mix0[i] = la + a0;
            mix1[i] = la + a1;
            ref2_0[i] = 0.75 * mr0[i] + 0.85 * ar0[i] + 0.50 * env * vb[i];
            ref2_1[i] = 0.75 * mr1[i] + 0.85 * ar1[i] + 0.50 * env * vb[i];
            ref3_0[i] = 0.70 * mr0[i] + 0.90 * ar0[i] + 0.50 * env * vc[i];
            ref3_1[i] = 0.70 * mr1[i] + 0.90 * ar1[i] + 0.50 * env * vc[i];
        }
        let mut out0 = vec![0.0f32; len];
        let mut out1 = vec![0.0f32; len];
        let mut out_s: [&mut [f32]; 2] = [&mut out0, &mut out1];
        let r1: [&[f32]; 2] = [&mr0, &mr1];
        let r2: [&[f32]; 2] = [&ref2_0, &ref2_1];
        let r3: [&[f32]; 2] = [&ref3_0, &ref3_1];
        if let Err(e) = process_audio_multi(
            &[&mix0, &mix1],
            &[&r1[..], &r2[..], &r3[..]],
            SR,
            strength,
            sigma_f,
            token,
            &mut out_s,
            None,
        ) {
            eprintln!("eval failed on mr_plus_2_ar_stages: {e}");
            return i32::from(exit_code_for_error(&e));
        }
        let s0 = trim;
        let e0 = len - trim;
        let err: Vec<f32> = out0[s0..e0]
            .iter()
            .zip(live_a[s0..e0].iter())
            .map(|(&o, &l)| o - l)
            .collect();
        let depth_db = 20.0 * (rms(&acc0[s0..e0]) / (rms(&err) + 1e-12)).log10();
        let fidelity = corr(&out0[s0..e0], &live_a[s0..e0]);
        println!(
            "  {:<26} depth_db={depth_db:7.2}  fidelity={fidelity:.4}",
            "mr_plus_2_ar_stages"
        );
    }

    // 12. Reference B loud crowd/cheer burst anti-bleed check
    {
        if token.is_cancelled() {
            return 130;
        }
        let mut rng = Rng::new(1203);
        let len = (SR as usize) * 8;
        let mr0 = synth_music(&mut rng, len, SR, &[110.0, 220.0, 330.0, 660.0]);
        let mr1 = synth_music(&mut rng, len, SR, &[98.0, 196.0, 294.0, 588.0]);
        let ar0 = synth_music(&mut rng, len, SR, &[261.6, 523.2, 784.8, 1046.4]);
        let ar1 = synth_music(&mut rng, len, SR, &[293.7, 587.3, 880.0, 1174.6]);
        let va = synth_music(&mut rng, len, SR, &[431.0, 862.0, 1293.0]);
        let cheer = synth_music(&mut rng, len, SR, &[820.0, 1450.0, 2100.0, 3100.0]);
        let b0 = (SR as usize) * 3;
        let b1 = (SR as usize) * 5;
        let mut live_a = vec![0.0f32; len];
        let mut mix0 = vec![0.0f32; len];
        let mut mix1 = vec![0.0f32; len];
        let mut ref2_0 = vec![0.0f32; len];
        let mut ref2_1 = vec![0.0f32; len];
        for i in 0..len {
            let burst = if i >= b0 && i < b1 { 2.5 } else { 0.0 };
            let la = 0.25 * va[i];
            live_a[i] = la;
            mix0[i] = la + 0.80 * mr0[i] + 0.70 * ar0[i];
            mix1[i] = la + 0.80 * mr1[i] + 0.70 * ar1[i];
            ref2_0[i] = 0.80 * mr0[i] + 0.70 * ar0[i] + burst * cheer[i];
            ref2_1[i] = 0.80 * mr1[i] + 0.70 * ar1[i] + burst * cheer[i];
        }
        let mut out0 = vec![0.0f32; len];
        let mut out1 = vec![0.0f32; len];
        let mut out_s: [&mut [f32]; 2] = [&mut out0, &mut out1];
        let r1: [&[f32]; 2] = [&mr0, &mr1];
        let r2: [&[f32]; 2] = [&ref2_0, &ref2_1];
        if let Err(e) = process_audio_multi(
            &[&mix0, &mix1],
            &[&r1[..], &r2[..]],
            SR,
            strength,
            sigma_f,
            token,
            &mut out_s,
            None,
        ) {
            eprintln!("eval failed on mr_ar_bleed_burst: {e}");
            return i32::from(exit_code_for_error(&e));
        }
        let err: Vec<f32> = out0[b0..b1]
            .iter()
            .zip(live_a[b0..b1].iter())
            .map(|(&o, &l)| o - l)
            .collect();
        let bleed_db = 20.0 * (rms(&err) / (rms(&live_a[b0..b1]) + 1e-12)).log10();
        let fidelity = corr(&out0[b0..b1], &live_a[b0..b1]);
        println!(
            "  {:<26} bleed_db={bleed_db:7.2}  fidelity={fidelity:.4}",
            "mr_ar_bleed_burst"
        );
    }

    println!("eval completed in {:.2}s", t0.elapsed().as_secs_f64());
    0
}
