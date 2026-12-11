#[derive(Debug, thiserror::Error)]
pub enum DnaError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Format(String),
    #[error("{0}")]
    InvalidArg(String),
    #[error("{0}")]
    Unsupported(String),
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, DnaError>;

impl DnaError {
    pub fn format(s: impl Into<String>) -> Self {
        DnaError::Format(s.into())
    }
    pub fn invalid(s: impl Into<String>) -> Self {
        DnaError::InvalidArg(s.into())
    }
    pub fn unsupported(s: impl Into<String>) -> Self {
        DnaError::Unsupported(s.into())
    }
    pub fn other(s: impl Into<String>) -> Self {
        DnaError::Other(s.into())
    }
}
