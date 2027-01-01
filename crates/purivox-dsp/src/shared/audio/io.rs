#[cfg(not(target_arch = "wasm32"))]
use std::fs::File;
#[cfg(not(target_arch = "wasm32"))]
use std::io::BufReader;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use hound::{SampleFormat, WavSpec, WavWriter};
#[cfg(not(target_arch = "wasm32"))]
use memmap2::MmapMut;
#[cfg(all(unix, not(target_arch = "wasm32")))]
use memmap2::UncheckedAdvice;
use serde::{Deserialize, Serialize};
use symphonia::core::audio::{Audio, GenericAudioBufferRef};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
#[cfg(not(target_arch = "wasm32"))]
use tempfile::NamedTempFile;

use crate::error::{PurivoxError, Result};
#[cfg(target_arch = "wasm32")]
use crate::shared::audio::vfs::register_virtual_file;
use crate::shared::audio::vfs::{open_audio_reader, path_exists_file, path_file_size};
use crate::shared::progress::CancellationToken;

pub const BLOCK_FRAMES: usize = 262_144;
pub const WAV_BIT_DEPTHS: [u16; 2] = [16, 24];
pub const DEFAULT_BIT_DEPTH: u16 = 24;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioProbe {
    pub supported: bool,
    pub path: PathBuf,
    pub sample_rate: u32,
    pub channels: usize,
    pub frames: usize,
    pub duration_seconds: f64,
    pub bit_depth: u16,
    pub format: String,
    pub file_size: u64,
    pub error: Option<String>,
}

enum BufferStorage {
    Heap(Vec<f32>),
    #[cfg(not(target_arch = "wasm32"))]
    Mapped {
        _file: NamedTempFile,
        mmap: MmapMut,
    },
}

/// Planar float32 audio stored as `[channels][frames]` (row-major by channel).
pub struct AudioData {
    storage: BufferStorage,
    channels: usize,
    frames: usize,
    sample_rate: u32,
    bit_depth: u16,
}

// Safety: `MmapMut` is Send + Sync when synchronized via & / &mut Rust borrowing rules.
unsafe impl Send for AudioData {}
unsafe impl Sync for AudioData {}

impl AudioData {
    pub fn from_planar(
        data: Vec<f32>,
        channels: usize,
        frames: usize,
        sample_rate: u32,
        bit_depth: u16,
    ) -> Result<Self> {
        if channels == 0 || frames == 0 || sample_rate == 0 {
            return Err(PurivoxError::InvalidArgument(
                "channels, frames and sample_rate must be positive".into(),
            ));
        }
        if data.len() != channels * frames {
            return Err(PurivoxError::InvalidArgument(format!(
                "buffer len {} != channels({}) * frames({})",
                data.len(),
                channels,
                frames
            )));
        }
        let bit_depth = if bit_depth <= 16 {
            16
        } else {
            DEFAULT_BIT_DEPTH
        };
        Ok(Self {
            storage: BufferStorage::Heap(data),
            channels,
            frames,
            sample_rate,
            bit_depth,
        })
    }

    pub fn from_channels(chans: Vec<Vec<f32>>, sample_rate: u32, bit_depth: u16) -> Result<Self> {
        let channels = chans.len();
        if channels == 0 {
            return Err(PurivoxError::InvalidArgument(
                "audio must have at least one channel".into(),
            ));
        }
        let frames = chans[0].len();
        if chans.iter().any(|c| c.len() != frames) {
            return Err(PurivoxError::InvalidArgument(
                "all channels must have equal length".into(),
            ));
        }
        let mut iter = chans.into_iter();
        let mut flat = iter.next().unwrap_or_default();
        if channels > 1 {
            flat.reserve_exact((channels - 1) * frames);
            for c in iter {
                flat.extend_from_slice(&c);
                drop(c);
            }
        }
        Self::from_planar(flat, channels, frames, sample_rate, bit_depth)
    }

    #[inline]
    pub fn channels(&self) -> usize {
        self.channels
    }

    #[inline]
    pub fn frames(&self) -> usize {
        self.frames
    }

    #[inline]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    #[inline]
    pub fn bit_depth(&self) -> u16 {
        self.bit_depth
    }

    #[inline]
    pub fn duration_seconds(&self) -> f64 {
        self.frames as f64 / self.sample_rate as f64
    }

    #[inline]
    pub fn as_slice(&self) -> &[f32] {
        match &self.storage {
            BufferStorage::Heap(v) => v.as_slice(),
            #[cfg(not(target_arch = "wasm32"))]
            BufferStorage::Mapped { mmap, .. } => {
                let bytes = &mmap[..self.channels * self.frames * std::mem::size_of::<f32>()];
                unsafe {
                    std::slice::from_raw_parts(
                        bytes.as_ptr() as *const f32,
                        self.channels * self.frames,
                    )
                }
            }
        }
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [f32] {
        match &mut self.storage {
            BufferStorage::Heap(v) => v.as_mut_slice(),
            #[cfg(not(target_arch = "wasm32"))]
            BufferStorage::Mapped { mmap, .. } => {
                let bytes = &mut mmap[..self.channels * self.frames * std::mem::size_of::<f32>()];
                unsafe {
                    std::slice::from_raw_parts_mut(
                        bytes.as_mut_ptr() as *mut f32,
                        self.channels * self.frames,
                    )
                }
            }
        }
    }

    #[inline]
    pub fn channel(&self, ch: usize) -> &[f32] {
        let start = ch * self.frames;
        &self.as_slice()[start..start + self.frames]
    }

    #[inline]
    pub fn channel_mut(&mut self, ch: usize) -> &mut [f32] {
        let start = ch * self.frames;
        let frames = self.frames;
        &mut self.as_mut_slice()[start..start + frames]
    }

    pub fn channels_slices(&self) -> Vec<&[f32]> {
        (0..self.channels).map(|c| self.channel(c)).collect()
    }

    /// Shrink `frames` in-place, compacting planar channels when `new_frames < self.frames`.
    pub(crate) fn truncate_frames(&mut self, new_frames: usize) {
        if new_frames >= self.frames {
            return;
        }
        let old_frames = self.frames;
        let channels = self.channels;
        if new_frames > 0 {
            let slice = self.as_mut_slice();
            for c in 1..channels {
                slice.copy_within(c * old_frames..c * old_frames + new_frames, c * new_frames);
            }
        }
        self.frames = new_frames;
        match &mut self.storage {
            BufferStorage::Heap(v) => v.truncate(channels * new_frames),
            #[cfg(not(target_arch = "wasm32"))]
            BufferStorage::Mapped { .. } => {}
        }
    }

    /// Advise the OS kernel that resident pages of a disk-mapped buffer may be evicted.
    pub fn release_pages(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        if let BufferStorage::Mapped { mmap, .. } = &self.storage {
            let _ = mmap.flush();
            #[cfg(unix)]
            unsafe {
                let _ = mmap.unchecked_advise(UncheckedAdvice::DontNeed);
            }
        }
    }

    /// Advise the OS kernel that fully contained pages in `[start_frame, end_frame)` of a
    /// disk-mapped buffer may be evicted without flushing. Never touches heap-backed buffers.
    pub fn release_range(&self, start_frame: usize, end_frame: usize) {
        #[cfg(all(unix, not(target_arch = "wasm32")))]
        if let BufferStorage::Mapped { mmap, .. } = &self.storage {
            const PAGE_ALIGN: usize = 16 * 1024;
            let s = start_frame.min(self.frames);
            let e = end_frame.min(self.frames);
            if e <= s {
                return;
            }
            let sample_bytes = std::mem::size_of::<f32>();
            for ch in 0..self.channels {
                let base = ch * self.frames;
                let byte_start = (base + s) * sample_bytes;
                let byte_end = (base + e) * sample_bytes;
                let aligned_start = byte_start.div_ceil(PAGE_ALIGN) * PAGE_ALIGN;
                let aligned_end = (byte_end / PAGE_ALIGN) * PAGE_ALIGN;
                if aligned_end > aligned_start {
                    unsafe {
                        let _ = mmap.unchecked_advise_range(
                            UncheckedAdvice::DontNeed,
                            aligned_start,
                            aligned_end - aligned_start,
                        );
                    }
                }
            }
        }
        #[cfg(not(all(unix, not(target_arch = "wasm32"))))]
        {
            let _ = (start_frame, end_frame);
        }
    }

    /// Convert to 2-channel stereo planar audio (upmix mono, truncate >2 channels).
    pub fn into_stereo(self) -> Result<Self> {
        if self.channels == 2 {
            return Ok(self);
        }
        let mut out = create_pcm_audio(2, self.frames, self.sample_rate, self.bit_depth)?;
        if self.channels == 1 {
            let src = self.channel(0);
            out.channel_mut(0).copy_from_slice(src);
            out.channel_mut(1).copy_from_slice(src);
        } else {
            out.channel_mut(0).copy_from_slice(self.channel(0));
            out.channel_mut(1).copy_from_slice(self.channel(1));
        }
        out.release_pages();
        Ok(out)
    }

    /// Extract a frame slice `[start..end]` into a new AudioData.
    pub fn slice_frames(&self, start: usize, end: usize) -> Result<Self> {
        let start = start.min(self.frames);
        let end = end.min(self.frames);
        if end <= start {
            return Err(PurivoxError::InvalidArgument("empty audio slice".into()));
        }
        let len = end - start;
        let mut out = create_pcm_audio(self.channels, len, self.sample_rate, self.bit_depth)?;
        for ch in 0..self.channels {
            out.channel_mut(ch)
                .copy_from_slice(&self.channel(ch)[start..end]);
        }
        Ok(out)
    }
}

/// Allocate a planar float32 buffer. Uses a disk-backed `memmap2` temp file for buffers
/// larger than 16 MiB on native targets, and heap memory for smaller buffers or wasm32.
pub fn create_pcm_audio(
    channels: usize,
    frames: usize,
    sample_rate: u32,
    bit_depth: u16,
) -> Result<AudioData> {
    if channels == 0 || frames == 0 || sample_rate == 0 {
        return Err(PurivoxError::InvalidArgument(
            "channels, frames and sample_rate must be positive".into(),
        ));
    }
    let bit_depth = if bit_depth <= 16 {
        16
    } else {
        DEFAULT_BIT_DEPTH
    };
    let total_samples = channels
        .checked_mul(frames)
        .ok_or_else(|| PurivoxError::InvalidArgument("audio buffer size overflow".into()))?;
    let _total_bytes = total_samples
        .checked_mul(std::mem::size_of::<f32>())
        .ok_or_else(|| PurivoxError::InvalidArgument("audio byte size overflow".into()))?;

    #[cfg(not(target_arch = "wasm32"))]
    const MMAP_THRESHOLD: usize = 16 * 1024 * 1024;
    #[cfg(not(target_arch = "wasm32"))]
    if _total_bytes >= MMAP_THRESHOLD {
        let file = tempfile::Builder::new()
            .prefix("purivox-")
            .suffix(".float32.pcm")
            .tempfile()?;
        file.as_file().set_len(_total_bytes as u64)?;
        let mmap = unsafe { MmapMut::map_mut(file.as_file())? };
        return Ok(AudioData {
            storage: BufferStorage::Mapped { _file: file, mmap },
            channels,
            frames,
            sample_rate,
            bit_depth,
        });
    }

    #[cfg(target_arch = "wasm32")]
    {
        // Guard 32-bit wasm linear memory from single-allocation OOM aborts.
        const WASM32_MAX_BUFFER_BYTES: usize = 384 * 1024 * 1024;
        if _total_bytes > WASM32_MAX_BUFFER_BYTES {
            return Err(PurivoxError::InvalidArgument(
                "audio buffer exceeds browser memory limit".into(),
            ));
        }
    }

    Ok(AudioData {
        storage: BufferStorage::Heap(vec![0.0f32; total_samples]),
        channels,
        frames,
        sample_rate,
        bit_depth,
    })
}

fn bit_depth_from_bits(bits: Option<u32>) -> u16 {
    match bits {
        Some(b) if b <= 16 => 16,
        _ => DEFAULT_BIT_DEPTH,
    }
}

#[cfg(not(target_arch = "wasm32"))]
const SYMPHONIA_UNSUPPORTED_EXTS: &[&str] = &[
    "ac3", "eac3", "ec3", "dts", "dtshd", "wma", "asf", "ape", "wv", "tta", "tak", "amr", "mpc",
    "dsf", "dff", "ts", "m2ts", "avi", "flv", "rm", "ra",
];

/// Returns `true` for container/bitstream formats that Symphonia 0.6 cannot demux
/// (such as raw AC-3/E-AC-3, DTS, WMA, APE), so native builds route directly to
/// `ffprobe`/`ffmpeg` instead of scanning 1 MiB and emitting `symphonia_core`
/// probe-limit errors.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn should_bypass_symphonia(path: &Path) -> bool {
    if let Some(ext) = path.extension().and_then(|e| e.to_str())
        && SYMPHONIA_UNSUPPORTED_EXTS
            .iter()
            .any(|u| ext.eq_ignore_ascii_case(u))
    {
        return true;
    }
    if let Ok(mut f) = File::open(path) {
        let mut magic = [0u8; 2];
        if f.read_exact(&mut magic).is_ok() && magic == [0x0B, 0x77] {
            return true;
        }
    }
    false
}

/// Read audio header metadata without decoding the file.
pub fn probe_audio(path: &Path) -> AudioProbe {
    let file_size = path_file_size(path);
    let make_err = |msg: String| AudioProbe {
        supported: false,
        path: path.to_path_buf(),
        sample_rate: 0,
        channels: 0,
        frames: 0,
        duration_seconds: 0.0,
        bit_depth: DEFAULT_BIT_DEPTH,
        format: String::new(),
        file_size,
        error: Some(msg),
    };

    if !path_exists_file(path) {
        return make_err(format!("file not found: {}", path.display()));
    }

    // Fast path for WAV via hound
    if let Ok(reader) = open_audio_reader(path)
        && let Ok(reader) = hound::WavReader::new(reader)
    {
        let spec = reader.spec();
        let channels = spec.channels as usize;
        let frames = (reader.len() as usize).checked_div(channels).unwrap_or(0);
        if frames > 0 && spec.sample_rate > 0 {
            let bit_depth = if spec.sample_format == SampleFormat::Int && spec.bits_per_sample <= 16
            {
                16
            } else {
                DEFAULT_BIT_DEPTH
            };
            return AudioProbe {
                supported: true,
                path: path.to_path_buf(),
                sample_rate: spec.sample_rate,
                channels,
                frames,
                duration_seconds: frames as f64 / spec.sample_rate as f64,
                bit_depth,
                format: "WAV".into(),
                file_size,
                error: None,
            };
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    if should_bypass_symphonia(path) {
        return probe_audio_ffmpeg(path, file_size).unwrap_or_else(|| {
            make_err("unsupported audio format (install ffmpeg to decode)".into())
        });
    }

    let file = match open_audio_reader(path) {
        Ok(f) => f,
        Err(e) => return make_err(e.to_string()),
    };
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut reader = match symphonia::default::get_probe().probe(
        &hint,
        mss,
        FormatOptions::default(),
        MetadataOptions::default(),
    ) {
        Ok(r) => r,
        Err(e) => {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(p) = probe_audio_ffmpeg(path, file_size) {
                return p;
            }
            return make_err(e.to_string());
        }
    };

    let (track_id, params, time_base, track_duration, frames) =
        match reader.default_track(TrackType::Audio).and_then(|t| {
            let audio_params = t.codec_params.as_ref()?.audio()?.clone();
            Some((
                t.id,
                audio_params,
                t.time_base,
                t.duration,
                t.num_frames.unwrap_or(0) as usize,
            ))
        }) {
            Some(info) => info,
            None => {
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(p) = probe_audio_ffmpeg(path, file_size) {
                    return p;
                }
                return make_err("no supported audio track found".into());
            }
        };

    let mut sample_rate = params.sample_rate.unwrap_or(0);
    let mut channels = params.channels.as_ref().map(|c| c.count()).unwrap_or(0);
    let bit_depth = bit_depth_from_bits(params.bits_per_sample);
    let format = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("AUDIO")
        .to_ascii_uppercase();

    // Some containers (e.g. M4A/AAC, WebM) omit channel layout or sample rate in
    // header metadata until the first audio packet is decoded, and symphonia
    // lacks built-in Opus decoding (common in .webm / .opus). Verify decoder
    // creation and fall back to ffprobe when unavailable.
    let mut decoder_error: Option<String> = None;
    match symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
    {
        Ok(mut decoder) => {
            if sample_rate == 0 || channels == 0 {
                for _ in 0..8 {
                    let Ok(Some(packet)) = reader.next_packet() else {
                        break;
                    };
                    if packet.track_id != track_id {
                        continue;
                    }
                    if let Ok(decoded) = decoder.decode(&packet) {
                        let spec = decoded.spec();
                        if sample_rate == 0 {
                            sample_rate = spec.rate();
                        }
                        if channels == 0 {
                            channels = spec.channels().count();
                        }
                        if sample_rate > 0 && channels > 0 {
                            break;
                        }
                    }
                }
            }
        }
        Err(e) => {
            decoder_error = Some(e.to_string());
        }
    }

    if decoder_error.is_some() || sample_rate == 0 || channels == 0 {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(p) = probe_audio_ffmpeg(path, file_size) {
            return p;
        }
        return make_err(
            decoder_error.unwrap_or_else(|| "missing sample rate or channel count".into()),
        );
    }

    let duration_seconds = if let (Some(tb), Some(dur)) = (time_base, track_duration) {
        tb.calc_duration(dur)
            .map(|t| t.as_secs_f64())
            .unwrap_or_else(|| {
                if frames > 0 {
                    frames as f64 / sample_rate as f64
                } else {
                    0.0
                }
            })
    } else if frames > 0 {
        frames as f64 / sample_rate as f64
    } else {
        0.0
    };

    AudioProbe {
        supported: true,
        path: path.to_path_buf(),
        sample_rate,
        channels,
        frames,
        duration_seconds,
        bit_depth,
        format,
        file_size,
        error: None,
    }
}

fn append_decoded_packet(decoded: GenericAudioBufferRef<'_>, chans: &mut [Vec<f32>]) {
    let n_ch = chans.len().min(decoded.num_planes());
    match decoded {
        GenericAudioBufferRef::F32(buf) => {
            for (c, dst) in chans.iter_mut().enumerate().take(n_ch) {
                if let Some(plane) = buf.plane(c) {
                    dst.extend_from_slice(plane);
                }
            }
        }
        GenericAudioBufferRef::F64(buf) => {
            for (c, dst) in chans.iter_mut().enumerate().take(n_ch) {
                if let Some(plane) = buf.plane(c) {
                    dst.extend(plane.iter().map(|&v| v as f32));
                }
            }
        }
        GenericAudioBufferRef::S32(buf) => {
            let scale = 1.0f32 / 2_147_483_648.0f32;
            for (c, dst) in chans.iter_mut().enumerate().take(n_ch) {
                if let Some(plane) = buf.plane(c) {
                    dst.extend(plane.iter().map(|&v| v as f32 * scale));
                }
            }
        }
        GenericAudioBufferRef::S24(buf) => {
            let scale = 1.0f32 / 8_388_608.0f32;
            for (c, dst) in chans.iter_mut().enumerate().take(n_ch) {
                if let Some(plane) = buf.plane(c) {
                    dst.extend(plane.iter().map(|v| v.inner() as f32 * scale));
                }
            }
        }
        GenericAudioBufferRef::S16(buf) => {
            let scale = 1.0f32 / 32_768.0f32;
            for (c, dst) in chans.iter_mut().enumerate().take(n_ch) {
                if let Some(plane) = buf.plane(c) {
                    dst.extend(plane.iter().map(|&v| v as f32 * scale));
                }
            }
        }
        GenericAudioBufferRef::S8(buf) => {
            let scale = 1.0f32 / 128.0f32;
            for (c, dst) in chans.iter_mut().enumerate().take(n_ch) {
                if let Some(plane) = buf.plane(c) {
                    dst.extend(plane.iter().map(|&v| v as f32 * scale));
                }
            }
        }
        GenericAudioBufferRef::U8(buf) => {
            let scale = 1.0f32 / 128.0f32;
            for (c, dst) in chans.iter_mut().enumerate().take(n_ch) {
                if let Some(plane) = buf.plane(c) {
                    dst.extend(plane.iter().map(|&v| (v as f32 - 128.0) * scale));
                }
            }
        }
        GenericAudioBufferRef::U16(buf) => {
            let scale = 1.0f32 / 32_768.0f32;
            for (c, dst) in chans.iter_mut().enumerate().take(n_ch) {
                if let Some(plane) = buf.plane(c) {
                    dst.extend(plane.iter().map(|&v| (v as f32 - 32_768.0) * scale));
                }
            }
        }
        GenericAudioBufferRef::U24(buf) => {
            let scale = 1.0f32 / 8_388_608.0f32;
            for (c, dst) in chans.iter_mut().enumerate().take(n_ch) {
                if let Some(plane) = buf.plane(c) {
                    dst.extend(
                        plane
                            .iter()
                            .map(|v| (v.inner() as f32 - 8_388_608.0) * scale),
                    );
                }
            }
        }
        GenericAudioBufferRef::U32(buf) => {
            let scale = 1.0f32 / 2_147_483_648.0f32;
            for (c, dst) in chans.iter_mut().enumerate().take(n_ch) {
                if let Some(plane) = buf.plane(c) {
                    dst.extend(plane.iter().map(|&v| (v as f32 - 2_147_483_648.0) * scale));
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct WavPcmHeader {
    pub(crate) channels: usize,
    pub(crate) sample_rate: u32,
    pub(crate) bits_per_sample: u16,
    pub(crate) is_float: bool,
    pub(crate) data_offset: u64,
    pub(crate) total_frames: usize,
}

pub(crate) fn parse_wav_pcm_header<R: Read + Seek>(file: &mut R) -> Option<WavPcmHeader> {
    let mut riff = [0u8; 12];
    file.read_exact(&mut riff).ok()?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return None;
    }

    let mut fmt_tag = 0u16;
    let mut channels = 0usize;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut has_fmt = false;

    loop {
        let mut hdr = [0u8; 8];
        if file.read_exact(&mut hdr).is_err() {
            return None;
        }
        let id = &hdr[0..4];
        let size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as u64;

        if id == b"fmt " {
            if size < 16 {
                return None;
            }
            let mut fmt = [0u8; 40];
            let to_read = (size as usize).min(fmt.len());
            file.read_exact(&mut fmt[..to_read]).ok()?;
            if size > to_read as u64 {
                file.seek(SeekFrom::Current((size - to_read as u64) as i64))
                    .ok()?;
            }
            fmt_tag = u16::from_le_bytes([fmt[0], fmt[1]]);
            channels = u16::from_le_bytes([fmt[2], fmt[3]]) as usize;
            sample_rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
            bits_per_sample = u16::from_le_bytes([fmt[14], fmt[15]]);
            if fmt_tag == 0xFFFE {
                if to_read < 40 {
                    return None;
                }
                // WAVE_FORMAT_EXTENSIBLE: subformat GUID starts at byte 24.
                let sub_tag = u16::from_le_bytes([fmt[24], fmt[25]]);
                fmt_tag = sub_tag;
            }
            has_fmt = true;
        } else if id == b"data" {
            if !has_fmt || channels == 0 || sample_rate == 0 {
                return None;
            }
            let is_float = match (fmt_tag, bits_per_sample) {
                (1, 16 | 24 | 32) => false,
                (3, 32) => true,
                _ => return None,
            };
            let bytes_per_sample = (bits_per_sample / 8) as usize;
            let frame_bytes = channels * bytes_per_sample;
            if frame_bytes == 0 {
                return None;
            }
            let data_offset = file.stream_position().ok()?;
            let total_frames = (size as usize) / frame_bytes;
            return Some(WavPcmHeader {
                channels,
                sample_rate,
                bits_per_sample,
                is_float,
                data_offset,
                total_frames,
            });
        } else {
            let skip = size + (size & 1);
            file.seek(SeekFrom::Current(skip as i64)).ok()?;
        }

        if id == b"fmt " && (size & 1) != 0 {
            file.seek(SeekFrom::Current(1)).ok()?;
        }
    }
}

fn read_wav_pcm_frames<R: Read + Seek>(
    file: &mut R,
    hdr: WavPcmHeader,
    frames_to_read: usize,
    audio: &mut AudioData,
    token: &CancellationToken,
) -> Result<usize> {
    let channels = hdr.channels;
    let bytes_per_sample = (hdr.bits_per_sample / 8) as usize;
    let frame_bytes = channels * bytes_per_sample;
    let chunk_frames = (256 * 1024 / frame_bytes).max(1);
    let mut buf = vec![0u8; chunk_frames * frame_bytes];
    let total_frames = audio.frames();
    let slice = audio.as_mut_slice();

    let mut frame_pos = 0usize;
    while frame_pos < frames_to_read {
        token.check()?;
        let want_frames = chunk_frames.min(frames_to_read - frame_pos);
        let want_bytes = want_frames * frame_bytes;
        let mut filled = 0usize;
        while filled < want_bytes {
            let n = file.read(&mut buf[filled..want_bytes])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        let got_frames = filled / frame_bytes;
        if got_frames == 0 {
            break;
        }
        let raw = &buf[..got_frames * frame_bytes];

        match (hdr.is_float, hdr.bits_per_sample, channels) {
            (false, 16, 2) => {
                let scale = 1.0f32 / 32_768.0f32;
                let (left_all, right_all) = slice.split_at_mut(total_frames);
                let l_dst = &mut left_all[frame_pos..frame_pos + got_frames];
                let r_dst = &mut right_all[frame_pos..frame_pos + got_frames];
                for (i, fbytes) in raw.as_chunks::<4>().0.iter().enumerate() {
                    l_dst[i] = i16::from_le_bytes([fbytes[0], fbytes[1]]) as f32 * scale;
                    r_dst[i] = i16::from_le_bytes([fbytes[2], fbytes[3]]) as f32 * scale;
                }
            }
            (false, 24, 2) => {
                let scale = 1.0f32 / 8_388_608.0f32;
                let (left_all, right_all) = slice.split_at_mut(total_frames);
                let l_dst = &mut left_all[frame_pos..frame_pos + got_frames];
                let r_dst = &mut right_all[frame_pos..frame_pos + got_frames];
                for (i, fbytes) in raw.as_chunks::<6>().0.iter().enumerate() {
                    let l = i32::from_le_bytes([0, fbytes[0], fbytes[1], fbytes[2]]) >> 8;
                    let r = i32::from_le_bytes([0, fbytes[3], fbytes[4], fbytes[5]]) >> 8;
                    l_dst[i] = l as f32 * scale;
                    r_dst[i] = r as f32 * scale;
                }
            }
            (true, 32, 2) => {
                let (left_all, right_all) = slice.split_at_mut(total_frames);
                let l_dst = &mut left_all[frame_pos..frame_pos + got_frames];
                let r_dst = &mut right_all[frame_pos..frame_pos + got_frames];
                for (i, fbytes) in raw.as_chunks::<8>().0.iter().enumerate() {
                    l_dst[i] = f32::from_le_bytes([fbytes[0], fbytes[1], fbytes[2], fbytes[3]]);
                    r_dst[i] = f32::from_le_bytes([fbytes[4], fbytes[5], fbytes[6], fbytes[7]]);
                }
            }
            (false, 32, 2) => {
                let scale = 1.0f32 / 2_147_483_648.0f32;
                let (left_all, right_all) = slice.split_at_mut(total_frames);
                let l_dst = &mut left_all[frame_pos..frame_pos + got_frames];
                let r_dst = &mut right_all[frame_pos..frame_pos + got_frames];
                for (i, fbytes) in raw.as_chunks::<8>().0.iter().enumerate() {
                    let l = i32::from_le_bytes([fbytes[0], fbytes[1], fbytes[2], fbytes[3]]);
                    let r = i32::from_le_bytes([fbytes[4], fbytes[5], fbytes[6], fbytes[7]]);
                    l_dst[i] = l as f32 * scale;
                    r_dst[i] = r as f32 * scale;
                }
            }
            (false, 16, _) => {
                let scale = 1.0f32 / 32_768.0f32;
                for (i, fbytes) in raw.chunks_exact(frame_bytes).enumerate() {
                    let f = frame_pos + i;
                    for c in 0..channels {
                        let off = c * 2;
                        slice[c * total_frames + f] =
                            i16::from_le_bytes([fbytes[off], fbytes[off + 1]]) as f32 * scale;
                    }
                }
            }
            (false, 24, _) => {
                let scale = 1.0f32 / 8_388_608.0f32;
                for (i, fbytes) in raw.chunks_exact(frame_bytes).enumerate() {
                    let f = frame_pos + i;
                    for c in 0..channels {
                        let off = c * 3;
                        let v =
                            i32::from_le_bytes([0, fbytes[off], fbytes[off + 1], fbytes[off + 2]])
                                >> 8;
                        slice[c * total_frames + f] = v as f32 * scale;
                    }
                }
            }
            (true, 32, _) => {
                for (i, fbytes) in raw.chunks_exact(frame_bytes).enumerate() {
                    let f = frame_pos + i;
                    for c in 0..channels {
                        let off = c * 4;
                        slice[c * total_frames + f] = f32::from_le_bytes([
                            fbytes[off],
                            fbytes[off + 1],
                            fbytes[off + 2],
                            fbytes[off + 3],
                        ]);
                    }
                }
            }
            (false, 32, _) => {
                let scale = 1.0f32 / 2_147_483_648.0f32;
                for (i, fbytes) in raw.chunks_exact(frame_bytes).enumerate() {
                    let f = frame_pos + i;
                    for c in 0..channels {
                        let off = c * 4;
                        let v = i32::from_le_bytes([
                            fbytes[off],
                            fbytes[off + 1],
                            fbytes[off + 2],
                            fbytes[off + 3],
                        ]);
                        slice[c * total_frames + f] = v as f32 * scale;
                    }
                }
            }
            _ => break,
        }

        frame_pos += got_frames;
        if got_frames < want_frames {
            break;
        }
    }

    Ok(frame_pos)
}

fn read_wav_fast(path: &Path, token: &CancellationToken) -> Result<Option<AudioData>> {
    let mut file = match open_audio_reader(path) {
        Ok(f) => f,
        Err(_) => return Ok(None),
    };
    let Some(hdr) = parse_wav_pcm_header(&mut file) else {
        return Ok(None);
    };
    if hdr.total_frames == 0 {
        return Err(PurivoxError::InvalidArgument(format!(
            "audio file contains no samples: {}",
            path.display()
        )));
    }
    let bit_depth = if !hdr.is_float && hdr.bits_per_sample <= 16 {
        16
    } else {
        DEFAULT_BIT_DEPTH
    };
    let mut audio = create_pcm_audio(hdr.channels, hdr.total_frames, hdr.sample_rate, bit_depth)?;
    let read_frames = read_wav_pcm_frames(&mut file, hdr, hdr.total_frames, &mut audio, token)?;
    if read_frames == 0 {
        return Err(PurivoxError::InvalidArgument(format!(
            "audio file contains no samples: {}",
            path.display()
        )));
    }
    if read_frames < hdr.total_frames {
        audio.truncate_frames(read_frames);
    }
    audio.release_pages();
    Ok(Some(audio))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn probe_audio_ffmpeg(path: &Path, file_size: u64) -> Option<AudioProbe> {
    use std::process::{Command, Stdio};

    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "a:0",
            "-show_entries",
            "stream=sample_rate,channels,bits_per_raw_sample,bits_per_sample,duration:format=duration",
            "-of",
            "json",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let json: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let stream = json.get("streams")?.as_array()?.first()?;
    let parse_u32 = |v: Option<&serde_json::Value>| -> Option<u32> {
        let val = v?;
        if let Some(n) = val.as_u64() {
            u32::try_from(n).ok()
        } else {
            val.as_str()?.trim().parse::<u32>().ok()
        }
    };
    let parse_f64 = |v: Option<&serde_json::Value>| -> Option<f64> {
        let val = v?;
        if let Some(n) = val.as_f64() {
            Some(n)
        } else {
            val.as_str()?.trim().parse::<f64>().ok()
        }
    };

    let sample_rate = parse_u32(stream.get("sample_rate")).unwrap_or(0);
    let channels = stream.get("channels").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    if sample_rate == 0 || channels == 0 {
        return None;
    }

    let raw_bits = parse_u32(stream.get("bits_per_raw_sample"))
        .or_else(|| parse_u32(stream.get("bits_per_sample")))
        .filter(|&b| b > 0);
    let bit_depth = bit_depth_from_bits(raw_bits);
    let duration_seconds = parse_f64(stream.get("duration"))
        .or_else(|| parse_f64(json.get("format").and_then(|f| f.get("duration"))))
        .filter(|d| d.is_finite() && *d > 0.0)
        .unwrap_or(0.0);
    let frames = if duration_seconds > 0.0 {
        (duration_seconds * sample_rate as f64).round() as usize
    } else {
        0
    };
    let format = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("AUDIO")
        .to_ascii_uppercase();

    Some(AudioProbe {
        supported: true,
        path: path.to_path_buf(),
        sample_rate,
        channels,
        frames,
        duration_seconds,
        bit_depth,
        format,
        file_size,
        error: None,
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn spill_file_to_audio(
    mut tmp: NamedTempFile,
    channels: usize,
    written_frames: usize,
    sample_rate: u32,
    bit_depth: u16,
    token: &CancellationToken,
) -> Result<AudioData> {
    tmp.seek(SeekFrom::Start(0))?;
    let mut reader = BufReader::with_capacity(256 * 1024, tmp);
    let mut audio = create_pcm_audio(channels, written_frames, sample_rate, bit_depth)?;
    let frame_bytes = channels * 4;
    let chunk_frames = (256 * 1024 / frame_bytes).max(1);
    let mut byte_buf = vec![0u8; chunk_frames * frame_bytes];
    let slice = audio.as_mut_slice();
    let mut pos = 0usize;
    while pos < written_frames {
        token.check()?;
        let want = chunk_frames.min(written_frames - pos);
        reader.read_exact(&mut byte_buf[..want * frame_bytes])?;
        for (i, fbytes) in byte_buf[..want * frame_bytes]
            .chunks_exact(frame_bytes)
            .enumerate()
        {
            let f = pos + i;
            for c in 0..channels {
                let off = c * 4;
                slice[c * written_frames + f] = f32::from_ne_bytes([
                    fbytes[off],
                    fbytes[off + 1],
                    fbytes[off + 2],
                    fbytes[off + 3],
                ]);
            }
        }
        pos += want;
    }
    audio.release_pages();
    Ok(audio)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_audio_ffmpeg(path: &Path, token: &CancellationToken) -> Result<AudioData> {
    use std::process::{Command, Stdio};

    let file_size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let probe = probe_audio_ffmpeg(path, file_size)
        .ok_or_else(|| PurivoxError::Decode("ffprobe failed to inspect audio stream".into()))?;
    let channels = probe.channels;
    let sample_rate = probe.sample_rate;
    let bit_depth = probe.bit_depth;
    let frame_bytes = channels * 4;

    let mut child = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-vn", "-acodec", "pcm_f32le", "-f", "f32le", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| PurivoxError::Decode(format!("failed to start ffmpeg: {e}")))?;

    let mut stdout = match child.stdout.take() {
        Some(s) => s,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(PurivoxError::Decode("missing ffmpeg stdout pipe".into()));
        }
    };

    let mut writer = BufWriter::with_capacity(256 * 1024, NamedTempFile::new()?);
    let mut buf = vec![0u8; 256 * 1024];
    let mut written_bytes = 0usize;
    loop {
        if let Err(err) = token.check() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
        match stdout.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                writer.write_all(&buf[..n])?;
                written_bytes += n;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(PurivoxError::Io(e));
            }
        }
    }

    let status = child
        .wait()
        .map_err(|e| PurivoxError::Decode(format!("ffmpeg wait failed: {e}")))?;
    if !status.success() {
        let mut stderr_buf = String::new();
        if let Some(mut err) = child.stderr.take() {
            let _ = err.read_to_string(&mut stderr_buf);
        }
        let msg = stderr_buf.trim();
        return Err(PurivoxError::Decode(if msg.is_empty() {
            format!("ffmpeg exited with status {status}")
        } else {
            format!("ffmpeg decode failed: {msg}")
        }));
    }

    let written_frames = written_bytes / frame_bytes;
    if written_frames == 0 {
        return Err(PurivoxError::InvalidArgument(format!(
            "audio file contains no samples: {}",
            path.display()
        )));
    }

    let tmp = writer
        .into_inner()
        .map_err(|e| PurivoxError::Io(e.into_error()))?;
    spill_file_to_audio(tmp, channels, written_frames, sample_rate, bit_depth, token)
}

/// Decode any audio file (WAV, FLAC, MP3, AAC/M4A, OGG, Opus, AIFF, WebM) into planar f32.
pub fn read_audio(path: &Path, token: &CancellationToken) -> Result<AudioData> {
    if !path_exists_file(path) {
        return Err(PurivoxError::NotFound(path.to_path_buf()));
    }
    token.check()?;
    if let Some(wav) = read_wav_fast(path, token)? {
        return Ok(wav);
    }

    #[cfg(not(target_arch = "wasm32"))]
    if should_bypass_symphonia(path) {
        return read_audio_ffmpeg(path, token);
    }

    match read_audio_symphonia(path, token) {
        Ok(audio) => Ok(audio),
        #[cfg(not(target_arch = "wasm32"))]
        Err(PurivoxError::Decode(sym_err)) => match read_audio_ffmpeg(path, token) {
            Ok(audio) => Ok(audio),
            Err(PurivoxError::Cancelled) => Err(PurivoxError::Cancelled),
            Err(_) => Err(PurivoxError::Decode(sym_err)),
        },
        Err(e) => Err(e),
    }
}

fn read_audio_symphonia(path: &Path, token: &CancellationToken) -> Result<AudioData> {
    let file = open_audio_reader(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut reader = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| PurivoxError::Decode(e.to_string()))?;

    let (track_id, codec_params, est_frames) = {
        let track = reader
            .default_track(TrackType::Audio)
            .ok_or_else(|| PurivoxError::Decode("no supported audio track".into()))?;
        let audio_params = track
            .codec_params
            .as_ref()
            .and_then(|cp| cp.audio())
            .ok_or_else(|| PurivoxError::Decode("no supported audio track".into()))?
            .clone();
        (
            track.id,
            audio_params,
            track.num_frames.unwrap_or(0) as usize,
        )
    };

    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&codec_params, &AudioDecoderOptions::default())
        .map_err(|e| PurivoxError::Decode(e.to_string()))?;

    let sample_rate = codec_params
        .sample_rate
        .ok_or_else(|| PurivoxError::Decode("missing sample rate".into()))?;
    let bit_depth = bit_depth_from_bits(codec_params.bits_per_sample);
    let mut channels = codec_params
        .channels
        .as_ref()
        .map(|c| c.count())
        .unwrap_or(0);

    // Stream decoded packets directly into AudioData mmap when frame count is known,
    // or spill interleaved f32 frames to a temporary file when frame count is unknown
    // (or exceeded), avoiding full-track heap spikes.
    let mut direct_audio: Option<AudioData> = if channels > 0 && est_frames > 0 {
        Some(create_pcm_audio(
            channels,
            est_frames,
            sample_rate,
            bit_depth,
        )?)
    } else {
        None
    };
    #[cfg(not(target_arch = "wasm32"))]
    let mut spill_file: Option<BufWriter<NamedTempFile>> = None;
    #[cfg(target_arch = "wasm32")]
    let mut spill_chans: Option<Vec<Vec<f32>>> = None;
    let mut written_frames = 0usize;
    let mut pkt_chans: Vec<Vec<f32>> = (0..channels).map(|_| Vec::new()).collect();
    #[cfg(not(target_arch = "wasm32"))]
    let mut interleave_buf: Vec<u8> = Vec::new();

    let mut packet_count = 0usize;
    loop {
        if packet_count.is_multiple_of(64) {
            token.check()?;
        }
        packet_count += 1;
        let packet = match reader.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => return Err(PurivoxError::Decode(e.to_string())),
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                if channels == 0 {
                    channels = decoded.spec().channels().count();
                    pkt_chans = (0..channels).map(|_| Vec::new()).collect();
                    #[cfg(not(target_arch = "wasm32"))]
                    let spill_active = spill_file.is_some();
                    #[cfg(target_arch = "wasm32")]
                    let spill_active = spill_chans.is_some();
                    if est_frames > 0 && direct_audio.is_none() && !spill_active {
                        direct_audio = Some(create_pcm_audio(
                            channels,
                            est_frames,
                            sample_rate,
                            bit_depth,
                        )?);
                    }
                }
                for ch in &mut pkt_chans {
                    ch.clear();
                }
                append_decoded_packet(decoded, &mut pkt_chans);
                let pkt_len = pkt_chans.first().map(|v| v.len()).unwrap_or(0);
                if pkt_len == 0 {
                    continue;
                }

                // If writing directly into pre-allocated AudioData and this packet overflows,
                // flush what we already wrote into a spill buffer (temp file on native, planar
                // Vecs on wasm32) so native never spikes heap and wasm32 needs no OS tempdir.
                if let Some(ref audio) = direct_audio
                    && written_frames + pkt_len > audio.frames()
                {
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        let tmp = NamedTempFile::new()?;
                        let mut writer = BufWriter::with_capacity(256 * 1024, tmp);
                        let chunk = 16_384usize;
                        interleave_buf.clear();
                        interleave_buf.reserve(chunk * channels * 4);
                        for start in (0..written_frames).step_by(chunk) {
                            let end = (start + chunk).min(written_frames);
                            interleave_buf.clear();
                            for f in start..end {
                                for c in 0..channels {
                                    interleave_buf
                                        .extend_from_slice(&audio.channel(c)[f].to_ne_bytes());
                                }
                            }
                            writer.write_all(&interleave_buf)?;
                        }
                        spill_file = Some(writer);
                    }
                    #[cfg(target_arch = "wasm32")]
                    {
                        let mut chans_vec: Vec<Vec<f32>> = (0..channels)
                            .map(|c| {
                                let mut v = Vec::with_capacity(written_frames + pkt_len);
                                v.extend_from_slice(&audio.channel(c)[..written_frames]);
                                v
                            })
                            .collect();
                        let _ = &mut chans_vec;
                        spill_chans = Some(chans_vec);
                    }
                    direct_audio = None;
                }

                if let Some(ref mut audio) = direct_audio {
                    for (c, buf) in pkt_chans.iter().enumerate() {
                        let n = buf.len().min(pkt_len);
                        audio.channel_mut(c)[written_frames..written_frames + n]
                            .copy_from_slice(&buf[..n]);
                    }
                } else {
                    #[cfg(not(target_arch = "wasm32"))]
                    {
                        if spill_file.is_none() {
                            spill_file =
                                Some(BufWriter::with_capacity(256 * 1024, NamedTempFile::new()?));
                        }
                        if let Some(ref mut writer) = spill_file {
                            interleave_buf.clear();
                            interleave_buf.reserve(pkt_len * channels * 4);
                            for f in 0..pkt_len {
                                for buf in &pkt_chans {
                                    let v = buf.get(f).copied().unwrap_or(0.0);
                                    interleave_buf.extend_from_slice(&v.to_ne_bytes());
                                }
                            }
                            writer.write_all(&interleave_buf)?;
                        }
                    }
                    #[cfg(target_arch = "wasm32")]
                    {
                        let chans_vec = spill_chans
                            .get_or_insert_with(|| (0..channels).map(|_| Vec::new()).collect());
                        for (c, buf) in pkt_chans.iter().enumerate() {
                            let n = buf.len().min(pkt_len);
                            chans_vec[c].extend_from_slice(&buf[..n]);
                        }
                    }
                }
                written_frames += pkt_len;
            }
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                break;
            }
            Err(e) => return Err(PurivoxError::Decode(e.to_string())),
        }
    }

    if channels == 0 || written_frames == 0 {
        return Err(PurivoxError::InvalidArgument(format!(
            "audio file contains no samples: {}",
            path.display()
        )));
    }

    if let Some(mut audio) = direct_audio {
        if written_frames < audio.frames() {
            audio.truncate_frames(written_frames);
        }
        audio.release_pages();
        return Ok(audio);
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let writer =
            spill_file.ok_or_else(|| PurivoxError::Decode("missing decoded stream".into()))?;
        let tmp = writer
            .into_inner()
            .map_err(|e| PurivoxError::Io(e.into_error()))?;
        spill_file_to_audio(tmp, channels, written_frames, sample_rate, bit_depth, token)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let chans_vec =
            spill_chans.ok_or_else(|| PurivoxError::Decode("missing decoded stream".into()))?;
        AudioData::from_channels(chans_vec, sample_rate, bit_depth)
    }
}

/// Exact-seek range decode for WAV files; returns `None` for formats needing full decode.
pub fn read_audio_range(
    path: &Path,
    start_seconds: f64,
    end_seconds: f64,
    token: &CancellationToken,
    target_rate: Option<u32>,
) -> Result<Option<(AudioData, f64)>> {
    if !path_exists_file(path) {
        return Err(PurivoxError::NotFound(path.to_path_buf()));
    }
    let mut file = match open_audio_reader(path) {
        Ok(f) => f,
        Err(_) => return Ok(None),
    };
    let Some(hdr) = parse_wav_pcm_header(&mut file) else {
        return Ok(None);
    };
    let sr = hdr.sample_rate;
    let margin = match target_rate {
        Some(tr) if tr != sr => (0.25 * sr as f64).round() as usize,
        _ => 0,
    };
    let start_frame =
        ((start_seconds * sr as f64).round() as isize - margin as isize).max(0) as usize;
    let end_frame = (((end_seconds * sr as f64).round() as usize) + margin).min(hdr.total_frames);
    if end_frame <= start_frame {
        return Ok(None);
    }
    let frame_bytes = (hdr.channels * (hdr.bits_per_sample / 8) as usize) as u64;
    if file
        .seek(SeekFrom::Start(
            hdr.data_offset + start_frame as u64 * frame_bytes,
        ))
        .is_err()
    {
        return Ok(None);
    }
    let needed = end_frame - start_frame;
    let bit_depth = if !hdr.is_float && hdr.bits_per_sample <= 16 {
        16
    } else {
        DEFAULT_BIT_DEPTH
    };
    let mut audio = create_pcm_audio(hdr.channels, needed, sr, bit_depth)?;
    let read_frames = read_wav_pcm_frames(&mut file, hdr, needed, &mut audio, token)?;
    if read_frames == 0 {
        return Ok(None);
    }
    if read_frames < needed {
        audio.truncate_frames(read_frames);
    }
    audio.release_pages();
    Ok(Some((audio, start_frame as f64 / sr as f64)))
}

/// Atomically write planar float32 audio as 16-bit or 24-bit PCM WAV via temp file + rename
/// on native targets, or into the in-memory virtual file store on `wasm32`.
pub fn write_wav_atomic(path: &Path, audio: &AudioData, token: &CancellationToken) -> Result<()> {
    token.check()?;

    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let tmp = tempfile::Builder::new()
            .prefix(".purivox-")
            .suffix(".tmp.wav")
            .tempfile_in(parent)?;
        write_wav_to_file(tmp.as_file(), audio, token)?;
        token.check()?;
        tmp.persist(path).map_err(|e| PurivoxError::Io(e.error))?;
        Ok(())
    }

    #[cfg(target_arch = "wasm32")]
    {
        let bits: u16 = if audio.bit_depth() <= 16 { 16 } else { 24 };
        let data_bytes = audio
            .frames()
            .saturating_mul(audio.channels())
            .saturating_mul((bits / 8) as usize);
        let mut cursor =
            std::io::Cursor::new(Vec::with_capacity(44usize.saturating_add(data_bytes)));
        write_wav_to_file(&mut cursor, audio, token)?;
        token.check()?;
        register_virtual_file(path.to_path_buf(), cursor.into_inner());
        Ok(())
    }
}

fn write_wav_to_file<W: Write + Seek>(
    writer: W,
    audio: &AudioData,
    token: &CancellationToken,
) -> Result<()> {
    let bits: u16 = if audio.bit_depth() <= 16 { 16 } else { 24 };
    let channels = audio.channels();
    let frames = audio.frames();
    let sample_rate = audio.sample_rate();
    let bytes_per_sample = (bits / 8) as usize;
    let frame_bytes = channels * bytes_per_sample;
    let data_bytes = (frames as u64).saturating_mul(frame_bytes as u64);

    if data_bytes <= (u32::MAX - 36) as u64 {
        let mut writer = BufWriter::with_capacity(256 * 1024, writer);
        let riff_size = (36 + data_bytes) as u32;
        let byte_rate = sample_rate.saturating_mul(frame_bytes as u32);
        let block_align = frame_bytes as u16;
        let mut header = [0u8; 44];
        header[0..4].copy_from_slice(b"RIFF");
        header[4..8].copy_from_slice(&riff_size.to_le_bytes());
        header[8..12].copy_from_slice(b"WAVE");
        header[12..16].copy_from_slice(b"fmt ");
        header[16..20].copy_from_slice(&16u32.to_le_bytes());
        header[20..22].copy_from_slice(&1u16.to_le_bytes());
        header[22..24].copy_from_slice(&(channels as u16).to_le_bytes());
        header[24..28].copy_from_slice(&sample_rate.to_le_bytes());
        header[28..32].copy_from_slice(&byte_rate.to_le_bytes());
        header[32..34].copy_from_slice(&block_align.to_le_bytes());
        header[34..36].copy_from_slice(&bits.to_le_bytes());
        header[36..40].copy_from_slice(b"data");
        header[40..44].copy_from_slice(&(data_bytes as u32).to_le_bytes());
        writer.write_all(&header)?;

        let chans = audio.channels_slices();
        let chunk_frames = (256 * 1024 / frame_bytes).max(1);
        let mut out_buf = vec![0u8; chunk_frames * frame_bytes];

        for start in (0..frames).step_by(chunk_frames) {
            token.check()?;
            let end = (start + chunk_frames).min(frames);
            let n = end - start;
            let dst = &mut out_buf[..n * frame_bytes];
            match (bits, channels) {
                (16, 2) => {
                    let l = &chans[0][start..end];
                    let r = &chans[1][start..end];
                    for (i, slot) in dst.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        let lv = l[i];
                        let rv = r[i];
                        let lc = if lv.is_finite() {
                            lv.clamp(-1.0, 1.0)
                        } else {
                            0.0
                        };
                        let rc = if rv.is_finite() {
                            rv.clamp(-1.0, 1.0)
                        } else {
                            0.0
                        };
                        let lq = (lc * 32_767.0).round() as i16;
                        let rq = (rc * 32_767.0).round() as i16;
                        let lb = lq.to_le_bytes();
                        let rb = rq.to_le_bytes();
                        slot[0] = lb[0];
                        slot[1] = lb[1];
                        slot[2] = rb[0];
                        slot[3] = rb[1];
                    }
                }
                (24, 2) => {
                    let l = &chans[0][start..end];
                    let r = &chans[1][start..end];
                    for (i, slot) in dst.as_chunks_mut::<6>().0.iter_mut().enumerate() {
                        let lv = l[i];
                        let rv = r[i];
                        let lc = if lv.is_finite() {
                            lv.clamp(-1.0, 1.0)
                        } else {
                            0.0
                        };
                        let rc = if rv.is_finite() {
                            rv.clamp(-1.0, 1.0)
                        } else {
                            0.0
                        };
                        let lq = (lc * 8_388_607.0).round() as i32;
                        let rq = (rc * 8_388_607.0).round() as i32;
                        let lb = lq.to_le_bytes();
                        let rb = rq.to_le_bytes();
                        slot[0] = lb[0];
                        slot[1] = lb[1];
                        slot[2] = lb[2];
                        slot[3] = rb[0];
                        slot[4] = rb[1];
                        slot[5] = rb[2];
                    }
                }
                (16, _) => {
                    for (i, slot) in dst.chunks_exact_mut(frame_bytes).enumerate() {
                        let f = start + i;
                        for c in 0..channels {
                            let v = chans[c][f];
                            let clean = if v.is_finite() {
                                v.clamp(-1.0, 1.0)
                            } else {
                                0.0
                            };
                            let q = (clean * 32_767.0).round() as i16;
                            let b = q.to_le_bytes();
                            slot[c * 2] = b[0];
                            slot[c * 2 + 1] = b[1];
                        }
                    }
                }
                _ => {
                    for (i, slot) in dst.chunks_exact_mut(frame_bytes).enumerate() {
                        let f = start + i;
                        for c in 0..channels {
                            let v = chans[c][f];
                            let clean = if v.is_finite() {
                                v.clamp(-1.0, 1.0)
                            } else {
                                0.0
                            };
                            let q = (clean * 8_388_607.0).round() as i32;
                            let b = q.to_le_bytes();
                            slot[c * 3] = b[0];
                            slot[c * 3 + 1] = b[1];
                            slot[c * 3 + 2] = b[2];
                        }
                    }
                }
            }
            writer.write_all(dst)?;
        }
        writer.flush()?;
    } else {
        let spec = WavSpec {
            channels: channels as u16,
            sample_rate,
            bits_per_sample: bits,
            sample_format: SampleFormat::Int,
        };
        let writer_file = BufWriter::with_capacity(256 * 1024, writer);
        let mut writer =
            WavWriter::new(writer_file, spec).map_err(|e| PurivoxError::Encode(e.to_string()))?;
        let chans = audio.channels_slices();
        if bits == 16 {
            for start in (0..frames).step_by(BLOCK_FRAMES) {
                token.check()?;
                let end = (start + BLOCK_FRAMES).min(frames);
                for f in start..end {
                    for c in 0..channels {
                        let v = chans[c][f];
                        let clean = if v.is_finite() {
                            v.clamp(-1.0, 1.0)
                        } else {
                            0.0
                        };
                        let q = (clean * 32_767.0).round() as i16;
                        writer
                            .write_sample(q)
                            .map_err(|e| PurivoxError::Encode(e.to_string()))?;
                    }
                }
            }
        } else {
            for start in (0..frames).step_by(BLOCK_FRAMES) {
                token.check()?;
                let end = (start + BLOCK_FRAMES).min(frames);
                for f in start..end {
                    for c in 0..channels {
                        let v = chans[c][f];
                        let clean = if v.is_finite() {
                            v.clamp(-1.0, 1.0)
                        } else {
                            0.0
                        };
                        let q = (clean * 8_388_607.0).round() as i32;
                        writer
                            .write_sample(q)
                            .map_err(|e| PurivoxError::Encode(e.to_string()))?;
                    }
                }
            }
        }
        writer
            .finalize()
            .map_err(|e| PurivoxError::Encode(e.to_string()))?;
    }

    Ok(())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn opus_webm_probe_decode_and_waveform_fallback() {
        let has_tools = Command::new("ffmpeg")
            .arg("-version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
            && Command::new("ffprobe")
                .arg("-version")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
        if !has_tools {
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.f251.webm");
        let status = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=0.5",
                "-ac",
                "2",
                "-c:a",
                "libopus",
                "-b:a",
                "128k",
            ])
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "ffmpeg failed to synthesize opus webm");

        let probe = probe_audio(&path);
        assert!(probe.supported, "probe failed: {:?}", probe.error);
        assert_eq!(probe.sample_rate, 48_000);
        assert_eq!(probe.channels, 2);
        assert!(probe.duration_seconds > 0.4);
        assert_eq!(probe.format, "WEBM");

        let token = CancellationToken::new();
        let audio = read_audio(&path, &token).unwrap();
        assert_eq!(audio.sample_rate(), 48_000);
        assert_eq!(audio.channels(), 2);
        assert!(audio.frames() > 20_000);

        let peaks = crate::shared::audio::analysis::compute_waveform(&path, 32, &token).unwrap();
        assert_eq!(peaks.buckets, 32);
        assert!(peaks.maxs.iter().any(|&v| v > 0.05));
    }

    #[test]
    fn ac3_bypasses_symphonia_and_decodes_via_ffmpeg() {
        let dir = tempfile::tempdir().unwrap();

        // Extension check and raw AC-3 sync word (0x0B 0x77) detection.
        let fake_ac3 = dir.path().join("raw.bin");
        std::fs::write(&fake_ac3, [0x0B, 0x77, 0x00, 0x00]).unwrap();
        assert!(should_bypass_symphonia(&fake_ac3));
        assert!(should_bypass_symphonia(Path::new("track.ac3")));
        assert!(should_bypass_symphonia(Path::new("track.EAC3")));
        assert!(!should_bypass_symphonia(Path::new("track.wav")));
        assert!(!should_bypass_symphonia(Path::new("track.flac")));

        let has_tools = Command::new("ffmpeg")
            .arg("-version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
            && Command::new("ffprobe")
                .arg("-version")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
        if !has_tools {
            return;
        }

        let ac3 = dir.path().join("tone.ac3");
        let status = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=0.5",
                "-ac",
                "2",
                "-c:a",
                "ac3",
                "-b:a",
                "192k",
            ])
            .arg(&ac3)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "ffmpeg failed to synthesize ac3");

        let probe = probe_audio(&ac3);
        assert!(probe.supported, "probe failed: {:?}", probe.error);
        assert_eq!(probe.sample_rate, 48_000);
        assert_eq!(probe.channels, 2);
        assert!(probe.duration_seconds > 0.4);
        assert_eq!(probe.format, "AC3");

        let token = CancellationToken::new();
        let audio = read_audio(&ac3, &token).unwrap();
        assert_eq!(audio.sample_rate(), 48_000);
        assert_eq!(audio.channels(), 2);
        assert!(audio.frames() > 20_000);

        let peaks = crate::shared::audio::analysis::compute_waveform(&ac3, 32, &token).unwrap();
        assert_eq!(peaks.buckets, 32);
        assert!(peaks.maxs.iter().any(|&v| v > 0.05));
    }
}
