//! Typed `#[derive(JsObject)]` and `#[derive(PropEnum)]` DTOs bridging
//! `purivox-dsp` domain types across the NSH TypeScript boundary.

use std::path::PathBuf;

use nsh_core::JsonValue;
use nsh_core::prelude::*;
use purivox_dsp::fetch_audio::{
    CachedTrack as DspCachedTrack, CookieBrowser as DspCookieBrowser,
    CookieKeyring as DspCookieKeyring, ToolsAvailability as DspToolsAvailability,
    Track as DspTrack,
};
use purivox_dsp::playback::{PlaybackState as DspPlaybackState, TrackSlot as DspTrackSlot};
use purivox_dsp::reference_removal::{
    ClipKind as DspClipKind, IsolationJob as DspIsolationJob,
    IsolationResult as DspIsolationResult, OutputTracks as DspOutputTracks,
    StageAnalysis as DspStageAnalysis, TimelineClip as DspTimelineClip,
};
use purivox_dsp::shared::{
    AudioProbe as DspAudioProbe, AudioStats as DspAudioStats, ProgressEvent as DspProgressEvent,
    WaveformPeaks as DspWaveformPeaks,
};

/// Which audio tracks to export from an isolation job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum OutputTracks {
    /// Export only the isolated live vocal track.
    Vocal,
    /// Export only the reconstructed backing track.
    Backing,
    /// Export both the live vocal and backing tracks.
    Both,
}

impl From<OutputTracks> for DspOutputTracks {
    fn from(value: OutputTracks) -> Self {
        match value {
            OutputTracks::Vocal => Self::Vocal,
            OutputTracks::Backing => Self::Backing,
            OutputTracks::Both => Self::Both,
        }
    }
}

/// Classification of a segment in a stage recording timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum ClipKind {
    /// Full or primary matched song clip.
    Song,
    /// Short matched fragment of a song source.
    Fragment,
    /// Unmatched stage region (speech, applause, or silence).
    Unmatched,
}

impl From<ClipKind> for DspClipKind {
    fn from(value: ClipKind) -> Self {
        match value {
            ClipKind::Song => Self::Song,
            ClipKind::Fragment => Self::Fragment,
            ClipKind::Unmatched => Self::Unmatched,
        }
    }
}

impl From<DspClipKind> for ClipKind {
    fn from(value: DspClipKind) -> Self {
        match value {
            DspClipKind::Song => Self::Song,
            DspClipKind::Fragment => Self::Fragment,
            DspClipKind::Unmatched => Self::Unmatched,
        }
    }
}

/// Browser profile used by `yt-dlp` when importing cookies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum CookieBrowser {
    /// Do not import browser cookies.
    None,
    /// Brave browser cookies.
    Brave,
    /// Google Chrome cookies.
    Chrome,
    /// Chromium cookies.
    Chromium,
    /// Microsoft Edge cookies.
    Edge,
    /// Mozilla Firefox cookies.
    Firefox,
    /// Opera cookies.
    Opera,
    /// Apple Safari cookies.
    Safari,
    /// Vivaldi cookies.
    Vivaldi,
    /// Naver Whale cookies.
    Whale,
}

impl From<CookieBrowser> for DspCookieBrowser {
    fn from(value: CookieBrowser) -> Self {
        match value {
            CookieBrowser::None => Self::None,
            CookieBrowser::Brave => Self::Brave,
            CookieBrowser::Chrome => Self::Chrome,
            CookieBrowser::Chromium => Self::Chromium,
            CookieBrowser::Edge => Self::Edge,
            CookieBrowser::Firefox => Self::Firefox,
            CookieBrowser::Opera => Self::Opera,
            CookieBrowser::Safari => Self::Safari,
            CookieBrowser::Vivaldi => Self::Vivaldi,
            CookieBrowser::Whale => Self::Whale,
        }
    }
}

/// Linux keyring backend used by `yt-dlp` when decrypting browser cookies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum CookieKeyring {
    /// Let `yt-dlp` choose the keyring automatically.
    Auto,
    /// GNOME Keyring.
    GnomeKeyring,
    /// KDE KWallet 6.
    Kwallet6,
    /// KDE KWallet 5.
    Kwallet5,
    /// Legacy KDE KWallet.
    Kwallet,
    /// Unencrypted basic text store.
    BasicText,
}

impl From<CookieKeyring> for DspCookieKeyring {
    fn from(value: CookieKeyring) -> Self {
        match value {
            CookieKeyring::Auto => Self::Auto,
            CookieKeyring::GnomeKeyring => Self::GnomeKeyring,
            CookieKeyring::Kwallet6 => Self::Kwallet6,
            CookieKeyring::Kwallet5 => Self::Kwallet5,
            CookieKeyring::Kwallet => Self::Kwallet,
            CookieKeyring::BasicText => Self::BasicText,
        }
    }
}

/// Track slot selectable in the synchronized A/B/C audio preview player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum TrackSlot {
    /// Original stage/live recording.
    Stage,
    /// Isolated live vocal result.
    Vocal,
    /// Reconstructed backing track.
    Backing,
}

impl From<TrackSlot> for DspTrackSlot {
    fn from(value: TrackSlot) -> Self {
        match value {
            TrackSlot::Stage => Self::Stage,
            TrackSlot::Vocal => Self::Vocal,
            TrackSlot::Backing => Self::Backing,
        }
    }
}

impl From<DspTrackSlot> for TrackSlot {
    fn from(value: DspTrackSlot) -> Self {
        match value {
            DspTrackSlot::Stage => Self::Stage,
            DspTrackSlot::Vocal => Self::Vocal,
            DspTrackSlot::Backing => Self::Backing,
        }
    }
}

/// Lightweight metadata returned by probing an audio file header.
#[derive(Debug, Clone, JsObject)]
pub struct AudioProbe {
    /// Whether the file can be decoded by Purivox.
    pub supported: bool,
    /// File path probed.
    pub path: String,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Channel count.
    pub channels: u32,
    /// Total audio frames.
    pub frames: f64,
    /// Duration in seconds.
    pub duration_seconds: f64,
    /// Source bit depth (16 or 24 for WAV export parity).
    pub bit_depth: u32,
    /// Container or codec label.
    pub format: String,
    /// File size in bytes.
    pub file_size: f64,
    /// Optional error message when probing fails.
    pub error: Option<String>,
}

impl From<DspAudioProbe> for AudioProbe {
    fn from(value: DspAudioProbe) -> Self {
        Self {
            supported: value.supported,
            path: value.path.to_string_lossy().into_owned(),
            sample_rate: value.sample_rate,
            channels: value.channels as u32,
            frames: value.frames as f64,
            duration_seconds: value.duration_seconds,
            bit_depth: value.bit_depth as u32,
            format: value.format,
            file_size: value.file_size as f64,
            error: value.error,
        }
    }
}

/// Peak, RMS, and format telemetry for an exported audio track.
#[derive(Debug, Clone, JsObject)]
pub struct AudioStats {
    /// Output file path.
    pub path: String,
    /// Duration in seconds.
    pub duration_seconds: f64,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Channel count.
    pub channels: u32,
    /// Exported WAV bit depth.
    pub bit_depth: u32,
    /// Peak level in dBFS, or null for digital silence.
    pub peak_dbfs: Option<f64>,
    /// RMS level in dBFS, or null for digital silence.
    pub rms_dbfs: Option<f64>,
    /// Output file size in bytes.
    pub file_size: f64,
}

impl From<DspAudioStats> for AudioStats {
    fn from(value: DspAudioStats) -> Self {
        Self {
            path: value.path.to_string_lossy().into_owned(),
            duration_seconds: value.duration_seconds,
            sample_rate: value.sample_rate,
            channels: value.channels as u32,
            bit_depth: value.bit_depth as u32,
            peak_dbfs: value.peak_dbfs,
            rms_dbfs: value.rms_dbfs,
            file_size: value.file_size as f64,
        }
    }
}

/// Downsampled min/max/RMS peak envelope for waveform rendering.
#[derive(Debug, Clone, JsObject)]
pub struct WaveformPeaks {
    /// Number of peak buckets.
    pub buckets: u32,
    /// Audio duration in seconds.
    pub duration_seconds: f64,
    /// Minimum amplitude per bucket in `[-1, 1]`.
    pub mins: Vec<f64>,
    /// Maximum amplitude per bucket in `[-1, 1]`.
    pub maxs: Vec<f64>,
    /// Root-mean-square amplitude per bucket in `[0, 1]`.
    pub rms: Vec<f64>,
}

impl From<DspWaveformPeaks> for WaveformPeaks {
    fn from(value: DspWaveformPeaks) -> Self {
        Self {
            buckets: value.buckets as u32,
            duration_seconds: value.duration_seconds,
            mins: value.mins.into_iter().map(f64::from).collect(),
            maxs: value.maxs.into_iter().map(f64::from).collect(),
            rms: value.rms.into_iter().map(f64::from).collect(),
        }
    }
}

/// A single matched or unmatched segment on the stage timeline.
#[derive(Debug, Clone, JsObject)]
pub struct TimelineClip {
    /// Segment classification (`song`, `fragment`, or `unmatched`).
    pub kind: ClipKind,
    /// Start time in the stage recording (seconds).
    pub stage_start: f64,
    /// End time in the stage recording (seconds).
    pub stage_end: f64,
    /// Matched song source file path, if any.
    pub source: Option<String>,
    /// Zero-based index into the job's `sources` array, if any.
    pub source_index: Option<u32>,
    /// Start time inside the song source (seconds).
    pub source_start: f64,
    /// End time inside the song source (seconds).
    pub source_end: f64,
    /// Match confidence score in `[0, 1]`.
    pub confidence: f64,
    /// Whether this clip will be cancelled during rendering.
    pub enabled: bool,
    /// Whether this clip was added manually by the user.
    pub manual: bool,
    /// Estimated playback tempo ratio (`1.0` = nominal speed).
    pub speed: f64,
}

impl From<TimelineClip> for DspTimelineClip {
    fn from(value: TimelineClip) -> Self {
        Self {
            kind: value.kind.into(),
            stage_start: value.stage_start,
            stage_end: value.stage_end,
            source: value.source.map(PathBuf::from),
            source_index: value.source_index.map(|i| i as usize),
            source_start: value.source_start,
            source_end: value.source_end,
            confidence: value.confidence,
            enabled: value.enabled,
            manual: value.manual,
            speed: value.speed,
        }
    }
}

impl From<DspTimelineClip> for TimelineClip {
    fn from(value: DspTimelineClip) -> Self {
        Self {
            kind: value.kind.into(),
            stage_start: value.stage_start,
            stage_end: value.stage_end,
            source: value.source.map(|p| p.to_string_lossy().into_owned()),
            source_index: value.source_index.map(|i| i as u32),
            source_start: value.source_start,
            source_end: value.source_end,
            confidence: value.confidence,
            enabled: value.enabled,
            manual: value.manual,
            speed: value.speed,
        }
    }
}

/// Complete timeline analysis of a stage recording against song sources.
#[derive(Debug, Clone, JsObject)]
pub struct StageAnalysis {
    /// Total duration of the stage recording in seconds.
    pub duration_seconds: f64,
    /// Ordered timeline clips covering matched ranges and gaps.
    pub clips: Vec<TimelineClip>,
    /// Song sources that produced no credible match.
    pub missing_sources: Vec<String>,
}

impl From<StageAnalysis> for DspStageAnalysis {
    fn from(value: StageAnalysis) -> Self {
        Self {
            duration_seconds: value.duration_seconds,
            clips: value.clips.into_iter().map(Into::into).collect(),
            missing_sources: value
                .missing_sources
                .into_iter()
                .map(PathBuf::from)
                .collect(),
        }
    }
}

impl From<DspStageAnalysis> for StageAnalysis {
    fn from(value: DspStageAnalysis) -> Self {
        Self {
            duration_seconds: value.duration_seconds,
            clips: value.clips.into_iter().map(Into::into).collect(),
            missing_sources: value
                .missing_sources
                .into_iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
        }
    }
}

/// Input parameters for analyzing or running a vocal isolation job.
#[derive(Debug, Clone, JsObject)]
pub struct IsolationJobParams {
    /// Path to the stage/live recording.
    pub stage: String,
    /// One or more song source file paths.
    pub sources: Vec<String>,
    /// Primary output WAV path.
    pub output: String,
    /// Cancellation strength (`0..=100`).
    pub strength: u32,
    /// Adaptive transfer context window (`0` = automatic multi-scale, or `1`, `3`, `8`, `16`).
    pub sigma: u32,
    /// Whether to run alignment and clock-drift tracking.
    pub auto_align: bool,
    /// Which output tracks to export (`vocal`, `backing`, `both`).
    pub tracks: OutputTracks,
    /// Whether to allow overlapping multi-source stacking.
    pub stack: bool,
    /// Optional explicit output WAV path for the backing track.
    pub backing_output_path: Option<String>,
    /// Optional pre-computed or user-edited timeline analysis.
    pub analysis: Option<StageAnalysis>,
}

impl IsolationJobParams {
    pub fn to_dsp_job(&self) -> DspIsolationJob {
        DspIsolationJob {
            stage: PathBuf::from(&self.stage),
            sources: self.sources.iter().map(PathBuf::from).collect(),
            output: PathBuf::from(&self.output),
            strength: self.strength,
            sigma: self.sigma,
            auto_align: self.auto_align,
            tracks: self.tracks.into(),
            stack: self.stack,
        }
    }
}

/// Completed vocal isolation outputs, timeline, telemetry, and elapsed time.
#[derive(Debug, Clone, JsObject)]
pub struct IsolationResult {
    /// Final timeline analysis used for rendering.
    pub analysis: StageAnalysis,
    /// Paths of written WAV files.
    pub outputs: Vec<String>,
    /// Peak/RMS statistics for each written output file.
    pub audio_stats: Vec<AudioStats>,
    /// True RMS level in dBFS of the original stage recording.
    pub stage_rms_dbfs: Option<f64>,
    /// Precomputed min/max/RMS waveforms for each exported track.
    pub output_waveforms: Vec<WaveformPeaks>,
    /// Total wall-clock processing time in milliseconds.
    pub elapsed_ms: f64,
}

impl IsolationResult {
    pub fn from_dsp(value: DspIsolationResult, elapsed_ms: f64) -> Self {
        Self {
            analysis: value.analysis.into(),
            outputs: value
                .outputs
                .into_iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            audio_stats: value.audio_stats.into_iter().map(Into::into).collect(),
            stage_rms_dbfs: value.stage_rms_dbfs,
            output_waveforms: value.output_waveforms.into_iter().map(Into::into).collect(),
            elapsed_ms,
        }
    }
}

/// Untranslated progress update emitted by DSP and download jobs.
#[derive(Debug, Clone, JsObject)]
pub struct ProgressEvent {
    /// Percentage complete (`0..=100`).
    pub value: u32,
    /// Localization key describing the current phase.
    pub key: String,
    /// Interpolation key/value map for the localization string.
    pub values: JsonValue,
}

impl From<DspProgressEvent> for ProgressEvent {
    fn from(value: DspProgressEvent) -> Self {
        let map: serde_json::Map<String, serde_json::Value> = value
            .values
            .into_iter()
            .map(|(k, v)| (k, serde_json::Value::String(v)))
            .collect();
        Self {
            value: u32::from(value.value),
            key: value.key,
            values: serde_json::Value::Object(map),
        }
    }
}

/// Metadata for a remote track discovered via `yt-dlp`.
#[derive(Debug, Clone, JsObject)]
pub struct TrackInfo {
    /// Source webpage or media URL.
    pub url: String,
    /// Platform video/track identifier.
    pub identifier: String,
    /// Track title.
    pub title: String,
    /// Channel or uploader name.
    pub uploader: String,
    /// Formatted artist/uploader credit line.
    pub credit: String,
    /// Duration in seconds.
    pub duration: f64,
    /// Credited artists, when available.
    pub artists: Vec<String>,
}

impl From<DspTrack> for TrackInfo {
    fn from(value: DspTrack) -> Self {
        let credit = value.credit();
        Self {
            url: value.url,
            identifier: value.identifier,
            title: value.title,
            uploader: value.uploader,
            credit,
            duration: value.duration,
            artists: value.artists,
        }
    }
}

/// A downloaded audio track stored in the local Purivox download cache.
#[derive(Debug, Clone, JsObject)]
pub struct CachedTrack {
    /// Track metadata.
    pub track: TrackInfo,
    /// Local file path.
    pub path: String,
    /// File size in bytes.
    pub size: f64,
    /// Unix timestamp string when downloaded.
    pub downloaded: String,
}

impl From<DspCachedTrack> for CachedTrack {
    fn from(value: DspCachedTrack) -> Self {
        Self {
            track: value.track.into(),
            path: value.path.to_string_lossy().into_owned(),
            size: value.size as f64,
            downloaded: value.downloaded,
        }
    }
}

/// Availability of optional external CLI tools (`yt-dlp` and `ffmpeg`).
#[derive(Debug, Clone, JsObject)]
pub struct DownloadToolsStatus {
    /// Whether `yt-dlp` is available on `PATH`.
    pub yt_dlp: bool,
    /// Whether `ffmpeg` is available on `PATH`.
    pub ffmpeg: bool,
}

impl From<DspToolsAvailability> for DownloadToolsStatus {
    fn from(value: DspToolsAvailability) -> Self {
        Self {
            yt_dlp: value.yt_dlp,
            ffmpeg: value.ffmpeg,
        }
    }
}

/// Snapshot of the synchronized A/B/C audio preview player state.
#[derive(Debug, Clone, JsObject)]
pub struct PlaybackState {
    /// Whether at least one track is loaded.
    pub loaded: bool,
    /// Whether playback is currently active.
    pub playing: bool,
    /// Currently audible track slot.
    pub active_track: TrackSlot,
    /// Track slots loaded and available for instant switching.
    pub available_tracks: Vec<TrackSlot>,
    /// Current playback position in seconds.
    pub position_seconds: f64,
    /// Total loaded duration in seconds.
    pub duration_seconds: f64,
    /// Output volume in `[0, 1]`.
    pub volume: f64,
    /// Whether audio output is muted.
    pub muted: bool,
    /// Start of active A/B loop range in seconds, if enabled.
    pub loop_start_seconds: Option<f64>,
    /// End of active A/B loop range in seconds, if enabled.
    pub loop_end_seconds: Option<f64>,
    /// Instantaneous left-channel output peak level in `[0, 1]`.
    pub level_left: f64,
    /// Instantaneous right-channel output peak level in `[0, 1]`.
    pub level_right: f64,
}

impl From<DspPlaybackState> for PlaybackState {
    fn from(value: DspPlaybackState) -> Self {
        Self {
            loaded: value.loaded,
            playing: value.playing,
            active_track: value.active_track.into(),
            available_tracks: value.available_tracks.into_iter().map(Into::into).collect(),
            position_seconds: value.position_seconds,
            duration_seconds: value.duration_seconds,
            volume: f64::from(value.volume),
            muted: value.muted,
            loop_start_seconds: value.loop_start_seconds,
            loop_end_seconds: value.loop_end_seconds,
            level_left: f64::from(value.level_left),
            level_right: f64::from(value.level_right),
        }
    }
}

/// Serialized DSP cancellation block dispatched to a browser Web Worker.
#[derive(Debug, Clone, JsObject)]
pub struct WorkerBlockRequest {
    /// Unique correlation identifier passed back to `complete_web_worker_block`.
    pub id: u32,
    /// Little-endian binary cancel-block request payload (`PVB1`).
    pub payload: Vec<u8>,
}
