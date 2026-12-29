#![forbid(unsafe_code)]

use crate::{CheckpointMetadata, CheckpointSummary, ReplaySummary};
use vrf_container::{EventChunk, Preamble};
use vrf_decode::{Observation, Routes};
use vrf_records::{
    ActorRecord, CheckpointBlockRecord, CheckpointExportFieldRecord, CheckpointExportGroupRecord,
    CheckpointGuidEntryRecord, FieldRecord, MovementProvenance, MovementRecord, MovementWire,
    PacketSchema, PartialRecord,
};

/// A synchronous consumer. An error stops all further notifications and is
/// returned unchanged, including when the current frame later fails to parse.
pub trait ReplayVisitor {
    type Error;
    fn visit(&mut self, event: ReplayEvent<'_>) -> Result<(), Self::Error>;
}

impl<F, E> ReplayVisitor for F
where
    F: for<'a> FnMut(ReplayEvent<'a>) -> Result<(), E>,
{
    type Error = E;

    fn visit(&mut self, event: ReplayEvent<'_>) -> Result<(), E> {
        self(event)
    }
}

/// A projection that may consume its own retained state once traversal succeeds.
pub trait RecordSink: ReplayVisitor {
    type Output;
    fn finish(self, summary: &ReplaySummary) -> Result<Self::Output, Self::Error>;
}

#[derive(Debug)]
pub struct Decoded<T> {
    pub value: T,
    pub summary: ReplaySummary,
}

/// The metadata is followed by native events, main packet batches and optional
/// snapshots. An unfinished main partial is delivered after the last chunk.
#[derive(Debug)]
pub enum ReplayEvent<'a> {
    Metadata(&'a Preamble),
    ContainerEvent(EventChunk<'a>),
    Records(ReplayRecords<'a>),
    Checkpoint(CheckpointEvent<'a>),
}

/// Declaration order and empty block boundaries are observable. Every
/// completed snapshot has one metadata notification and one final summary.
#[derive(Debug)]
pub enum CheckpointEvent<'a> {
    Metadata(&'a CheckpointMetadata),
    GuidEntry(&'a CheckpointGuidEntryRecord),
    ExportGroup(&'a CheckpointExportGroupRecord),
    ExportField(&'a CheckpointExportFieldRecord),
    Records {
        checkpoint: &'a CheckpointMetadata,
        records: ReplayRecords<'a>,
        /// Field offsets are cumulative for a traversal and local for a seek.
        blocks: &'a [CheckpointBlockRecord],
    },
    Summary(&'a CheckpointSummary),
}

/// One packet, or the final drain of rejected partials. The schema is the live
/// registry after *all* exports in the packet. The borrowed slices expire on
/// return. A row can be cloned to detach its original declaration and payload.
#[derive(Clone, Copy, Debug)]
pub struct ReplayRecords<'a> {
    pub schema: PacketSchema<'a>,
    pub fields: &'a [FieldRecord],
    pub wire_routes: Routes,
    /// None for disabled capture, Some(empty) for enabled capture with no hits.
    pub wire_values: Option<&'a [Observation]>,
    /// Includes moves omitted by Counts and all valid prefixes of failed RPCs.
    pub movement_count: u64,
    pub movement: &'a [MovementRecord],
    pub movement_provenance: &'a [MovementProvenance],
    /// Present only in RowsWithWire, in the same order as the movement rows.
    pub movement_wire: Option<&'a [MovementWire]>,
    pub actors: &'a [ActorRecord],
    pub partials: &'a [PartialRecord],
}

impl Default for ReplayRecords<'_> {
    fn default() -> Self {
        Self {
            schema: PacketSchema::empty(),
            fields: &[],
            wire_routes: Routes::NONE,
            wire_values: None,
            movement_count: 0,
            movement: &[],
            movement_provenance: &[],
            movement_wire: None,
            actors: &[],
            partials: &[],
        }
    }
}

impl<'a> ReplayRecords<'a> {
    /// Resolve the physical field index to a companion, including refusals.
    pub fn wire_at(self, field_index: usize) -> Option<&'a Observation> {
        let observations = self.wire_values?;
        let first = observations.partition_point(|item| item.fields.end <= field_index);
        observations
            .get(first)
            .filter(|item| item.fields.contains(&field_index))
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
            && self.actors.is_empty()
            && self.movement_count == 0
            && self.partials.is_empty()
    }
}

/// A consumer's optional check for missing, repeated or mixed packet batches.
/// Track each stream separately. Packets without fields or actors can be absent.
#[derive(Debug, Default)]
pub struct RecordOrder {
    pub fields: u64,
    pub actors: u64,
    last: Option<u32>,
}

impl RecordOrder {
    /// The starting field offset, or None for inconsistent packet identities.
    pub fn record(&mut self, records: ReplayRecords<'_>) -> Option<u64> {
        let mut ids = records
            .fields
            .iter()
            .map(|row| row.packet_id)
            .chain(records.actors.iter().map(|row| row.packet_id));
        let packet = ids.next();
        if let Some(id) = packet {
            if self.last.is_some_and(|prev| prev >= id) || ids.any(|other| other != id) {
                return None;
            }
        }
        let start = self.fields;
        let fields = start.checked_add(records.fields.len() as u64)?;
        self.actors = self.actors.checked_add(records.actors.len() as u64)?;
        self.fields = fields;
        self.last = packet.or(self.last);
        Some(start)
    }

    pub fn covers(&self, fields: u64, actors: u64, packets: u32) -> bool {
        (fields, actors) == (self.fields, self.actors) && self.last.is_none_or(|id| id < packets)
    }
}
