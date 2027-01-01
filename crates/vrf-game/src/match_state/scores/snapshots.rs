#![forbid(unsafe_code)]

//! Compare saved counters to the surrounding main writes. Each checkpoint
//! validates component ownership against its own declarations and lifetimes.
use super::{
    Counter, Position, Write,
    source::{self, Layout},
};
use crate::{
    checkpoint,
    counters::{Stream, declared, player},
    projection,
};
use std::collections::{BTreeMap, BTreeSet};
use vrf_decode::wire::health::field_int;
use vrf_engine::{
    ByteLimit, CheckpointEvent, CheckpointMode, Decoded, ReadError, ReadOptions, ReplayEvent,
    ReplayReader, ReplayRecords, ReplaySummary,
};
use vrf_records::{CheckpointIdentity, NetGuidRecord};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    pub counter: Counter,
    pub write: Write,
}
impl Reading {
    fn series(self) -> (u32, Option<u32>, Counter) {
        let source = self.write.position.source;
        (source.actor_net_guid, source.object_net_guid, self.counter)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    pub checkpoint_index: u32,
    pub saved: Reading,
    pub prior: Option<Write>,
    pub following: Option<Write>,
}

impl Snapshot {
    pub fn agrees(&self) -> Option<bool> {
        Some(self.prior?.value == self.saved.write.value)
    }
    pub fn next_millisecond(&self) -> bool {
        let saved = self.saved.write;
        self.following.is_some_and(|next| {
            next.value == saved.value
                && saved.position.source.time_ms.checked_add(1)
                    == Some(next.position.source.time_ms)
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    pub main: Vec<Reading>,
    pub snapshots: Vec<Snapshot>,
}

impl History {
    fn compare(main: Vec<Reading>, saved: Vec<(u32, Reading)>) -> Result<Self, Error> {
        let mut index = BTreeMap::new();
        for reading in &main {
            let writes = index
                .entry(reading.series())
                .or_insert_with(Vec::<Write>::new);
            if writes
                .last()
                .is_some_and(|old| !old.position.precedes(reading.write.position))
            {
                return Err(Error::Order);
            }
            writes.push(reading.write);
        }
        let mut seen = BTreeSet::new();
        let mut snapshots = Vec::with_capacity(saved.len());
        for (checkpoint_index, saved) in saved {
            let key = saved.series();
            if !seen.insert((checkpoint_index, key)) {
                return Err(Error::Duplicate { checkpoint_index });
            }
            let writes = index.get(&key).map_or(&[][..], Vec::as_slice);
            let time = saved.write.position.source.time_ms;
            let (before, after) =
                writes.split_at(writes.partition_point(|w| w.position.source.time_ms <= time));
            snapshots.push(Snapshot {
                checkpoint_index,
                saved,
                prior: before.last().copied(),
                following: after.first().copied(),
            });
        }
        Ok(Self { main, snapshots })
    }
    pub fn for_counter(&self, state: u32, counter: Counter) -> impl Iterator<Item = &Snapshot> {
        self.snapshots.iter().filter(move |row| {
            row.saved.counter == counter && row.saved.write.position.source.actor_net_guid == state
        })
    }
    pub fn echoes_after(&self, write: Write, time_ms: u32) -> impl Iterator<Item = &Snapshot> {
        self.snapshots.iter().filter(move |row| {
            row.saved.write.position.source.time_ms > time_ms
                && row.prior == Some(write)
                && row.agrees() == Some(true)
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite main or checkpoint frame time")]
    Clock,
    #[error("unmeasured counter layout")]
    Unsupported,
    #[error("incomplete or inconsistent snapshot observations")]
    Incomplete,
    #[error("unverified counter at row {row} in scope {checkpoint_index:?}")]
    Source {
        checkpoint_index: Option<u32>,
        row: u64,
    },
    #[error("main counter writes are out of order")]
    Order,
    #[error("duplicate counter in snapshot {checkpoint_index}")]
    Duplicate { checkpoint_index: u32 },
}

#[derive(Default)]
struct Population {
    stream: Stream,
    counters: Vec<Reading>,
}

impl Population {
    fn packet(
        &mut self,
        layout: Layout,
        rows: ReplayRecords<'_>,
        checkpoint_index: Option<u32>,
        offset: u64,
    ) -> Result<(), Error> {
        let first = self.stream.record(rows).ok_or(Error::Incomplete)?;
        for (i, field) in rows.fields.iter().enumerate() {
            if field.group_path.as_ref() != source::COUNTERS {
                continue;
            }
            let Some((slot, name, crc)) = layout.property(field) else {
                continue;
            };
            let row = offset
                .checked_add(first + i as u64)
                .ok_or(Error::Incomplete)?;
            let invalid = Error::Source {
                checkpoint_index,
                row,
            };
            if !declared(rows.schema, field, slot, name, crc)
                || !self.stream.actors.class_at(field).is_some_and(player)
                || !field.object_net_guid.is_some_and(|id| {
                    source::owned(rows.schema, field.actor_net_guid, id, source::BASIC)
                })
            {
                return Err(invalid);
            }
            self.counters.push(Reading {
                counter: source::kda(slot).ok_or(invalid)?,
                write: Write {
                    position: Position::new(field, row),
                    value: field_int(field).map_err(|_| invalid)?,
                },
            });
        }
        Ok(())
    }

    fn finish(
        self,
        checkpoint_index: Option<u32>,
        fields: u64,
        actors: u64,
        packets: u32,
        registry: &[NetGuidRecord],
    ) -> Result<Vec<Reading>, Error> {
        if !self.stream.covers(fields, actors, packets) || !projection::ordered_registry(registry) {
            return Err(Error::Incomplete);
        }
        for row in &self.counters {
            let at = row.write.position;
            let owner = at
                .source
                .object_net_guid
                .and_then(|id| registry.binary_search_by_key(&id, |r| r.net_guid).ok())
                .map(|i| &registry[i]);
            if !self.stream.actors.consistent(at.source)
                || !owner.is_some_and(|r| {
                    r.path.as_ref() == source::BASIC
                        && r.outer_net_guid == Some(at.source.actor_net_guid)
                })
            {
                return Err(Error::Source {
                    checkpoint_index,
                    row: at.field_row_ordinal,
                });
            }
        }
        Ok(self.counters)
    }
}

#[derive(Default)]
pub struct Builder {
    main: Population,
    layout: Option<Layout>,
    current: Option<(CheckpointIdentity, Population)>,
    saved: Vec<(u32, Reading)>,
    chunks: u64,
    fields: u64,
    actors: u64,
    error: Option<Error>,
}
sink!(Builder, History, Error);

impl Builder {
    pub fn requirements(&self) -> ReadOptions {
        crate::counts_only().with_checkpoints(CheckpointMode::Include)
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, self.accept(event))
    }

    fn accept(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        if let Some(branch) =
            projection::enter(&mut self.main.stream.branch, event, Error::Incomplete)?
        {
            self.layout = Some(Layout::new(branch).ok_or(Error::Unsupported)?);
            return Ok(());
        }
        let layout = self.layout.ok_or(Error::Incomplete)?;
        match event {
            ReplayEvent::Records(rows) if self.current.is_none() => {
                self.main.packet(layout, *rows, None, 0)
            }
            ReplayEvent::ContainerEvent(_) if self.current.is_none() => Ok(()),
            ReplayEvent::Checkpoint(CheckpointEvent::Metadata(metadata)) => {
                let id = &metadata.identity;
                if self.current.is_some()
                    || u64::from(id.checkpoint_index) != self.chunks
                    || id.checkpoint_id.is_empty()
                {
                    return Err(Error::Incomplete);
                }
                self.current = Some((id.clone(), Population::default()));
                Ok(())
            }
            ReplayEvent::Checkpoint(event) => self.checkpoint(layout, event),
            _ => Err(Error::Incomplete),
        }
    }

    fn checkpoint(&mut self, layout: Layout, event: &CheckpointEvent<'_>) -> Result<(), Error> {
        let (id, population) = self.current.as_mut().ok_or(Error::Incomplete)?;
        if checkpoint::identity(event) != id {
            return Err(Error::Incomplete);
        }
        let index = id.checkpoint_index;
        match event {
            CheckpointEvent::Records { records, .. } => {
                population.packet(layout, *records, Some(index), self.fields)?
            }
            CheckpointEvent::Summary(summary) => {
                if summary.non_finite_frame_times != 0 {
                    return Err(Error::Clock);
                }
                let completed = self.current.take().ok_or(Error::Incomplete)?.1;
                let rows = completed.finish(
                    Some(index),
                    summary.field_rows,
                    summary.actor_rows,
                    summary.packets,
                    &summary.net_guids,
                )?;
                self.saved.extend(rows.into_iter().map(|r| (index, r)));
                self.fields = self
                    .fields
                    .checked_add(summary.field_rows)
                    .ok_or(Error::Incomplete)?;
                self.actors = self
                    .actors
                    .checked_add(summary.actor_rows)
                    .ok_or(Error::Incomplete)?;
                self.chunks += 1;
            }
            _ => {}
        }
        Ok(())
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        let saved = &replay.checkpoints;
        if self.current.is_some()
            || self.main.stream.branch.as_deref() != Some(projection::branch(replay))
            || (self.chunks, self.fields, self.actors)
                != (saved.chunks, saved.field_rows, saved.actor_rows)
        {
            return Err(Error::Incomplete);
        }
        let main = self.main.finish(
            None,
            replay.field_rows,
            replay.actor_rows,
            replay.packets,
            &replay.net_guids,
        )?;
        History::compare(main, self.saved)
    }
}

pub fn read(data: &[u8]) -> Result<Decoded<History>, ReadError<Error>> {
    let builder = Builder::default();
    ReplayReader::new(builder.requirements()).project(data, builder)
}
pub fn read_bounded<R: std::io::Read + ?Sized>(
    input: &mut R,
    max_input_bytes: usize,
) -> Result<Decoded<History>, ReadError<Error>> {
    let builder = Builder::default();
    ReplayReader::new(builder.requirements()).project_bounded(
        input,
        ByteLimit(max_input_bytes),
        builder,
    )
}
#[cfg(not(target_arch = "wasm32"))]
pub fn read_path(path: impl AsRef<std::path::Path>) -> Result<Decoded<History>, ReadError<Error>> {
    let builder = Builder::default();
    crate::paths::project(ReplayReader::new(builder.requirements()), path, builder)
}
