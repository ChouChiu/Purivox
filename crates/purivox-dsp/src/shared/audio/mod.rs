pub mod analysis;
pub mod io;
pub mod resample;
pub mod vfs;

pub use analysis::{
    AudioStats, WaveformPeaks, analyze_audio, compute_audio_rms_dbfs, compute_waveform,
    compute_waveform_from_audio, copy_audio, export_audio, export_audio_async,
};
pub use io::{
    AudioData, AudioProbe, BLOCK_FRAMES, DEFAULT_BIT_DEPTH, WAV_BIT_DEPTHS, create_pcm_audio,
    probe_audio, read_audio, read_audio_range, write_wav_atomic,
};
pub use resample::{conform_rate, resample_audio, resample_mono_f64};
pub use vfs::{
    is_virtual_file, read_virtual_file, register_virtual_file, remove_virtual_file,
    rename_virtual_file, virtual_file_len,
};
