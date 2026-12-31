#![forbid(unsafe_code)]

//! Per-stream admission policy and structured failures.

use vrf_base::{Cause, Fault};

/// Limits for one main stream or one checkpoint. Repeated strings count
/// separately even when they share storage. Vector spare capacity, transient
/// decode buffers and consumer-owned records are outside these budgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SchemaLimits {
    pub max_groups: usize,
    /// Includes every hole.
    pub max_field_slots: usize,
    /// Declarations that retire an existing spelling or replace a group.
    pub max_lookup_rebuilds: usize,
    /// Includes mappings whose paths are empty.
    pub max_guids: usize,
    /// Logical UTF-8 bytes in paths, aliases, lookup leaves and field names.
    pub max_retained_string_bytes: usize,
}

impl Default for SchemaLimits {
    fn default() -> Self {
        Self {
            max_groups: 4096,
            max_field_slots: 1 << 20,
            max_lookup_rebuilds: 256,
            max_guids: 1_000_000,
            max_retained_string_bytes: 128 << 20,
        }
    }
}

impl SchemaLimits {
    #[must_use]
    pub const fn with_max_groups(self, max_groups: usize) -> Self {
        Self { max_groups, ..self }
    }

    #[must_use]
    pub const fn with_max_field_slots(self, max_field_slots: usize) -> Self {
        Self {
            max_field_slots,
            ..self
        }
    }

    #[must_use]
    pub const fn with_max_lookup_rebuilds(self, max_lookup_rebuilds: usize) -> Self {
        Self {
            max_lookup_rebuilds,
            ..self
        }
    }

    #[must_use]
    pub const fn with_max_guids(self, max_guids: usize) -> Self {
        Self { max_guids, ..self }
    }

    #[must_use]
    pub const fn with_max_retained_string_bytes(self, max_retained_string_bytes: usize) -> Self {
        Self {
            max_retained_string_bytes,
            ..self
        }
    }
}

/// Wire errors and quota refusals retain their numeric context. In particular
/// an unknown reference is distinct from a declared group with no fields.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SchemaError {
    #[error("bit-level read failed: {0}")]
    Bitio(#[from] Fault),
    #[error("net-field export references unknown path name index {index}")]
    UnknownPathIndex { index: u32 },
    #[error(
        "net-field export at path name index {path_name_index}: isExported is {value}, expected 0 or 1"
    )]
    BadExportedFlag { path_name_index: u32, value: u32 },
    #[error("net-field export declares {count} field slots, maximum is {max}")]
    FieldCountOverflow { count: u32, max: u32 },
    #[error("schema {resource} require {requested}, configured limit is {limit}")]
    ResourceLimit {
        resource: &'static str,
        requested: usize,
        limit: usize,
    },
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
    #[error("checkpoint group '{group}' slot {slot}: declared handle {handle}")]
    CheckpointHandleNotSlot {
        group: String,
        slot: u32,
        handle: u32,
    },
    #[error("checkpoint tables ended at {map_end}, prologue implies {expected}")]
    CheckpointFrameOffsetMismatch { map_end: usize, expected: usize },
    #[error("checkpoint prologue word at byte {offset} is {value}, expected 0")]
    CheckpointReservedWordSet { offset: usize, value: u32 },
    #[error("checkpoint {field}: count {count} exceeds maximum {max}")]
    CheckpointCountOverflow {
        field: &'static str,
        count: u32,
        max: u32,
    },
    #[error("checkpoint export group '{path}' collides at path-name index {path_name_index}")]
    CheckpointGroupCollision { path: String, path_name_index: u32 },
}

impl From<SchemaError> for Fault {
    fn from(value: SchemaError) -> Fault {
        Fault::Schema(Cause::new(value))
    }
}

pub(crate) type Result<T> = std::result::Result<T, SchemaError>;

/// A checked-add overflow always fails, even under an unlimited policy.
pub(crate) fn admit(resource: &'static str, size: Option<usize>, limit: usize) -> Result<usize> {
    match size {
        Some(n) if n <= limit => Ok(n),
        _ => Err(SchemaError::ResourceLimit {
            resource,
            requested: size.unwrap_or(usize::MAX),
            limit,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflow_is_distinct_from_an_exact_fit() {
        assert_eq!(admit("test", Some(usize::MAX), usize::MAX), Ok(usize::MAX));
        assert_eq!(
            admit("test", usize::MAX.checked_add(1), usize::MAX),
            Err(SchemaError::ResourceLimit {
                resource: "test",
                requested: usize::MAX,
                limit: usize::MAX,
            })
        );
    }
}
