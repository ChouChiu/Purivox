#![allow(clippy::needless_range_loop)]

use std::f64::consts::PI;
use std::time::Instant;

use purivox_dsp::playback::{AudioPlayer, TrackSlot};
use purivox_dsp::reference_removal::{
    IsolationJob, OutputTracks, ReferenceJob, align_audio, process_audio, run_isolation_job,
    run_reference_job,
};
use purivox_dsp::shared::{
    CancellationToken, compute_waveform, create_pcm_audio, probe_audio, write_wav_atomic,
};

/// Deterministic xorshift64 PRNG + Box-Muller Gaussian for reproducible synthetic scenes.
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Self(
            seed.wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407)
                | 1,
        )
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn uniform(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }
    fn normal(&mut self) -> f64 {
        let u1 = self.uniform().max(1e-12);
        let u2 = self.uniform();
        (-2.0 * u1.ln()).sqrt() * (2.0 * PI * u2).cos()
    }
}

fn synth_music(rng: &mut Rng, len: usize, sr: u32, tones: &[f64]) -> Vec<f32> {
    let mut out = vec![0.0f64; len];
    let phases: Vec<f64> = tones.iter().map(|_| rng.uniform() * 2.0 * PI).collect();
    let scale = 0.6 / tones.len() as f64;
    for i in 0..len {
        let t = i as f64 / sr as f64;
        let mut s = 0.0;
        for (&f, &p) in tones.iter().zip(phases.iter()) {
            s += scale * (2.0 * PI * f * t + p).sin();
        }
        out[i] = 0.7 * s;
    }
    let noise: Vec<f64> = (0..len).map(|_| rng.normal()).collect();
    for i in 0..len {
        let mut avg = 0.0;
        for k in 0..4 {
            let idx = i.saturating_sub(k);
            avg += noise[idx];
        }
        out[i] += 0.25 * (avg * 0.25);
    }
    out.into_iter().map(|v| v as f32).collect()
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

#[test]
fn cancellation_quality_and_bypass() {
    let sr = 16_000u32;
    let len = (sr as usize) * 6;
    let mut rng = Rng::new(42);
    let ref_l = synth_music(&mut rng, len, sr, &[110.0, 220.0, 330.0, 660.0]);
    let ref_r = synth_music(&mut rng, len, sr, &[98.0, 196.0, 294.0, 588.0]);
    let center = synth_music(&mut rng, len, sr, &[431.0, 862.0, 1293.0]);

    let mut mix_l = vec![0.0f32; len];
    let mut mix_r = vec![0.0f32; len];
    let mut live_l = vec![0.0f32; len];
    let mut acc_l = vec![0.0f32; len];
    for i in 0..len {
        let al = 0.85 * ref_l[i] + 0.30 * ref_r[i];
        let ar = -0.22 * ref_l[i] + 0.78 * ref_r[i];
        let ll = 0.30 * center[i];
        let lr = 0.28 * center[i];
        acc_l[i] = al;
        live_l[i] = ll;
        mix_l[i] = ll + al;
        mix_r[i] = lr + ar;
    }

    let token = CancellationToken::new();
    let mut out_l = vec![0.0f32; len];
    let mut out_r = vec![0.0f32; len];
    let mut bkg_l = vec![0.0f32; len];
    let mut bkg_r = vec![0.0f32; len];
    {
        let mut out_slices: [&mut [f32]; 2] = [&mut out_l, &mut out_r];
        let mut bkg_slices: [&mut [f32]; 2] = [&mut bkg_l, &mut bkg_r];
        process_audio(
            &[&mix_l, &mix_r],
            &[&ref_l, &ref_r],
            sr,
            1.0,
            3.0,
            &token,
            &mut out_slices,
            Some(&mut bkg_slices),
        )
        .expect("process_audio failed");
    }

    // Measure cancellation depth on accompaniment residual
    let mut err_l = vec![0.0f32; len];
    for i in 0..len {
        err_l[i] = out_l[i] - live_l[i];
    }
    let depth_db = 20.0 * (rms(&acc_l) / (rms(&err_l) + 1e-12)).log10();
    let fidelity = corr(&out_l, &live_l);
    let bkg_corr = corr(&bkg_l, &acc_l);

    println!(
        "Rust synthetic dry stereo: depth_db={depth_db:.2}, fidelity={fidelity:.4}, bkg_corr={bkg_corr:.4}"
    );
    assert!(
        depth_db > 15.0,
        "expected >15 dB cancellation, got {depth_db:.2} dB"
    );
    assert!(
        fidelity > 0.95,
        "expected >0.95 live fidelity, got {fidelity:.4}"
    );
    assert!(
        bkg_corr > 0.90,
        "expected >0.90 backing correlation, got {bkg_corr:.4}"
    );

    // Unrelated broadband noise reference must leave live untouched (mirrors eval_cancellation.py)
    let noise_len = (sr as usize) * 4;
    let mix_u_l: Vec<f32> = (0..noise_len)
        .map(|_| (0.1 * rng.normal()) as f32)
        .collect();
    let mix_u_r: Vec<f32> = (0..noise_len)
        .map(|_| (0.1 * rng.normal()) as f32)
        .collect();
    let un_l: Vec<f32> = (0..noise_len)
        .map(|_| (0.1 * rng.normal()) as f32)
        .collect();
    let un_r: Vec<f32> = (0..noise_len)
        .map(|_| (0.1 * rng.normal()) as f32)
        .collect();
    let mut out_u_l = vec![0.0f32; noise_len];
    let mut out_u_r = vec![0.0f32; noise_len];
    {
        let mut out_slices: [&mut [f32]; 2] = [&mut out_u_l, &mut out_u_r];
        process_audio(
            &[&mix_u_l, &mix_u_r],
            &[&un_l, &un_r],
            sr,
            1.0,
            3.0,
            &token,
            &mut out_slices,
            None,
        )
        .expect("unrelated process_audio failed");
    }
    let trim = (sr as usize) / 4;
    let preserved = corr(
        &out_u_l[trim..noise_len - trim],
        &mix_u_l[trim..noise_len - trim],
    );
    println!("Rust unrelated reference preserved={preserved:.6}");
    assert!(
        preserved > 0.999,
        "unrelated reference damaged live: {preserved:.6}"
    );
}

#[test]
fn alignment_recovers_offset() {
    let sr = 16_000u32;
    let len = (sr as usize) * 8;
    let mut rng = Rng::new(99);
    let ref_l = synth_music(&mut rng, len, sr, &[110.0, 220.0, 330.0]);
    let ref_r = synth_music(&mut rng, len, sr, &[123.0, 246.0, 369.0]);
    let shift = 800usize; // 50 ms
    let mut mix_l = vec![0.0f32; len];
    let mut mix_r = vec![0.0f32; len];
    for i in shift..len {
        mix_l[i] = 0.8 * ref_l[i - shift];
        mix_r[i] = 0.8 * ref_r[i - shift];
    }
    let token = CancellationToken::new();
    let aligned = align_audio(&[&mix_l, &mix_r], &[&ref_l, &ref_r], sr, &token, false)
        .expect("align_audio failed");
    let c = corr(&aligned[0][shift..len - 200], &mix_l[shift..len - 200]);
    println!("Rust align_audio 50ms shift correlation={c:.4}");
    assert!(c > 0.95, "alignment did not recover shift: corr={c:.4}");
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
    for i in 0..len {
        let decay = (-6.9078 * i as f64 / denom).exp();
        ir[i] = rng.normal() * decay;
    }
    ir[0] += 1.0;
    let norm = ir.iter().map(|&v| v * v).sum::<f64>().sqrt().max(1e-12);
    ir.into_iter().map(|v| (v / norm) as f32).collect()
}

fn sinc_windowed(x: f64) -> f64 {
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
    s * (0.54 + 0.46 * (PI * x / r).cos())
}

#[test]
fn reverberant_cancellation_and_subsample_alignment_quality() {
    let token = CancellationToken::new();
    let sr = 16_000u32;
    let trim = (sr as usize) / 4;

    // 1. Reverberant rooms (25 ms, 60 ms, 250 ms)
    for &(rt60_ms, min_depth_db, min_fidelity) in &[
        (25.0f64, 13.0f64, 0.975f64),
        (60.0f64, 8.5f64, 0.975f64),
        (250.0f64, 7.5f64, 0.940f64),
    ] {
        let mut rng = Rng::new(rt60_ms as u64 + 1000);
        let len = (sr as usize) * 6;
        let mut r0 = synth_music(&mut rng, len, sr, &[110.0, 220.0, 330.0, 660.0]);
        let mut r1 = synth_music(&mut rng, len, sr, &[98.0, 196.0, 294.0, 588.0]);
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
        let ir00 = room_ir(&mut rng, rt60_ms, sr);
        let ir01 = room_ir(&mut rng, rt60_ms, sr);
        let ir10 = room_ir(&mut rng, rt60_ms, sr);
        let ir11 = room_ir(&mut rng, rt60_ms, sr);
        let c00 = convolve_trunc(&r0, &ir00);
        let c01 = convolve_trunc(&r1, &ir01);
        let c10 = convolve_trunc(&r0, &ir10);
        let c11 = convolve_trunc(&r1, &ir11);
        let center = synth_music(&mut rng, len, sr, &[431.0, 862.0, 1293.0]);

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
        {
            let mut out_s: [&mut [f32]; 2] = [&mut out0, &mut out1];
            process_audio(
                &[&mix0, &mix1],
                &[&r0, &r1],
                sr,
                1.0,
                3.0,
                &token,
                &mut out_s,
                None,
            )
            .expect("process_audio room failed");
        }
        let err: Vec<f32> = out0[trim..len - trim]
            .iter()
            .zip(live0[trim..len - trim].iter())
            .map(|(&o, &l)| o - l)
            .collect();
        let depth_db = 20.0 * (rms(&acc0[trim..len - trim]) / (rms(&err) + 1e-12)).log10();
        let fidelity = corr(&out0[trim..len - trim], &live0[trim..len - trim]);
        assert!(
            depth_db >= min_depth_db,
            "room_{rt60_ms:.0}ms depth_db={depth_db:.2} < {min_depth_db}"
        );
        assert!(
            fidelity >= min_fidelity,
            "room_{rt60_ms:.0}ms fidelity={fidelity:.4} < {min_fidelity}"
        );
    }

    // 2. Sub-sample fractional delay alignment at 44.1 kHz
    let sr44 = 44_100u32;
    let len44 = (sr44 as usize) * 6;
    let mut rng = Rng::new(701);
    let r0 = synth_music(&mut rng, len44, sr44, &[110.0, 220.0, 330.0, 660.0, 1320.0]);
    let r1 = synth_music(&mut rng, len44, sr44, &[98.0, 196.0, 294.0, 588.0, 1176.0]);
    let live = synth_music(&mut rng, len44, sr44, &[431.0, 862.0, 1293.0]);
    let delay = 137.375f64;
    let shift_sig = |sig: &[f32]| -> Vec<f32> {
        let n = sig.len();
        let mut out = vec![0.0f32; n];
        for i in 0..n {
            let src = i as f64 - delay;
            if src < 0.0 || src >= (n - 1) as f64 {
                continue;
            }
            let c = src.floor() as isize;
            let mut num = 0.0f64;
            let mut den = 0.0f64;
            for off in -11isize..=12 {
                let pos = c + off;
                if pos >= 0 && (pos as usize) < n {
                    let w = sinc_windowed(src - pos as f64);
                    num += sig[pos as usize] as f64 * w;
                    den += w;
                }
            }
            out[i] = if den.abs() > 1e-12 {
                (num / den) as f32
            } else {
                0.0
            };
        }
        out
    };
    let acc0 = shift_sig(&r0);
    let acc1 = shift_sig(&r1);
    let mut m0 = vec![0.0f32; len44];
    let mut m1 = vec![0.0f32; len44];
    for i in 0..len44 {
        m0[i] = 0.85 * acc0[i] + 0.25 * live[i];
        m1[i] = 0.80 * acc1[i] + 0.25 * live[i];
    }
    let aligned = align_audio(&[&m0, &m1], &[&r0, &r1], sr44, &token, false)
        .expect("fractional align_audio failed");
    let s0 = (sr44 as usize) / 2;
    let e0 = len44 - (sr44 as usize) / 2;
    let ac = corr(&aligned[0][s0..e0], &acc0[s0..e0]);
    assert!(ac > 0.999, "fractional alignment corr={ac:.6} < 0.999");

    // Measure sub-sample residual offset over interior window
    let test_start = sr44 as usize;
    let test_len = 8192usize;
    let eval_tau = |tau: f64| -> f64 {
        let mut dot = 0.0f64;
        let mut na = 0.0f64;
        let mut nb = 0.0f64;
        for k in 0..test_len {
            let i = test_start + k;
            let src = i as f64 - tau;
            let c = src.floor() as isize;
            let mut tv = 0.0f64;
            let mut den = 0.0f64;
            for off in -7isize..=8 {
                let pos = c + off;
                if pos >= 0 && (pos as usize) < acc0.len() {
                    let w = sinc_windowed(src - pos as f64);
                    tv += acc0[pos as usize] as f64 * w;
                    den += w;
                }
            }
            if den.abs() > 1e-12 {
                tv /= den;
            }
            let av = aligned[0][i] as f64;
            dot += av * tv;
            na += av * av;
            nb += tv * tv;
        }
        dot / ((na * nb).sqrt() + 1e-20)
    };
    let phi = 0.5 * (5.0f64.sqrt() - 1.0);
    let mut lo = -1.0f64;
    let mut hi = 1.0f64;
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
    let err_samples = (0.5 * (lo + hi)).abs();
    assert!(
        err_samples < 0.02,
        "sub-sample alignment residual error={err_samples:.4} samples >= 0.02"
    );
}

#[test]
#[cfg_attr(debug_assertions, ignore)]
fn end_to_end_pipeline_and_bench_180s() {
    let dir = tempfile::tempdir().unwrap();
    let sr = 44_100u32;
    let seconds = 180usize;
    let frames = seconds * sr as usize;

    let mut rng = Rng::new(0);
    let mut song = create_pcm_audio(2, frames, sr, 24).unwrap();
    let mut reference = create_pcm_audio(2, frames, sr, 24).unwrap();

    for i in 0..frames {
        let t = i as f64 / sr as f64;
        let acc = (0.30 * (2.0 * PI * 110.0 * t).sin()
            + 0.20 * (2.0 * PI * 220.0 * t).sin()
            + 0.05 * rng.normal()) as f32;
        let voc =
            (0.25 * (2.0 * PI * 440.0 * t).sin() * (0.5 + 0.5 * (2.0 * PI * 3.0 * t).sin())) as f32;
        song.channel_mut(0)[i] = acc + voc;
        song.channel_mut(1)[i] = 0.97 * acc + 0.95 * voc;
        reference.channel_mut(0)[i] = acc;
        reference.channel_mut(1)[i] = 0.95 * acc;
    }

    let token = CancellationToken::new();
    let song_path = dir.path().join("song.wav");
    let ref_path = dir.path().join("reference.wav");
    let out_path = dir.path().join("result.wav");

    write_wav_atomic(&song_path, &song, &token).unwrap();
    write_wav_atomic(&ref_path, &reference, &token).unwrap();
    drop(song);
    drop(reference);

    let probe = probe_audio(&song_path);
    assert!(probe.supported);
    assert_eq!(probe.sample_rate, sr);
    assert_eq!(probe.frames, frames);

    let wf = compute_waveform(&song_path, 256, &token).unwrap();
    assert_eq!(wf.mins.len(), 256);

    let job = ReferenceJob {
        stage: song_path.clone(),
        source: ref_path.clone(),
        output: out_path.clone(),
        strength: 75,
        sigma: 3,
        auto_align: true,
        tracks: OutputTracks::Vocal,
    };

    let t0 = Instant::now();
    let res = run_reference_job(&job, &token, &|_ev| {}).expect("run_reference_job failed");
    let elapsed = t0.elapsed().as_secs_f64();
    println!("Rust 180s 44.1kHz benchmark (sigma=3, align=true): {elapsed:.3}s");
    assert_eq!(res.outputs.len(), 1);
    assert!(res.outputs[0].is_file());

    // Also smoke-test AudioPlayer in headless mode
    let mut player = AudioPlayer::new();
    let state = player
        .load_tracks(Some(&song_path), Some(&out_path), None)
        .unwrap();
    assert!(state.loaded);
    assert_eq!(state.available_tracks.len(), 2);
    player.set_active_track(TrackSlot::Stage);
    player.seek(5.0);
    assert!((player.state().position_seconds - 5.0).abs() < 0.05);

    // Smoke-test run_isolation_job (single source, whole-file geometry path)
    let iso_out = dir.path().join("iso_result.wav");
    let iso_job = IsolationJob {
        stage: song_path,
        sources: vec![ref_path],
        output: iso_out.clone(),
        strength: 75,
        sigma: 3,
        auto_align: false,
        tracks: OutputTracks::Both,
        stack: false,
    };
    let iso_res =
        run_isolation_job(&iso_job, None, &token, &|_ev| {}).expect("run_isolation_job failed");
    assert_eq!(iso_res.outputs.len(), 2);
    assert!(iso_res.outputs[0].is_file());
    assert!(iso_res.outputs[1].is_file());
}

#[test]
fn true_peak_ceiling_eliminates_intersample_clipping() {
    use purivox_dsp::reference_removal::dsp::cancel::{
        DEFAULT_TRUE_PEAK_CEILING_DBTP, enforce_true_peak_ceiling, measure_true_peak_4x,
    };

    // fs/4 sinusoid sampled at +/- 45 deg phases: sample peak is 0.95 (< 1.0),
    // but true peak between samples is 0.95 * sqrt(2) ~= 1.3435 (+2.56 dBTP).
    let len = 4096usize;
    let mut left: Vec<f32> = (0..len)
        .map(|i| 0.95 * (2.0 * PI * 0.25 * i as f64 + PI * 0.25).sin() as f32)
        .collect();
    let mut right = left.clone();

    let raw_sample_peak = left.iter().map(|v| v.abs()).fold(0.0f32, f32::max);
    assert!(raw_sample_peak < 0.70, "expected sample peak ~0.67");
    let raw_tp = measure_true_peak_4x(&[&left, &right]);
    assert!(
        raw_tp > 0.92 && raw_tp < 0.98,
        "expected 4x true peak near 0.95, got {raw_tp:.4}"
    );

    // Hotter intersample peak: amplitude 1.35 at 45 deg -> sample peak ~0.955, true peak ~1.35.
    for v in &mut left {
        *v *= 1.35 / 0.95;
    }
    for v in &mut right {
        *v *= 1.35 / 0.95;
    }
    let hot_tp = measure_true_peak_4x(&[&left, &right]);
    assert!(
        hot_tp > 1.25,
        "expected intersample peak > 1.25, got {hot_tp:.4}"
    );

    let mut slices: [&mut [f32]; 2] = [&mut left, &mut right];
    let scale = enforce_true_peak_ceiling(&mut slices, DEFAULT_TRUE_PEAK_CEILING_DBTP);
    assert!(scale < 1.0, "expected attenuation scale < 1.0, got {scale}");
    let after_tp = measure_true_peak_4x(&[&left, &right]);
    let ceiling_lin = 10.0f32.powf(-1.0 / 20.0);
    assert!(
        after_tp <= ceiling_lin,
        "expected 4x true peak <= {ceiling_lin:.4} (-1 dBTP), got {after_tp:.4}"
    );

    // Quiet DC signal must keep exact unit gain (no spurious FIR gain boost).
    let mut dc = vec![0.5f32; 512];
    let dc_tp = measure_true_peak_4x(&[&dc]);
    assert!(
        (dc_tp - 0.5).abs() < 1e-4,
        "expected unit DC gain (0.5), got {dc_tp:.6}"
    );
    let mut dc_slices: [&mut [f32]; 1] = [&mut dc];
    assert_eq!(
        enforce_true_peak_ceiling(&mut dc_slices, DEFAULT_TRUE_PEAK_CEILING_DBTP),
        1.0
    );
}

#[test]
fn native_alignment_locks_direct_path_under_early_reflections() {
    let sr = 44_100u32;
    let len = (sr as usize) * 20;
    let mut rng = Rng::new(777);
    let src_l = synth_music(&mut rng, len, sr, &[130.0, 260.0, 520.0, 1040.0, 2080.0]);
    let src_r = synth_music(&mut rng, len, sr, &[146.0, 292.0, 584.0, 1168.0, 2336.0]);

    // Apply +120.4 sample delay + -15 ppm linear clock drift + early room reflections (+3ms, +7ms).
    let delay0 = 120.4f64;
    let drift_ppm = -15.0e-6f64;
    let refl1 = (0.003 * sr as f64).round() as usize;
    let refl2 = (0.007 * sr as f64).round() as usize;
    let sample_at = |ch: &[f32], pos: f64| -> f32 {
        if pos < 0.0 || pos >= (ch.len() - 1) as f64 {
            return 0.0;
        }
        let i0 = pos.floor() as usize;
        let frac = (pos - i0 as f64) as f32;
        ch[i0] * (1.0 - frac) + ch[i0 + 1] * frac
    };
    let mut mix_l = vec![0.0f32; len];
    let mut mix_r = vec![0.0f32; len];
    for i in 0..len {
        let lag = delay0 + drift_ppm * i as f64;
        let p0 = i as f64 - lag;
        mix_l[i] = sample_at(&src_l, p0)
            + 0.40 * sample_at(&src_l, p0 - refl1 as f64)
            + 0.25 * sample_at(&src_r, p0 - refl2 as f64);
        mix_r[i] = sample_at(&src_r, p0)
            + 0.40 * sample_at(&src_r, p0 - refl1 as f64)
            + 0.25 * sample_at(&src_l, p0 - refl2 as f64);
    }

    let token = CancellationToken::new();
    let aligned = align_audio(&[&mix_l, &mix_r], &[&src_l, &src_r], sr, &token, false)
        .expect("align_audio failed");

    // Verify direct-path peak correlation is at lag 0 (within 0 samples) in both early and late halves.
    let trim = sr as usize * 2;
    let check_lag0 = |a: &[f32], b: &[f32]| -> isize {
        let mut best_lag = 0isize;
        let mut best_val = f64::NEG_INFINITY;
        for lag in -10isize..=10isize {
            let mut dot = 0.0f64;
            for i in 10..a.len() - 10 {
                dot += a[i] as f64 * b[(i as isize - lag) as usize] as f64;
            }
            if dot > best_val {
                best_val = dot;
                best_lag = lag;
            }
        }
        best_lag
    };
    let lag_early = check_lag0(&mix_l[trim..trim + 44100], &aligned[0][trim..trim + 44100]);
    let late_start = len - trim - 44100;
    let lag_late = check_lag0(
        &mix_l[late_start..late_start + 44100],
        &aligned[0][late_start..late_start + 44100],
    );
    assert!(
        lag_early.abs() <= 1 && lag_late.abs() <= 1,
        "expected sub-sample direct-path lock, got early={lag_early}, late={lag_late}"
    );
}
