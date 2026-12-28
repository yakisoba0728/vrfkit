//! Shared field ordering and main-stream counter baselines.

use super::{
    RecordProvenance,
    actors::Actors,
    health::{Evidence, EvidenceValue},
};
use crate::{FieldRecord, PacketSchema, ReplayRecords, ReplaySummary};

/// How to compare the first observation of each counter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Origin {
    /// Start comparisons after each counter's first written value.
    /// Use for incomplete matches.
    #[default]
    FirstWrite,
    /// The caller knows the match starts at zero. Requires a clean main
    /// stream, which alone cannot prove the recording includes the start.
    Zero,
}

/// Zero-based field ordinal in one stream or snapshot, with its packet context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Position {
    pub field_row_ordinal: u64,
    pub source: RecordProvenance,
}

/// Original signed integer on the PlayerState or its component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Write {
    pub position: Position,
    pub value: i32,
}

impl Position {
    pub(super) fn precedes(self, at: Self) -> bool {
        self.field_row_ordinal < at.field_row_ordinal
            && self.source.packet_id <= at.source.packet_id
            && self.source.time_ms <= at.source.time_ms
    }

    pub(super) fn new(f: &FieldRecord, field_row_ordinal: u64) -> Self {
        Self {
            field_row_ordinal,
            source: RecordProvenance::of(f),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Reference {
    pub position: Position,
    pub target: u32,
}

impl Reference {
    pub fn from_binding(e: Evidence) -> Option<Self> {
        let EvidenceValue::Reference(target) = e.value? else {
            return None;
        };
        (target & 1 == 0).then_some(Self {
            position: Position {
                field_row_ordinal: e.row_ordinal,
                source: e.source,
            },
            target,
        })
    }
}

pub(super) fn player(class: &str) -> bool {
    vrf_decode::canonical_group(class) == crate::groups::BOMB_PLAYER_STATE
}

pub(super) fn declared(
    schema: PacketSchema<'_>,
    f: &FieldRecord,
    slot: u32,
    name: &str,
    crc: u32,
) -> bool {
    f.handle == slot
        && f.field_name.as_deref() == Some(name)
        && f.compatible_checksum == Some(crc)
        && schema.field(&f.group_path, slot) == Some((name, crc))
}

#[derive(Default)]
pub(super) struct Stream {
    pub branch: Option<String>,
    pub actors: Actors,
    order: crate::reader::RecordOrder,
}

impl Stream {
    /// Count all fields, including projections. Return the first ordinal.
    pub fn record(&mut self, batch: ReplayRecords<'_>) -> Option<u64> {
        let start = self.order.record(batch)?;
        for actor in batch.actors {
            self.actors.observe(actor, |_| true);
        }
        Some(start)
    }

    pub fn covers(&self, fields: u64, actors: u64, packets: u32) -> bool {
        self.order.covers(fields, actors, packets)
    }

    pub fn complete(&self, replay: &ReplaySummary, origin: Origin) -> bool {
        self.branch.as_ref() == Some(&replay.metadata.header.replay_version.branch)
            && self.covers(replay.field_rows, replay.actor_rows, replay.packets)
            && (origin == Origin::FirstWrite
                || (replay.block_verdict() == crate::ValidationVerdict::Passed
                    && replay.network.partial_errors == 0
                    && replay.partial_rows == 0))
    }
}
