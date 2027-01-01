#![forbid(unsafe_code)]

//! Drive one population at a time, checking stream identity and both
//! main and cumulative snapshot extents even when no projection is selected.
use super::{
    Checkpoint, Error, History, Reports, Rewards, Selection, Spike, blinds, items, phases, rewards,
    spike, streaks,
};
use crate::{checkpoint, combat, context::Context, groups::REPORT, projection};
use vrf_engine::{
    CheckpointEvent, CheckpointMetadata, CheckpointSummary, ReadOptions, RecordOrder, ReplayEvent,
    ReplayRecords, ReplaySummary,
};
use vrf_records::CheckpointIdentity;

struct Population {
    key: CheckpointIdentity,
    ctx: Context,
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
        key: &CheckpointIdentity,
        branch: &str,
        s: Selection,
        actor: u64,
    ) -> Result<Self, Error> {
        let mut ctx = Context::default();
        ctx.start(branch).ok_or(Error::Unsupported)?;
        ctx.stream.actors.rows = actor;
        Ok(Self {
            key: key.clone(),
            ctx,
            reports: s.reports.then(combat::Reports::snapshot),
            spike: s.spike.then(spike::Builder::snapshot),
            rewards: s.rewards.then(rewards::Builder::default),
            streaks: s.streaks.then(streaks::Builder::default),
            items: s.items.then(items::TargetCollector::default),
            phases: s.phases.then(phases::PropertyCollector::snapshot),
            blinds: s
                .blinds
                .then(|| blinds::SnapshotBuilder::new(branch, key.checkpoint_index)),
        })
    }
    fn records(
        &mut self,
        meta: &CheckpointMetadata,
        batch: ReplayRecords<'_>,
        base: u64,
    ) -> Result<(), Error> {
        let start = self.ctx.record_at(batch, base).ok_or(Error::Incomplete)?;
        let version = self
            .ctx
            .stream
            .branch
            .as_deref()
            .and_then(vrf_decode::measured_version)
            .ok_or(Error::Unsupported)?;
        let actors = self.ctx.actors();
        if let Some(reports) = &mut self.reports {
            for (i, row) in batch.fields.iter().enumerate() {
                if row.group_path.as_ref() == REPORT
                    && (row.handle == 2 || row.field_name.as_deref() == Some("Rounds"))
                {
                    reports.observe(&self.ctx, batch, i, start + i as u64);
                }
            }
        }
        if let Some(b) = &mut self.spike {
            b.observe(actors, batch, start);
        }
        if let Some(b) = &mut self.rewards {
            b.observe(actors, batch, start, version);
        }
        if let Some(b) = &mut self.streaks {
            b.observe(actors, batch, start, version);
        }
        if let Some(b) = &mut self.items {
            b.observe(actors, batch, start, version);
        }
        if let Some(b) = &mut self.phases {
            b.observe(actors, batch, start, version);
        }
        if let Some(Ok(b)) = &mut self.blinds {
            if let Err(error) = b.observe(meta, batch) {
                self.blinds = Some(Err(error));
            }
        }
        Ok(())
    }
    fn finish(self, end: &CheckpointSummary, first: u64, actor: u64) -> Result<Checkpoint, Error> {
        if end.non_finite_frame_times != 0 {
            return Err(Error::Clock);
        }
        let ctx = &self.ctx;
        if !ctx
            .stream
            .covers(end.field_rows, end.actor_rows, end.packets)
        {
            return Err(Error::Incomplete);
        }
        let fields = first..first.checked_add(end.field_rows).ok_or(Error::Incomplete)?;
        let actors = actor..actor.checked_add(end.actor_rows).ok_or(Error::Incomplete)?;
        Ok(Checkpoint {
            index: self.key.checkpoint_index,
            fields,
            actors,
            reports: self.reports.map(|b| Reports::resolve(b, ctx)),
            spike: self.spike.map(|b| {
                let (writes, clocks, refused) = b.saved();
                Spike {
                    writes,
                    clocks,
                    refused,
                }
            }),
            rewards: self.rewards.map(|b| Rewards::project(b.finish(ctx))),
            streaks: self.streaks.map(streaks::Builder::finish),
            items: self.items.map(|b| b.finish(ctx.actors())),
            phases: self.phases.map(|b| b.saved(ctx.actors())),
            blinds: self.blinds.map(|b| b.and_then(|b| b.finish(end))),
        })
    }
}

pub struct Builder {
    branch: Option<String>,
    order: RecordOrder,
    current: Option<Box<Population>>,
    history: History,
    field_rows: u64,
    actor_rows: u64,
    error: Option<Error>,
}
impl Default for Builder {
    fn default() -> Self {
        Self::new(Selection::all())
    }
}
sink!(Builder, History, Error);
impl Builder {
    pub fn new(selected: Selection) -> Self {
        Self {
            branch: None,
            order: RecordOrder::default(),
            current: None,
            history: History {
                selected,
                checkpoints: Vec::new(),
            },
            field_rows: 0,
            actor_rows: 0,
            error: None,
        }
    }
    pub fn requirements(&self) -> ReadOptions {
        self.history.selected.options()
    }
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, self.accept(event))
    }
    fn accept(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        if let Some(branch) = projection::enter(&mut self.branch, event, Error::Incomplete)? {
            vrf_decode::measured_version(branch).ok_or(Error::Unsupported)?;
            return Ok(());
        }
        match event {
            ReplayEvent::Records(batch) if self.current.is_none() => {
                self.order.record(*batch).ok_or(Error::Incomplete)?;
            }
            ReplayEvent::ContainerEvent(_) if self.current.is_none() => {}
            ReplayEvent::Checkpoint(CheckpointEvent::Metadata(meta)) => {
                let key = &meta.identity;
                if self.current.is_some()
                    || key.checkpoint_id.is_empty()
                    || key.checkpoint_index as usize != self.history.checkpoints.len()
                {
                    return Err(Error::Incomplete);
                }
                let branch = self.branch.as_deref().ok_or(Error::Incomplete)?;
                self.current = Some(Box::new(Population::new(
                    key,
                    branch,
                    self.history.selected,
                    self.actor_rows,
                )?));
            }
            ReplayEvent::Checkpoint(part) => self.part(part)?,
            _ => return Err(Error::Incomplete),
        }
        Ok(())
    }
    fn part(&mut self, part: &CheckpointEvent<'_>) -> Result<(), Error> {
        let active = self.current.as_mut().ok_or(Error::Incomplete)?;
        let id = checkpoint::identity(part);
        if active.key.checkpoint_index != id.checkpoint_index
            || active.key.checkpoint_id != id.checkpoint_id
        {
            return Err(Error::Incomplete);
        }
        match part {
            CheckpointEvent::Records {
                checkpoint,
                records,
                ..
            } => active.records(checkpoint, *records, self.field_rows)?,
            CheckpointEvent::Summary(end) => {
                let snapshot = self.current.take().ok_or(Error::Incomplete)?.finish(
                    end,
                    self.field_rows,
                    self.actor_rows,
                )?;
                self.field_rows = snapshot.fields.end;
                self.actor_rows = snapshot.actors.end;
                self.history.checkpoints.push(snapshot);
            }
            _ => {}
        }
        Ok(())
    }
    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        let saved = &replay.checkpoints;
        if self.current.is_some()
            || self.branch.as_deref() != Some(projection::branch(replay))
            || !self
                .order
                .covers(replay.field_rows, replay.actor_rows, replay.packets)
            || self.history.checkpoints.len() as u64 != saved.chunks
            || self.field_rows != saved.field_rows
            || self.actor_rows != saved.actor_rows
        {
            return Err(Error::Incomplete);
        }
        Ok(self.history)
    }
}
