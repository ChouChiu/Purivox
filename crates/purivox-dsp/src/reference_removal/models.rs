use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{PurivoxError, Result};
use crate::shared::audio::{AudioStats, WaveformPeaks};

pub const SIGMA_AUTO: u32 = 0;
pub const SIGMA_CHOICES: [u32; 5] = [SIGMA_AUTO, 1, 3, 8, 16];
pub const DEFAULT_SIGMA: u32 = SIGMA_AUTO;
pub const STRENGTH_MINIMUM: u32 = 0;
pub const STRENGTH_MAXIMUM: u32 = 100;
pub const DEFAULT_STRENGTH: u32 = 100;

pub const VOCAL_MARKER: &str = "_vocals";
pub const BACKING_MARKER: &str = "_backing";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum OutputTracks {
    #[default]
    Vocal,
    Backing,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClipKind {
    Song,
    Fragment,
    Unmatched,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineClip {
    pub kind: ClipKind,
    pub stage_start: f64,
    pub stage_end: f64,
    pub source: Option<PathBuf>,
    pub source_index: Option<usize>,
    pub source_start: f64,
    pub source_end: f64,
    pub confidence: f64,
    pub enabled: bool,
    pub manual: bool,
    pub speed: f64,
}

impl TimelineClip {
    pub fn unmatched(stage_start: f64, stage_end: f64) -> Result<Self> {
        let clip = Self {
            kind: ClipKind::Unmatched,
            stage_start,
            stage_end,
            source: None,
            source_index: None,
            source_start: 0.0,
            source_end: 0.0,
            confidence: 0.0,
            enabled: false,
            manual: false,
            speed: 1.0,
        };
        clip.validate()?;
        Ok(clip)
    }

    pub fn validate(&self) -> Result<()> {
        if self.stage_start < 0.0 || self.stage_end <= self.stage_start {
            return Err(PurivoxError::InvalidArgument(
                "timeline clip must have a positive duration".into(),
            ));
        }
        if self.kind == ClipKind::Unmatched {
            if self.source.is_some() || self.source_index.is_some() {
                return Err(PurivoxError::InvalidArgument(
                    "unmatched clips must not reference a source".into(),
                ));
            }
            if self.manual {
                return Err(PurivoxError::InvalidArgument(
                    "unmatched clips cannot be manual".into(),
                ));
            }
        } else {
            if self.source.is_none() || self.source_index.is_none() {
                return Err(PurivoxError::InvalidArgument(
                    "matched clips require a source".into(),
                ));
            }
            if self.source_start < 0.0 || self.source_end <= self.source_start {
                return Err(PurivoxError::InvalidArgument(
                    "matched source range must have a positive duration".into(),
                ));
            }
        }
        if !(0.0..=1.0).contains(&self.confidence) {
            return Err(PurivoxError::InvalidArgument(
                "confidence must be in [0, 1]".into(),
            ));
        }
        if !(0.25..=4.0).contains(&self.speed) {
            return Err(PurivoxError::InvalidArgument(
                "speed must be within [0.25, 4]".into(),
            ));
        }
        Ok(())
    }

    pub fn duration(&self) -> f64 {
        self.stage_end - self.stage_start
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StageAnalysis {
    pub duration_seconds: f64,
    pub clips: Vec<TimelineClip>,
    pub missing_sources: Vec<PathBuf>,
}

impl StageAnalysis {
    pub fn matched_clips(&self) -> Vec<&TimelineClip> {
        self.clips
            .iter()
            .filter(|c| c.kind != ClipKind::Unmatched && c.enabled)
            .collect()
    }

    pub fn song_clips(&self) -> Vec<&TimelineClip> {
        self.clips
            .iter()
            .filter(|c| c.kind == ClipKind::Song)
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReferenceJob {
    pub stage: PathBuf,
    pub source: PathBuf,
    pub output: PathBuf,
    pub strength: u32,
    pub sigma: u32,
    pub auto_align: bool,
    pub tracks: OutputTracks,
}

impl ReferenceJob {
    pub fn validate(&self) -> Result<()> {
        if self.stage.as_os_str().is_empty() {
            return Err(PurivoxError::InvalidArgument("warn_no_stage".into()));
        }
        if self.source.as_os_str().is_empty() {
            return Err(PurivoxError::InvalidArgument("warn_no_source".into()));
        }
        if self.output.as_os_str().is_empty() {
            return Err(PurivoxError::InvalidArgument("warn_no_out".into()));
        }
        validate_reference_settings(self.strength, self.sigma)?;
        validate_job_paths(
            &self.stage,
            std::slice::from_ref(&self.source),
            &self.output,
            self.tracks,
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IsolationJob {
    pub stage: PathBuf,
    pub sources: Vec<PathBuf>,
    pub output: PathBuf,
    pub strength: u32,
    pub sigma: u32,
    pub auto_align: bool,
    pub tracks: OutputTracks,
    pub stack: bool,
}

impl IsolationJob {
    pub fn validate(&self) -> Result<()> {
        if self.stage.as_os_str().is_empty() {
            return Err(PurivoxError::InvalidArgument("warn_no_stage".into()));
        }
        if self.sources.is_empty() || self.sources.iter().any(|s| s.as_os_str().is_empty()) {
            return Err(PurivoxError::InvalidArgument("warn_no_source".into()));
        }
        if self.output.as_os_str().is_empty() {
            return Err(PurivoxError::InvalidArgument("warn_no_out".into()));
        }
        validate_reference_settings(self.strength, self.sigma)?;
        validate_job_paths(&self.stage, &self.sources, &self.output, self.tracks)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessingResult {
    pub outputs: Vec<PathBuf>,
    pub audio_stats: Vec<AudioStats>,
    pub stage_rms_dbfs: Option<f64>,
    pub output_waveforms: Vec<WaveformPeaks>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IsolationResult {
    pub analysis: StageAnalysis,
    pub outputs: Vec<PathBuf>,
    pub audio_stats: Vec<AudioStats>,
    pub stage_rms_dbfs: Option<f64>,
    pub output_waveforms: Vec<WaveformPeaks>,
}

pub fn validate_reference_settings(strength: u32, sigma: u32) -> Result<()> {
    if !(STRENGTH_MINIMUM..=STRENGTH_MAXIMUM).contains(&strength) || !SIGMA_CHOICES.contains(&sigma)
    {
        return Err(PurivoxError::InvalidArgument(
            "warn_invalid_parameters".into(),
        ));
    }
    Ok(())
}

pub fn backing_path(output: &Path) -> PathBuf {
    let stem = output
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let base = stem.strip_suffix(VOCAL_MARKER).unwrap_or(stem);
    let ext = output.extension().and_then(|s| s.to_str()).unwrap_or("wav");
    output.with_file_name(format!("{base}{BACKING_MARKER}.{ext}"))
}

pub fn default_output_path(stage: &Path, tracks: OutputTracks) -> PathBuf {
    let stem = stage
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let marker = match tracks {
        OutputTracks::Backing => BACKING_MARKER,
        OutputTracks::Vocal | OutputTracks::Both => VOCAL_MARKER,
    };
    stage.with_file_name(format!("{stem}{marker}.wav"))
}

pub fn planned_outputs(output: &Path, tracks: OutputTracks) -> Vec<PathBuf> {
    match tracks {
        OutputTracks::Both => vec![output.to_path_buf(), backing_path(output)],
        OutputTracks::Vocal | OutputTracks::Backing => vec![output.to_path_buf()],
    }
}

fn canonical_or_normalized(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| {
        if let (Some(parent), Some(name)) = (p.parent(), p.file_name())
            && let Ok(cp) = std::fs::canonicalize(parent)
        {
            return cp.join(name);
        }
        p.to_path_buf()
    })
}

pub fn path_conflict(
    stage: &Path,
    sources: &[PathBuf],
    output: &Path,
    tracks: OutputTracks,
) -> Option<&'static str> {
    let resolved_stage = canonical_or_normalized(stage);
    let mut inputs = Vec::with_capacity(sources.len() + 1);
    inputs.push(resolved_stage.clone());
    for s in sources {
        let rs = canonical_or_normalized(s);
        if rs == resolved_stage {
            return Some("warn_same_inputs");
        }
        inputs.push(rs);
    }
    for out in planned_outputs(output, tracks) {
        let ro = canonical_or_normalized(&out);
        if inputs.iter().any(|i| i == &ro) {
            return Some("warn_output_conflict");
        }
    }
    None
}

pub fn output_conflicts_with_inputs(stage: &Path, sources: &[PathBuf], output: &Path) -> bool {
    let ro = canonical_or_normalized(output);
    if canonical_or_normalized(stage) == ro {
        return true;
    }
    sources.iter().any(|s| canonical_or_normalized(s) == ro)
}

pub fn validate_job_paths(
    stage: &Path,
    sources: &[PathBuf],
    output: &Path,
    tracks: OutputTracks,
) -> Result<()> {
    if let Some(msg) = path_conflict(stage, sources, output, tracks) {
        return Err(PurivoxError::InvalidArgument(msg.into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_validation_keys() {
        assert_eq!(DEFAULT_STRENGTH, 100);
        assert_eq!(DEFAULT_SIGMA, SIGMA_AUTO);

        let base = IsolationJob {
            stage: PathBuf::from("stage.wav"),
            sources: vec![PathBuf::from("source.wav")],
            output: PathBuf::from("stage_vocals.wav"),
            strength: DEFAULT_STRENGTH,
            sigma: DEFAULT_SIGMA,
            auto_align: true,
            tracks: OutputTracks::Both,
            stack: false,
        };
        assert!(base.validate().is_ok());

        let mut no_stage = base.clone();
        no_stage.stage = PathBuf::new();
        assert!(matches!(
            no_stage.validate(),
            Err(PurivoxError::InvalidArgument(k)) if k == "warn_no_stage"
        ));

        let mut no_source = base.clone();
        no_source.sources.clear();
        assert!(matches!(
            no_source.validate(),
            Err(PurivoxError::InvalidArgument(k)) if k == "warn_no_source"
        ));

        let mut no_out = base.clone();
        no_out.output = PathBuf::new();
        assert!(matches!(
            no_out.validate(),
            Err(PurivoxError::InvalidArgument(k)) if k == "warn_no_out"
        ));

        let mut bad_sigma = base.clone();
        bad_sigma.sigma = 5;
        assert!(matches!(
            bad_sigma.validate(),
            Err(PurivoxError::InvalidArgument(k)) if k == "warn_invalid_parameters"
        ));

        let mut same = base.clone();
        same.sources = vec![PathBuf::from("stage.wav")];
        assert!(matches!(
            same.validate(),
            Err(PurivoxError::InvalidArgument(k)) if k == "warn_same_inputs"
        ));

        let mut conflict = base;
        conflict.output = PathBuf::from("source.wav");
        assert!(matches!(
            conflict.validate(),
            Err(PurivoxError::InvalidArgument(k)) if k == "warn_output_conflict"
        ));
    }
}
