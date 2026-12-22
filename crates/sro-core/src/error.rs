use thiserror::Error;

/// Shared error type for core sro-linux-runtime primitives.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    #[error("configuration error: {0}")]
    Config(String),

    #[error("logging initialization failed: {0}")]
    LoggingInit(String),
}

pub type CoreResult<T> = Result<T, CoreError>;
