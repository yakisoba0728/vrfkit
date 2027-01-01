#![forbid(unsafe_code)]

//! Physical coordinates shared by histories. Zero is an explicit assumption
//! which requires loss-free main-stream coverage.
use crate::{
    RecordProvenance,
    actors::Actors,
    groups,
    health::{Evidence, EvidenceValue},
    projection,
};
use vrf_engine::{RecordOrder, ReplayRecords, ReplaySummary, Verdict};
use vrf_records::{FieldRecord, PacketSchema};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Origin {
    #[default]
    FirstWrite,
    Zero,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub field_row_ordinal: u64,
    pub source: RecordProvenance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Write {
    pub position: Position,
    pub value: i32,
}

impl Position {
    pub fn new(row: &FieldRecord, field_row_ordinal: u64) -> Self {
        Self {
            field_row_ordinal,
            source: RecordProvenance::of(row),
        }
    }
    pub fn precedes(self, next: Self) -> bool {
        self.field_row_ordinal < next.field_row_ordinal
            && self.source.packet_id <= next.source.packet_id
            && self.source.time_ms <= next.source.time_ms
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Reference {
    pub position: Position,
    pub target: u32,
}

impl Reference {
    pub fn from_binding(e: Evidence) -> Option<Self> {
        let EvidenceValue::Reference(target) = e.value? else {
            return None;
        };
        let position = Position {
            field_row_ordinal: e.row_ordinal,
            source: e.source,
        };
        (target & 1 == 0).then_some(Self { position, target })
    }
}

pub(crate) fn player(class: &str) -> bool {
    vrf_decode::canonical_group(class) == groups::PLAYER
}

pub(crate) fn declared(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    handle: u32,
    name: &str,
    crc: u32,
) -> bool {
    (
        row.handle,
        row.compatible_checksum,
        row.field_name.as_deref(),
    ) == (handle, Some(crc), Some(name))
        && schema.field(&row.group_path, handle) == Some((name, crc))
}

#[derive(Default)]
pub(crate) struct Stream {
    pub branch: Option<String>,
    pub actors: Actors,
    order: RecordOrder,
}

impl Stream {
    #[inline]
    pub fn record(&mut self, rows: ReplayRecords<'_>) -> Option<u64> {
        let first = self.order.record(rows)?;
        if !rows.actors.is_empty() {
            self.actors.observe_all(rows.actors);
        }
        Some(first)
    }

    pub fn covers(&self, fields: u64, actors: u64, packets: u32) -> bool {
        self.order.covers(fields, actors, packets)
    }

    pub fn complete(&self, replay: &ReplaySummary, origin: Origin) -> bool {
        self.branch.as_deref() == Some(projection::branch(replay))
            && self.covers(replay.field_rows, replay.actor_rows, replay.packets)
            && (origin == Origin::FirstWrite
                || (replay.block_verdict() == Verdict::Passed
                    && replay.network.partial_errors == 0
                    && replay.partial_rows == 0))
    }
}
