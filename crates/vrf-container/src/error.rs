#![forbid(unsafe_code)]

//! Distinguish structural errors from failures of the underlying source.

use crate::ChunkType;
use std::io;
use thiserror::Error;
use vrf_base::{Cause, Fault};

#[derive(Debug, Error)]
pub enum ContainerReadError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Container(#[from] ContainerError),
}

/// Diagnostics retain the original wire counts and the field whose read
/// failed. No untrusted string contents are included by the field readers.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum ContainerError {
    #[error("{context}: needed {needed} bytes, only {available} available")]
    Truncated {
        context: &'static str,
        needed: usize,
        available: usize,
    },
    #[error("{context}: FString decode error: {source}")]
    FString {
        context: &'static str,
        #[source]
        source: Fault,
    },
    #[error("bit-IO error: {0}")]
    BitIo(String),
    #[error("{field}: count {count} exceeds maximum {max}")]
    CountOverflow {
        field: &'static str,
        count: i32,
        max: i32,
    },

    #[error("file magic mismatch: expected 0x43F4EFDD, got 0x{actual:08X}")]
    FileMagicMismatch { actual: u32 },
    #[error("unsupported file version: expected 7, got {actual}")]
    UnsupportedFileVersion { actual: u32 },
    #[error("duplicate custom version GUID")]
    DuplicateCustomVersion,
    #[error("missing LocalFileReplay custom version (GUID 95A4F03E-7E0B-49E4-BA43-D35694FF87D9)")]
    MissingLocalReplayVersion,
    #[error("unsupported LocalFileReplay version: expected 7, got {actual}")]
    UnsupportedLocalReplayVersion { actual: i32 },
    #[error("completed replay is marked encrypted but has no encryption key")]
    EncryptedWithoutKey,
    #[error("encrypted replay data is not supported")]
    EncryptedNotSupported,

    #[error("no header chunk found in chunk stream")]
    MissingHeaderChunk,
    #[error("replay data encountered before header chunk")]
    DataBeforeHeader,
    #[error("{chunk_type:?} chunk encountered before header chunk")]
    ChunkBeforeHeader { chunk_type: ChunkType },
    #[error("network magic mismatch: expected 0x2CF5A13D, got 0x{actual:08X}")]
    NetworkMagicMismatch { actual: u32 },
    #[error("unexpected network version: expected 19, got {actual}")]
    UnexpectedNetworkVersion { actual: u32 },
    #[error("unexpected engine network protocol version: expected 32, got {actual}")]
    UnexpectedEngineNetProtoVersion { actual: u32 },

    #[error("invalid chunk size: {size}")]
    InvalidChunkSize { size: i32 },
    #[error("invalid event payload size: {size}")]
    InvalidEventPayloadSize { size: i32 },
    #[error("invalid checkpoint archive size: {size}")]
    InvalidCheckpointArchiveSize { size: i32 },
    #[error("invalid memory size: {size} (must be 0..=256 MiB)")]
    InvalidMemorySize { size: i32 },
    #[error("uncompressed size mismatch: SizeInBytes={size}, MemorySizeInBytes={memory_size}")]
    SizeMismatch { size: i32, memory_size: i32 },
    #[error("compressed chunk too small for Oodle header: SizeInBytes={size}, need >= 8")]
    OodleHeaderTooSmall { size: i32 },
    #[error("Oodle decompressed size {archive_size} != MemorySizeInBytes {memory_size}")]
    OodleDecompressedSizeMismatch { archive_size: i32, memory_size: i32 },
    #[error("Oodle compressed size {archive_size} != expected {expected}")]
    OodleCompressedSizeMismatch { archive_size: i32, expected: i32 },
    #[error("Oodle output size mismatch: expected {expected}, got {actual}")]
    OodleOutputSizeMismatch { expected: usize, actual: usize },
    #[error("Oodle decompression error: {0}")]
    OodleDecompression(String),
    #[error(
        "compressed chunk needs {needed} bytes of Oodle output, but this build has the `oodle` feature disabled"
    )]
    OodleUnsupported { needed: usize },
}

impl From<ContainerError> for Fault {
    fn from(error: ContainerError) -> Self {
        Self::Container(Cause::new(error))
    }
}

impl From<ContainerReadError> for Fault {
    fn from(error: ContainerReadError) -> Self {
        match error {
            ContainerReadError::Io(error) => error.into(),
            ContainerReadError::Container(error) => error.into(),
        }
    }
}

impl From<Fault> for ContainerError {
    fn from(error: Fault) -> Self {
        Self::BitIo(error.to_string())
    }
}
