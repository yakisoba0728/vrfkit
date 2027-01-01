#![forbid(unsafe_code)]

//! A snapshot has its own actor registry, manager population and row ordinals.
use super::{Builder, Error, History, Lifetime, Population, Update};
use crate::checkpoint::{CheckpointVisitor, Key};
use vrf_engine::{
    CheckpointEvent, CheckpointMetadata, CheckpointSummary, ReadError, ReplayRecords,
};

#[derive(Debug, PartialEq)]
pub struct Snapshot {
    pub checkpoint_index: u32,
    pub time_ms: Option<u32>,
    population: History,
}

impl Snapshot {
    pub fn updates(&self) -> &[Update] {
        self.population.updates()
    }
    pub fn entries(&self) -> &[Lifetime] {
        self.population.lifetimes()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Comparison<'a> {
    pub main: &'a Lifetime,
    pub causer_cleared: bool,
    pub current_agrees: bool,
}

impl History {
    pub fn compare(&self, snapshot: &Snapshot, entry: usize) -> Option<Comparison<'_>> {
        let saved = snapshot.entries().get(entry)?;
        let at = saved.first.source;
        let mut hits = self.active_at(at.time_ms).filter(|life| {
            let recipient = life.first.source;
            (recipient.actor_net_guid, recipient.object_net_guid)
                == (at.actor_net_guid, at.object_net_guid)
                && life.values.agrees(saved.values)
        });
        let main = hits.next()?;
        hits.next().is_none().then_some(Comparison {
            main,
            causer_cleared: main.values.causing_actor_net_guid
                != saved.values.causing_actor_net_guid,
            current_agrees: main.values_at(at.time_ms) == Some(saved.values),
        })
    }
}

pub struct SnapshotBuilder {
    key: Key,
    population: Population,
    error: Option<Error>,
}

impl SnapshotBuilder {
    pub fn new(branch: &str, index: u32) -> Result<Self, Error> {
        vrf_decode::measured_version(branch).ok_or(Error::Unsupported)?;
        Ok(Self {
            key: Key::new(index),
            population: Population::default(),
            error: None,
        })
    }

    pub fn observe(
        &mut self,
        checkpoint: &CheckpointMetadata,
        rows: ReplayRecords<'_>,
    ) -> Result<(), Error> {
        sticky!(self, {
            if !self.key.accept(checkpoint) {
                return Err(Error::Incomplete);
            }
            self.population.packet(rows, true)
        })
    }

    pub fn finish(self, summary: &CheckpointSummary) -> Result<Snapshot, Error> {
        if let Some(e) = self.error {
            return Err(e);
        }
        if summary.non_finite_frame_times != 0 {
            return Err(Error::Clock);
        }
        if !self.key.matches(&summary.metadata)
            || !self.population.stream.covers(
                summary.field_rows,
                summary.actor_rows,
                summary.packets,
            )
        {
            return Err(Error::Incomplete);
        }
        let time_ms = summary.frame_time_ms();
        let population = self.population.finish(summary.wire_counts.as_ref())?;
        if time_ms.is_some_and(|t| {
            population
                .updates
                .iter()
                .any(|u| u.position.source.time_ms != t)
        }) {
            return Err(Error::Incomplete);
        }
        Ok(Snapshot {
            checkpoint_index: self.key.index,
            time_ms,
            population,
        })
    }
}

pub fn read_checkpoint(
    branch: &str,
    index: u32,
    reader: impl FnOnce(
        u32,
        vrf_engine::ReadOptions,
        &mut CheckpointVisitor<'_, Error>,
    ) -> std::result::Result<CheckpointSummary, ReadError<Error>>,
) -> Result<(Snapshot, CheckpointSummary), ReadError<Error>> {
    let mut snapshot = SnapshotBuilder::new(branch, index).map_err(ReadError::Consumer)?;
    let summary = reader(index, Builder::default().requirements(), &mut |event| {
        if let CheckpointEvent::Records {
            checkpoint,
            records,
            ..
        } = event
        {
            snapshot.observe(checkpoint, records)?;
        }
        Ok(())
    })?;
    let value = snapshot.finish(&summary).map_err(ReadError::Consumer)?;
    Ok((value, summary))
}
