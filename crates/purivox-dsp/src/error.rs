use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PurivoxError {
    #[error("processing cancelled")]
    Cancelled,
    #[error("file not found: {0}")]
    NotFound(PathBuf),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("audio decode error: {0}")]
    Decode(String),
    #[error("audio encode error: {0}")]
    Encode(String),
    #[error("download unavailable: {0}")]
    DownloadUnavailable(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("internal error: {0}")]
    Internal(String),
}

pub type Result<T> = std::result::Result<T, PurivoxError>;
