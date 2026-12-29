#![forbid(unsafe_code)]

//! Errors shared by the wire reader and replay consumers.

use std::error::Error;
use std::fmt;
use std::io;
use std::ops::Deref;
use std::sync::Arc;

use crate::ByteLimit;

/// A clonable error from another layer. The source keeps its concrete type
/// for diagnostics and downcasting without a dependency on that layer.
/// Like a shared handle, two causes are equal when they refer to the same error.
#[derive(Debug)]
pub struct Cause<E: ?Sized = dyn Error + Send + Sync>(Arc<E>);

impl Cause {
    pub fn new(error: impl Error + Send + Sync + 'static) -> Self {
        Self(Arc::new(error))
    }
}

impl<E: ?Sized> Deref for Cause<E> {
    type Target = E;

    fn deref(&self) -> &E {
        &self.0
    }
}

impl<E: ?Sized> Clone for Cause<E> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<E: ?Sized> PartialEq for Cause<E> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl<E: ?Sized> Eq for Cause<E> {}

impl<E: fmt::Display + ?Sized> fmt::Display for Cause<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl<E: Error + 'static> Error for Cause<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&*self.0)
    }
}

impl Error for Cause {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&*self.0)
    }
}

/// Bit positions are relative to the current window. Higher layers can wrap
/// their own structured errors without converting them to strings.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Fault {
    #[error(
        "unexpected end of archive: needed {requested} bit(s) at position {position} of {length}"
    )]
    Eof {
        position: u64,
        length: u64,
        requested: u64,
    },
    #[error("requested bit length {requested} exceeds {available} available bits")]
    InvalidBitLength { requested: u64, available: u64 },
    #[error("byte count {count} cannot be represented in bits")]
    InvalidByteLength { count: usize },
    #[error("bit read width must be 0..=64, got {count}")]
    InvalidReadWidth { count: u32 },
    #[error("serialized int maximum must be positive, got {max}")]
    InvalidSerializedIntMax { max: u32 },
    #[error("packed integer at position {position} did not terminate within 5 bytes")]
    MalformedIntPacked { position: u64 },
    #[error("packed integer at position {position} does not fit in a u32")]
    IntPackedOverflow { position: u64 },
    #[error("compressed rotator width must be 0..=31, got {width}")]
    InvalidRotatorWidth { width: u32 },
    #[error("quantized vector scale must be positive, got {scale}")]
    InvalidVectorScale { scale: u32 },
    #[error("vector at position {position} has a non-finite f32 component")]
    InvalidVectorComponent { position: u64 },
    #[error("invalid length {length} at position {position}")]
    InvalidLength { position: u64, length: i64 },
    #[error("malformed string at position {position}")]
    InvalidString { position: u64 },

    #[error("I/O error: {0}")]
    Io(#[source] Cause<io::Error>),
    #[error("container error: {0}")]
    Container(#[source] Cause),
    #[error("frame error: {0}")]
    Frame(#[source] Cause),
    #[error("{0}")]
    Schema(#[source] Cause),
    #[error("unsupported branch: {0}")]
    UnsupportedBranch(#[source] Cause),
    #[error("checkpoint #{index} outside the {count} indexed snapshots")]
    CheckpointIndex { index: u32, count: usize },
    #[error("checkpoint index exceeds the {limit}-entry limit")]
    CheckpointIndexLimit { limit: usize },
    #[error("checkpoint {}: {error}", checkpoint_id.as_deref().map(str::to_owned).unwrap_or_else(|| format!("#{checkpoint_index}")))]
    Checkpoint {
        checkpoint_index: u32,
        checkpoint_id: Option<Box<str>>,
        #[source]
        error: Box<Fault>,
    },
}

impl From<io::Error> for Fault {
    fn from(error: io::Error) -> Self {
        Self::Io(Cause(Arc::new(error)))
    }
}

/// An input policy, parser failure, or an unchanged callback error. The
/// consumer need not implement Error, Clone or any other trait to stop a read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReadError<E> {
    #[error("replay input exceeds the {limit}-byte limit")]
    InputLimit { limit: ByteLimit },
    #[error(transparent)]
    Replay(#[from] Fault),
    #[error("replay consumer stopped: {0}")]
    Consumer(E),
}

impl<E> From<io::Error> for ReadError<E> {
    fn from(error: io::Error) -> Self {
        Self::Replay(error.into())
    }
}
