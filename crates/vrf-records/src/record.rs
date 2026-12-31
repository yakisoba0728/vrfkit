#![forbid(unsafe_code)]

//! Owned, Arrow-independent rows. The packet walker lends slices of these
//! records. Shared declaration and object names remain cheap to retain.

mod checkpoint;
mod movement;

pub use checkpoint::*;
pub use movement::*;

use smallvec::SmallVec;
use std::sync::Arc;

/// Identifies a raw ClassNetCache envelope even when some calls were recovered.
/// Array truncation can also use the maximum handle, so test the name alone.
pub const UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME: &str =
    "__vrfkit_unresolved_class_net_cache_payload__";

/// Exactly one scalar column or four nulls. Raw evidence is independent.
#[derive(Debug, Default, Clone, PartialEq)]
pub enum FieldValue {
    #[default]
    None,
    I64(i64),
    F64(f64),
    Bool(bool),
    Str(String),
}

impl FieldValue {
    /// Convert a decoder's sparse columns in file order. Multiple present
    /// columns indicate a producer error, checked in debug builds.
    #[must_use]
    pub fn from_columns(columns: (Option<i64>, Option<f64>, Option<bool>, Option<String>)) -> Self {
        let (integer, real, flag, text) = columns;
        debug_assert!(
            [
                integer.is_some(),
                real.is_some(),
                flag.is_some(),
                text.is_some()
            ]
            .into_iter()
            .filter(|&set| set)
            .count()
                <= 1,
            "more than one typed value column set"
        );
        integer
            .map(Self::I64)
            .or_else(|| real.map(Self::F64))
            .or_else(|| flag.map(Self::Bool))
            .or_else(|| text.map(Self::Str))
            .unwrap_or_default()
    }

    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    #[must_use]
    pub const fn as_i64(&self) -> Option<i64> {
        if let Self::I64(n) = self {
            Some(*n)
        } else {
            None
        }
    }

    #[must_use]
    pub const fn as_f64(&self) -> Option<f64> {
        if let Self::F64(n) = self {
            Some(*n)
        } else {
            None
        }
    }

    #[must_use]
    pub const fn as_bool(&self) -> Option<bool> {
        if let Self::Bool(b) = self {
            Some(*b)
        } else {
            None
        }
    }

    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        if let Self::Str(s) = self {
            Some(s)
        } else {
            None
        }
    }
}

/// A property, RPC, argument, derived child or unresolved RPC envelope.
/// All packet and channel coordinates belong to the current stream.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldRecord {
    /// Replay clock at packet receipt, in milliseconds.
    pub time_ms: u32,
    pub packet_id: u32,
    pub channel_index: u32,
    pub actor_net_guid: u32,
    /// None for the actor block. A subobject can explicitly carry Some(0).
    pub object_net_guid: Option<u32>,
    pub group_path: Arc<str>,
    /// Arguments keep the function handle. Use PacketSchema for their own.
    pub handle: u32,
    pub field_name: Option<Arc<str>>,
    /// Absent for synthesized rows, including derived array leaves.
    pub compatible_checksum: Option<u32>,
    /// Original width in bits, even for a successfully decoded movement RPC.
    pub bit_count: u32,
    /// A clean move may omit its payload. Failed moves retain the whole RPC.
    /// A zero-bit payload can be present and empty.
    pub raw_bits: Option<SmallVec<[u8; 16]>>,
    pub value: FieldValue,
}

impl FieldRecord {
    /// Logical bytes used by this row's four variable-width columns.
    /// A shared path counts once per occurrence.
    #[must_use]
    pub fn variable_bytes(&self) -> usize {
        let text_bytes = [
            self.group_path.len(),
            self.field_name.as_deref().map_or(0, str::len),
            self.value_str().map_or(0, str::len),
        ]
        .into_iter()
        .fold(0, usize::saturating_add);
        match &self.raw_bits {
            Some(bits) => text_bytes.saturating_add(bits.len()),
            None => text_bytes,
        }
    }

    #[must_use]
    pub const fn value_i64(&self) -> Option<i64> {
        self.value.as_i64()
    }

    #[must_use]
    pub const fn value_f64(&self) -> Option<f64> {
        self.value.as_f64()
    }

    #[must_use]
    pub const fn value_bool(&self) -> Option<bool> {
        self.value.as_bool()
    }

    #[must_use]
    pub fn value_str(&self) -> Option<&str> {
        self.value.as_str()
    }
}

/// Actor channel transition. Dynamic open triples with a non-finite component
/// are omitted as a unit. A missing velocity on a dynamic open means zero.
/// Static actors and close rows have no spawn data.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ActorRecord {
    pub time_ms: u32,
    pub packet_id: u32,
    pub channel_index: u32,
    pub actor_net_guid: u32,
    /// `open`, `close` or `dormant`. Reopening after dormancy can change channels.
    pub event: &'static str,
    pub class_path: Option<Arc<str>>,
    pub archetype_path: Option<Arc<str>>,
    /// World position in centimeters.
    pub spawn_x: Option<f32>,
    pub spawn_y: Option<f32>,
    pub spawn_z: Option<f32>,
    /// Spawn orientation in degrees when carried.
    pub spawn_pitch: Option<f32>,
    pub spawn_yaw: Option<f32>,
    pub spawn_roll: Option<f32>,
    /// Velocity in centimeters per second.
    pub spawn_vx: Option<f32>,
    pub spawn_vy: Option<f32>,
    pub spawn_vz: Option<f32>,
}

impl ActorRecord {
    #[must_use]
    pub fn variable_bytes(&self) -> usize {
        let bytes = |path: &Option<Arc<str>>| path.as_deref().map_or(0, str::len);
        bytes(&self.class_path).saturating_add(bytes(&self.archetype_path))
    }
}

/// Final mapping after one stream. A null outer means no containing object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetGuidRecord {
    pub net_guid: u32,
    pub path: Arc<str>,
    pub outer_net_guid: Option<u32>,
}

/// A physical event with the complete payload. Times are milliseconds.
/// Unknown formats preserve raw bytes and leave the structural overlay null.
#[derive(Debug, Clone, PartialEq)]
pub struct EventRecord {
    pub id: String,
    pub group: String,
    pub metadata: String,
    pub time1: u32,
    pub time2: u32,
    pub payload_size: i32,
    pub raw_payload: Vec<u8>,
    pub word0: Option<u32>,
    pub word1: Option<u32>,
    pub payload_tag: Option<u32>,
    pub payload_name: Option<String>,
    /// Inner event time in seconds, independent of the chunk times.
    pub payload_seconds: Option<f32>,
}

/// A rejected fragment or incomplete chain. For an assembly the source
/// coordinates describe the first fragment and bit_count covers the chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialRecord {
    /// `main` or `checkpoint`.
    pub source: &'static str,
    pub checkpoint_id: Option<Arc<str>>,
    /// `current_fragment` or `accumulated_payload`.
    pub payload_kind: &'static str,
    pub reason: &'static str,
    pub source_packet_id: i32,
    pub source_payload_bit_offset: i64,
    /// Absent when the assembly remained open at the end of its stream.
    pub rejection_packet_id: Option<i32>,
    pub channel_index: u32,
    pub channel_sequence: i32,
    pub open: bool,
    pub close: bool,
    pub dormant: bool,
    pub replication_paused: bool,
    pub reliable: bool,
    pub partial: bool,
    pub partial_initial: bool,
    pub partial_final: bool,
    pub has_package_map_exports: bool,
    pub has_must_be_mapped_guids: bool,
    pub close_reason: u8,
    pub source_payload_bit_count: i32,
    pub bit_count: u64,
    /// LSB-first, with all unused bits of the final byte cleared.
    pub raw_bits: Vec<u8>,
}
