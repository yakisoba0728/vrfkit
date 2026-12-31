#![forbid(unsafe_code)]

//! Each saved table begins with the same two identity columns. Decoded
//! fields, actor transitions and final GUID mappings reuse the main rows.

use super::{ActorRecord, FieldRecord, NetGuidRecord};
use std::sync::Arc;

/// Join by both fields. Wire IDs can repeat across physical checkpoints.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CheckpointIdentity {
    /// Original zero-based ordinal among checkpoint chunks.
    pub checkpoint_index: u32,
    pub checkpoint_id: Arc<str>,
}

impl CheckpointIdentity {
    #[must_use]
    pub fn new(checkpoint_index: u32, checkpoint_id: impl Into<Arc<str>>) -> Self {
        Self {
            checkpoint_index,
            checkpoint_id: checkpoint_id.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckpointFieldRecord {
    pub checkpoint: CheckpointIdentity,
    pub field: FieldRecord,
}

/// An open here records the observed state of an actor in the snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckpointActorRecord {
    pub checkpoint: CheckpointIdentity,
    pub actor: ActorRecord,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointNetGuidRecord {
    pub checkpoint: CheckpointIdentity,
    pub net_guid: NetGuidRecord,
}

/// One content block including those producing zero field rows. The three
/// optional header GUIDs preserve the distinction between missing and zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointBlockRecord {
    pub checkpoint: CheckpointIdentity,
    pub block_index: u32,
    pub time_ms: u32,
    pub packet_id: u32,
    pub channel_index: u32,
    pub actor_net_guid: u32,
    pub object_net_guid: Option<u32>,
    pub class_net_guid: Option<u32>,
    pub outer_net_guid: Option<u32>,
    pub has_rep_layout: bool,
    pub is_actor: bool,
    pub is_deleted: bool,
    pub is_stably_named: bool,
    pub delete_flags: u8,
    pub resolved_group_path: Arc<str>,
    /// The originating resolver branch, even on a memo hit.
    pub group_resolution_source: &'static str,
    pub group_declared: bool,
    pub resolution_memo_hit: bool,
    pub function_count: u32,
    pub function_count_source: &'static str,
    pub actor_archetype_path: Option<Arc<str>>,
    pub actor_archetype_outer_path: Option<Arc<str>>,
    pub actor_guid_path: Option<Arc<str>>,
    pub class_guid_path: Option<Arc<str>>,
    pub object_guid_path: Option<Arc<str>>,
    pub object_outer_path: Option<Arc<str>>,
    /// Physical offset across streamed checkpoint fields, local for indexed reads.
    pub field_row_start: u64,
    /// Includes raw parent rows and each emitted child.
    pub field_row_count: u32,
}

/// Original GUID declaration in physical order. A later overwrite leaves
/// this row intact. An indexed occurrence carries only its raw name index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointGuidEntryRecord {
    pub checkpoint: CheckpointIdentity,
    pub ordinal: u32,
    pub net_guid: u32,
    pub outer_net_guid: u32,
    pub path_is_string: bool,
    pub literal_path: Option<String>,
    pub name_index: Option<u32>,
    pub flags: u8,
}

/// One declaration even for a zero-length group or a table of holes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointExportGroupRecord {
    pub checkpoint: CheckpointIdentity,
    pub ordinal: u32,
    pub path_name_index: u32,
    pub group_path: String,
    pub declared_slots: u32,
}

/// A populated declaration slot. The raw name representation distinguishes
/// equal rendered strings. Kind zero carries a base and signed instance
/// number. Every nonzero kind carries an index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointExportFieldRecord {
    pub checkpoint: CheckpointIdentity,
    pub group_ordinal: u32,
    pub path_name_index: u32,
    pub slot: u32,
    pub handle: u32,
    pub compatible_checksum: u32,
    pub rendered_name: String,
    pub exported_flag: u8,
    pub fname_kind: u8,
    pub fname_base: Option<String>,
    pub fname_index: Option<u32>,
    pub fname_number: Option<i32>,
}
