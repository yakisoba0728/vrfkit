#![forbid(unsafe_code)]

use std::io;

use parquet::errors::ParquetError;
use thiserror::Error;

/// Failure to create, populate, or finalize an export.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ExportError {
    #[error("parquet write failed: {0}")]
    Parquet(#[from] ParquetError),
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Usage(String),
}

impl From<arrow_schema::ArrowError> for ExportError {
    fn from(error: arrow_schema::ArrowError) -> Self {
        Self::Parquet(error.into())
    }
}

impl ExportError {
    pub(crate) fn offset() -> Self {
        Self::Usage("Arrow column exceeds the signed 32-bit offset limit".into())
    }

    pub(crate) fn at(self, file: &str) -> Self {
        match self {
            Self::Usage(message) => Self::Usage(format!("{file}: {message}")),
            Self::Io(error) => Self::Io(io::Error::new(error.kind(), format!("{file}: {error}"))),
            other => Self::Io(io::Error::other(format!("{file}: {other}"))),
        }
    }
}
