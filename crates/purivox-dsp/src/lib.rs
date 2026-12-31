// Index-based DSP loops and multi-buffer kernel signatures are clearer and match the math directly.
#![allow(
    clippy::needless_range_loop,
    clippy::too_many_arguments,
    clippy::type_complexity
)]

pub mod error;
pub mod fetch_audio;
pub mod playback;
pub mod reference_removal;
pub mod shared;

pub use error::{PurivoxError, Result};
