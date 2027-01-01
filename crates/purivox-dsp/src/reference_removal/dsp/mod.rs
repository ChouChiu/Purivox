pub mod alignment;
pub mod cancel;
pub mod local_repeats;
pub mod rate;
pub mod spectral;
pub mod stretch;
pub mod transfer;

pub use alignment::{align_audio, alignment_score};
pub use cancel::{cancel_block_wire, process_audio, process_audio_multi};
pub use local_repeats::{LocalRepeat, find_local_repeats, fit_local_repeat};
pub use rate::{RateEstimate, estimate_rate};
pub use spectral::{
    istft, istft_bin_major, log_flux_bands, spectral_contrast_bands, stft, stft_bin_major,
    tonal_bands,
};
pub use stretch::{time_stretch, time_stretch_mono_f64};
pub use transfer::{
    effective_observations, power_transfer, predict_reference_spectra, reverberant_power_transfer,
    smoothstep, spectral_smooth, weighted_smooth,
};
