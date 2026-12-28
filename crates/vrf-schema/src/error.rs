//! Schema errors: explicit variants, never panics, so a corrupt replay can be
//! told apart from a parser bug.

use vrf_bitio::BitError;

/// Errors that can occur while reading or maintaining the dynamic schema.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SchemaError {
    /// The underlying bit stream was truncated or malformed.
    #[error("bit-level read failed: {0}")]
    Bitio(#[from] BitError),

    /// The stream is corrupt or out of order.
    #[error("net-field export references unknown path name index {index}")]
    UnknownPathIndex { index: u32 },

    /// The cursor is misaligned: a reference would read the path's bytes as a field.
    #[error(
        "net-field export at path name index {path_name_index}: isExported is {value}, expected 0 or 1"
    )]
    BadExportedFlag { path_name_index: u32, value: u32 },

    /// A live group declared more slots than the checkpoint form permits.
    #[error("net-field export declares {count} field slots, maximum is {max}")]
    FieldCountOverflow { count: u32, max: u32 },

    /// A declaration would exceed a schema resource budget. This is a policy
    /// refusal, not a claim about the game's format; the resource names the
    /// configured cache limit, host vector limit or checkpoint path-expansion limit.
    /// A request too large for the counter is reported as `usize::MAX` and
    /// remains a refusal even when the configured limit is that large.
    #[error("schema {resource} require {requested}, configured limit is {limit}")]
    ResourceLimit {
        resource: &'static str,
        requested: usize,
        limit: usize,
    },

    /// `path_group` and `index_group` are the canonical paths the incoming path
    /// and index select.
    #[error(
        "net-field export path '{path}' identifies '{path_group}', but index {path_name_index} identifies '{index_group}'"
    )]
    CrossedExportGroupIdentity {
        path: String,
        path_name_index: u32,
        path_group: String,
        index_group: String,
    },

    #[error("export GUID payload size is negative: {size}")]
    NegativePayloadSize { size: i32 },

    #[error("export GUID payload has {remaining} trailing byte(s)")]
    TrailingPayloadData { remaining: usize },

    #[error("net GUID object recursion depth exceeded {limit}")]
    RecursionLimitExceeded { limit: u32 },

    /// Path kinds are 0 (index) and 1 (literal).
    #[error("checkpoint guid entry {entry}: path discriminator is {byte}, expected 0 or 1")]
    CheckpointBadPathKind { entry: u32, byte: u8 },

    #[error(
        "checkpoint guid entry {entry}: path index {index} is out of range for {literals} preceding literals"
    )]
    CheckpointPathIndexOutOfBounds {
        entry: u32,
        index: u32,
        literals: u32,
    },

    /// A mismatched slot would attach the field name to the wrong handle.
    #[error("checkpoint group '{group}' slot {slot}: declared handle {handle}")]
    CheckpointHandleNotSlot {
        group: String,
        slot: u32,
        handle: u32,
    },

    /// Both tables must end exactly eight bytes beyond the prologue's offset.
    #[error("checkpoint tables ended at {map_end}, prologue implies {expected}")]
    CheckpointFrameOffsetMismatch { map_end: usize, expected: usize },

    /// The reserved prologue words at byte offsets 4, 8 and 12 must be zero.
    #[error("checkpoint prologue word at byte {offset} is {value}, expected 0")]
    CheckpointReservedWordSet { offset: usize, value: u32 },

    #[error("checkpoint {field}: count {count} exceeds maximum {max}")]
    CheckpointCountOverflow {
        field: &'static str,
        count: u32,
        max: u32,
    },

    /// A path or index declared twice in one checkpoint; `path` is the later one.
    #[error("checkpoint export group '{path}' collides at path-name index {path_name_index}")]
    CheckpointGroupCollision { path: String, path_name_index: u32 },
}

pub type Result<T> = core::result::Result<T, SchemaError>;

/// Check the exact charge. Saturation is only for the reported size.
pub(crate) fn check_limit(
    resource: &'static str,
    requested: Option<usize>,
    limit: usize,
) -> Result<usize> {
    match requested {
        Some(n) if n <= limit => Ok(n),
        _ => Err(SchemaError::ResourceLimit {
            resource,
            requested: requested.unwrap_or(usize::MAX),
            limit,
        }),
    }
}
