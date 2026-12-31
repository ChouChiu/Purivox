use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

#[cfg(not(target_arch = "wasm32"))]
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::shared::audio::vfs::{path_exists_file, virtual_file_len};
use crate::shared::audio::{AudioData, conform_rate, read_audio};
use crate::shared::progress::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TrackSlot {
    Stage,
    Vocal,
    Backing,
}

impl TrackSlot {
    fn to_u8(self) -> u8 {
        match self {
            Self::Stage => 0,
            Self::Vocal => 1,
            Self::Backing => 2,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Vocal,
            2 => Self::Backing,
            _ => Self::Stage,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaybackState {
    pub loaded: bool,
    pub playing: bool,
    pub active_track: TrackSlot,
    pub available_tracks: Vec<TrackSlot>,
    pub position_seconds: f64,
    pub duration_seconds: f64,
    pub volume: f32,
    pub muted: bool,
    pub loop_start_seconds: Option<f64>,
    pub loop_end_seconds: Option<f64>,
    pub level_left: f32,
    pub level_right: f32,
}

#[derive(Clone, PartialEq, Eq)]
struct FileStamp {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    if let Some(len) = virtual_file_len(path) {
        return Some(FileStamp {
            path: path.to_path_buf(),
            len,
            modified: None,
        });
    }
    let meta = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        path: path.to_path_buf(),
        len: meta.len(),
        modified: meta.modified().ok(),
    })
}

struct LoadedTracks {
    sample_rate: u32,
    frames: usize,
    stage: Option<Arc<AudioData>>,
    stage_stamp: Option<FileStamp>,
    vocal: Option<AudioData>,
    backing: Option<AudioData>,
}

/// Decoded and rate-conformed tracks ready to be swapped into [`AudioPlayer`]
/// without holding any player lock during disk I/O or resampling.
pub struct PreparedTracks {
    sample_rate: u32,
    frames: usize,
    default_slot: TrackSlot,
    loaded: Option<LoadedTracks>,
}

impl LoadedTracks {
    fn available(&self) -> Vec<TrackSlot> {
        let mut out = Vec::with_capacity(3);
        if self.stage.is_some() {
            out.push(TrackSlot::Stage);
        }
        if self.vocal.is_some() {
            out.push(TrackSlot::Vocal);
        }
        if self.backing.is_some() {
            out.push(TrackSlot::Backing);
        }
        out
    }

    fn track(&self, slot: TrackSlot) -> Option<&AudioData> {
        match slot {
            TrackSlot::Stage => self.stage.as_deref(),
            TrackSlot::Vocal => self.vocal.as_ref(),
            TrackSlot::Backing => self.backing.as_ref(),
        }
    }
}

struct SharedEngine {
    tracks: Mutex<Option<LoadedTracks>>,
    stage_path: Mutex<Option<PathBuf>>,
    playing: AtomicBool,
    muted: AtomicBool,
    active_slot: AtomicU8,
    volume_bits: AtomicU32,
    /// Current playback sample position in the loaded tracks' sample rate.
    frame_pos: AtomicU64,
    sample_rate: AtomicU32,
    total_frames: AtomicU64,
    loop_enabled: AtomicBool,
    loop_start_frame: AtomicU64,
    loop_end_frame: AtomicU64,
    level_left_bits: AtomicU32,
    level_right_bits: AtomicU32,
}

impl SharedEngine {
    fn new() -> Self {
        Self {
            tracks: Mutex::new(None),
            stage_path: Mutex::new(None),
            playing: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            active_slot: AtomicU8::new(TrackSlot::Vocal.to_u8()),
            volume_bits: AtomicU32::new(1.0f32.to_bits()),
            frame_pos: AtomicU64::new(0),
            sample_rate: AtomicU32::new(44_100),
            total_frames: AtomicU64::new(0),
            loop_enabled: AtomicBool::new(false),
            loop_start_frame: AtomicU64::new(0),
            loop_end_frame: AtomicU64::new(0),
            level_left_bits: AtomicU32::new(0.0f32.to_bits()),
            level_right_bits: AtomicU32::new(0.0f32.to_bits()),
        }
    }

    fn clear_levels(&self) {
        self.level_left_bits
            .store(0.0f32.to_bits(), Ordering::Relaxed);
        self.level_right_bits
            .store(0.0f32.to_bits(), Ordering::Relaxed);
    }

    fn snapshot(&self) -> PlaybackState {
        let guard = self.tracks.lock().unwrap_or_else(|p| p.into_inner());
        let (loaded, available_tracks, duration_seconds) = match guard.as_ref() {
            Some(t) => (
                true,
                t.available(),
                t.frames as f64 / t.sample_rate.max(1) as f64,
            ),
            None => (false, Vec::new(), 0.0),
        };
        let sr = self.sample_rate.load(Ordering::Relaxed).max(1) as f64;
        let pos = self.frame_pos.load(Ordering::Relaxed) as f64 / sr;
        let playing = self.playing.load(Ordering::Relaxed);
        let (loop_start_seconds, loop_end_seconds) = if self.loop_enabled.load(Ordering::Relaxed) {
            let ls = self.loop_start_frame.load(Ordering::Relaxed) as f64 / sr;
            let le = self.loop_end_frame.load(Ordering::Relaxed) as f64 / sr;
            if le > ls {
                (Some(ls), Some(le.min(duration_seconds)))
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };
        let (level_left, level_right) = if playing {
            (
                f32::from_bits(self.level_left_bits.load(Ordering::Relaxed)),
                f32::from_bits(self.level_right_bits.load(Ordering::Relaxed)),
            )
        } else {
            (0.0, 0.0)
        };
        PlaybackState {
            loaded,
            playing,
            active_track: TrackSlot::from_u8(self.active_slot.load(Ordering::Relaxed)),
            available_tracks,
            position_seconds: pos.min(duration_seconds),
            duration_seconds,
            volume: f32::from_bits(self.volume_bits.load(Ordering::Relaxed)),
            muted: self.muted.load(Ordering::Relaxed),
            loop_start_seconds,
            loop_end_seconds,
            level_left,
            level_right,
        }
    }
}

/// Synchronized multi-track audio player for instant de-clicked A/B/C comparison
/// between Stage, Live Vocal, and Backing tracks. Gracefully operates in headless
/// mode when no system audio output device is available.
pub struct AudioPlayer {
    shared: Arc<SharedEngine>,
    #[cfg(not(target_arch = "wasm32"))]
    stream: Option<cpal::Stream>,
}

// Safety: cpal::Stream is kept on the owning player and only dropped/recreated under &mut self.
unsafe impl Send for AudioPlayer {}

impl AudioPlayer {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(SharedEngine::new()),
            #[cfg(not(target_arch = "wasm32"))]
            stream: None,
        }
    }

    /// Snapshot an unchanged cached stage buffer from this player so background loads
    /// can skip re-decoding `stage` when only `vocal`/`backing` are added after processing.
    pub fn cached_stage_for(&self, stage: Option<&Path>) -> Option<Arc<AudioData>> {
        let path = stage?;
        let wanted = file_stamp(path)?;
        let guard = self.shared.tracks.lock().unwrap_or_else(|p| p.into_inner());
        let loaded = guard.as_ref()?;
        if loaded.stage_stamp.as_ref() == Some(&wanted) {
            return loaded.stage.clone();
        }
        None
    }

    /// Decodes and resamples up to three tracks concurrently without touching player state
    /// or holding any locks, so callers can run this on a background thread.
    pub fn prepare_tracks(
        stage: Option<&Path>,
        vocal: Option<&Path>,
        backing: Option<&Path>,
    ) -> Result<PreparedTracks> {
        Self::prepare_tracks_reusing_stage(stage, vocal, backing, None)
    }

    /// Concurrent track decoder that optionally reuses an already-decoded stage `Arc<AudioData>`.
    pub fn prepare_tracks_reusing_stage(
        stage: Option<&Path>,
        vocal: Option<&Path>,
        backing: Option<&Path>,
        cached_stage: Option<Arc<AudioData>>,
    ) -> Result<PreparedTracks> {
        let token = CancellationToken::new();
        let stage_stamp = stage.and_then(file_stamp);
        let stage_already_valid = cached_stage.is_some();

        let load_stage = || -> Result<Option<Arc<AudioData>>> {
            if let Some(arc) = cached_stage {
                return Ok(Some(arc));
            }
            match stage {
                Some(p) if path_exists_file(p) => {
                    Ok(Some(Arc::new(read_audio(p, &token)?.into_stereo()?)))
                }
                _ => Ok(None),
            }
        };
        let load_vocal = || -> Result<Option<AudioData>> {
            match vocal {
                Some(p) if path_exists_file(p) => Ok(Some(read_audio(p, &token)?.into_stereo()?)),
                _ => Ok(None),
            }
        };
        let load_backing = || -> Result<Option<AudioData>> {
            match backing {
                Some(p) if path_exists_file(p) => Ok(Some(read_audio(p, &token)?.into_stereo()?)),
                _ => Ok(None),
            }
        };

        #[cfg(not(target_arch = "wasm32"))]
        let (stage_res, (vocal_res, backing_res)) =
            rayon::join(load_stage, || rayon::join(load_vocal, load_backing));
        #[cfg(target_arch = "wasm32")]
        let (stage_res, (vocal_res, backing_res)) = (load_stage(), (load_vocal(), load_backing()));

        let mut stage_audio = stage_res?;
        let mut vocal_audio = vocal_res?;
        let mut backing_audio = backing_res?;

        let target_sr = vocal_audio
            .as_ref()
            .map(|a| a.sample_rate())
            .or_else(|| stage_audio.as_ref().map(|a| a.sample_rate()))
            .or_else(|| backing_audio.as_ref().map(|a| a.sample_rate()))
            .unwrap_or(44_100);

        if !stage_already_valid {
            if let Some(arc) = stage_audio.take() {
                if arc.sample_rate() == target_sr {
                    stage_audio = Some(arc);
                } else {
                    let owned = match Arc::try_unwrap(arc) {
                        Ok(audio) => audio,
                        Err(arc) => arc.slice_frames(0, arc.frames())?,
                    };
                    let conformed = conform_rate(owned, target_sr, &token)?;
                    stage_audio = Some(Arc::new(conformed));
                }
            }
        } else if let Some(ref arc) = stage_audio
            && arc.sample_rate() != target_sr
        {
            let conformed = crate::shared::audio::resample_audio(arc, target_sr, &token)?;
            stage_audio = Some(Arc::new(conformed));
        }

        if let Some(a) = vocal_audio.take() {
            vocal_audio = Some(conform_rate(a, target_sr, &token)?);
        }
        if let Some(a) = backing_audio.take() {
            backing_audio = Some(conform_rate(a, target_sr, &token)?);
        }

        let frames = [
            stage_audio.as_ref().map(|a| a.frames()).unwrap_or(0),
            vocal_audio.as_ref().map(|a| a.frames()).unwrap_or(0),
            backing_audio.as_ref().map(|a| a.frames()).unwrap_or(0),
        ]
        .into_iter()
        .max()
        .unwrap_or(0);

        let default_slot = if vocal_audio.is_some() {
            TrackSlot::Vocal
        } else if backing_audio.is_some() {
            TrackSlot::Backing
        } else {
            TrackSlot::Stage
        };

        // Release inactive track pages so only the active track stays resident at rest.
        if default_slot != TrackSlot::Stage
            && let Some(ref s) = stage_audio
        {
            s.release_pages();
        }
        if default_slot != TrackSlot::Vocal
            && let Some(ref v) = vocal_audio
        {
            v.release_pages();
        }
        if default_slot != TrackSlot::Backing
            && let Some(ref b) = backing_audio
        {
            b.release_pages();
        }

        let loaded = if frames > 0 {
            Some(LoadedTracks {
                sample_rate: target_sr,
                frames,
                stage: stage_audio,
                stage_stamp,
                vocal: vocal_audio,
                backing: backing_audio,
            })
        } else {
            None
        };

        Ok(PreparedTracks {
            sample_rate: target_sr,
            frames,
            default_slot,
            loaded,
        })
    }

    /// Swaps previously prepared tracks into the player. The hardware output
    /// stream is opened lazily on [`Self::play`] so idle tracks never keep an
    /// OS audio callback thread awake.
    pub fn swap_tracks(&mut self, prepared: PreparedTracks) -> PlaybackState {
        self.pause();
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.stream = None;
        }

        self.shared.frame_pos.store(0, Ordering::SeqCst);
        self.shared
            .sample_rate
            .store(prepared.sample_rate, Ordering::SeqCst);
        self.shared
            .total_frames
            .store(prepared.frames as u64, Ordering::SeqCst);
        self.shared
            .active_slot
            .store(prepared.default_slot.to_u8(), Ordering::SeqCst);
        self.shared.loop_enabled.store(false, Ordering::SeqCst);
        self.shared.loop_start_frame.store(0, Ordering::SeqCst);
        self.shared.loop_end_frame.store(0, Ordering::SeqCst);
        self.shared.clear_levels();

        {
            let mut sp_guard = self
                .shared
                .stage_path
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            *sp_guard = prepared
                .loaded
                .as_ref()
                .and_then(|l| l.stage_stamp.as_ref().map(|s| s.path.clone()));
        }

        {
            let mut guard = self.shared.tracks.lock().unwrap_or_else(|p| p.into_inner());
            *guard = prepared.loaded;
        }

        self.state()
    }

    /// Releases all loaded track buffers and closes any active hardware audio stream.
    pub fn unload(&mut self) -> PlaybackState {
        self.swap_tracks(PreparedTracks {
            sample_rate: 44_100,
            frames: 0,
            default_slot: TrackSlot::Vocal,
            loaded: None,
        })
    }

    pub fn load_tracks(
        &mut self,
        stage: Option<&Path>,
        vocal: Option<&Path>,
        backing: Option<&Path>,
    ) -> Result<PlaybackState> {
        let cached = self.cached_stage_for(stage);
        let prepared = Self::prepare_tracks_reusing_stage(stage, vocal, backing, cached)?;
        Ok(self.swap_tracks(prepared))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn try_open_stream(&self, source_sr: u32, initial_slot: TrackSlot) -> Option<cpal::Stream> {
        let host = cpal::default_host();
        let device = host.default_output_device()?;
        let config = device.default_output_config().ok()?;
        let out_channels = config.channels() as usize;
        let out_sr = config.sample_rate();
        let step_ratio = source_sr as f64 / out_sr.max(1) as f64;
        let shared = Arc::clone(&self.shared);
        let mut cursor = StreamCursor::new(out_sr, initial_slot);

        let err_fn = |err| {
            tracing::warn!("audio output stream error: {err}");
        };

        // Pre-allocate scratch buffer once before starting converted streams so
        // real-time audio callbacks perform zero heap allocations.
        const SCRATCH_SAMPLES: usize = 8192;
        let channels = out_channels.max(1);
        let chunk_samples = (SCRATCH_SAMPLES / channels).max(1) * channels;

        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => device
                .build_output_stream(
                    config.into(),
                    move |data: &mut [f32], _| {
                        fill_output_f32(data, out_channels, step_ratio, &shared, &mut cursor);
                    },
                    err_fn,
                    None,
                )
                .ok()?,
            cpal::SampleFormat::F64 => {
                let mut scratch = vec![0.0f32; chunk_samples];
                device
                    .build_output_stream(
                        config.into(),
                        move |data: &mut [f64], _| {
                            for chunk in data.chunks_mut(chunk_samples) {
                                let tmp = &mut scratch[..chunk.len()];
                                fill_output_f32(
                                    tmp,
                                    out_channels,
                                    step_ratio,
                                    &shared,
                                    &mut cursor,
                                );
                                for (dst, &src) in chunk.iter_mut().zip(tmp.iter()) {
                                    *dst = f64::from(src.clamp(-1.0, 1.0));
                                }
                            }
                        },
                        err_fn,
                        None,
                    )
                    .ok()?
            }
            cpal::SampleFormat::I16 => {
                let mut scratch = vec![0.0f32; chunk_samples];
                device
                    .build_output_stream(
                        config.into(),
                        move |data: &mut [i16], _| {
                            for chunk in data.chunks_mut(chunk_samples) {
                                let tmp = &mut scratch[..chunk.len()];
                                fill_output_f32(
                                    tmp,
                                    out_channels,
                                    step_ratio,
                                    &shared,
                                    &mut cursor,
                                );
                                for (dst, &src) in chunk.iter_mut().zip(tmp.iter()) {
                                    *dst = (src.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                                }
                            }
                        },
                        err_fn,
                        None,
                    )
                    .ok()?
            }
            cpal::SampleFormat::I32 => {
                let mut scratch = vec![0.0f32; chunk_samples];
                device
                    .build_output_stream(
                        config.into(),
                        move |data: &mut [i32], _| {
                            for chunk in data.chunks_mut(chunk_samples) {
                                let tmp = &mut scratch[..chunk.len()];
                                fill_output_f32(
                                    tmp,
                                    out_channels,
                                    step_ratio,
                                    &shared,
                                    &mut cursor,
                                );
                                for (dst, &src) in chunk.iter_mut().zip(tmp.iter()) {
                                    *dst =
                                        (f64::from(src.clamp(-1.0, 1.0)) * i32::MAX as f64) as i32;
                                }
                            }
                        },
                        err_fn,
                        None,
                    )
                    .ok()?
            }
            cpal::SampleFormat::U16 => {
                let mut scratch = vec![0.0f32; chunk_samples];
                device
                    .build_output_stream(
                        config.into(),
                        move |data: &mut [u16], _| {
                            for chunk in data.chunks_mut(chunk_samples) {
                                let tmp = &mut scratch[..chunk.len()];
                                fill_output_f32(
                                    tmp,
                                    out_channels,
                                    step_ratio,
                                    &shared,
                                    &mut cursor,
                                );
                                for (dst, &src) in chunk.iter_mut().zip(tmp.iter()) {
                                    let norm = (src.clamp(-1.0, 1.0) * 0.5 + 0.5) * u16::MAX as f32;
                                    *dst = norm.round() as u16;
                                }
                            }
                        },
                        err_fn,
                        None,
                    )
                    .ok()?
            }
            _ => return None,
        };
        Some(stream)
    }

    pub fn set_active_track(&self, slot: TrackSlot) {
        self.shared
            .active_slot
            .store(slot.to_u8(), Ordering::SeqCst);
    }

    pub fn play(&mut self) {
        if self.shared.total_frames.load(Ordering::Relaxed) > 0 {
            let pos = self.shared.frame_pos.load(Ordering::Relaxed);
            let total = self.shared.total_frames.load(Ordering::Relaxed);
            if self.shared.loop_enabled.load(Ordering::Relaxed) {
                let ls = self.shared.loop_start_frame.load(Ordering::Relaxed);
                let le = self
                    .shared
                    .loop_end_frame
                    .load(Ordering::Relaxed)
                    .min(total);
                if le > ls && (pos < ls || pos >= le) {
                    self.shared.frame_pos.store(ls, Ordering::SeqCst);
                }
            } else if pos >= total {
                self.shared.frame_pos.store(0, Ordering::SeqCst);
            }
            self.shared.playing.store(true, Ordering::SeqCst);
            #[cfg(not(target_arch = "wasm32"))]
            {
                if self.stream.is_none() {
                    let sr = self.shared.sample_rate.load(Ordering::Relaxed);
                    let slot = TrackSlot::from_u8(self.shared.active_slot.load(Ordering::Relaxed));
                    self.stream = self.try_open_stream(sr, slot);
                }
                if let Some(ref stream) = self.stream {
                    let _ = stream.play();
                }
            }
        }
    }

    pub fn pause(&mut self) {
        self.shared.playing.store(false, Ordering::SeqCst);
        self.shared.clear_levels();
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(ref stream) = self.stream {
            let _ = stream.pause();
        }
    }

    pub fn toggle(&mut self) {
        if self.shared.playing.load(Ordering::Relaxed) {
            self.pause();
        } else {
            self.play();
        }
    }

    pub fn seek(&self, seconds: f64) {
        let sr = self.shared.sample_rate.load(Ordering::Relaxed) as f64;
        let total = self.shared.total_frames.load(Ordering::Relaxed);
        let target = ((seconds.max(0.0) * sr).round() as u64).min(total);
        self.shared.frame_pos.store(target, Ordering::SeqCst);
    }

    pub fn set_volume(&self, volume: f32) {
        self.shared
            .volume_bits
            .store(volume.clamp(0.0, 1.0).to_bits(), Ordering::SeqCst);
    }

    pub fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::SeqCst);
    }

    /// Sets a sample-accurate A/B loop range in seconds. Passing `None` for either
    /// bound (or an invalid/empty range) disables looping.
    pub fn set_loop_range(&self, start_sec: Option<f64>, end_sec: Option<f64>) {
        match (start_sec, end_sec) {
            (Some(start), Some(end)) if start.is_finite() && end.is_finite() && end > start => {
                let sr = self.shared.sample_rate.load(Ordering::Relaxed).max(1) as f64;
                let total = self.shared.total_frames.load(Ordering::Relaxed);
                let start_frame = ((start.max(0.0) * sr).round() as u64).min(total);
                let end_frame = ((end.max(0.0) * sr).round() as u64).min(total);
                if end_frame > start_frame {
                    self.shared
                        .loop_start_frame
                        .store(start_frame, Ordering::SeqCst);
                    self.shared
                        .loop_end_frame
                        .store(end_frame, Ordering::SeqCst);
                    self.shared.loop_enabled.store(true, Ordering::SeqCst);
                    let pos = self.shared.frame_pos.load(Ordering::Relaxed);
                    if pos < start_frame || pos >= end_frame {
                        self.shared.frame_pos.store(start_frame, Ordering::SeqCst);
                    }
                } else {
                    self.shared.loop_enabled.store(false, Ordering::SeqCst);
                }
            }
            _ => {
                self.shared.loop_enabled.store(false, Ordering::SeqCst);
            }
        }
    }

    pub fn state(&self) -> PlaybackState {
        self.shared.snapshot()
    }
}

impl Default for AudioPlayer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
struct StreamCursor {
    frac_pos: f64,
    last_atomic_pos: u64,
    rendered_slot: TrackSlot,
    fade_from_slot: TrackSlot,
    xfade_rem: usize,
    xfade_total: usize,
    level_left: f32,
    level_right: f32,
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
impl StreamCursor {
    fn new(out_sr: u32, initial_slot: TrackSlot) -> Self {
        let xfade_total = ((out_sr as usize * 3) / 1000).max(32);
        Self {
            frac_pos: 0.0,
            last_atomic_pos: u64::MAX,
            rendered_slot: initial_slot,
            fade_from_slot: initial_slot,
            xfade_rem: 0,
            xfade_total,
            level_left: 0.0,
            level_right: 0.0,
        }
    }
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
#[inline]
fn resolve_track(loaded: &LoadedTracks, slot: TrackSlot) -> Option<&AudioData> {
    loaded
        .track(slot)
        .or(loaded.vocal.as_ref())
        .or(loaded.stage.as_deref())
        .or(loaded.backing.as_ref())
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
#[inline]
fn sample_track(track: &AudioData, idx: usize, next: usize, frac: f32) -> (f32, f32) {
    let frames = track.frames();
    if idx >= frames {
        return (0.0, 0.0);
    }
    let l = track.channel(0);
    let r = if track.channels() > 1 {
        track.channel(1)
    } else {
        l
    };
    let n = next.min(frames - 1);
    let sl = l[idx] + (l[n] - l[idx]) * frac;
    let sr = r[idx] + (r[n] - r[idx]) * frac;
    (sl, sr)
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn fill_output_f32(
    data: &mut [f32],
    out_channels: usize,
    step_ratio: f64,
    shared: &SharedEngine,
    cursor: &mut StreamCursor,
) {
    if !shared.playing.load(Ordering::Relaxed) || out_channels == 0 {
        data.fill(0.0);
        cursor.level_left = 0.0;
        cursor.level_right = 0.0;
        shared.clear_levels();
        return;
    }

    let atomic_pos = shared.frame_pos.load(Ordering::Relaxed);
    if atomic_pos != cursor.last_atomic_pos {
        cursor.frac_pos = atomic_pos as f64;
    }

    let gain = if shared.muted.load(Ordering::Relaxed) {
        0.0f32
    } else {
        f32::from_bits(shared.volume_bits.load(Ordering::Relaxed))
    };
    let target_slot = TrackSlot::from_u8(shared.active_slot.load(Ordering::Relaxed));
    if target_slot != cursor.rendered_slot {
        cursor.fade_from_slot = cursor.rendered_slot;
        cursor.rendered_slot = target_slot;
        cursor.xfade_rem = cursor.xfade_total;
    }

    let Ok(guard) = shared.tracks.try_lock() else {
        data.fill(0.0);
        return;
    };
    let Some(loaded) = guard.as_ref() else {
        data.fill(0.0);
        return;
    };
    let Some(track) = resolve_track(loaded, cursor.rendered_slot) else {
        data.fill(0.0);
        return;
    };
    let fade_track = if cursor.xfade_rem > 0 {
        loaded.track(cursor.fade_from_slot)
    } else {
        None
    };

    let frames = track.frames();
    let loop_enabled = shared.loop_enabled.load(Ordering::Relaxed);
    let loop_start = shared.loop_start_frame.load(Ordering::Relaxed) as usize;
    let loop_end = (shared.loop_end_frame.load(Ordering::Relaxed) as usize).min(frames);
    let active_loop = loop_enabled && loop_end > loop_start;

    let mut block_peak_l = 0.0f32;
    let mut block_peak_r = 0.0f32;
    let out_frames = data.len() / out_channels;

    for f in 0..out_frames {
        if active_loop && cursor.frac_pos >= loop_end as f64 {
            let span = (loop_end - loop_start) as f64;
            cursor.frac_pos = loop_start as f64 + ((cursor.frac_pos - loop_start as f64) % span);
        }
        let idx = cursor.frac_pos as usize;
        if idx >= frames {
            for s in &mut data[f * out_channels..] {
                *s = 0.0;
            }
            shared.playing.store(false, Ordering::SeqCst);
            shared.frame_pos.store(frames as u64, Ordering::SeqCst);
            cursor.last_atomic_pos = frames as u64;
            cursor.level_left = 0.0;
            cursor.level_right = 0.0;
            shared.clear_levels();
            return;
        }
        let frac = (cursor.frac_pos - idx as f64) as f32;
        let next = if active_loop && idx + 1 >= loop_end {
            loop_start
        } else {
            (idx + 1).min(frames - 1)
        };

        let (mut sl, mut sr) = sample_track(track, idx, next, frac);
        if cursor.xfade_rem > 0 {
            let alpha =
                (cursor.xfade_total - cursor.xfade_rem + 1) as f32 / cursor.xfade_total as f32;
            let (ol, or) = fade_track
                .map(|ft| sample_track(ft, idx, next, frac))
                .unwrap_or((0.0, 0.0));
            sl = ol * (1.0 - alpha) + sl * alpha;
            sr = or * (1.0 - alpha) + sr * alpha;
            cursor.xfade_rem -= 1;
        }
        sl *= gain;
        sr *= gain;
        block_peak_l = block_peak_l.max(sl.abs());
        block_peak_r = block_peak_r.max(sr.abs());

        let base = f * out_channels;
        if out_channels == 1 {
            data[base] = 0.5 * (sl + sr);
        } else {
            data[base] = sl;
            data[base + 1] = sr;
            for c in 2..out_channels {
                data[base + c] = 0.0;
            }
        }
        cursor.frac_pos += step_ratio;
    }

    if active_loop && cursor.frac_pos >= loop_end as f64 {
        let span = (loop_end - loop_start) as f64;
        cursor.frac_pos = loop_start as f64 + ((cursor.frac_pos - loop_start as f64) % span);
    }

    cursor.level_left = block_peak_l.max(cursor.level_left * 0.72).clamp(0.0, 1.0);
    cursor.level_right = block_peak_r.max(cursor.level_right * 0.72).clamp(0.0, 1.0);
    shared
        .level_left_bits
        .store(cursor.level_left.to_bits(), Ordering::Relaxed);
    shared
        .level_right_bits
        .store(cursor.level_right.to_bits(), Ordering::Relaxed);

    let new_pos = (cursor.frac_pos as u64).min(frames as u64);
    shared.frame_pos.store(new_pos, Ordering::SeqCst);
    cursor.last_atomic_pos = new_pos;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::audio::create_pcm_audio;

    #[test]
    fn loop_range_wraps_sample_accurately() {
        let sr = 1000u32;
        let frames = 1000usize;
        let mut audio = create_pcm_audio(2, frames, sr, 16).unwrap();
        for i in 0..frames {
            audio.channel_mut(0)[i] = i as f32;
            audio.channel_mut(1)[i] = -(i as f32);
        }

        let mut player = AudioPlayer::new();
        let prepared = PreparedTracks {
            sample_rate: sr,
            frames,
            default_slot: TrackSlot::Vocal,
            loaded: Some(LoadedTracks {
                sample_rate: sr,
                frames,
                stage: None,
                stage_stamp: None,
                vocal: Some(audio),
                backing: None,
            }),
        };
        player.swap_tracks(prepared);
        player.set_loop_range(Some(0.100), Some(0.110)); // frames 100..110
        let state = player.state();
        assert_eq!(state.loop_start_seconds, Some(0.1));
        assert_eq!(state.loop_end_seconds, Some(0.11));
        assert!((state.position_seconds - 0.1).abs() < 1e-6);

        player.play();
        let mut buf = vec![0.0f32; 25 * 2]; // 25 stereo frames -> 2.5 loops of 10 frames
        let mut cursor = StreamCursor::new(sr, TrackSlot::Vocal);
        fill_output_f32(&mut buf, 2, 1.0, &player.shared, &mut cursor);

        // Frame 0 -> 100, frame 9 -> 109, frame 10 -> 100, frame 24 -> 104
        assert!((buf[0] - 100.0).abs() < 1e-4);
        assert!((buf[9 * 2] - 109.0).abs() < 1e-4);
        assert!((buf[10 * 2] - 100.0).abs() < 1e-4);
        assert!((buf[24 * 2] - 104.0).abs() < 1e-4);
        assert!(player.state().playing);

        // Clearing loop range disables looping
        player.set_loop_range(None, None);
        assert_eq!(player.state().loop_start_seconds, None);
        assert_eq!(player.state().loop_end_seconds, None);
    }

    #[test]
    fn switching_tracks_crossfades_and_updates_meters() {
        let sr = 16_000u32;
        let frames = 1024usize;
        let mut vocal = create_pcm_audio(2, frames, sr, 16).unwrap();
        let mut backing = create_pcm_audio(2, frames, sr, 16).unwrap();
        vocal.channel_mut(0).fill(0.0);
        vocal.channel_mut(1).fill(0.0);
        backing.channel_mut(0).fill(0.8);
        backing.channel_mut(1).fill(0.4);

        let mut player = AudioPlayer::new();
        let prepared = PreparedTracks {
            sample_rate: sr,
            frames,
            default_slot: TrackSlot::Vocal,
            loaded: Some(LoadedTracks {
                sample_rate: sr,
                frames,
                stage: None,
                stage_stamp: None,
                vocal: Some(vocal),
                backing: Some(backing),
            }),
        };
        player.swap_tracks(prepared);
        player.play();

        let mut cursor = StreamCursor::new(sr, TrackSlot::Vocal);
        player.set_active_track(TrackSlot::Backing);

        // 3 ms at 16 kHz = 48 frames crossfade.
        let mut buf = vec![0.0f32; 64 * 2];
        fill_output_f32(&mut buf, 2, 1.0, &player.shared, &mut cursor);

        // First sample ramps smoothly instead of jumping straight to 0.8.
        assert!(buf[0] > 0.0 && buf[0] < 0.1);
        // After 48 frames, signal reaches full target amplitude.
        assert!((buf[55 * 2] - 0.8).abs() < 1e-5);
        assert!((buf[55 * 2 + 1] - 0.4).abs() < 1e-5);

        let st = player.state();
        assert!(st.level_left >= 0.79);
        assert!(st.level_right >= 0.39);

        player.pause();
        let paused = player.state();
        assert_eq!(paused.level_left, 0.0);
        assert_eq!(paused.level_right, 0.0);
    }

    #[test]
    fn unload_releases_tracks_and_resets_state() {
        let sr = 16_000u32;
        let frames = 256usize;
        let vocal = create_pcm_audio(2, frames, sr, 16).unwrap();

        let mut player = AudioPlayer::new();
        player.swap_tracks(PreparedTracks {
            sample_rate: sr,
            frames,
            default_slot: TrackSlot::Vocal,
            loaded: Some(LoadedTracks {
                sample_rate: sr,
                frames,
                stage: None,
                stage_stamp: None,
                vocal: Some(vocal),
                backing: None,
            }),
        });
        assert!(player.state().loaded);

        let unloaded = player.unload();
        assert!(!unloaded.loaded);
        assert!(!unloaded.playing);
        assert!(unloaded.available_tracks.is_empty());
        assert_eq!(unloaded.duration_seconds, 0.0);
        assert_eq!(unloaded.position_seconds, 0.0);
    }
}
