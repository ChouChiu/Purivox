use std::path::{Path, PathBuf};

use crate::error::{PurivoxError, Result};
use crate::reference_removal::models::{OutputTracks, planned_outputs};
use crate::shared::audio::{
    AudioData, AudioStats, WaveformPeaks, compute_waveform_from_audio, export_audio_async,
};
use crate::shared::progress::{
    AsyncYield, CancellationToken, ProgressFn, SyncYield, block_on_ready, report_progress_kv,
};

/// Where each written stem's analysis and save land on the job's progress bar.
const STEM_PROGRESS: [(u8, u8); 2] = [(86, 89), (93, 96)];
const OUTPUT_WAVEFORM_BUCKETS: usize = 600;

/// Cooperatively yielding stem export sharing the exact same math as [`export_tracks`].
pub async fn export_tracks_async<Y: AsyncYield>(
    vocal: Option<AudioData>,
    backing: Option<AudioData>,
    output: &Path,
    tracks: OutputTracks,
    token: &CancellationToken,
    progress: ProgressFn<'_>,
    yielder: &mut Y,
) -> Result<(Vec<PathBuf>, Vec<AudioStats>, Vec<WaveformPeaks>)> {
    let stems: Vec<AudioData> = match tracks {
        OutputTracks::Vocal => {
            drop(backing);
            let v = vocal.ok_or_else(|| {
                PurivoxError::Internal("vocal audio missing for Vocal export".into())
            })?;
            vec![v]
        }
        OutputTracks::Backing => {
            drop(vocal);
            let b = backing.ok_or_else(|| {
                PurivoxError::Internal("backing audio missing for Backing export".into())
            })?;
            vec![b]
        }
        OutputTracks::Both => {
            let v = vocal.ok_or_else(|| {
                PurivoxError::Internal("vocal audio missing for Both export".into())
            })?;
            let b = backing.ok_or_else(|| {
                PurivoxError::Internal("backing audio missing for Both export".into())
            })?;
            vec![v, b]
        }
    };

    let planned = planned_outputs(output, tracks);
    let mut outputs = Vec::with_capacity(stems.len());
    let mut stats = Vec::with_capacity(stems.len());
    let mut waveforms = Vec::with_capacity(stems.len());

    for ((audio, path), (analysing, saving)) in stems
        .into_iter()
        .zip(planned)
        .zip(STEM_PROGRESS.iter().copied())
    {
        stats.push(
            export_audio_async(&audio, &path, token, progress, analysing, saving, yielder).await?,
        );
        waveforms.push(compute_waveform_from_audio(&audio, OUTPUT_WAVEFORM_BUCKETS));
        audio.release_pages();
        drop(audio);
        let resolved = std::fs::canonicalize(&path).unwrap_or(path);
        outputs.push(resolved);
        yielder.yield_now().await;
    }

    if let Some(first) = outputs.first() {
        report_progress_kv(
            progress,
            100,
            "done_status",
            &[("path", first.display().to_string())],
        );
    }
    tracing::info!(
        "wrote {}",
        outputs
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );

    Ok((outputs, stats, waveforms))
}

/// Write the stems `tracks` asks for, where `planned_outputs` names them.
/// Takes ownership so each stem's buffer is released immediately after export.
pub fn export_tracks(
    vocal: Option<AudioData>,
    backing: Option<AudioData>,
    output: &Path,
    tracks: OutputTracks,
    token: &CancellationToken,
    progress: ProgressFn<'_>,
) -> Result<(Vec<PathBuf>, Vec<AudioStats>, Vec<WaveformPeaks>)> {
    block_on_ready(export_tracks_async(
        vocal,
        backing,
        output,
        tracks,
        token,
        progress,
        &mut SyncYield,
    ))
}
