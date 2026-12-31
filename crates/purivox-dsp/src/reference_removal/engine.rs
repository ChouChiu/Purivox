use std::path::Path;

use crate::error::{PurivoxError, Result};
use crate::reference_removal::dsp::alignment::align_audio_into;
use crate::reference_removal::dsp::cancel::process_audio_into_data_async;
use crate::reference_removal::matching::analyze_stage_async;
use crate::reference_removal::models::{
    ClipKind, IsolationJob, IsolationResult, OutputTracks, ProcessingResult, ReferenceJob,
    StageAnalysis,
};
use crate::reference_removal::outputs::export_tracks_async;
use crate::reference_removal::rendering::{render_stage_job_async, split_channels_mut};
use crate::shared::audio::{
    AudioData, compute_audio_rms_dbfs, conform_rate, create_pcm_audio, probe_audio, read_audio,
};
use crate::shared::progress::{
    AsyncYield, CancellationToken, ProgressEvent, ProgressFn, SyncYield, block_on_ready,
    report_progress,
};

/// A source this close in length to the recording is the recording's own content
/// rather than a song inside it.
const WHOLE_RECORDING_TOLERANCE_SECONDS: f64 = 1.0;

fn aligned_reference(
    stage: &AudioData,
    reference: AudioData,
    token: &CancellationToken,
    progress: ProgressFn<'_>,
) -> Result<AudioData> {
    let channels = reference.channels();
    let frames = stage.frames();
    let mut out = create_pcm_audio(channels, frames, stage.sample_rate(), reference.bit_depth())?;
    let align_res = {
        let stage_slices = stage.channels_slices();
        let ref_slices = reference.channels_slices();
        let mut out_slices = split_channels_mut(out.as_mut_slice(), channels, frames);
        align_audio_into(
            &stage_slices,
            &ref_slices,
            stage.sample_rate(),
            token,
            true,
            &mut out_slices,
        )
    };
    match align_res {
        Ok(()) => {
            out.release_pages();
            Ok(out)
        }
        Err(PurivoxError::Cancelled) => Err(PurivoxError::Cancelled),
        Err(err) => {
            tracing::warn!("alignment failed; using original timeline: {}", err);
            report_progress(progress, 28, "align_fail");
            Ok(reference)
        }
    }
}

/// Cooperatively yielding whole-file reference cancellation engine.
pub async fn run_reference_job_async<Y: AsyncYield>(
    job: &ReferenceJob,
    token: &CancellationToken,
    progress: ProgressFn<'_>,
    yielder: &mut Y,
) -> Result<ProcessingResult> {
    job.validate()?;
    tracing::info!(
        "starting reference job: stage={} source={}",
        job.stage.display(),
        job.source.display()
    );

    report_progress(progress, 0, "loading_stage");
    yielder.yield_now().await;
    let stage = read_audio(&job.stage, token)?.into_stereo()?;
    report_progress(progress, 10, "loading_source");
    yielder.yield_now().await;
    let mut reference = read_audio(&job.source, token)?.into_stereo()?;
    if reference.sample_rate() != stage.sample_rate() {
        report_progress(progress, 18, "resampling");
        yielder.yield_now().await;
        reference = conform_rate(reference, stage.sample_rate(), token)?;
    }
    if job.auto_align {
        report_progress(progress, 25, "aligning");
        yielder.yield_now().await;
        reference = aligned_reference(&stage, reference, token, progress)?;
        yielder.yield_now().await;
    }

    let channels = stage.channels();
    let frames = stage.frames();
    let sample_rate = stage.sample_rate();
    let bit_depth = stage.bit_depth();
    let stage_rms_dbfs = compute_audio_rms_dbfs(&stage, token)?;
    stage.release_pages();
    reference.release_pages();

    let mut processed_audio = create_pcm_audio(channels, frames, sample_rate, bit_depth)?;
    let mut backing_audio = if job.tracks != OutputTracks::Vocal {
        Some(create_pcm_audio(channels, frames, sample_rate, bit_depth)?)
    } else {
        None
    };

    report_progress(progress, 32, "processing");
    yielder.yield_now().await;
    let block_progress = |done: usize, total: usize| {
        let pct = 32 + ((52.0 * done as f64 / total.max(1) as f64).round() as u8).min(52);
        report_progress(progress, pct, "processing");
    };
    process_audio_into_data_async(
        &stage,
        &reference,
        sample_rate,
        job.strength as f32 / 100.0,
        job.sigma as f32,
        token,
        &mut processed_audio,
        backing_audio.as_mut(),
        Some(&block_progress),
        yielder,
    )
    .await?;

    // Free decoded inputs before exporting WAV outputs.
    drop(stage);
    drop(reference);

    let (outputs, audio_stats, output_waveforms) = export_tracks_async(
        Some(processed_audio),
        backing_audio,
        &job.output,
        job.tracks,
        token,
        progress,
        yielder,
    )
    .await?;

    Ok(ProcessingResult {
        outputs,
        audio_stats,
        stage_rms_dbfs,
        output_waveforms,
    })
}

/// Whole-file reference cancellation engine.
pub fn run_reference_job(
    job: &ReferenceJob,
    token: &CancellationToken,
    progress: ProgressFn<'_>,
) -> Result<ProcessingResult> {
    block_on_ready(run_reference_job_async(
        job,
        token,
        progress,
        &mut SyncYield,
    ))
}

fn scaled_progress<'a>(
    progress: ProgressFn<'a>,
    low: u8,
    high: u8,
) -> impl Fn(ProgressEvent) + Send + Sync + 'a {
    move |mut event: ProgressEvent| {
        let span = (high as f64) - (low as f64);
        let mapped = (low as f64) + (span * event.value as f64 / 100.0).round();
        event.value = mapped.clamp(0.0, 100.0) as u8;
        progress(event);
    }
}

fn source_seconds(path: &Path) -> Option<f64> {
    let probe = probe_audio(path);
    if probe.supported && probe.sample_rate > 0 {
        Some(probe.duration_seconds)
    } else {
        None
    }
}

fn is_the_recordings_own_content(job: &IsolationJob, analysis: &StageAnalysis) -> bool {
    if job.sources.len() != 1 || analysis.matched_clips().len() != 1 {
        return false;
    }
    let seconds = match source_seconds(&job.sources[0]) {
        Some(s) => s,
        None => return false,
    };
    (seconds - analysis.duration_seconds).abs() <= WHOLE_RECORDING_TOLERANCE_SECONDS
}

fn timeline_was_edited(analysis: &StageAnalysis) -> bool {
    analysis.clips.iter().any(|c| c.manual)
        || analysis
            .clips
            .iter()
            .any(|c| c.kind != ClipKind::Unmatched && !c.enabled)
}

async fn cancel_as_a_whole_async<Y: AsyncYield>(
    job: &IsolationJob,
    analysis: StageAnalysis,
    token: &CancellationToken,
    progress: ProgressFn<'_>,
    key: &str,
    yielder: &mut Y,
) -> Result<IsolationResult> {
    report_progress(progress, 25, key);
    yielder.yield_now().await;
    let scaled = scaled_progress(progress, 25, 100);
    let ref_job = ReferenceJob {
        stage: job.stage.clone(),
        source: job.sources[0].clone(),
        output: job.output.clone(),
        strength: job.strength,
        sigma: job.sigma,
        auto_align: job.auto_align,
        tracks: job.tracks,
    };
    let result = run_reference_job_async(&ref_job, token, &scaled, yielder).await?;
    Ok(IsolationResult {
        analysis,
        outputs: result.outputs,
        audio_stats: result.audio_stats,
        stage_rms_dbfs: result.stage_rms_dbfs,
        output_waveforms: result.output_waveforms,
    })
}

/// Cooperatively yielding unified isolation entry point for single-threaded hosts (Web/`wasm32`).
pub async fn run_isolation_job_async<Y: AsyncYield>(
    job: &IsolationJob,
    analysis: Option<StageAnalysis>,
    token: &CancellationToken,
    progress: ProgressFn<'_>,
    yielder: &mut Y,
) -> Result<IsolationResult> {
    job.validate()?;
    let analysis = match analysis {
        Some(a) => a,
        None => {
            let scaled = scaled_progress(progress, 0, 25);
            analyze_stage_async(job, token, &scaled, yielder).await?
        }
    };
    let edited = timeline_was_edited(&analysis);

    if !analysis.matched_clips().is_empty() {
        if !edited && is_the_recordings_own_content(job, &analysis) {
            tracing::info!(
                "{} is the whole recording; cancelling it as one take",
                job.sources[0].display()
            );
            return cancel_as_a_whole_async(
                job,
                analysis,
                token,
                progress,
                "stage_whole_recording",
                yielder,
            )
            .await;
        }
        return render_stage_job_async(job, &analysis, token, progress, yielder).await;
    }

    if job.sources.len() > 1 || edited {
        return Err(PurivoxError::InvalidArgument(
            "no source could be matched to the stage audio".into(),
        ));
    }

    tracing::info!(
        "no source matched {}; cancelling the recording as a whole",
        job.stage.display()
    );
    cancel_as_a_whole_async(
        job,
        analysis,
        token,
        progress,
        "stage_match_fallback",
        yielder,
    )
    .await
}

/// Unified isolation entry point for one source or many.
pub fn run_isolation_job(
    job: &IsolationJob,
    analysis: Option<StageAnalysis>,
    token: &CancellationToken,
    progress: ProgressFn<'_>,
) -> Result<IsolationResult> {
    block_on_ready(run_isolation_job_async(
        job,
        analysis,
        token,
        progress,
        &mut SyncYield,
    ))
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::pin;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Waker};

    use super::*;
    use crate::shared::audio::{create_pcm_audio, write_wav_atomic};

    struct CountingYield {
        yields: usize,
    }

    impl AsyncYield for CountingYield {
        fn yield_now(&mut self) -> impl Future<Output = ()> + '_ {
            self.yields += 1;
            struct YieldOnce(bool);
            impl Future for YieldOnce {
                type Output = ();
                fn poll(
                    mut self: std::pin::Pin<&mut Self>,
                    _cx: &mut Context<'_>,
                ) -> Poll<Self::Output> {
                    if self.0 {
                        Poll::Ready(())
                    } else {
                        self.0 = true;
                        Poll::Pending
                    }
                }
            }
            YieldOnce(false)
        }
    }

    fn drive_coop<F: Future>(fut: F) -> (F::Output, usize) {
        let mut fut = pin!(fut);
        let mut cx = Context::from_waker(Waker::noop());
        let mut polls = 0usize;
        loop {
            polls += 1;
            if let Poll::Ready(out) = fut.as_mut().poll(&mut cx) {
                return (out, polls);
            }
        }
    }

    #[test]
    fn async_isolation_yields_cooperatively_and_emits_live_progress() {
        let dir = tempfile::tempdir().unwrap();
        let stage_path = dir.path().join("stage.wav");
        let source_path = dir.path().join("source.wav");
        let out_sync = dir.path().join("out_sync.wav");
        let out_async = dir.path().join("out_async.wav");

        let sr = 16_000u32;
        let frames = sr as usize * 3;
        let mut source = create_pcm_audio(2, frames, sr, 16).unwrap();
        let mut stage = create_pcm_audio(2, frames, sr, 16).unwrap();
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            let backing = 0.25 * (2.0 * std::f32::consts::PI * 220.0 * t).sin();
            let vocal = 0.2 * (2.0 * std::f32::consts::PI * 523.25 * t).sin();
            source.channel_mut(0)[i] = backing;
            source.channel_mut(1)[i] = backing;
            stage.channel_mut(0)[i] = backing + vocal;
            stage.channel_mut(1)[i] = backing + vocal;
        }
        let token = CancellationToken::new();
        write_wav_atomic(&source_path, &source, &token).unwrap();
        write_wav_atomic(&stage_path, &stage, &token).unwrap();

        let job_sync = IsolationJob {
            stage: stage_path.clone(),
            sources: vec![source_path.clone()],
            output: out_sync.clone(),
            strength: 75,
            sigma: 8,
            auto_align: false,
            tracks: OutputTracks::Vocal,
            stack: true,
        };
        let noop = |_: ProgressEvent| {};
        run_isolation_job(&job_sync, None, &token, &noop).unwrap();

        let job_async = IsolationJob {
            output: out_async.clone(),
            ..job_sync
        };
        let events = Arc::new(Mutex::new(Vec::<ProgressEvent>::new()));
        let ev_clone = Arc::clone(&events);
        let cb = move |ev: ProgressEvent| {
            ev_clone.lock().unwrap().push(ev);
        };
        let mut yielder = CountingYield { yields: 0 };
        let (res, polls) = drive_coop(run_isolation_job_async(
            &job_async,
            None,
            &token,
            &cb,
            &mut yielder,
        ));
        res.unwrap();

        assert!(
            yielder.yields >= 8,
            "expected multiple cooperative yield points, got {}",
            yielder.yields
        );
        assert_eq!(polls, yielder.yields + 1);

        let recorded = events.lock().unwrap();
        let keys: Vec<&str> = recorded.iter().map(|e| e.key.as_str()).collect();
        assert!(
            keys.contains(&"stage_loading"),
            "missing stage_loading: {keys:?}"
        );
        assert!(
            keys.contains(&"loading_stage"),
            "missing loading_stage: {keys:?}"
        );
        assert!(keys.contains(&"processing"), "missing processing: {keys:?}");
        assert!(keys.contains(&"saving"), "missing saving: {keys:?}");
        assert_eq!(recorded.last().map(|e| e.value), Some(100));

        // Output WAV must be bit-for-bit identical between sync and async paths.
        assert_eq!(
            std::fs::read(&out_sync).unwrap(),
            std::fs::read(&out_async).unwrap()
        );
    }
}
