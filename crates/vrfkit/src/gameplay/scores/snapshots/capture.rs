//! Scope-local validation before saving a counter for comparison.

use super::{Counter, Error, History, Position, Reading, Write};
use crate::gameplay::{
    check_clock,
    counters::{Stream, declared, player},
    ordered_registry,
    scores::source::{COUNTERS, Layout, owned},
};
use crate::wire::health::field_int;
use crate::{
    CheckpointEvent, CheckpointIdentity, NetGuidRecord, ReplayEvent, ReplayRecords, ReplaySummary,
};

const COMPONENT: &str = "BasicCombatStatsComponent";

#[derive(Default)]
struct Population {
    stream: Stream,
    rows: Vec<Reading>,
}

impl Population {
    fn observe(
        &mut self,
        layout: &Layout,
        batch: ReplayRecords<'_>,
        checkpoint_index: Option<u32>,
        offset: u64,
    ) -> Result<(), Error> {
        let start = self.stream.record(batch).ok_or(Error::Incomplete)?;
        for (i, f) in batch.fields.iter().enumerate() {
            if f.group_path.as_ref() != COUNTERS {
                continue;
            }
            let name = f.field_name.as_deref().unwrap_or_default();
            let Some((slot, field, crc)) = layout.property(f, name) else {
                continue;
            };
            let row = offset
                .checked_add(start + i as u64)
                .ok_or(Error::Incomplete)?;
            let invalid = Error::Source {
                checkpoint_index,
                row,
            };
            let counter = match slot {
                2 => Counter::Kills,
                3 => Counter::Deaths,
                4 => Counter::Assists,
                _ => return Err(invalid),
            };
            if !declared(batch.schema, f, slot, field, crc)
                || !self.stream.actors.class_at(f).is_some_and(player)
                || !f
                    .object_net_guid
                    .is_some_and(|id| owned(batch.schema, f.actor_net_guid, id, COMPONENT))
            {
                return Err(invalid);
            }
            self.rows.push(Reading {
                counter,
                write: Write {
                    position: Position::new(f, row),
                    value: field_int(f).map_err(|_| invalid)?,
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
        if !self.stream.covers(fields, actors, packets) || !ordered_registry(registry) {
            return Err(Error::Incomplete);
        }
        for reading in &self.rows {
            let Position {
                field_row_ordinal: row,
                source,
            } = reading.write.position;
            let binding = source
                .object_net_guid
                .and_then(|id| registry.binary_search_by_key(&id, |g| g.net_guid).ok())
                .map(|i| &registry[i]);
            if !self.stream.actors.consistent(source)
                || !binding.is_some_and(|g| {
                    g.path.as_ref() == COMPONENT && g.outer_net_guid == Some(source.actor_net_guid)
                })
            {
                return Err(Error::Source {
                    checkpoint_index,
                    row,
                });
            }
        }
        Ok(self.rows)
    }
}

/// Supply every callback once with [`crate::ReadOptions::with_checkpoints`]
/// enabled. No optional wire routes are needed. With checkpoints disabled
/// only main writes are available.
#[derive(Default)]
pub struct Builder {
    layout: Option<Layout>,
    main: Population,
    current: Option<(CheckpointIdentity, Population)>,
    saved: Vec<(u32, Reading)>,
    chunks: u64,
    fields: u64,
    actors: u64,
    error: Option<Error>,
}

impl Builder {
    /// Record one event. The first refusal remains sticky through finish.
    ///
    /// # Errors
    /// Returns the first unsupported, incomplete or malformed source.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        checked_observation!(self, self.add(event))
    }

    fn add(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        match (&self.layout, event) {
            (None, ReplayEvent::Metadata(metadata)) => {
                let branch = &metadata.header.replay_version.branch;
                self.layout = Some(Layout::new(branch).ok_or(Error::Unsupported)?);
                self.main.stream.branch = Some(branch.clone());
                Ok(())
            }
            (Some(layout), ReplayEvent::Records(batch)) if self.current.is_none() => {
                self.main.observe(layout, *batch, None, 0)
            }
            (Some(_), ReplayEvent::ContainerEvent(_)) if self.current.is_none() => Ok(()),
            (Some(_), ReplayEvent::Checkpoint(CheckpointEvent::Metadata(metadata))) => {
                let identity = &metadata.identity;
                if self.current.is_some()
                    || u64::from(identity.checkpoint_index) != self.chunks
                    || identity.checkpoint_id.is_empty()
                {
                    return Err(Error::Incomplete);
                }
                self.current = Some((identity.clone(), Population::default()));
                Ok(())
            }
            (Some(_), ReplayEvent::Checkpoint(event)) => self.checkpoint(event),
            _ => Err(Error::Incomplete),
        }
    }

    fn checkpoint(&mut self, event: &CheckpointEvent<'_>) -> Result<(), Error> {
        let (identity, current) = self.current.as_mut().ok_or(Error::Incomplete)?;
        let source = match event {
            CheckpointEvent::GuidEntry(row) => &row.checkpoint,
            CheckpointEvent::ExportGroup(row) => &row.checkpoint,
            CheckpointEvent::ExportField(row) => &row.checkpoint,
            CheckpointEvent::Records { checkpoint, .. } => &checkpoint.identity,
            CheckpointEvent::Summary(end) => &end.metadata.identity,
            _ => return Err(Error::Incomplete),
        };
        let index = identity.checkpoint_index;
        if source.checkpoint_index != index || source.checkpoint_id != identity.checkpoint_id {
            return Err(Error::Incomplete);
        }
        match event {
            CheckpointEvent::Records { records, .. } => {
                current.observe(
                    self.layout.as_ref().ok_or(Error::Incomplete)?,
                    *records,
                    Some(index),
                    self.fields,
                )?;
            }
            CheckpointEvent::Summary(end) => {
                check_clock(None, end.non_finite_frame_times, Error::Clock)?;
                let (_, population) = self.current.take().ok_or(Error::Incomplete)?;
                let rows = population.finish(
                    Some(index),
                    end.field_rows,
                    end.actor_rows,
                    end.packets,
                    &end.net_guids,
                )?;
                self.saved.extend(rows.into_iter().map(|row| (index, row)));
                self.fields = self
                    .fields
                    .checked_add(end.field_rows)
                    .ok_or(Error::Incomplete)?;
                self.actors = self
                    .actors
                    .checked_add(end.actor_rows)
                    .ok_or(Error::Incomplete)?;
                self.chunks += 1;
            }
            _ => {}
        }
        Ok(())
    }

    /// Use the matching summary only after a successful read.
    ///
    /// # Errors
    /// Refuses incomplete reads, clock regressions, conflicting registries
    /// and duplicate saved counters in one snapshot.
    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        check_clock(self.error, replay.non_finite_frame_times, Error::Clock)?;
        if self.current.is_some()
            || self.main.stream.branch.as_ref()
                != Some(&replay.metadata.header.replay_version.branch)
            || self.chunks != replay.checkpoints.chunks
            || self.fields != replay.checkpoints.field_rows
            || self.actors != replay.checkpoints.actor_rows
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
