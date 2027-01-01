#![forbid(unsafe_code)]

//! Optional typed evidence, borrowed schema views and packet-local ranges.
//! A route failure is evidence about one field or call. It never replaces
//! the raw packet records from which it was derived.

use vrf_records::{ActorRecord, FieldRecord, NetFieldExportGroup, PacketSchema, Registry};

pub use crate::{Route, Routes, Scope};
pub mod corpus_1311_expansion;
pub mod corpus_downed_combat;
pub mod corpus_masks;
pub mod corpus_match_cosmetics;
pub mod corpus_world_instances;
pub mod enums;
pub mod final_combat_abilities;
pub mod final_economy;
pub mod final_tail;
pub mod reflection;
pub mod tables;

/// Maximum combined size of the field rows in one packet, including
/// captured payloads, repeated paths and all projected strings.
pub const PACKET_LIMIT: usize = 64 << 20;

// Each completed-packet reader starts with the bytes left by earlier
// readers. Standalone callers can supply rows with existing companions.
fn remaining_field_bytes(fields: &[FieldRecord]) -> usize {
    let free = PACKET_LIMIT.saturating_sub(size_of_val(fields));
    fields
        .iter()
        .fold(free, |free, row| free.saturating_sub(row.variable_bytes()))
}

/// Lightweight input to the independent reflection, enum and alias readers.
/// Pass an empty actor slice for readers that only need declarations.
#[derive(Clone, Copy, Debug)]
pub struct Packet<'a> {
    pub fields: &'a [FieldRecord],
    pub actors: &'a [ActorRecord],
    pub schema: PacketSchema<'a>,
}

impl<'a> Packet<'a> {
    pub const fn new(
        schema: PacketSchema<'a>,
        fields: &'a [FieldRecord],
        actors: &'a [ActorRecord],
    ) -> Self {
        Self {
            schema,
            fields,
            actors,
        }
    }
}

/// A packet schema with optional access to the full live group list.
/// Pass a borrowed Registry to verify the two inherited modifier calls
/// on 13.01. Their argument sources require excluding additional groups
/// with the same method name, which individual slot lookups cannot prove.
#[derive(Clone, Copy, Debug)]
pub struct LiveSchema<'a> {
    pub schema: PacketSchema<'a>,
    groups: Option<&'a [NetFieldExportGroup]>,
}

impl<'a> From<&'a Registry> for LiveSchema<'a> {
    fn from(registry: &'a Registry) -> Self {
        Self {
            schema: registry.packet_schema(),
            groups: Some(registry.groups()),
        }
    }
}

impl<'a> From<PacketSchema<'a>> for LiveSchema<'a> {
    fn from(schema: PacketSchema<'a>) -> Self {
        Self {
            schema,
            groups: None,
        }
    }
}

fn same_source(a: &FieldRecord, b: &FieldRecord) -> bool {
    a.packet_id == b.packet_id
        && a.time_ms == b.time_ms
        && a.channel_index == b.channel_index
        && a.actor_net_guid == b.actor_net_guid
        && a.object_net_guid == b.object_net_guid
        && a.group_path == b.group_path
}

fn code(row: &FieldRecord, width: u8) -> Option<u8> {
    let [n] = row.raw_bits.as_deref()? else {
        return None;
    };
    (row.bit_count == u32::from(width)
        && crate::is_zero_padded(&[*n], row.bit_count)
        && (row.value.is_none() || row.value_i64() == Some(i64::from(*n))))
    .then_some(*n)
}

mod actors;
mod calls;
mod capture;
mod checks;
pub mod combat;
mod evidence;
mod gameplay;
pub mod health;
mod location;
mod parameters;
pub mod projection;
mod properties;

pub use actors::{ArmorUpdate, Resurrection, handler_owner};
pub use calls::{BEEP_RPC, HALO_RPC, INPUT_RPC, MELEE_RPC, STOP_RPC, TRIP_RPC, input_rows};
pub use capture::{Call, Capture, WireInput};
pub use evidence::*;
pub use gameplay::{
    ABILITIES_AND_BUFFS_COMPONENT, ACTIVE_GAMEPLAY_EFFECTS, CHAINED_CNC_H1_FIELD_NAME,
    UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME,
};
pub use location::{FiringParameters, LocationPlay};
pub mod aliases;
