use thiserror::Error;

pub mod cache;
pub mod engine;
pub mod model;

pub use cache::{CachedStemMetadata, CachedStems, StemCache};
pub use engine::{ExecutionProviderKind, StemEngine};
pub use mix_types::StemKind;

/// Progress stages reported while splitting a track into stems.
#[derive(Debug, Clone)]
pub enum StemSplitProgress {
    DownloadingModel { downloaded_bytes: u64, total_bytes: Option<u64> },
    LoadingModel { provider: ExecutionProviderKind },
    WarmingShaders { provider: ExecutionProviderKind },
    Separating { completed_chunks: usize, total_chunks: usize, provider: ExecutionProviderKind },
    EncodingStems,
}

#[derive(Debug, Error)]
pub enum StemsError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Audio error: {0}")]
    Mix(#[from] mix_types::MixError),
    #[error("Demucs separation error: {0}")]
    Demucs(String),
    #[error("Model download failed: {0}")]
    Download(String),
    #[error("Model verification failed: {0}")]
    Verification(String),
    #[error("Invalid audio or stem state: {0}")]
    InvalidAudio(String),
    #[error("Stem splitting failed: {0}")]
    Runtime(String),
}

pub type Result<T> = std::result::Result<T, StemsError>;
