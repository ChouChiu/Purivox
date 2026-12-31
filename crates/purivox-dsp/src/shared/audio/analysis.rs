use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use symphonia::core::audio::{Audio, GenericAudioBufferRef};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use crate::error::{PurivoxError, Result};
#[cfg(not(target_arch = "wasm32"))]
use crate::shared::audio::io::should_bypass_symphonia;
use crate::shared::audio::io::{
    AudioData, BLOCK_FRAMES, WavPcmHeader, parse_wav_pcm_header, write_wav_atomic,
};
use crate::shared::audio::vfs::{open_audio_reader, path_exists_file, path_file_size};
use crate::shared::progress::{
    AsyncYield, CancellationToken, ProgressFn, SyncYield, block_on_ready, report_progress,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioStats {
    pub path: PathBuf,
    pub duration_seconds: f64,
    pub sample_rate: u32,
    pub channels: usize,
    pub bit_depth: u16,
    pub peak_dbfs: Option<f64>,
    pub rms_dbfs: Option<f64>,
    pub file_size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveformPeaks {
    pub buckets: usize,
    pub duration_seconds: f64,
    pub mins: Vec<f32>,
    pub maxs: Vec<f32>,
    pub rms: Vec<f32>,
}

fn dbfs(amp: f64) -> Option<f64> {
    if amp > 0.0 && amp.is_finite() {
        Some(20.0 * amp.log10())
    } else {
        None
    }
}

/// Compute overall RMS level in dBFS over planar `AudioData` in parallel blocks.
pub fn compute_audio_rms_dbfs(audio: &AudioData, token: &CancellationToken) -> Result<Option<f64>> {
    token.check()?;
    let total_samples = audio.channels() * audio.frames();
    if total_samples == 0 {
        return Ok(None);
    }
    let sq_sum: f64 = audio
        .as_slice()
        .par_chunks(BLOCK_FRAMES)
        .map(|chunk| {
            let mut s = 0.0f64;
            for &v in chunk {
                if v.is_finite() {
                    let vf = v as f64;
                    s += vf * vf;
                }
            }
            s
        })
        .sum();
    Ok(dbfs((sq_sum / total_samples as f64).sqrt()))
}

/// Compute peak/RMS statistics over planar AudioData in parallel blocks.
pub fn analyze_audio(
    audio: &AudioData,
    path: &Path,
    token: &CancellationToken,
) -> Result<AudioStats> {
    token.check()?;
    let channels = audio.channels();
    let frames = audio.frames();
    let total_samples = channels * frames;
    let slice = audio.as_slice();

    let (peak, sq_sum) = slice
        .par_chunks(BLOCK_FRAMES)
        .map(|chunk| {
            let mut p = 0.0f32;
            let mut s = 0.0f64;
            for &v in chunk {
                if v.is_finite() {
                    let a = v.abs();
                    if a > p {
                        p = a;
                    }
                    let vf = v as f64;
                    s += vf * vf;
                }
            }
            (p, s)
        })
        .reduce(
            || (0.0f32, 0.0f64),
            |(p1, s1), (p2, s2)| (p1.max(p2), s1 + s2),
        );

    let rms = if total_samples > 0 {
        (sq_sum / total_samples as f64).sqrt()
    } else {
        0.0
    };

    Ok(AudioStats {
        path: path.to_path_buf(),
        duration_seconds: audio.duration_seconds(),
        sample_rate: audio.sample_rate(),
        channels,
        bit_depth: audio.bit_depth(),
        peak_dbfs: dbfs(peak as f64),
        rms_dbfs: dbfs(rms),
        file_size: 0,
    })
}

pub fn copy_audio(src: &AudioData, dst: &mut AudioData, token: &CancellationToken) -> Result<()> {
    if src.channels() != dst.channels()
        || src.frames() != dst.frames()
        || src.sample_rate() != dst.sample_rate()
    {
        return Err(PurivoxError::InvalidArgument(
            "source and destination audio formats must match".into(),
        ));
    }
    let frames = src.frames();
    for ch in 0..src.channels() {
        let s = src.channel(ch);
        let d = dst.channel_mut(ch);
        for start in (0..frames).step_by(BLOCK_FRAMES) {
            token.check()?;
            let end = (start + BLOCK_FRAMES).min(frames);
            d[start..end].copy_from_slice(&s[start..end]);
        }
    }
    dst.release_pages();
    src.release_pages();
    Ok(())
}

pub async fn export_audio_async<Y: AsyncYield>(
    audio: &AudioData,
    destination: &Path,
    token: &CancellationToken,
    progress: ProgressFn<'_>,
    analysing_pct: u8,
    saving_pct: u8,
    yielder: &mut Y,
) -> Result<AudioStats> {
    report_progress(progress, analysing_pct, "analyzing_output");
    yielder.yield_now().await;
    let mut stats = analyze_audio(audio, destination, token)?;
    report_progress(progress, saving_pct, "saving");
    yielder.yield_now().await;
    write_wav_atomic(destination, audio, token)?;
    stats.file_size = path_file_size(destination);
    yielder.yield_now().await;
    Ok(stats)
}

pub fn export_audio(
    audio: &AudioData,
    destination: &Path,
    token: &CancellationToken,
    progress: ProgressFn<'_>,
    analysing_pct: u8,
    saving_pct: u8,
) -> Result<AudioStats> {
    block_on_ready(export_audio_async(
        audio,
        destination,
        token,
        progress,
        analysing_pct,
        saving_pct,
        &mut SyncYield,
    ))
}

#[derive(Clone, Copy, Default)]
struct BucketAccum {
    min: f32,
    max: f32,
    sq_sum: f64,
    count: usize,
    has_val: bool,
}

impl BucketAccum {
    #[inline]
    fn push(&mut self, v: f32) {
        if !v.is_finite() {
            return;
        }
        if !self.has_val {
            self.min = v;
            self.max = v;
            self.has_val = true;
        } else {
            if v < self.min {
                self.min = v;
            }
            if v > self.max {
                self.max = v;
            }
        }
        let vf = v as f64;
        self.sq_sum += vf * vf;
        self.count += 1;
    }

    #[inline]
    fn merge(&mut self, other: &BucketAccum) {
        if !other.has_val {
            return;
        }
        if !self.has_val {
            *self = *other;
        } else {
            self.min = self.min.min(other.min);
            self.max = self.max.max(other.max);
            self.sq_sum += other.sq_sum;
            self.count += other.count;
        }
    }

    fn finish(self) -> (f32, f32, f32) {
        let mn = if self.has_val {
            self.min.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let mx = if self.has_val {
            self.max.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let rms = if self.count > 0 {
            ((self.sq_sum / self.count as f64).sqrt() as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (mn, mx, rms)
    }
}

fn finalize_buckets(acc: Vec<BucketAccum>, duration_seconds: f64) -> WaveformPeaks {
    let buckets = acc.len();
    let mut mins = Vec::with_capacity(buckets);
    let mut maxs = Vec::with_capacity(buckets);
    let mut rms = Vec::with_capacity(buckets);
    for item in acc {
        let (mn, mx, r) = item.finish();
        mins.push(mn);
        maxs.push(mx);
        rms.push(r);
    }
    WaveformPeaks {
        buckets,
        duration_seconds,
        mins,
        maxs,
        rms,
    }
}

/// Compute bucket index in u64 to avoid 32-bit `usize` multiplication overflow on wasm32.
#[inline]
fn bucket_index(frame: usize, buckets: usize, total_frames: usize) -> usize {
    let idx = ((frame as u64) * (buckets as u64)) / (total_frames.max(1) as u64);
    idx.min((buckets - 1) as u64) as usize
}

/// Compute bucket frame boundary in u64 to avoid 32-bit `usize` multiplication overflow on wasm32.
#[inline]
fn bucket_frame_bound(bucket: usize, total_frames: usize, buckets: usize) -> usize {
    (((bucket as u64) * (total_frames as u64)) / (buckets.max(1) as u64)) as usize
}

/// Compute downsampled min/max/RMS envelope directly from already-decoded `AudioData`.
pub fn compute_waveform_from_audio(audio: &AudioData, buckets: usize) -> WaveformPeaks {
    let buckets = buckets.clamp(16, 8192);
    let frames = audio.frames();
    let channels = audio.channels();
    let chans = audio.channels_slices();

    let triples: Vec<(f32, f32, f32)> = (0..buckets)
        .into_par_iter()
        .map(|b| {
            let start = bucket_frame_bound(b, frames, buckets);
            let end = bucket_frame_bound(b + 1, frames, buckets)
                .max(start + 1)
                .min(frames);
            let mut acc = BucketAccum::default();
            let stride = ((end - start) / 512).max(1);
            let mut i = start;
            while i < end {
                let mut v = 0.0f32;
                for c in 0..channels {
                    v += chans[c][i];
                }
                acc.push(v / channels as f32);
                i += stride;
            }
            acc.finish()
        })
        .collect();

    let mut mins = Vec::with_capacity(buckets);
    let mut maxs = Vec::with_capacity(buckets);
    let mut rms = Vec::with_capacity(buckets);
    for (mn, mx, r) in triples {
        mins.push(mn);
        maxs.push(mx);
        rms.push(r);
    }

    WaveformPeaks {
        buckets,
        duration_seconds: audio.duration_seconds(),
        mins,
        maxs,
        rms,
    }
}

#[inline]
fn decode_wav_mono_frames(raw: &[u8], hdr: WavPcmHeader, mut push_mono: impl FnMut(f32)) {
    let channels = hdr.channels;
    let bytes_per_sample = (hdr.bits_per_sample / 8) as usize;
    let frame_bytes = channels * bytes_per_sample;
    let inv_ch = 1.0f32 / channels.max(1) as f32;

    match (hdr.is_float, hdr.bits_per_sample, channels) {
        (false, 16, 2) => {
            let scale = 0.5f32 / 32_768.0f32;
            for fbytes in raw.as_chunks::<4>().0 {
                let l = i16::from_le_bytes([fbytes[0], fbytes[1]]) as f32;
                let r = i16::from_le_bytes([fbytes[2], fbytes[3]]) as f32;
                push_mono((l + r) * scale);
            }
        }
        (false, 24, 2) => {
            let scale = 0.5f32 / 8_388_608.0f32;
            for fbytes in raw.as_chunks::<6>().0 {
                let l = (i32::from_le_bytes([0, fbytes[0], fbytes[1], fbytes[2]]) >> 8) as f32;
                let r = (i32::from_le_bytes([0, fbytes[3], fbytes[4], fbytes[5]]) >> 8) as f32;
                push_mono((l + r) * scale);
            }
        }
        (true, 32, 2) => {
            for fbytes in raw.as_chunks::<8>().0 {
                let l = f32::from_le_bytes([fbytes[0], fbytes[1], fbytes[2], fbytes[3]]);
                let r = f32::from_le_bytes([fbytes[4], fbytes[5], fbytes[6], fbytes[7]]);
                push_mono(0.5 * (l + r));
            }
        }
        (false, 32, 2) => {
            let scale = 0.5f32 / 2_147_483_648.0f32;
            for fbytes in raw.as_chunks::<8>().0 {
                let l = i32::from_le_bytes([fbytes[0], fbytes[1], fbytes[2], fbytes[3]]) as f32;
                let r = i32::from_le_bytes([fbytes[4], fbytes[5], fbytes[6], fbytes[7]]) as f32;
                push_mono((l + r) * scale);
            }
        }
        (false, 16, _) => {
            let scale = inv_ch / 32_768.0f32;
            for fbytes in raw.chunks_exact(frame_bytes) {
                let mut sum = 0.0f32;
                for c in 0..channels {
                    let off = c * 2;
                    sum += i16::from_le_bytes([fbytes[off], fbytes[off + 1]]) as f32;
                }
                push_mono(sum * scale);
            }
        }
        (false, 24, _) => {
            let scale = inv_ch / 8_388_608.0f32;
            for fbytes in raw.chunks_exact(frame_bytes) {
                let mut sum = 0.0f32;
                for c in 0..channels {
                    let off = c * 3;
                    let v =
                        i32::from_le_bytes([0, fbytes[off], fbytes[off + 1], fbytes[off + 2]]) >> 8;
                    sum += v as f32;
                }
                push_mono(sum * scale);
            }
        }
        (true, 32, _) => {
            for fbytes in raw.chunks_exact(frame_bytes) {
                let mut sum = 0.0f32;
                for c in 0..channels {
                    let off = c * 4;
                    sum += f32::from_le_bytes([
                        fbytes[off],
                        fbytes[off + 1],
                        fbytes[off + 2],
                        fbytes[off + 3],
                    ]);
                }
                push_mono(sum * inv_ch);
            }
        }
        (false, 32, _) => {
            let scale = inv_ch / 2_147_483_648.0f32;
            for fbytes in raw.chunks_exact(frame_bytes) {
                let mut sum = 0.0f32;
                for c in 0..channels {
                    let off = c * 4;
                    let v = i32::from_le_bytes([
                        fbytes[off],
                        fbytes[off + 1],
                        fbytes[off + 2],
                        fbytes[off + 3],
                    ]);
                    sum += v as f32;
                }
                push_mono(sum * scale);
            }
        }
        _ => {}
    }
}

fn read_exact_or_eof<R: Read>(file: &mut R, buf: &mut [u8]) -> Result<usize> {
    let mut filled = 0usize;
    while filled < buf.len() {
        let n = file.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

fn compute_waveform_wav(
    path: &Path,
    buckets: usize,
    token: &CancellationToken,
) -> Result<Option<WaveformPeaks>> {
    let mut file = match open_audio_reader(path) {
        Ok(f) => f,
        Err(_) => return Ok(None),
    };
    let Some(hdr) = parse_wav_pcm_header(&mut file) else {
        return Ok(None);
    };
    if hdr.total_frames == 0 || hdr.sample_rate == 0 || hdr.channels == 0 {
        return Ok(None);
    }

    let bytes_per_sample = (hdr.bits_per_sample / 8) as usize;
    let frame_bytes = hdr.channels * bytes_per_sample;
    if frame_bytes == 0 {
        return Ok(None);
    }

    let mut acc = vec![BucketAccum::default(); buckets];
    let total_frames = hdr.total_frames;
    let duration_seconds = total_frames as f64 / hdr.sample_rate as f64;

    // Stream sequentially for recordings <= 10 min (~150 MB); seek-sample bursts for longer files.
    const STREAM_FRAME_LIMIT: usize = 44_100 * 600;
    if total_frames <= STREAM_FRAME_LIMIT {
        let chunk_frames = (256 * 1024 / frame_bytes).max(1);
        let mut buf = vec![0u8; chunk_frames * frame_bytes];
        let mut frame_pos = 0usize;
        while frame_pos < total_frames {
            token.check()?;
            let want = chunk_frames.min(total_frames - frame_pos);
            let got_bytes = read_exact_or_eof(&mut file, &mut buf[..want * frame_bytes])?;
            let got_frames = got_bytes / frame_bytes;
            if got_frames == 0 {
                break;
            }
            let raw = &buf[..got_frames * frame_bytes];
            decode_wav_mono_frames(raw, hdr, |v| {
                let b = bucket_index(frame_pos, buckets, total_frames);
                acc[b].push(v);
                frame_pos += 1;
            });
            if got_frames < want {
                break;
            }
        }
        return Ok(Some(finalize_buckets(acc, duration_seconds)));
    }

    const BURSTS_PER_BUCKET: usize = 16;
    const FRAMES_PER_BURST: usize = 32;
    let mut burst_buf = vec![0u8; FRAMES_PER_BURST * frame_bytes];
    for (b, slot) in acc.iter_mut().enumerate() {
        token.check()?;
        let b_start = bucket_frame_bound(b, total_frames, buckets);
        let b_end = bucket_frame_bound(b + 1, total_frames, buckets)
            .max(b_start + 1)
            .min(total_frames);
        let span = b_end - b_start;
        if span <= BURSTS_PER_BUCKET * FRAMES_PER_BURST {
            file.seek(SeekFrom::Start(
                hdr.data_offset + b_start as u64 * frame_bytes as u64,
            ))?;
            let mut rem = span;
            while rem > 0 {
                let take = rem.min(FRAMES_PER_BURST);
                let got_bytes = read_exact_or_eof(&mut file, &mut burst_buf[..take * frame_bytes])?;
                let got = got_bytes / frame_bytes;
                if got == 0 {
                    break;
                }
                decode_wav_mono_frames(&burst_buf[..got * frame_bytes], hdr, |v| slot.push(v));
                rem -= got;
            }
        } else {
            for k in 0..BURSTS_PER_BUCKET {
                let offset = b_start + (k * (span - FRAMES_PER_BURST)) / (BURSTS_PER_BUCKET - 1);
                file.seek(SeekFrom::Start(
                    hdr.data_offset + offset as u64 * frame_bytes as u64,
                ))?;
                let got_bytes = read_exact_or_eof(&mut file, &mut burst_buf)?;
                let got = got_bytes / frame_bytes;
                if got > 0 {
                    decode_wav_mono_frames(&burst_buf[..got * frame_bytes], hdr, |v| slot.push(v));
                }
            }
        }
    }

    Ok(Some(finalize_buckets(acc, duration_seconds)))
}

#[inline]
fn visit_packet_mono(decoded: GenericAudioBufferRef<'_>, mut push_mono: impl FnMut(f32)) {
    let n_ch = decoded.num_planes().min(2);
    if n_ch == 0 {
        return;
    }
    let frames = decoded.frames();
    if frames == 0 {
        return;
    }
    macro_rules! visit_planes {
        ($buf:expr, $conv:expr) => {{
            let conv = $conv;
            if n_ch == 2 {
                if let (Some(l), Some(r)) = ($buf.plane(0), $buf.plane(1)) {
                    for i in 0..frames {
                        push_mono(0.5 * (conv(l[i]) + conv(r[i])));
                    }
                }
            } else if let Some(p0) = $buf.plane(0) {
                for &v in p0.iter().take(frames) {
                    push_mono(conv(v));
                }
            }
        }};
    }
    match decoded {
        GenericAudioBufferRef::F32(buf) => visit_planes!(buf, |v: f32| v),
        GenericAudioBufferRef::F64(buf) => visit_planes!(buf, |v: f64| v as f32),
        GenericAudioBufferRef::S32(buf) => {
            let scale = 1.0f32 / 2_147_483_648.0f32;
            visit_planes!(buf, |v: i32| v as f32 * scale);
        }
        GenericAudioBufferRef::S24(buf) => {
            let scale = 1.0f32 / 8_388_608.0f32;
            visit_planes!(buf, |v: symphonia::core::audio::sample::i24| v.inner()
                as f32
                * scale);
        }
        GenericAudioBufferRef::S16(buf) => {
            let scale = 1.0f32 / 32_768.0f32;
            visit_planes!(buf, |v: i16| v as f32 * scale);
        }
        GenericAudioBufferRef::S8(buf) => {
            let scale = 1.0f32 / 128.0f32;
            visit_planes!(buf, |v: i8| v as f32 * scale);
        }
        GenericAudioBufferRef::U8(buf) => {
            let scale = 1.0f32 / 128.0f32;
            visit_planes!(buf, |v: u8| (v as f32 - 128.0) * scale);
        }
        GenericAudioBufferRef::U16(buf) => {
            let scale = 1.0f32 / 32_768.0f32;
            visit_planes!(buf, |v: u16| (v as f32 - 32_768.0) * scale);
        }
        GenericAudioBufferRef::U24(buf) => {
            let scale = 1.0f32 / 8_388_608.0f32;
            visit_planes!(buf, |v: symphonia::core::audio::sample::u24| {
                (v.inner() as f32 - 8_388_608.0) * scale
            });
        }
        GenericAudioBufferRef::U32(buf) => {
            let scale = 1.0f32 / 2_147_483_648.0f32;
            visit_planes!(buf, |v: u32| (v as f32 - 2_147_483_648.0) * scale);
        }
    }
}

fn compute_waveform_symphonia(
    path: &Path,
    buckets: usize,
    token: &CancellationToken,
) -> Result<WaveformPeaks> {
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

    let mut sample_rate = codec_params.sample_rate.unwrap_or(0);
    let mut total_frames = 0usize;

    let mut direct_buckets = if est_frames > 0 {
        Some(vec![BucketAccum::default(); buckets])
    } else {
        None
    };

    const COARSE_STRIDE: usize = 2048;
    struct CoarseBlock {
        start: usize,
        end: usize,
        acc: BucketAccum,
    }
    let mut blocks: Vec<CoarseBlock> = Vec::new();
    let mut current_block = BucketAccum::default();
    let mut block_start = 0usize;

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
                if sample_rate == 0 {
                    sample_rate = decoded.spec().rate();
                }
                if let Some(ref mut acc) = direct_buckets {
                    visit_packet_mono(decoded, |v| {
                        let b = bucket_index(total_frames, buckets, est_frames);
                        acc[b].push(v);
                        total_frames += 1;
                    });
                } else {
                    visit_packet_mono(decoded, |v| {
                        current_block.push(v);
                        total_frames += 1;
                        if total_frames - block_start >= COARSE_STRIDE {
                            blocks.push(CoarseBlock {
                                start: block_start,
                                end: total_frames,
                                acc: current_block,
                            });
                            current_block = BucketAccum::default();
                            block_start = total_frames;
                        }
                    });
                }
            }
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                break;
            }
            Err(e) => return Err(PurivoxError::Decode(e.to_string())),
        }
    }

    if total_frames == 0 || sample_rate == 0 {
        return Err(PurivoxError::InvalidArgument(format!(
            "audio file contains no samples: {}",
            path.display()
        )));
    }
    let duration_seconds = total_frames as f64 / sample_rate as f64;

    if let Some(acc) = direct_buckets {
        return Ok(finalize_buckets(acc, duration_seconds));
    }

    if total_frames > block_start {
        blocks.push(CoarseBlock {
            start: block_start,
            end: total_frames,
            acc: current_block,
        });
    }
    let mut acc = vec![BucketAccum::default(); buckets];
    for blk in blocks {
        let mid = (blk.start + blk.end) / 2;
        let b = bucket_index(mid, buckets, total_frames);
        acc[b].merge(&blk.acc);
    }
    Ok(finalize_buckets(acc, duration_seconds))
}

#[cfg(not(target_arch = "wasm32"))]
fn compute_waveform_ffmpeg(
    path: &Path,
    buckets: usize,
    token: &CancellationToken,
) -> Result<WaveformPeaks> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let file_size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let probe = crate::shared::audio::io::probe_audio_ffmpeg(path, file_size)
        .ok_or_else(|| PurivoxError::Decode("ffprobe failed to inspect audio stream".into()))?;
    let channels = probe.channels;
    let sample_rate = probe.sample_rate;
    let frame_bytes = channels * 4;
    let est_frames = probe.frames;

    let mut child = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-vn", "-acodec", "pcm_f32le", "-f", "f32le", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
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

    let mut direct_buckets = if est_frames > 0 {
        Some(vec![BucketAccum::default(); buckets])
    } else {
        None
    };
    const COARSE_STRIDE: usize = 2048;
    struct CoarseBlock {
        start: usize,
        end: usize,
        acc: BucketAccum,
    }
    let mut blocks: Vec<CoarseBlock> = Vec::new();
    let mut current_block = BucketAccum::default();
    let mut block_start = 0usize;
    let mut total_frames = 0usize;

    let mut buf = vec![0u8; (65_536 / frame_bytes).max(1) * frame_bytes];
    let mut carry: Vec<u8> = Vec::new();

    loop {
        if let Err(err) = token.check() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err);
        }
        let n = match stdout.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(PurivoxError::Io(e));
            }
        };

        let slice = if carry.is_empty() {
            &buf[..n]
        } else {
            carry.extend_from_slice(&buf[..n]);
            &carry[..]
        };
        let usable = (slice.len() / frame_bytes) * frame_bytes;
        for frame in slice[..usable].chunks_exact(frame_bytes) {
            let mut sum = 0.0f32;
            for c in 0..channels {
                let off = c * 4;
                sum += f32::from_le_bytes([
                    frame[off],
                    frame[off + 1],
                    frame[off + 2],
                    frame[off + 3],
                ]);
            }
            let s = sum / channels as f32;
            if let Some(ref mut acc) = direct_buckets {
                let b = bucket_index(total_frames, buckets, est_frames);
                acc[b].push(s);
            } else {
                current_block.push(s);
                if total_frames + 1 - block_start >= COARSE_STRIDE {
                    blocks.push(CoarseBlock {
                        start: block_start,
                        end: total_frames + 1,
                        acc: current_block,
                    });
                    current_block = BucketAccum::default();
                    block_start = total_frames + 1;
                }
            }
            total_frames += 1;
        }
        let remainder = slice[usable..].to_vec();
        carry = remainder;
    }

    let status = child
        .wait()
        .map_err(|e| PurivoxError::Decode(format!("ffmpeg wait failed: {e}")))?;
    if !status.success() {
        return Err(PurivoxError::Decode(format!(
            "ffmpeg exited with status {status}"
        )));
    }
    if total_frames == 0 {
        return Err(PurivoxError::InvalidArgument(format!(
            "audio file contains no samples: {}",
            path.display()
        )));
    }

    let duration_seconds = total_frames as f64 / sample_rate as f64;
    if let Some(acc) = direct_buckets {
        return Ok(finalize_buckets(acc, duration_seconds));
    }

    if total_frames > block_start {
        blocks.push(CoarseBlock {
            start: block_start,
            end: total_frames,
            acc: current_block,
        });
    }
    let mut acc = vec![BucketAccum::default(); buckets];
    for blk in blocks {
        let mid = (blk.start + blk.end) / 2;
        let b = bucket_index(mid, buckets, total_frames);
        acc[b].merge(&blk.acc);
    }
    Ok(finalize_buckets(acc, duration_seconds))
}

/// Compute downsampled min/max/RMS peak envelope using zero-full-track streaming I/O.
pub fn compute_waveform(
    path: &Path,
    buckets: usize,
    token: &CancellationToken,
) -> Result<WaveformPeaks> {
    if !path_exists_file(path) {
        return Err(PurivoxError::NotFound(path.to_path_buf()));
    }
    token.check()?;
    let buckets = buckets.clamp(16, 8192);
    if let Some(peaks) = compute_waveform_wav(path, buckets, token)? {
        return Ok(peaks);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if should_bypass_symphonia(path) {
        return compute_waveform_ffmpeg(path, buckets, token);
    }
    match compute_waveform_symphonia(path, buckets, token) {
        Ok(peaks) => Ok(peaks),
        #[cfg(not(target_arch = "wasm32"))]
        Err(PurivoxError::Decode(sym_err)) => match compute_waveform_ffmpeg(path, buckets, token) {
            Ok(peaks) => Ok(peaks),
            Err(PurivoxError::Cancelled) => Err(PurivoxError::Cancelled),
            Err(_) => Err(PurivoxError::Decode(sym_err)),
        },
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::audio::create_pcm_audio;
    use std::f32::consts::PI;

    #[test]
    fn streaming_wav_waveform_matches_in_memory_peaks_and_rms() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tone.wav");
        let sr = 16_000u32;
        let frames = 16_000usize;
        let mut audio = create_pcm_audio(2, frames, sr, 16).unwrap();
        for i in 0..frames {
            let amp = if i < frames / 2 { 0.8 } else { 0.2 };
            let v = amp * (2.0 * PI * 200.0 * i as f32 / sr as f32).sin();
            audio.channel_mut(0)[i] = v;
            audio.channel_mut(1)[i] = v;
        }
        let token = CancellationToken::new();
        write_wav_atomic(&path, &audio, &token).unwrap();

        let from_file = compute_waveform(&path, 32, &token).unwrap();
        let from_mem = compute_waveform_from_audio(&audio, 32);

        assert_eq!(from_file.buckets, 32);
        assert_eq!(from_file.mins.len(), 32);
        assert_eq!(from_file.maxs.len(), 32);
        assert_eq!(from_file.rms.len(), 32);
        assert!(from_file.maxs[2] > 0.7);
        assert!(from_file.maxs[24] < 0.25);
        assert!(from_file.rms[2] > from_file.rms[24] * 3.0);
        assert!((from_file.rms[2] - from_mem.rms[2]).abs() < 0.02);
    }

    #[test]
    fn bucket_math_avoids_u32_multiplication_overflow() {
        // 5m15s at 48 kHz with 600 buckets overflows u32 at frame 7_158_279 (02:29.13).
        let total_frames = 15_120_000usize;
        let buckets = 600usize;

        assert_eq!(bucket_index(0, buckets, total_frames), 0);
        assert_eq!(bucket_index(7_158_279, buckets, total_frames), 284);
        assert_eq!(bucket_index(7_560_000, buckets, total_frames), 300);
        assert_eq!(bucket_index(total_frames - 1, buckets, total_frames), 599);
        assert_eq!(bucket_index(total_frames, buckets, total_frames), 599);

        assert_eq!(bucket_frame_bound(0, total_frames, buckets), 0);
        assert_eq!(bucket_frame_bound(300, total_frames, buckets), 7_560_000);
        assert_eq!(
            bucket_frame_bound(buckets, total_frames, buckets),
            total_frames
        );
    }
}
