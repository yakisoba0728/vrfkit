//! The input structs the writers consume. They carry no Arrow or Parquet
//! types, so they compile with `parquet` off and a consumer such as `vrfkit
//! validate` gets records without arrow, parquet or zstd in its build.
//!
//! The two name columns are `Arc<str>`, interned by the producer: 475 distinct
//! `group_path` values cover a replay, so a row costs a refcount, not an
//! allocation (docs/PERFORMANCE_NOTES.md#name-interning).

use smallvec::SmallVec;
use std::sync::Arc;

/// Reserved `field_name` for a whole ClassNetCache block whose function table
/// was unresolved; such a row is not a field or RPC. Tell it apart with
/// `field_name == UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME` alone: the
/// handle is no discriminator, since array-truncation rows may use `u32::MAX`.
pub const UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME: &str =
    "__vrfkit_unresolved_class_net_cache_payload__";

/// A single fields-table record ready for export: one decoded field, or the
/// reserved whole-block record of an unresolved ClassNetCache payload, which
/// carries no typed value. The address fields are never optional; the value
/// overlay is, because a field of unknown type carries only raw bits.
#[derive(Debug, Clone)]
pub struct FieldRecord {
    /// Replay time in milliseconds when the packet was read.
    pub time_ms: u32,
    /// Packet the field arrived in.
    pub packet_id: u32,
    /// Actor channel the field arrived on.
    pub channel_index: u32,
    /// NetGUID of the actor owning the channel.
    pub actor_net_guid: u32,
    /// Subobject this block described; `None` means the actor itself. Distinct
    /// from `Some(0)`, the engine's invalid-GUID sentinel, and from
    /// `actor_net_guid`, because a character's subobjects (inventory item
    /// slots, notably) must not be merged.
    pub object_net_guid: Option<u32>,
    /// Interned: see the module docs.
    pub group_path: Arc<str>,
    /// Replication handle of the field within its group.
    pub handle: u32,
    /// `None` when the field name is unknown (unmapped export index).
    /// Interned when present: see the module docs.
    pub field_name: Option<Arc<str>>,
    /// The `compatible_checksum` the replay declares for this handle: Unreal
    /// hashes the property's name and *type* into it, so it is a build-stable
    /// address and the overlay's last-resort type lookup. **`None` means the
    /// replay declares none**: only rows resolved through a
    /// `NetFieldExportGroup` carry one, not array leaves or struct blobs.
    pub compatible_checksum: Option<u32>,
    /// Width of the payload in bits.
    pub bit_count: u32,
    /// Raw bit payload; `None` for zero-bit fields. Inline up to 16 bytes, not
    /// interned or arena-held:
    /// docs/PERFORMANCE_NOTES.md#raw_bits-smallvec-and-the-rejected-arena.
    pub raw_bits: Option<SmallVec<[u8; 16]>>,
    /// Typed integer value; `None` when the field has no integer overlay or it failed to
    /// decode.
    pub value_i64: Option<i64>,
    /// Typed floating-point value; `None` when the field has no float overlay or it failed to
    /// decode.
    pub value_f64: Option<f64>,
    /// Typed boolean value; `None` when the field has no boolean overlay or it failed to
    /// decode.
    pub value_bool: Option<bool>,
    /// Typed string value; `None` when the field has no string overlay or it failed to decode.
    pub value_str: Option<String>,
}

/// A single movement sample ready for export: one decoded move, nothing
/// merged. Every field is set; a variant-0 move carries no velocity and gets
/// 0.0 (none in the 157,457,629 measured, `vrf_movement` crate docs).
#[derive(Debug, Clone, Copy)]
pub struct MovementRecord {
    /// Replay time in milliseconds when the packet was read.
    pub time_ms: u32,
    /// Packet the move arrived in.
    pub packet_id: u32,
    /// NetGUID of the moving character.
    pub character_net_guid: u32,
    /// World position, X.
    pub pos_x: f32,
    /// World position, Y.
    pub pos_y: f32,
    /// World position, Z.
    pub pos_z: f32,
    /// Facing yaw.
    pub yaw: f32,
    /// Facing pitch.
    pub pitch: f32,
    /// Velocity, X.
    pub vel_x: f32,
    /// Velocity, Y.
    pub vel_y: f32,
    /// Velocity, Z.
    pub vel_z: f32,
    /// Server-assigned tick decoded from the move header.
    pub timestamp: u32,
    /// Move-header byte at bits [9..17], 0 on every corpus row and exported
    /// anyway. Posture is `bCrouchHeld` on the character actor, or the ~19 cm
    /// step in `pos_z`.
    pub movement_state: u8,
    /// 0 = variant 0, 1 = variant 1.
    pub move_type: u8,
}

/// Transport and RPC identity for a movement sample delivered by a reader.
///
/// These values describe the actual decode path, not a guessed association
/// based on movement values or timestamp proximity. Packet IDs are local to
/// one replication pass; a checkpoint is a separate pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovementSource {
    /// Initial fragment's packet, or this packet for a non-partial bunch.
    pub initial_packet_id: u32,
    /// Packet that completed the bunch; equals [`MovementRecord::packet_id`].
    pub completion_packet_id: u32,
    /// Channel the movement RPC arrived on.
    pub channel_index: u32,
    /// NetGUID of the actor owning the channel.
    pub actor_net_guid: u32,
    /// `None` for an actor block. `Some(0)` remains a distinct subobject GUID.
    pub object_net_guid: Option<u32>,
    /// Zero-based global index of the completing bunch, including fragments.
    pub bunch_index: u64,
    /// Zero-based index within the whole, possibly reassembled bunch.
    pub block_index: u32,
    /// Zero-based RPC callback ordinal in the completion packet, across all
    /// channels and RPC names; it is not an index into the movement rows.
    pub rpc_index: u32,
    /// Handle of the movement RPC within its class.
    pub rpc_handle: u32,
}

/// Companion identity for one [`MovementRecord`], in the same row order.
///
/// The ordinary movement Parquet table does not serialize these extra fields.
/// Reader callbacks can retain them without changing that table's contract.
/// Occurrence ordinals distinguish repeated arrays, sparse indices and
/// component properties. They do not assert that an emitted prefix is the
/// final value after later empty, failed or replacing properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovementProvenance {
    /// Absent if a consumer decodes without framed transport context, or if
    /// that context carries a negative packet ID.
    pub source: Option<MovementSource>,
    /// Zero-based RemoteCharacterUpdates property occurrence in this RPC.
    pub array_ordinal: u32,
    /// Zero-based arrival ordinal within this array, not its sparse index.
    pub update_ordinal: u32,
    /// Sparse array index decoded from the wire.
    pub update_index: u32,
    /// Zero-based ComponentDataStream property occurrence in this update.
    pub component_ordinal: u32,
    /// Zero-based decoded move ordinal in this component, without marker wrap.
    pub move_index: u32,
}

/// A single actor lifecycle record ready for export. The paths are not
/// interned: ~3,800 rows a match, under 0.1 MB to save.
#[derive(Debug, Clone, Default)]
pub struct ActorRecord {
    /// Replay time in milliseconds of the lifecycle event.
    pub time_ms: u32,
    /// Packet the event arrived in.
    pub packet_id: u32,
    /// Actor channel the event happened on.
    pub channel_index: u32,
    /// NetGUID of the actor.
    pub actor_net_guid: u32,
    /// "open", "close", or "dormant". Only "close" is a despawn: read as one,
    /// dormancy cuts short a persistent ability's life and double-counts its
    /// re-open as a second spawn.
    pub event: &'static str,
    /// Resolved class path; `None` when the GUID cache lacks the mapping.
    pub class_path: Option<String>,
    /// Archetype path; `None` for static actors or when unknown.
    pub archetype_path: Option<String>,
    /// Spawn location (only for dynamic actor opens).
    pub spawn_x: Option<f32>,
    /// Spawn location, Y.
    pub spawn_y: Option<f32>,
    /// Spawn location, Z.
    pub spawn_z: Option<f32>,
    /// Spawn rotation (only when present in the spawn data).
    pub spawn_pitch: Option<f32>,
    /// Spawn rotation, yaw.
    pub spawn_yaw: Option<f32>,
    /// Spawn rotation, roll.
    pub spawn_roll: Option<f32>,
    /// Spawn velocity in world units per second (only for dynamic actor
    /// opens; zero when the wire sent none, as the engine reads it).
    pub spawn_vx: Option<f32>,
    /// Spawn velocity, Y.
    pub spawn_vy: Option<f32>,
    /// Spawn velocity, Z.
    pub spawn_vz: Option<f32>,
}

/// A single NetGUID registration ready for export.
#[derive(Debug, Clone)]
pub struct NetGuidRecord {
    /// The registered NetGUID.
    pub net_guid: u32,
    /// Object path as the replay declared it.
    pub path: String,
    /// Containing object's GUID. `None` when the replay declared no outer;
    /// never coerced to 0, which is the engine's invalid-GUID sentinel.
    pub outer_net_guid: Option<u32>,
}

/// Identity shared by rows decoded from one checkpoint chunk. The wire id need
/// not be unique: join checkpoint tables on it together with the zero-based
/// chunk index.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CheckpointIdentity {
    /// Zero-based position of the checkpoint chunk in file order.
    pub checkpoint_index: u32,
    /// The checkpoint's wire id; it may repeat, so join with `checkpoint_index`.
    pub checkpoint_id: Arc<str>,
}

impl CheckpointIdentity {
    /// The identity of the zero-based `checkpoint_index`-th checkpoint chunk,
    /// whose wire id is `checkpoint_id`.
    #[must_use]
    pub fn new(checkpoint_index: u32, checkpoint_id: impl Into<Arc<str>>) -> Self {
        Self {
            checkpoint_index,
            checkpoint_id: checkpoint_id.into(),
        }
    }
}

/// A [`FieldRecord`] decoded from one checkpoint, with the identity of that checkpoint.
#[derive(Debug, Clone)]
pub struct CheckpointFieldRecord {
    /// The checkpoint this row was decoded from.
    pub checkpoint: CheckpointIdentity,
    /// The field row, as the main stream would emit it.
    pub field: FieldRecord,
}

/// An [`ActorRecord`] observed in one checkpoint snapshot, with that checkpoint's identity. An
/// open here is a snapshot observation, not a new spawn.
#[derive(Debug, Clone)]
pub struct CheckpointActorRecord {
    /// The checkpoint this row was decoded from.
    pub checkpoint: CheckpointIdentity,
    /// The actor row, as the main stream would emit it.
    pub actor: ActorRecord,
}

/// A [`NetGuidRecord`] of the cache after one checkpoint's frame walk, with that checkpoint's
/// identity.
#[derive(Debug, Clone)]
pub struct CheckpointNetGuidRecord {
    /// The checkpoint this row was decoded from.
    pub checkpoint: CheckpointIdentity,
    /// The NetGUID row, as the main stream would emit it.
    pub net_guid: NetGuidRecord,
}

/// One GUID cache entry as the checkpoint declared it, in wire order, including entries a later
/// one overwrote.
#[derive(Debug, Clone)]
pub struct CheckpointGuidEntryRecord {
    /// The checkpoint this row was decoded from.
    pub checkpoint: CheckpointIdentity,
    /// Zero-based position in the checkpoint's GUID table.
    pub ordinal: u32,
    /// The NetGUID the entry registers.
    pub net_guid: u32,
    /// The NetGUID of the containing object.
    pub outer_net_guid: u32,
    /// Whether the path arrived as a literal string (`literal_path`) rather than a name index
    /// (`name_index`); exactly one of the two is set.
    pub path_is_string: bool,
    /// The literal path, when `path_is_string`.
    pub literal_path: Option<String>,
    /// Index into the earlier literal GUID entries of the same checkpoint, when not
    /// `path_is_string`.
    pub name_index: Option<u32>,
    /// The raw flags byte; its bit meanings are not established.
    pub flags: u8,
}

/// One export group a checkpoint declared, in declaration order, including groups with no
/// populated fields.
#[derive(Debug, Clone)]
pub struct CheckpointExportGroupRecord {
    /// The checkpoint this row was decoded from.
    pub checkpoint: CheckpointIdentity,
    /// Zero-based declaration order.
    pub ordinal: u32,
    /// Index of the group's path in the checkpoint's name table.
    pub path_name_index: u32,
    /// The group path.
    pub group_path: String,
    /// Field slots the group declares, populated or not (sparse holes included).
    pub declared_slots: u32,
}

/// One populated field slot of a checkpoint export group.
#[derive(Debug, Clone)]
pub struct CheckpointExportFieldRecord {
    /// The checkpoint this row was decoded from.
    pub checkpoint: CheckpointIdentity,
    /// `ordinal` of the group this slot belongs to.
    pub group_ordinal: u32,
    /// Index of the group's path in the checkpoint's name table.
    pub path_name_index: u32,
    /// Position of the slot within the group's declaration.
    pub slot: u32,
    /// Replication handle the slot declares.
    pub handle: u32,
    /// The `compatible_checksum` the slot declares.
    pub compatible_checksum: u32,
    /// The field name as the parser renders it; forms that render alike differ in the `fname_*`
    /// columns.
    pub rendered_name: String,
    /// The nonzero wire byte that marks the slot as exported.
    pub exported_flag: u8,
    /// The exact FName kind byte: 0 carries `fname_base` and `fname_number`, nonzero carries
    /// `fname_index`.
    pub fname_kind: u8,
    /// FName base string, for kind 0.
    pub fname_base: Option<String>,
    /// FName name-table index, for a nonzero kind.
    pub fname_index: Option<u32>,
    /// FName instance number, for kind 0.
    pub fname_number: Option<i32>,
}

/// One checkpoint content block and the field rows emitted while walking it.
#[derive(Debug, Clone)]
pub struct CheckpointBlockRecord {
    /// The checkpoint this row was decoded from.
    pub checkpoint: CheckpointIdentity,
    /// Zero-based block order within the checkpoint.
    pub block_index: u32,
    /// Replay time in milliseconds of the packet the block arrived in.
    pub time_ms: u32,
    /// Packet the block arrived in; numbered per checkpoint.
    pub packet_id: u32,
    /// Actor channel the block arrived on.
    pub channel_index: u32,
    /// NetGUID of the actor owning the channel.
    pub actor_net_guid: u32,
    /// Subobject the block described; `None` means the actor itself.
    pub object_net_guid: Option<u32>,
    /// Class GUID from the header; `None` when the header carried none, `Some(0)` the invalid
    /// GUID.
    pub class_net_guid: Option<u32>,
    /// Effective outer from the parsed header: set for every recognized block,
    /// nullable for a header form without one. `Some(0)` is the invalid GUID.
    pub outer_net_guid: Option<u32>,
    /// Header flag: the payload is RepLayout properties, not ClassNetCache RPCs.
    pub has_rep_layout: bool,
    /// Header flag: the block describes the actor itself, not a subobject.
    pub is_actor: bool,
    /// Header flag: the block is a deletion notification.
    pub is_deleted: bool,
    /// Header flag: the object is stably named.
    pub is_stably_named: bool,
    /// The raw delete-flags byte of the header; meaningful only when `is_deleted`.
    pub delete_flags: u8,
    /// The group the block's fields were resolved against; a placeholder for a deleted block.
    /// Interned.
    pub resolved_group_path: Arc<str>,
    /// Which resolver branch selected the group.
    pub group_resolution_source: &'static str,
    /// Whether the checkpoint declared the resolved group.
    pub group_declared: bool,
    /// Whether the resolution came from a cache; the source still names the original branch.
    pub resolution_memo_hit: bool,
    /// Function count used for the block's ClassNetCache stream.
    pub function_count: u32,
    /// Where `function_count` came from.
    pub function_count_source: &'static str,
    /// Archetype path of the actor, when known.
    pub actor_archetype_path: Option<String>,
    /// Outer path of the actor's archetype, when known.
    pub actor_archetype_outer_path: Option<String>,
    /// Path registered for `actor_net_guid`, when known.
    pub actor_guid_path: Option<String>,
    /// Path registered for `class_net_guid`, when known.
    pub class_guid_path: Option<String>,
    /// Path registered for `object_net_guid`, when known.
    pub object_guid_path: Option<String>,
    /// Path of the subobject's outer, when known.
    pub object_outer_path: Option<String>,
    /// Zero-based physical row offset of the block's first row in the whole `checkpoint_fields`
    /// table.
    pub field_row_start: u64,
    /// Field rows the block produced, raw parents and additive children alike; zero is a real
    /// empty interval.
    pub field_row_count: u32,
}

/// A single Event chunk ready for export.
#[derive(Debug, Clone)]
pub struct EventRecord {
    /// Server-assigned event id, as the wire gives it.
    pub id: String,
    /// Event group, e.g. `characterDeath`.
    pub group: String,
    /// Free-form metadata; empty is a value, not a missing one.
    pub metadata: String,
    /// First timestamp in milliseconds.
    pub time1: u32,
    /// Second timestamp in milliseconds.
    pub time2: u32,
    /// Declared payload size from the chunk header (SizeInBytes).
    pub payload_size: i32,
    /// The payload verbatim. Undecoded on purpose.
    pub raw_payload: Vec<u8>,
    /// First payload word (after the u32 group tag). `None` when the group
    /// carries none (spike events), is unknown, or the payload is too short.
    /// Layout: `vrf_container::EventChunk`.
    pub word0: Option<u32>,
    /// Second payload word. `None` unless the group carries two
    /// (characterDeath: killer then killed NetGUID).
    pub word1: Option<u32>,
    /// Leading u32 group tag from a structurally validated inner payload.
    pub payload_tag: Option<u32>,
    /// FString following the group-dependent words. This is the wire string,
    /// not an inferred event label.
    pub payload_name: Option<String>,
    /// Trailing f32 seconds value from a structurally validated inner payload.
    pub payload_seconds: Option<f32>,
}

/// One rejected partial fragment or abandoned partial accumulator, with its exact raw bits. The
/// source columns describe the first fragment of an accumulator; `bit_count` covers its
/// assembled buffer.
#[derive(Debug, Clone)]
pub struct PartialRecord {
    /// `main` or `checkpoint`.
    pub source: &'static str,
    /// Wire id of the checkpoint; `None` on main rows.
    pub checkpoint_id: Option<String>,
    /// `current_fragment` (one fragment) or `accumulated_payload` (an assembly buffer).
    pub payload_kind: &'static str,
    /// Rejection cause: a `PartialPayloadReason` in snake case.
    pub reason: &'static str,
    /// Packet of the source bunch.
    pub source_packet_id: i32,
    /// Bit offset where the source bunch's payload begins within that packet.
    pub source_payload_bit_offset: i64,
    /// Packet whose event rejected the payload; `None` for an accumulator still open at the end
    /// of the stream.
    pub rejection_packet_id: Option<i32>,
    /// Channel of the source bunch.
    pub channel_index: u32,
    /// The channel's reliable sequence, or the packet id for an unreliable partial.
    pub channel_sequence: i32,
    /// Source bunch header flag.
    pub open: bool,
    /// Source bunch header flag.
    pub close: bool,
    /// Source bunch header flag.
    pub dormant: bool,
    /// Source bunch header flag.
    pub replication_paused: bool,
    /// Source bunch header flag.
    pub reliable: bool,
    /// Source bunch header flag.
    pub partial: bool,
    /// Source bunch header flag.
    pub partial_initial: bool,
    /// Source bunch header flag.
    pub partial_final: bool,
    /// Source bunch header flag.
    pub has_package_map_exports: bool,
    /// Source bunch header flag.
    pub has_must_be_mapped_guids: bool,
    /// Source bunch close reason.
    pub close_reason: u8,
    /// Source bunch's payload size in bits.
    pub source_payload_bit_count: i32,
    /// Preserved bits.
    pub bit_count: u64,
    /// The preserved bits; bits past `bit_count` in the last byte are zero.
    pub raw_bits: Vec<u8>,
}
