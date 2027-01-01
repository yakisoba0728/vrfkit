#![forbid(unsafe_code)]

//! One main stream and an independent actor registry per checkpoint. Positions
//! use the engine's two physical field sequences, never a merged timeline.

use super::Coverage;
use crate::{actors::Actors, checkpoint, counters::Stream, projection};
use std::ops::Range;
use vrf_data::Scope;
use vrf_decode::wire::reflection::{self, Decoder};
use vrf_engine::{
    CheckpointEvent, CheckpointMetadata, CheckpointSummary, Counts, ReadError, ReadOptions,
    ReplayEvent, ReplayRecords, ReplaySummary, Route, Routes,
};
use vrf_records::{CheckpointBlockRecord, CheckpointIdentity, FieldRecord};

pub use crate::counters::Position;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("unmeasured replay branch")]
    Unsupported,
    #[error("incomplete, mixed or unordered replay streams")]
    Incomplete,
    #[error("non-finite main or checkpoint frame time")]
    Clock,
    #[error("required wire observations were not captured")]
    MissingWire,
}

/// A selected candidate was present but could not be verified. An omitted
/// property produces no observation, even when its default might be zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    Receiver,
    Declaration,
    Scope,
    Payload,
    Wire,
}

impl From<reflection::Error> for Refusal {
    fn from(error: reflection::Error) -> Self {
        match error {
            reflection::Error::Scope => Self::Scope,
            reflection::Error::Declaration => Self::Declaration,
            _ => Self::Payload,
        }
    }
}

/// Physical checkpoint and block ordinals, independent of the main stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CheckpointPosition {
    pub checkpoint_index: u32,
    pub block_index: u32,
}

/// A physical parent field or the first row of a complete call.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Observation<T> {
    pub position: Position,
    /// None only for main observations.
    pub checkpoint: Option<CheckpointPosition>,
    /// Public property or method name, available even on a refusal.
    pub field: &'static str,
    pub value: Result<T, Refusal>,
}

/// Only the transmitted zero-based indices are present. Capacity is the
/// declared array length, including any unwritten entries.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Array<T> {
    pub capacity: u32,
    pub edits: Vec<(u32, T)>,
}

/// One independently decoded checkpoint, including empty snapshots. Its
/// envelope clocks are distinct from field receipt times and elapsed words.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Snapshot<T> {
    pub checkpoint_index: u32,
    pub time_ms: u32,
    pub end_time_ms: u32,
    /// Single decoded frame time, when present and unambiguous.
    pub frame_time_ms: Option<u32>,
    /// Half-open range in the checkpoint field sequence. Indexed reads
    /// start at zero, full traversals accumulate across snapshots.
    pub fields: Range<u64>,
    pub observations: Vec<Observation<T>>,
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct History<T> {
    pub main: Vec<Observation<T>>,
    pub checkpoints: Vec<Snapshot<T>>,
}

impl<T> History<T> {
    pub fn checkpoint(&self, index: u32) -> Option<&Snapshot<T>> {
        self.checkpoints.get(index as usize)
    }
}

pub(crate) struct Packet<'a> {
    pub rows: ReplayRecords<'a>,
    pub actors: &'a Actors,
    pub decoder: Decoder,
    pub scope: Scope,
}

impl Packet<'_> {
    pub fn actor(&self, row: &FieldRecord, class: &str) -> Result<(), Refusal> {
        if row.object_net_guid.is_some() || self.actors.class_at(row) != Some(class) {
            return Err(Refusal::Receiver);
        }
        Ok(())
    }

    pub fn component(&self, row: &FieldRecord, name: &str) -> Result<(), Refusal> {
        let actor = row.actor_net_guid;
        let object = row.object_net_guid.ok_or(Refusal::Receiver)?;
        if actor == 0
            || object == 0
            || actor == object
            || (actor ^ object) & 1 != 0
            || self.rows.schema.guid(object) != Some((name, Some(actor)))
        {
            return Err(Refusal::Receiver);
        }
        Ok(())
    }

    pub fn scalar(&self, row: &FieldRecord) -> Result<reflection::ScalarUpdate, Refusal> {
        Ok(self
            .decoder
            .scalar(self.rows.schema, row, self.scope)
            .ok_or(Refusal::Declaration)??)
    }

    pub fn array(&self, row: &FieldRecord) -> Result<reflection::ArrayUpdate, Refusal> {
        Ok(self
            .decoder
            .array(self.rows.schema, row, self.scope)
            .ok_or(Refusal::Declaration)??)
    }
}

pub(crate) trait Extract: Sized {
    const ROUTES: &'static [Route] = &[];

    fn field(packet: &Packet<'_>, index: usize) -> Option<(&'static str, Result<Self, Refusal>)>;
}

struct Population<T> {
    stream: Stream,
    wire: Option<Counts>,
    observations: Vec<Observation<T>>,
}

impl<T: Extract> Default for Population<T> {
    fn default() -> Self {
        Self {
            stream: Stream::default(),
            wire: (!T::ROUTES.is_empty()).then(|| Counts::new(Routes::only(T::ROUTES))),
            observations: Vec::new(),
        }
    }
}

impl<T: Extract> Population<T> {
    fn packet(
        &mut self,
        rows: ReplayRecords<'_>,
        decoder: Decoder,
        scope: Scope,
        offset: u64,
    ) -> Result<u64, Error> {
        let first = self.stream.record(rows).ok_or(Error::Incomplete)?;
        let base = offset.checked_add(first).ok_or(Error::Incomplete)?;
        if let Some(counts) = &mut self.wire {
            if !T::ROUTES.iter().all(|&r| rows.wire_routes.contains(r)) {
                return Err(Error::MissingWire);
            }
            let mut end = 0;
            for item in rows.wire_values.ok_or(Error::MissingWire)? {
                let source = item.source(rows.fields).ok_or(Error::Incomplete)?;
                if item.fields.start < end || source.is_empty() {
                    return Err(Error::Incomplete);
                }
                end = item.fields.end;
                if counts.routes.contains(item.route) {
                    counts.get_mut(item.route).observe(source, &item.value);
                }
            }
        }
        let packet = Packet {
            rows,
            actors: &self.stream.actors,
            decoder,
            scope,
        };
        for (i, row) in rows.fields.iter().enumerate() {
            if let Some((field, value)) = T::field(&packet, i) {
                let ordinal = base.checked_add(i as u64).ok_or(Error::Incomplete)?;
                self.observations.push(Observation {
                    position: Position::new(row, ordinal),
                    checkpoint: None,
                    field,
                    value,
                });
            }
        }
        Ok(base)
    }

    fn check(
        &self,
        fields: u64,
        actors: u64,
        packets: u32,
        counts: Option<&Counts>,
    ) -> Result<(), Error> {
        if !self.stream.covers(fields, actors, packets) {
            return Err(Error::Incomplete);
        }
        if let Some(observed) = &self.wire {
            let counts = counts.ok_or(Error::MissingWire)?;
            for &route in T::ROUTES {
                if !counts.routes.contains(route) {
                    return Err(Error::MissingWire);
                }
                if observed.get(route) != counts.get(route) {
                    return Err(Error::Incomplete);
                }
            }
        }
        Ok(())
    }
}

struct Active<T> {
    key: CheckpointIdentity,
    time: (u32, u32),
    data: Population<T>,
    blocks: u64,
    ended: bool,
}

impl<T: Extract> Active<T> {
    fn start(meta: &CheckpointMetadata, index: u32) -> Result<Self, Error> {
        if meta.identity.checkpoint_id.is_empty() || meta.identity.checkpoint_index != index {
            return Err(Error::Incomplete);
        }
        Ok(Self {
            key: meta.identity.clone(),
            time: (meta.time1, meta.time2),
            data: Population::default(),
            blocks: 0,
            ended: false,
        })
    }

    fn check(&self, meta: &CheckpointMetadata) -> Result<(), Error> {
        if self.key != meta.identity || self.time != (meta.time1, meta.time2) {
            return Err(Error::Incomplete);
        }
        Ok(())
    }

    fn records(
        &mut self,
        rows: ReplayRecords<'_>,
        decoder: Decoder,
        offset: u64,
        blocks: &[CheckpointBlockRecord],
    ) -> Result<(), Error> {
        let first = self.data.observations.len();
        let mut next = self.data.packet(rows, decoder, Scope::Checkpoint, offset)?;
        let end = next
            .checked_add(rows.fields.len() as u64)
            .ok_or(Error::Incomplete)?;
        let mut selected = &mut self.data.observations[first..];
        for block in blocks {
            if block.checkpoint != self.key
                || u64::from(block.block_index) != self.blocks
                || block.field_row_start != next
            {
                return Err(Error::Incomplete);
            }
            self.blocks += 1;
            next = next
                .checked_add(u64::from(block.field_row_count))
                .ok_or(Error::Incomplete)?;
            while let Some(item) = selected.first_mut() {
                if item.position.field_row_ordinal >= next {
                    break;
                }
                let source = item.position.source;
                if source.time_ms != block.time_ms
                    || source.packet_id != block.packet_id
                    || source.channel_index != block.channel_index
                    || source.actor_net_guid != block.actor_net_guid
                    || source.object_net_guid != block.object_net_guid
                {
                    return Err(Error::Incomplete);
                }
                item.checkpoint = Some(CheckpointPosition {
                    checkpoint_index: self.key.checkpoint_index,
                    block_index: block.block_index,
                });
                selected = &mut selected[1..];
            }
        }
        if end != next || !selected.is_empty() {
            return Err(Error::Incomplete);
        }
        Ok(())
    }

    fn validate(&self, end: &CheckpointSummary) -> Result<(), Error> {
        self.check(&end.metadata)?;
        if end.non_finite_frame_times != 0 {
            return Err(Error::Clock);
        }
        if self.blocks != end.block_rows {
            return Err(Error::Incomplete);
        }
        self.data.check(
            end.field_rows,
            end.actor_rows,
            end.packets,
            end.wire_counts.as_ref(),
        )
    }

    fn snapshot(self, start: u64, end: &CheckpointSummary) -> Result<Snapshot<T>, Error> {
        let stop = start.checked_add(end.field_rows).ok_or(Error::Incomplete)?;
        Ok(Snapshot {
            checkpoint_index: self.key.checkpoint_index,
            time_ms: self.time.0,
            end_time_ms: self.time.1,
            frame_time_ms: end.frame_time_ms(),
            fields: start..stop,
            observations: self.data.observations,
        })
    }
}

pub(crate) struct Capture<T> {
    coverage: Coverage,
    main: Population<T>,
    decoder: Option<Decoder>,
    current: Option<Active<T>>,
    snapshots: Vec<Snapshot<T>>,
    fields: u64,
    actors: u64,
    packets: u64,
    blocks: u64,
    error: Option<Error>,
}

impl<T: Extract> Default for Capture<T> {
    fn default() -> Self {
        Self {
            coverage: Coverage::default(),
            main: Population::default(),
            decoder: None,
            current: None,
            snapshots: Vec::new(),
            fields: 0,
            actors: 0,
            packets: 0,
            blocks: 0,
            error: None,
        }
    }
}

impl<T: Extract> Capture<T> {
    pub fn main_only() -> Self {
        Self {
            coverage: Coverage::MainOnly,
            ..Self::default()
        }
    }

    pub fn requirements(&self) -> ReadOptions {
        crate::counts_only()
            .with_checkpoints(self.coverage.mode())
            .with_routes(Routes::only(T::ROUTES))
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, self.accept(event))
    }

    fn accept(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        if let Some(branch) =
            projection::enter(&mut self.main.stream.branch, event, Error::Incomplete)?
        {
            self.decoder = Some(Decoder::for_branch(branch).ok_or(Error::Unsupported)?);
            return Ok(());
        }
        let decoder = self.decoder.ok_or(Error::Incomplete)?;
        match event {
            ReplayEvent::Records(rows) if self.current.is_none() => {
                self.main.packet(*rows, decoder, Scope::Main, 0).map(|_| ())
            }
            ReplayEvent::ContainerEvent(_) if self.current.is_none() => Ok(()),
            ReplayEvent::Checkpoint(part) if self.coverage == Coverage::WithSnapshots => {
                let index = u32::try_from(self.snapshots.len()).map_err(|_| Error::Incomplete)?;
                self.part(part, decoder, index)?;
                if let CheckpointEvent::Summary(end) = part {
                    let active = self.current.take().ok_or(Error::Incomplete)?;
                    let snapshot = active.snapshot(self.fields, end)?;
                    self.fields = snapshot.fields.end;
                    self.blocks = self
                        .blocks
                        .checked_add(end.block_rows)
                        .ok_or(Error::Incomplete)?;
                    self.actors = self
                        .actors
                        .checked_add(end.actor_rows)
                        .ok_or(Error::Incomplete)?;
                    self.packets = self
                        .packets
                        .checked_add(u64::from(end.packets))
                        .ok_or(Error::Incomplete)?;
                    self.snapshots.push(snapshot);
                }
                Ok(())
            }
            _ => Err(Error::Incomplete),
        }
    }

    fn part(
        &mut self,
        part: &CheckpointEvent<'_>,
        decoder: Decoder,
        index: u32,
    ) -> Result<(), Error> {
        if let CheckpointEvent::Metadata(meta) = part {
            if self.current.is_some() {
                return Err(Error::Incomplete);
            }
            self.current = Some(Active::start(meta, index)?);
            return Ok(());
        }
        let active = self.current.as_mut().ok_or(Error::Incomplete)?;
        if active.ended || &active.key != checkpoint::identity(part) {
            return Err(Error::Incomplete);
        }
        match part {
            CheckpointEvent::Records {
                checkpoint,
                records,
                blocks,
            } => {
                active.check(checkpoint)?;
                active.records(*records, decoder, self.fields, blocks)?;
            }
            CheckpointEvent::Summary(end) => {
                active.validate(end)?;
                active.ended = true;
            }
            _ => {}
        }
        Ok(())
    }

    pub fn indexed(
        branch: &str,
        index: u32,
        reader: impl FnOnce(
            u32,
            ReadOptions,
            &mut checkpoint::CheckpointVisitor<'_, Error>,
        ) -> Result<CheckpointSummary, ReadError<Error>>,
    ) -> Result<(Snapshot<T>, CheckpointSummary), ReadError<Error>> {
        let decoder = Decoder::for_branch(branch).ok_or(ReadError::Consumer(Error::Unsupported))?;
        let mut capture = Self::default();
        let end = reader(index, capture.requirements(), &mut |part| {
            sticky!(capture, capture.part(&part, decoder, index))
        })?;
        if let Some(error) = capture.error {
            return Err(ReadError::Consumer(error));
        }
        let active = capture
            .current
            .ok_or(ReadError::Consumer(Error::Incomplete))?;
        active.validate(&end).map_err(ReadError::Consumer)?;
        let snapshot = active.snapshot(0, &end).map_err(ReadError::Consumer)?;
        Ok((snapshot, end))
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<History<T>, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        let totals = &replay.checkpoints;
        if self.current.is_some()
            || !self.coverage.complete(replay)
            || self.main.stream.branch.as_deref() != Some(projection::branch(replay))
            || self.snapshots.len() as u64 != totals.chunks
            || self.blocks != totals.block_rows
            || (self.fields, self.actors, self.packets)
                != (totals.field_rows, totals.actor_rows, totals.packets)
        {
            return Err(Error::Incomplete);
        }
        self.main.check(
            replay.field_rows,
            replay.actor_rows,
            replay.packets,
            replay.wire_counts.as_ref(),
        )?;
        Ok(History {
            main: self.main.observations,
            checkpoints: self.snapshots,
        })
    }
}

// Like history!, with checkpoints required on both the slice and path routes.
macro_rules! reader {
    () => {
        pub use capture::{Array, CheckpointPosition, Error, Position, Refusal};
        pub type History = capture::History<Value>;
        pub type Observation = capture::Observation<Value>;
        pub type Snapshot = capture::Snapshot<Value>;

        #[derive(Default)]
        pub struct Builder(capture::Capture<Value>);
        sink!(Builder, History, Error);

        impl Builder {
            pub(crate) fn main_only() -> Self {
                Self(capture::Capture::main_only())
            }

            pub fn requirements(&self) -> vrf_engine::ReadOptions {
                self.0.requirements()
            }
            pub fn observe(&mut self, event: &vrf_engine::ReplayEvent<'_>) -> Result<(), Error> {
                self.0.observe(event)
            }
            pub fn finish(self, replay: &vrf_engine::ReplaySummary) -> Result<History, Error> {
                self.0.finish(replay)
            }
        }

        pub fn read(
            data: &[u8],
        ) -> Result<vrf_engine::Decoded<History>, vrf_engine::ReadError<Error>> {
            let builder = Builder::default();
            vrf_engine::ReplayReader::new(builder.requirements()).project(data, builder)
        }

        /// Decode one independent snapshot with local field ordinals. Supply
        /// `|i, opts, visit| file.read(i, opts, visit)` for an indexed reader.
        /// The accompanying engine summary contains private replay data.
        pub fn read_checkpoint(
            branch: &str,
            index: u32,
            reader: impl FnOnce(
                u32,
                vrf_engine::ReadOptions,
                &mut crate::CheckpointVisitor<'_, Error>,
            )
                -> Result<vrf_engine::CheckpointSummary, vrf_engine::ReadError<Error>>,
        ) -> Result<(Snapshot, vrf_engine::CheckpointSummary), vrf_engine::ReadError<Error>> {
            capture::Capture::<Value>::indexed(branch, index, reader)
        }

        #[cfg(not(target_arch = "wasm32"))]
        pub fn read_path(
            path: impl AsRef<std::path::Path>,
        ) -> Result<vrf_engine::Decoded<History>, vrf_engine::ReadError<Error>> {
            let builder = Builder::default();
            crate::paths::project(
                vrf_engine::ReplayReader::new(builder.requirements()),
                path,
                builder,
            )
        }
    };
}
pub(crate) use reader;
