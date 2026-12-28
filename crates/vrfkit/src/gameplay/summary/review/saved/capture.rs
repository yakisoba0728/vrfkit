//! Reset all links and sparse accumulators at each checkpoint boundary.

use super::*;
use crate::{
    CheckpointEvent, CheckpointIdentity, CheckpointMetadata, CheckpointSummary, ReplayEvent,
    ReplayRecords,
    gameplay::{check_clock, combat, review::Context},
    groups::BOMB_COMBAT_REPORT,
    reader::RecordOrder,
};

struct Population {
    identity: CheckpointIdentity,
    context: Context,
    reports: Option<combat::Reports>,
    spike: Option<spike::Builder>,
    rewards: Option<rewards::Builder>,
    streaks: Option<streaks::Builder>,
    items: Option<items::TargetCollector>,
    phases: Option<phases::PropertyCollector>,
    blinds: Option<Result<blinds::SnapshotBuilder, blinds::Error>>,
}

impl Population {
    fn new(
        identity: &CheckpointIdentity,
        branch: &str,
        selected: Selection,
        first_actor: u64,
    ) -> Result<Self, Error> {
        let mut context = Context::default();
        context.start(branch).ok_or(Error::Unsupported)?;
        context.stream.actors.rows = first_actor;
        Ok(Self {
            identity: identity.clone(),
            context,
            reports: selected.reports.then(combat::Reports::snapshot),
            spike: selected.spike.then(spike::Builder::default),
            rewards: selected.rewards.then(rewards::Builder::default),
            streaks: selected.streaks.then(streaks::Builder::default),
            items: selected.items.then(items::TargetCollector::default),
            phases: selected.phases.then(phases::PropertyCollector::snapshot),
            blinds: selected
                .blinds
                .then(|| blinds::SnapshotBuilder::new(branch, identity.checkpoint_index)),
        })
    }

    fn observe(
        &mut self,
        checkpoint: &CheckpointMetadata,
        batch: ReplayRecords<'_>,
        offset: u64,
    ) -> Result<(), Error> {
        let context = &mut self.context;
        let first = context.record_at(batch, offset).ok_or(Error::Incomplete)?;
        let version = context
            .stream
            .branch
            .as_deref()
            .and_then(vrf_decode::measured_version)
            .ok_or(Error::Unsupported)?;
        let actors = context.actors();
        if let Some(b) = &mut self.reports {
            for (i, row) in batch.fields.iter().enumerate() {
                if row.group_path.as_ref() == BOMB_COMBAT_REPORT
                    && (row.field_name.as_deref() == Some("Rounds") || row.handle == 2)
                {
                    b.observe(context, batch, i, first + i as u64);
                }
            }
        }
        if let Some(b) = &mut self.spike {
            b.observe(actors, batch, first);
        }
        if let Some(b) = &mut self.rewards {
            b.observe(actors, batch, first, version);
        }
        if let Some(b) = &mut self.streaks {
            b.observe(actors, batch, first, version);
        }
        if let Some(b) = &mut self.items {
            b.observe(actors, batch, first, version);
        }
        if let Some(b) = &mut self.phases {
            b.observe(actors, batch, first, version);
        }
        if let Some(Ok(b)) = &mut self.blinds {
            if let Err(error) = b.observe(checkpoint, batch) {
                self.blinds = Some(Err(error));
            }
        }
        Ok(())
    }

    fn finish(
        self,
        end: &CheckpointSummary,
        first: u64,
        opening: u64,
    ) -> Result<Checkpoint, Error> {
        check_clock(None, end.non_finite_frame_times, Error::Clock)?;
        let context = &self.context;
        if !context
            .stream
            .covers(end.field_rows, end.actor_rows, end.packets)
        {
            return Err(Error::Incomplete);
        }
        let reports = self.reports.map(|mut b| {
            b.resolve(context);
            Reports {
                windows: b.updates.into_iter().map(Report::from).collect(),
                refused: b.refused,
            }
        });
        let spike = self.spike.map(|b| {
            let (writes, clocks, refused) = b.saved();
            Spike {
                writes,
                clocks,
                refused,
            }
        });
        let rewards = self.rewards.map(|b| {
            let h = b.finish(context);
            Rewards {
                slots: h
                    .edits
                    .into_iter()
                    .map(|e| Slot {
                        position: e.position,
                        binding: e.binding,
                        first_row: e.first_row,
                        presence: e.presence,
                        value: e.value,
                    })
                    .collect(),
                windows: h.windows,
                transmitted_words: h.transmitted_words,
                zero_words: h.zero_words,
                refused: h.refused,
            }
        });
        Ok(Checkpoint {
            index: self.identity.checkpoint_index,
            fields: first..first.checked_add(end.field_rows).ok_or(Error::Incomplete)?,
            actors: opening
                ..opening
                    .checked_add(end.actor_rows)
                    .ok_or(Error::Incomplete)?,
            reports,
            spike,
            rewards,
            streaks: self.streaks.map(streaks::Builder::finish),
            items: self.items.map(|b| b.finish(context.actors())),
            phases: self.phases.map(|b| b.saved(context.actors())),
            blinds: self.blinds.map(|b| b.and_then(|b| b.finish(end))),
        })
    }
}

impl From<combat::Report> for Report {
    fn from(report: combat::Report) -> Self {
        let pairs = report
            .interactions
            .into_iter()
            .map(|p| {
                let dealt_regions = p
                    .regions
                    .iter()
                    .filter(|r| r.direction == combat::Direction::Dealt)
                    .count();
                Pair {
                    round_index: p.round_index,
                    report_index: p.report_index,
                    interaction_index: p.interaction_index,
                    round_number: p.round_number,
                    participant_row: p.participant_row,
                    participant: p.participant,
                    dealt_regions,
                    received_regions: p.regions.len() - dealt_regions,
                    assist_type: p.assist_type,
                    killer: p.killer,
                }
            })
            .collect();
        Self {
            fields: report.fields,
            position: report.position,
            reporter: report.reporter,
            pairs,
        }
    }
}

/// Forward all callbacks in file order. Only checkpoint data is projected.
/// Main coverage is checked without constructing a second main history.
pub struct Builder {
    branch: Option<String>,
    main: RecordOrder,
    current: Option<Population>,
    history: History,
    fields: u64,
    actors: u64,
    error: Option<Error>,
}

impl Default for Builder {
    fn default() -> Self {
        Self::new(Selection::all())
    }
}

impl Builder {
    #[must_use]
    pub fn new(selected: Selection) -> Self {
        Self {
            branch: None,
            main: RecordOrder::default(),
            current: None,
            history: History {
                selected,
                checkpoints: Vec::new(),
            },
            fields: 0,
            actors: 0,
            error: None,
        }
    }

    /// Observe one callback. A scope failure invalidates the read.
    ///
    /// # Errors
    /// Returns unsupported branches, clock errors or inconsistent callback order.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        checked_observation!(self, self.add(event))
    }

    fn add(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        match (&self.branch, event) {
            (None, ReplayEvent::Metadata(metadata)) => {
                let branch = &metadata.header.replay_version.branch;
                vrf_decode::measured_version(branch).ok_or(Error::Unsupported)?;
                self.branch = Some(branch.clone());
            }
            (Some(_), ReplayEvent::Records(batch)) if self.current.is_none() => {
                self.main.record(*batch).ok_or(Error::Incomplete)?;
            }
            (Some(_), ReplayEvent::ContainerEvent(_)) if self.current.is_none() => {}
            (Some(branch), ReplayEvent::Checkpoint(CheckpointEvent::Metadata(md))) => {
                let id = &md.identity;
                if self.current.is_some()
                    || id.checkpoint_index as usize != self.history.checkpoints.len()
                    || id.checkpoint_id.is_empty()
                {
                    return Err(Error::Incomplete);
                }
                self.current = Some(Population::new(
                    id,
                    branch,
                    self.history.selected,
                    self.actors,
                )?);
            }
            (Some(_), ReplayEvent::Checkpoint(event)) => self.checkpoint(event)?,
            _ => return Err(Error::Incomplete),
        }
        Ok(())
    }

    fn checkpoint(&mut self, event: &CheckpointEvent<'_>) -> Result<(), Error> {
        let current = self.current.as_mut().ok_or(Error::Incomplete)?;
        let id = identity(event);
        if id.checkpoint_index != current.identity.checkpoint_index
            || id.checkpoint_id != current.identity.checkpoint_id
        {
            return Err(Error::Incomplete);
        }
        match event {
            CheckpointEvent::Records {
                checkpoint,
                records,
                ..
            } => current.observe(checkpoint, *records, self.fields)?,
            CheckpointEvent::Summary(end) => {
                let state = self.current.take().ok_or(Error::Incomplete)?;
                let checkpoint = state.finish(end, self.fields, self.actors)?;
                self.fields = checkpoint.fields.end;
                self.actors = checkpoint.actors.end;
                self.history.checkpoints.push(checkpoint);
            }
            _ => {}
        }
        Ok(())
    }

    /// Supply the matching summary after a successful read with checkpoints.
    /// With checkpoints disabled the history is empty.
    ///
    /// # Errors
    /// Refuses an incomplete or inconsistent read.
    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        check_clock(self.error, replay.non_finite_frame_times, Error::Clock)?;
        if self.current.is_some()
            || self.branch.as_ref() != Some(&replay.metadata.header.replay_version.branch)
            || !self
                .main
                .covers(replay.field_rows, replay.actor_rows, replay.packets)
            || self.history.checkpoints.len() as u64 != replay.checkpoints.chunks
            || self.fields != replay.checkpoints.field_rows
            || self.actors != replay.checkpoints.actor_rows
        {
            return Err(Error::Incomplete);
        }
        Ok(self.history)
    }
}

pub(in crate::gameplay) fn identity<'a>(event: &'a CheckpointEvent<'_>) -> &'a CheckpointIdentity {
    match event {
        CheckpointEvent::Metadata(md) => &md.identity,
        CheckpointEvent::GuidEntry(row) => &row.checkpoint,
        CheckpointEvent::ExportGroup(row) => &row.checkpoint,
        CheckpointEvent::ExportField(row) => &row.checkpoint,
        CheckpointEvent::Records { checkpoint, .. } => &checkpoint.identity,
        CheckpointEvent::Summary(end) => &end.metadata.identity,
    }
}
