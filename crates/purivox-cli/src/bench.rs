use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::sync::Mutex;
use std::time::Instant;

use purivox_dsp::reference_removal::{OutputTracks, ReferenceJob, run_reference_job};
use purivox_dsp::shared::{CancellationToken, ProgressEvent, create_pcm_audio, write_wav_atomic};

use crate::exit_code_for_error;
use crate::rng::Rng;

const SAMPLE_RATE: u32 = 44_100;

#[cfg(unix)]
fn peak_rss_mib() -> f64 {
    #[cfg(target_os = "linux")]
    if let Some(kb) = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status.lines().find_map(|line| {
                line.strip_prefix("VmHWM:")?
                    .split_whitespace()
                    .next()?
                    .parse::<f64>()
                    .ok()
            })
        })
    {
        return kb / 1024.0;
    }

    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut usage) == 0 {
            #[cfg(target_os = "macos")]
            {
                return usage.ru_maxrss as f64 / (1024.0 * 1024.0);
            }
            #[cfg(not(target_os = "macos"))]
            {
                return usage.ru_maxrss as f64 / 1024.0;
            }
        }
    }
    0.0
}

#[cfg(not(unix))]
fn peak_rss_mib() -> f64 {
    0.0
}

struct PhaseClock {
    last_key: Option<String>,
    last_at: Instant,
    phases: BTreeMap<String, f64>,
    order: Vec<String>,
}

impl PhaseClock {
    fn new() -> Self {
        Self {
            last_key: None,
            last_at: Instant::now(),
            phases: BTreeMap::new(),
            order: Vec::new(),
        }
    }

    fn record(&mut self, ev: &ProgressEvent) {
        let now = Instant::now();
        if let Some(ref prev) = self.last_key {
            let dt = now.duration_since(self.last_at).as_secs_f64();
            *self.phases.entry(prev.clone()).or_insert(0.0) += dt;
        }
        let key = if ev.key.is_empty() {
            format!("progress_{}", ev.value)
        } else {
            ev.key.clone()
        };
        if !self.order.contains(&key) {
            self.order.push(key.clone());
        }
        self.last_key = Some(key);
        self.last_at = now;
    }

    fn finish(&mut self) {
        let now = Instant::now();
        if let Some(ref prev) = self.last_key {
            let dt = now.duration_since(self.last_at).as_secs_f64();
            *self.phases.entry(prev.clone()).or_insert(0.0) += dt;
        }
    }
}

pub fn run_bench(
    seconds: usize,
    sigma: u32,
    strength: u32,
    align: bool,
    token: &CancellationToken,
) -> i32 {
    let Ok(dir) = tempfile::tempdir() else {
        eprintln!("failed to create tempdir");
        return 1;
    };
    let frames = seconds * SAMPLE_RATE as usize;
    let mut rng = Rng::new(0);

    let Ok(mut song) = create_pcm_audio(2, frames, SAMPLE_RATE, 24) else {
        return 1;
    };
    let Ok(mut reference) = create_pcm_audio(2, frames, SAMPLE_RATE, 24) else {
        return 1;
    };

    for i in 0..frames {
        if i % 65_536 == 0 && token.is_cancelled() {
            return 130;
        }
        let t = i as f64 / SAMPLE_RATE as f64;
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

    let song_path = dir.path().join("song.wav");
    let ref_path = dir.path().join("reference.wav");
    let out_path = dir.path().join("result.wav");
    if let Err(e) = write_wav_atomic(&song_path, &song, token) {
        eprintln!("bench write song failed: {e}");
        return i32::from(exit_code_for_error(&e));
    }
    if let Err(e) = write_wav_atomic(&ref_path, &reference, token) {
        eprintln!("bench write ref failed: {e}");
        return i32::from(exit_code_for_error(&e));
    }
    drop(song);
    drop(reference);

    let job = ReferenceJob {
        stage: song_path,
        source: ref_path,
        output: out_path,
        strength,
        sigma,
        auto_align: align,
        tracks: OutputTracks::Vocal,
    };

    let clock = Mutex::new(PhaseClock::new());
    let started = Instant::now();
    let res = run_reference_job(&job, token, &|ev| {
        if let Ok(mut c) = clock.lock() {
            c.record(&ev);
        }
    });
    let total = started.elapsed().as_secs_f64();

    if let Err(e) = res {
        eprintln!("bench failed: {e}");
        return i32::from(exit_code_for_error(&e));
    }

    let mut c = clock.into_inner().unwrap_or_else(|p| p.into_inner());
    c.finish();

    let sigma_label = if sigma == 0 {
        "auto".to_string()
    } else {
        sigma.to_string()
    };
    println!(
        "scene: {seconds} s at {SAMPLE_RATE} Hz, sigma={sigma_label}, strength={strength}, align={align}"
    );
    println!("  {:<20}{:>9}{:>8}", "phase", "seconds", "share");
    for key in &c.order {
        if let Some(&val) = c.phases.get(key) {
            if key == "done_status" && val < 0.001 {
                continue;
            }
            println!("  {key:<20}{val:9.3}{:7.1}%", 100.0 * val / total.max(1e-9));
        }
    }
    println!("  {:<20}{total:9.3}{:7.1}%", "TOTAL", 100.0);
    println!("  peak RSS: {:.1} MiB", peak_rss_mib());
    0
}
