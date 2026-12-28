use super::{Error, History, Lifetime, Population, Update, options};
use crate::{
    CheckpointEvent, CheckpointMetadata, CheckpointReader, CheckpointSummary, ReadError,
    ReplayRecords,
};
use std::sync::Arc;

/// Independent checkpoint arrays, including empty lists. No ID, causer
/// or clock is copied from the main stream.
#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub struct Snapshot {
    pub checkpoint_index: u32,
    /// Decoded common frame time, absent for an empty or multi-time snapshot.
    pub time_ms: Option<u32>,
    population: History,
}

impl Snapshot {
    #[must_use]
    pub fn updates(&self) -> &[Update] {
        self.population.updates()
    }

    /// Entries present in this snapshot only. First and last refer to
    /// the same checkpoint-local observation.
    #[must_use]
    pub fn entries(&self) -> &[Lifetime] {
        self.population.lifetimes()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Comparison<'a> {
    pub main: &'a Lifetime,
    /// The snapshot records zero in place of the original nonzero causer.
    pub causer_cleared: bool,
    /// All saved values agree with the current state through the saved time.
    pub current_agrees: bool,
}

impl History {
    /// Compare one entry with active main intervals from the same replay.
    /// Match the actor, component and original values, allowing a cleared
    /// causer. Check `current_agrees` for equality at the saved millisecond.
    #[must_use]
    pub fn compare(&self, snapshot: &Snapshot, entry: usize) -> Option<Comparison<'_>> {
        let saved = snapshot.entries().get(entry)?;
        let at = saved.first.source;
        let mut candidates = self.active_at(at.time_ms).filter(|e| {
            let source = e.first.source;
            source.actor_net_guid == at.actor_net_guid
                && source.object_net_guid == at.object_net_guid
                && e.values.same_or_cleared(saved.values)
        });
        let main = candidates.next()?;
        candidates.next().is_none().then_some(Comparison {
            main,
            current_agrees: main.values_at(at.time_ms) == Some(saved.values),
            causer_cleared: main.values.causing_actor_net_guid
                != saved.values.causing_actor_net_guid,
        })
    }
}

/// Supply every records batch for one index, using [`super::Builder::WIRE_ROUTES`].
pub struct SnapshotBuilder {
    index: u32,
    id: Option<Arc<str>>,
    population: Population,
    error: Option<Error>,
}

impl SnapshotBuilder {
    pub fn new(branch: &str, index: u32) -> Result<Self, Error> {
        vrf_decode::measured_version(branch).ok_or(Error::Unsupported)?;
        Ok(Self {
            index,
            id: None,
            population: Population::default(),
            error: None,
        })
    }

    fn matches(&self, checkpoint: &CheckpointMetadata) -> bool {
        checkpoint.identity.checkpoint_index == self.index
            && self
                .id
                .as_ref()
                .is_none_or(|id| *id == checkpoint.identity.checkpoint_id)
    }

    pub fn observe(
        &mut self,
        checkpoint: &CheckpointMetadata,
        batch: ReplayRecords<'_>,
    ) -> Result<(), Error> {
        checked_observation!(
            self,
            if self.matches(checkpoint) {
                self.id
                    .get_or_insert_with(|| checkpoint.identity.checkpoint_id.clone());
                self.population.records(batch, true)
            } else {
                Err(Error::Incomplete)
            }
        )
    }

    pub fn finish(self, summary: &CheckpointSummary) -> Result<Snapshot, Error> {
        super::super::check_clock(self.error, summary.non_finite_frame_times, Error::Clock)?;
        if !self.matches(&summary.metadata)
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
            checkpoint_index: self.index,
            time_ms,
            population,
        })
    }
}

/// Read an isolated indexed checkpoint without decoding the main stream.
pub fn read_checkpoint(
    file: &mut CheckpointReader,
    index: u32,
) -> Result<(Snapshot, CheckpointSummary), ReadError<Error>> {
    let mut reader = SnapshotBuilder::new(&file.metadata().header.replay_version.branch, index)
        .map_err(ReadError::Consumer)?;
    let summary = file.read(index, options(), |event| {
        if let CheckpointEvent::Records {
            checkpoint,
            records,
            ..
        } = event
        {
            reader.observe(checkpoint, records)?;
        }
        Ok(())
    })?;
    let snapshot = reader.finish(&summary).map_err(ReadError::Consumer)?;
    Ok((snapshot, summary))
}
