use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use symphonia::core::io::MediaSource;

static HAS_VIRTUAL_FILES: AtomicBool = AtomicBool::new(false);
static VIRTUAL_FILES: OnceLock<RwLock<HashMap<PathBuf, Arc<Vec<u8>>>>> = OnceLock::new();

fn store() -> &'static RwLock<HashMap<PathBuf, Arc<Vec<u8>>>> {
    VIRTUAL_FILES.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Registers in-memory file bytes under `path` for environments without a host filesystem (e.g. Web/`wasm32`).
pub fn register_virtual_file(path: PathBuf, bytes: Vec<u8>) {
    let mut map = store().write().unwrap_or_else(|p| p.into_inner());
    map.insert(path, Arc::new(bytes));
    HAS_VIRTUAL_FILES.store(true, Ordering::Release);
}

/// Returns shared read-only bytes for a registered virtual file, if present.
pub fn read_virtual_file(path: &Path) -> Option<Arc<Vec<u8>>> {
    if !HAS_VIRTUAL_FILES.load(Ordering::Relaxed) {
        return None;
    }
    let map = store().read().unwrap_or_else(|p| p.into_inner());
    map.get(path).cloned()
}

/// Removes a registered virtual file, returning whether an entry existed.
pub fn remove_virtual_file(path: &Path) -> bool {
    if !HAS_VIRTUAL_FILES.load(Ordering::Relaxed) {
        return false;
    }
    let mut map = store().write().unwrap_or_else(|p| p.into_inner());
    let removed = map.remove(path).is_some();
    if map.is_empty() {
        HAS_VIRTUAL_FILES.store(false, Ordering::Release);
    }
    removed
}

/// Moves a virtual file entry from `src` to `dst`, returning `false` if `src` is not virtual.
pub fn rename_virtual_file(src: &Path, dst: PathBuf) -> bool {
    if !HAS_VIRTUAL_FILES.load(Ordering::Relaxed) {
        return false;
    }
    let mut map = store().write().unwrap_or_else(|p| p.into_inner());
    let Some(bytes) = map.remove(src) else {
        return false;
    };
    map.insert(dst, bytes);
    true
}

/// Returns whether `path` is backed by the in-memory virtual file store.
pub fn is_virtual_file(path: &Path) -> bool {
    if !HAS_VIRTUAL_FILES.load(Ordering::Relaxed) {
        return false;
    }
    let map = store().read().unwrap_or_else(|p| p.into_inner());
    map.contains_key(path)
}

/// Returns the byte length of a registered virtual file, if present.
pub fn virtual_file_len(path: &Path) -> Option<u64> {
    if !HAS_VIRTUAL_FILES.load(Ordering::Relaxed) {
        return None;
    }
    let map = store().read().unwrap_or_else(|p| p.into_inner());
    map.get(path).map(|v| v.len() as u64)
}

pub(crate) fn path_exists_file(path: &Path) -> bool {
    is_virtual_file(path) || path.is_file()
}

pub(crate) fn path_file_size(path: &Path) -> u64 {
    virtual_file_len(path).unwrap_or_else(|| std::fs::metadata(path).map(|m| m.len()).unwrap_or(0))
}

#[derive(Clone)]
pub(crate) struct SharedBytes(Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedBytes {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

pub(crate) enum AudioReader {
    File(File),
    Memory(Cursor<SharedBytes>),
}

impl Read for AudioReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::File(f) => f.read(buf),
            Self::Memory(c) => c.read(buf),
        }
    }
}

impl Seek for AudioReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match self {
            Self::File(f) => f.seek(pos),
            Self::Memory(c) => c.seek(pos),
        }
    }
}

impl MediaSource for AudioReader {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        match self {
            Self::File(f) => f.metadata().ok().map(|m| m.len()),
            Self::Memory(c) => Some(c.get_ref().0.len() as u64),
        }
    }
}

pub(crate) fn open_audio_reader(path: &Path) -> io::Result<AudioReader> {
    if let Some(bytes) = read_virtual_file(path) {
        return Ok(AudioReader::Memory(Cursor::new(SharedBytes(bytes))));
    }
    File::open(path).map(AudioReader::File)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::audio::{
        compute_waveform, create_pcm_audio, probe_audio, read_audio, read_audio_range,
        write_wav_atomic,
    };
    use crate::shared::progress::CancellationToken;
    use std::f32::consts::PI;

    #[test]
    fn virtual_file_round_trip_probe_read_range_waveform_rename_remove() {
        let dir = tempfile::tempdir().unwrap();
        let temp_wav = dir.path().join("vfs_source.wav");
        let sr = 16_000u32;
        let frames = 8_000usize;
        let mut audio = create_pcm_audio(2, frames, sr, 16).unwrap();
        for i in 0..frames {
            let v = 0.5 * (2.0 * PI * 440.0 * i as f32 / sr as f32).sin();
            audio.channel_mut(0)[i] = v;
            audio.channel_mut(1)[i] = v;
        }
        let token = CancellationToken::new();
        write_wav_atomic(&temp_wav, &audio, &token).unwrap();
        let wav_bytes = std::fs::read(&temp_wav).unwrap();

        let vpath = PathBuf::from(format!(
            "__purivox_vfs_test_{}_{}.wav",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let renamed_path = vpath.with_file_name("__purivox_vfs_test_renamed.wav");

        // Ensure cleanup even on assertion panic via drop guard.
        struct Cleanup(Vec<PathBuf>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                for p in &self.0 {
                    remove_virtual_file(p);
                }
            }
        }
        let _cleanup = Cleanup(vec![vpath.clone(), renamed_path.clone()]);

        register_virtual_file(vpath.clone(), wav_bytes.clone());
        assert!(is_virtual_file(&vpath));
        assert!(path_exists_file(&vpath));
        assert_eq!(virtual_file_len(&vpath), Some(wav_bytes.len() as u64));
        assert_eq!(path_file_size(&vpath), wav_bytes.len() as u64);

        let probe = probe_audio(&vpath);
        assert!(probe.supported, "probe failed: {:?}", probe.error);
        assert_eq!(probe.sample_rate, sr);
        assert_eq!(probe.channels, 2);
        assert_eq!(probe.frames, frames);
        assert_eq!(probe.format, "WAV");
        assert_eq!(probe.file_size, wav_bytes.len() as u64);

        let decoded = read_audio(&vpath, &token).unwrap();
        assert_eq!(decoded.sample_rate(), sr);
        assert_eq!(decoded.channels(), 2);
        assert_eq!(decoded.frames(), frames);

        let (slice, actual_start) = read_audio_range(&vpath, 0.1, 0.3, &token, None)
            .unwrap()
            .expect("expected WAV range slice");
        assert!((actual_start - 0.1).abs() < 1e-3);
        assert!(slice.frames() > 3_000);

        let peaks = compute_waveform(&vpath, 32, &token).unwrap();
        assert_eq!(peaks.buckets, 32);
        assert!(peaks.maxs.iter().any(|&v| v > 0.4));

        assert!(rename_virtual_file(&vpath, renamed_path.clone()));
        assert!(!is_virtual_file(&vpath));
        assert!(is_virtual_file(&renamed_path));
        assert!(!rename_virtual_file(&vpath, PathBuf::from("nope.wav")));

        assert!(remove_virtual_file(&renamed_path));
        assert!(!is_virtual_file(&renamed_path));
        assert!(!remove_virtual_file(&renamed_path));
    }
}
