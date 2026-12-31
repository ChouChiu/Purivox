use rubato::audioadapter_buffers::direct::{SequentialSlice, SequentialSliceOfVecs};
use rubato::{
    Async, FixedAsync, Indexing, Resampler, SincInterpolationParameters, SincInterpolationType,
    WindowFunction,
};

use crate::error::{PurivoxError, Result};
use crate::shared::audio::io::{AudioData, create_pcm_audio};
use crate::shared::progress::CancellationToken;

const RESAMPLE_CHUNK: usize = 4096;

fn sinc_params() -> SincInterpolationParameters {
    SincInterpolationParameters {
        sinc_len: 128,
        f_cutoff: Some(0.95),
        interpolation: SincInterpolationType::Linear,
        oversampling_factor: 256,
        window: WindowFunction::BlackmanHarris2,
    }
}

fn proxy_sinc_params() -> SincInterpolationParameters {
    SincInterpolationParameters {
        sinc_len: 64,
        f_cutoff: Some(0.94),
        interpolation: SincInterpolationType::Linear,
        oversampling_factor: 128,
        window: WindowFunction::BlackmanHarris2,
    }
}

/// Resample planar `AudioData` to `target_rate` using Kaiser/Blackman-Harris sinc interpolation.
pub fn resample_audio(
    audio: &AudioData,
    target_rate: u32,
    token: &CancellationToken,
) -> Result<AudioData> {
    token.check()?;
    if target_rate == 0 {
        return Err(PurivoxError::InvalidArgument(
            "target sample rate must be positive".into(),
        ));
    }
    if audio.sample_rate() == target_rate {
        let mut copy = create_pcm_audio(
            audio.channels(),
            audio.frames(),
            audio.sample_rate(),
            audio.bit_depth(),
        )?;
        copy.as_mut_slice().copy_from_slice(audio.as_slice());
        copy.release_pages();
        return Ok(copy);
    }

    let ratio = target_rate as f64 / audio.sample_rate() as f64;
    let channels = audio.channels();
    let in_frames = audio.frames();
    let chunk = RESAMPLE_CHUNK.min(in_frames.max(1));

    let mut resampler = Async::<f32>::new_sinc(
        ratio,
        1.0,
        &sinc_params(),
        chunk,
        channels,
        FixedAsync::Input,
    )
    .map_err(|e| PurivoxError::Internal(format!("resampler init failed: {e}")))?;

    let delay = resampler.output_delay();
    let expected_out = ((in_frames as f64 * ratio).round() as usize).max(1);
    let mut result = create_pcm_audio(channels, expected_out, target_rate, audio.bit_depth())?;

    let in_adapter = SequentialSlice::new(audio.as_slice(), channels, in_frames)
        .map_err(|e| PurivoxError::Internal(format!("resample input adapter failed: {e}")))?;
    let max_out = resampler.output_frames_max();
    let mut out_vecs: Vec<Vec<f32>> = vec![vec![0.0f32; max_out]; channels];

    let mut skipped = 0usize;
    let mut written = 0usize;
    let write_chunk = |out: &[Vec<f32>],
                       chunk_len: usize,
                       skipped: &mut usize,
                       written: &mut usize,
                       result: &mut AudioData| {
        if chunk_len == 0 || *written >= expected_out {
            return;
        }
        let skip_now = delay.saturating_sub(*skipped).min(chunk_len);
        *skipped += skip_now;
        let avail = chunk_len - skip_now;
        if avail == 0 {
            return;
        }
        let to_copy = avail.min(expected_out - *written);
        for (c, ch_out) in out.iter().enumerate().take(channels) {
            result.channel_mut(c)[*written..*written + to_copy]
                .copy_from_slice(&ch_out[skip_now..skip_now + to_copy]);
        }
        *written += to_copy;
    };

    let mut pos = 0usize;
    while pos < in_frames {
        token.check()?;
        let rem = in_frames - pos;
        let idx = if rem >= chunk {
            Indexing::new().input_offset(pos)
        } else {
            Indexing::new().input_offset(pos).partial_len(rem)
        };
        let mut out_adapter = SequentialSliceOfVecs::new_mut(&mut out_vecs, channels, max_out)
            .map_err(|e| PurivoxError::Internal(format!("resample output adapter failed: {e}")))?;
        let (_nbr_in, nbr_out) = resampler
            .process_into_buffer(&in_adapter, &mut out_adapter, Some(&idx))
            .map_err(|e| PurivoxError::Internal(format!("resample failed: {e}")))?;
        write_chunk(&out_vecs, nbr_out, &mut skipped, &mut written, &mut result);
        pos += rem.min(chunk);
    }

    // Flush filter tail so output delay is compensated accurately.
    let flush_idx = Indexing::new().partial_len(0);
    let mut flushed = 0usize;
    while written < expected_out && flushed < 8 {
        let mut out_adapter = SequentialSliceOfVecs::new_mut(&mut out_vecs, channels, max_out)
            .map_err(|e| PurivoxError::Internal(format!("resample flush adapter failed: {e}")))?;
        let (_nbr_in, nbr_out) = resampler
            .process_into_buffer(&in_adapter, &mut out_adapter, Some(&flush_idx))
            .map_err(|e| PurivoxError::Internal(format!("resample flush failed: {e}")))?;
        if nbr_out == 0 {
            break;
        }
        write_chunk(&out_vecs, nbr_out, &mut skipped, &mut written, &mut result);
        flushed += 1;
    }

    let final_frames = written.max(1);
    if final_frames < expected_out {
        result.truncate_frames(final_frames);
    }
    result.release_pages();
    Ok(result)
}

/// Resample `audio` to `target_rate` if needed, consuming the original.
pub fn conform_rate(
    audio: AudioData,
    target_rate: u32,
    token: &CancellationToken,
) -> Result<AudioData> {
    if audio.sample_rate() == target_rate {
        return Ok(audio);
    }
    resample_audio(&audio, target_rate, token)
}

/// Resample a mono f64 slice from `source_rate` to `target_rate` (used for alignment & matching proxies).
pub fn resample_mono_f64(mono: &[f64], source_rate: u32, target_rate: u32) -> Result<Vec<f64>> {
    if mono.is_empty() || source_rate == 0 || target_rate == 0 {
        return Ok(Vec::new());
    }
    if source_rate == target_rate {
        return Ok(mono.to_vec());
    }
    let ratio = target_rate as f64 / source_rate as f64;
    let chunk = RESAMPLE_CHUNK.min(mono.len());
    let mut resampler =
        Async::<f64>::new_sinc(ratio, 1.0, &sinc_params(), chunk, 1, FixedAsync::Input)
            .map_err(|e| PurivoxError::Internal(format!("mono resampler init failed: {e}")))?;
    let delay = resampler.output_delay();
    let expected = ((mono.len() as f64 * ratio).round() as usize).max(1);
    let mut out_all = Vec::with_capacity(expected + delay + 1024);

    let in_adapter = SequentialSlice::new(mono, 1, mono.len())
        .map_err(|e| PurivoxError::Internal(format!("mono input adapter failed: {e}")))?;
    let max_out = resampler.output_frames_max();
    let mut out_buf = vec![0.0f64; max_out];

    let mut pos = 0usize;
    while pos < mono.len() {
        let rem = mono.len() - pos;
        let idx = if rem >= chunk {
            Indexing::new().input_offset(pos)
        } else {
            Indexing::new().input_offset(pos).partial_len(rem)
        };
        let mut out_adapter = SequentialSlice::new_mut(&mut out_buf, 1, max_out)
            .map_err(|e| PurivoxError::Internal(format!("mono output adapter failed: {e}")))?;
        let (_nbr_in, nbr_out) = resampler
            .process_into_buffer(&in_adapter, &mut out_adapter, Some(&idx))
            .map_err(|e| PurivoxError::Internal(format!("mono resample failed: {e}")))?;
        out_all.extend_from_slice(&out_buf[..nbr_out]);
        pos += rem.min(chunk);
    }

    let flush_idx = Indexing::new().partial_len(0);
    let mut flushed = 0usize;
    while out_all.len() < expected + delay && flushed < 8 {
        let mut out_adapter = SequentialSlice::new_mut(&mut out_buf, 1, max_out)
            .map_err(|e| PurivoxError::Internal(format!("mono flush adapter failed: {e}")))?;
        let (_nbr_in, nbr_out) = resampler
            .process_into_buffer(&in_adapter, &mut out_adapter, Some(&flush_idx))
            .map_err(|e| PurivoxError::Internal(format!("mono resample flush failed: {e}")))?;
        if nbr_out == 0 {
            break;
        }
        out_all.extend_from_slice(&out_buf[..nbr_out]);
        flushed += 1;
    }

    let start = delay.min(out_all.len());
    let end = (start + expected).min(out_all.len());
    Ok(out_all[start..end].to_vec())
}

/// Stream-downmix arbitrary `f32` channel slices `[..][..length]` directly to a mono `f64` proxy
/// at `target_rate`, avoiding any full-track intermediate `Vec<f64>` allocation.
pub(crate) fn resample_slices_to_mono_f64(
    channels: &[&[f32]],
    length: usize,
    source_rate: u32,
    target_rate: u32,
    fast_proxy: bool,
    token: &CancellationToken,
) -> Result<Vec<f64>> {
    token.check()?;
    let frames = channels
        .iter()
        .map(|c| c.len())
        .min()
        .unwrap_or(0)
        .min(length);
    if channels.is_empty() || frames == 0 || source_rate == 0 || target_rate == 0 {
        return Ok(Vec::new());
    }
    let inv_ch = 1.0 / channels.len() as f64;
    if source_rate == target_rate {
        let mut out = vec![0.0f64; frames];
        for &ch in channels {
            for (dst, &s) in out.iter_mut().zip(ch[..frames].iter()) {
                *dst += s as f64;
            }
        }
        for v in &mut out {
            *v *= inv_ch;
        }
        return Ok(out);
    }

    let ratio = target_rate as f64 / source_rate as f64;
    let chunk = RESAMPLE_CHUNK.min(frames);
    let params = if fast_proxy {
        proxy_sinc_params()
    } else {
        sinc_params()
    };
    let mut resampler = Async::<f64>::new_sinc(ratio, 1.0, &params, chunk, 1, FixedAsync::Input)
        .map_err(|e| PurivoxError::Internal(format!("mono resampler init failed: {e}")))?;
    let delay = resampler.output_delay();
    let expected = ((frames as f64 * ratio).round() as usize).max(1);
    let mut out_all = Vec::with_capacity(expected);
    let mut skipped = 0usize;
    let mut mono_chunk = vec![0.0f64; chunk];
    let max_out = resampler.output_frames_max();
    let mut out_buf = vec![0.0f64; max_out];

    let append_trimmed = |src: &[f64], skipped: &mut usize, dst: &mut Vec<f64>| {
        if src.is_empty() || dst.len() >= expected {
            return;
        }
        let skip_now = delay.saturating_sub(*skipped).min(src.len());
        *skipped += skip_now;
        let avail = src.len() - skip_now;
        if avail == 0 {
            return;
        }
        let take = avail.min(expected - dst.len());
        dst.extend_from_slice(&src[skip_now..skip_now + take]);
    };

    let mut pos = 0usize;
    while pos < frames {
        token.check()?;
        let len = (frames - pos).min(chunk);
        if channels.len() == 2 {
            let c0 = &channels[0][pos..pos + len];
            let c1 = &channels[1][pos..pos + len];
            for ((dst, &a), &b) in mono_chunk[..len].iter_mut().zip(c0).zip(c1) {
                *dst = 0.5 * (a as f64 + b as f64);
            }
        } else {
            mono_chunk[..len].fill(0.0);
            for &ch in channels {
                let s = &ch[pos..pos + len];
                for (dst, &v) in mono_chunk[..len].iter_mut().zip(s) {
                    *dst += v as f64;
                }
            }
            for v in &mut mono_chunk[..len] {
                *v *= inv_ch;
            }
        }
        let in_adapter = SequentialSlice::new(&mono_chunk[..len], 1, len)
            .map_err(|e| PurivoxError::Internal(format!("mono input adapter failed: {e}")))?;
        let mut out_adapter = SequentialSlice::new_mut(&mut out_buf, 1, max_out)
            .map_err(|e| PurivoxError::Internal(format!("mono output adapter failed: {e}")))?;
        let idx = (len < chunk).then(|| Indexing::new().partial_len(len));
        let (_nbr_in, nbr_out) = resampler
            .process_into_buffer(&in_adapter, &mut out_adapter, idx.as_ref())
            .map_err(|e| PurivoxError::Internal(format!("mono resample failed: {e}")))?;
        append_trimmed(&out_buf[..nbr_out], &mut skipped, &mut out_all);
        pos += len;
    }

    let empty_in = SequentialSlice::new(&mono_chunk[..0], 1, 0)
        .map_err(|e| PurivoxError::Internal(format!("mono flush input adapter failed: {e}")))?;
    let flush_idx = Indexing::new().partial_len(0);
    let mut flushed = 0usize;
    while out_all.len() < expected && flushed < 8 {
        let mut out_adapter = SequentialSlice::new_mut(&mut out_buf, 1, max_out)
            .map_err(|e| PurivoxError::Internal(format!("mono flush adapter failed: {e}")))?;
        let (_nbr_in, nbr_out) = resampler
            .process_into_buffer(&empty_in, &mut out_adapter, Some(&flush_idx))
            .map_err(|e| PurivoxError::Internal(format!("mono resample flush failed: {e}")))?;
        if nbr_out == 0 {
            break;
        }
        append_trimmed(&out_buf[..nbr_out], &mut skipped, &mut out_all);
        flushed += 1;
    }

    Ok(out_all)
}

/// Stream-downmix `channels` (or `left - right` difference when `diff_stereo == true`)
/// directly to a mono `f32` proxy at `target_rate` with zero full-track heap allocation.
pub(crate) fn resample_slices_to_mono_f32(
    channels: &[&[f32]],
    length: usize,
    source_rate: u32,
    target_rate: u32,
    diff_stereo: bool,
    token: &CancellationToken,
) -> Result<Vec<f32>> {
    token.check()?;
    let frames = channels
        .iter()
        .map(|c| c.len())
        .min()
        .unwrap_or(0)
        .min(length);
    if channels.is_empty() || frames == 0 || source_rate == 0 || target_rate == 0 {
        return Ok(Vec::new());
    }
    let inv_ch = 1.0f32 / channels.len() as f32;
    if source_rate == target_rate {
        if diff_stereo && channels.len() >= 2 {
            let c0 = &channels[0][..frames];
            let c1 = &channels[1][..frames];
            return Ok(c0.iter().zip(c1.iter()).map(|(&a, &b)| a - b).collect());
        }
        let mut out = vec![0.0f32; frames];
        for &ch in channels {
            for (dst, &s) in out.iter_mut().zip(ch[..frames].iter()) {
                *dst += s;
            }
        }
        for v in &mut out {
            *v *= inv_ch;
        }
        return Ok(out);
    }

    let ratio = target_rate as f64 / source_rate as f64;
    let chunk = RESAMPLE_CHUNK.min(frames);
    let mut resampler = Async::<f32>::new_sinc(
        ratio,
        1.0,
        &proxy_sinc_params(),
        chunk,
        1,
        FixedAsync::Input,
    )
    .map_err(|e| PurivoxError::Internal(format!("mono f32 resampler init failed: {e}")))?;
    let delay = resampler.output_delay();
    let expected = ((frames as f64 * ratio).round() as usize).max(1);
    let mut out_all = Vec::with_capacity(expected);
    let mut skipped = 0usize;
    let mut mono_chunk = vec![0.0f32; chunk];
    let max_out = resampler.output_frames_max();
    let mut out_buf = vec![0.0f32; max_out];

    let append_trimmed = |src: &[f32], skipped: &mut usize, dst: &mut Vec<f32>| {
        if src.is_empty() || dst.len() >= expected {
            return;
        }
        let skip_now = delay.saturating_sub(*skipped).min(src.len());
        *skipped += skip_now;
        let avail = src.len() - skip_now;
        if avail == 0 {
            return;
        }
        let take = avail.min(expected - dst.len());
        dst.extend_from_slice(&src[skip_now..skip_now + take]);
    };

    let mut pos = 0usize;
    while pos < frames {
        token.check()?;
        let len = (frames - pos).min(chunk);
        if diff_stereo && channels.len() >= 2 {
            let c0 = &channels[0][pos..pos + len];
            let c1 = &channels[1][pos..pos + len];
            for ((dst, &a), &b) in mono_chunk[..len].iter_mut().zip(c0).zip(c1) {
                *dst = a - b;
            }
        } else if channels.len() == 2 {
            let c0 = &channels[0][pos..pos + len];
            let c1 = &channels[1][pos..pos + len];
            for ((dst, &a), &b) in mono_chunk[..len].iter_mut().zip(c0).zip(c1) {
                *dst = 0.5 * (a + b);
            }
        } else {
            mono_chunk[..len].fill(0.0);
            for &ch in channels {
                let s = &ch[pos..pos + len];
                for (dst, &v) in mono_chunk[..len].iter_mut().zip(s) {
                    *dst += v;
                }
            }
            for v in &mut mono_chunk[..len] {
                *v *= inv_ch;
            }
        }
        let in_adapter = SequentialSlice::new(&mono_chunk[..len], 1, len)
            .map_err(|e| PurivoxError::Internal(format!("mono f32 input adapter failed: {e}")))?;
        let mut out_adapter = SequentialSlice::new_mut(&mut out_buf, 1, max_out)
            .map_err(|e| PurivoxError::Internal(format!("mono f32 output adapter failed: {e}")))?;
        let idx = (len < chunk).then(|| Indexing::new().partial_len(len));
        let (_nbr_in, nbr_out) = resampler
            .process_into_buffer(&in_adapter, &mut out_adapter, idx.as_ref())
            .map_err(|e| PurivoxError::Internal(format!("mono f32 resample failed: {e}")))?;
        append_trimmed(&out_buf[..nbr_out], &mut skipped, &mut out_all);
        pos += len;
    }

    let empty_in = SequentialSlice::new(&mono_chunk[..0], 1, 0)
        .map_err(|e| PurivoxError::Internal(format!("mono f32 flush input adapter failed: {e}")))?;
    let flush_idx = Indexing::new().partial_len(0);
    let mut flushed = 0usize;
    while out_all.len() < expected && flushed < 8 {
        let mut out_adapter = SequentialSlice::new_mut(&mut out_buf, 1, max_out)
            .map_err(|e| PurivoxError::Internal(format!("mono f32 flush adapter failed: {e}")))?;
        let (_nbr_in, nbr_out) = resampler
            .process_into_buffer(&empty_in, &mut out_adapter, Some(&flush_idx))
            .map_err(|e| PurivoxError::Internal(format!("mono f32 resample flush failed: {e}")))?;
        if nbr_out == 0 {
            break;
        }
        append_trimmed(&out_buf[..nbr_out], &mut skipped, &mut out_all);
        flushed += 1;
    }

    Ok(out_all)
}

/// Stream-downmix `audio` (first 1 or 2 channels) and resample directly to a mono `f64` proxy
/// at `target_rate`, avoiding a full-track intermediate `Vec<f64>` allocation.
pub(crate) fn resample_audio_to_mono_f64(
    audio: &AudioData,
    target_rate: u32,
    token: &CancellationToken,
) -> Result<Vec<f64>> {
    let slices = audio.channels_slices();
    let count = audio.channels().min(2);
    resample_slices_to_mono_f64(
        &slices[..count],
        audio.frames(),
        audio.sample_rate(),
        target_rate,
        true,
        token,
    )
}
