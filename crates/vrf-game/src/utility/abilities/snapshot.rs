#![forbid(unsafe_code)]

//! A saved array has its own actor and account evidence. Store both the
//! binding visible at the write and the one proven by the complete snapshot.
use super::{
    ArrayPresence, Error, Player, RecordProvenance, Result, Update, Values,
    sources::{self, Account, Accounts},
    window::{self, Input},
};
use crate::{
    CheckpointVisitor, Subject,
    checkpoint::Key,
    counters::Stream,
    health::{Body, Evidence, Prior},
    identity::spawn_slot,
    roster::read_account,
};
use std::{collections::BTreeSet, sync::Arc};
use vrf_engine::{
    CheckpointEvent, CheckpointMetadata, CheckpointSummary, ReadError, ReplayRecords,
};
use vrf_records::{FieldRecord, PacketSchema};

#[derive(Debug, PartialEq, Eq)]
pub struct SavedUpdate {
    pub observed: Update,
    pub body: Option<Body>,
}
#[derive(Debug, PartialEq)]
pub struct SavedFrame {
    pub update: usize,
    pub position: u8,
    pub values: Arc<Values>,
    pub player: Option<Player>,
    pub source: Option<Body>,
}
#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub struct Snapshot {
    pub checkpoint_index: u32,
    updates: Vec<SavedUpdate>,
    frames: Vec<SavedFrame>,
    pub(super) presence: Vec<ArrayPresence>,
}
impl Snapshot {
    pub fn updates(&self) -> &[SavedUpdate] {
        &self.updates
    }
    pub fn frames(&self) -> &[SavedFrame] {
        &self.frames
    }
    pub fn presence(&self, i: usize) -> Option<ArrayPresence> {
        self.presence.get(i).copied()
    }
}

pub struct SnapshotBuilder {
    key: Key,
    branch: Box<str>,
    spawn: u32,
    legacy: bool,
    stage: window::Stage,
    stream: Stream,
    accounts: Accounts,
    evidence: Vec<Evidence>,
    subjects: Vec<Subject>,
    seen: BTreeSet<(u32, u32)>,
    clock: Option<(u32, u32)>,
    snapshot: Snapshot,
    error: Option<Error>,
}
impl SnapshotBuilder {
    pub fn new(branch: &str, index: u32) -> Result<Self> {
        let version = vrf_decode::measured_version(branch).ok_or(Error::Declaration)?;
        Ok(Self {
            key: Key::new(index),
            branch: branch.into(),
            spawn: spawn_slot(version),
            legacy: window::legacy(branch),
            stage: window::Stage::default(),
            stream: Stream::default(),
            accounts: Accounts::default(),
            evidence: Vec::new(),
            subjects: Vec::new(),
            seen: BTreeSet::new(),
            clock: None,
            error: None,
            snapshot: Snapshot {
                checkpoint_index: index,
                updates: Vec::new(),
                frames: Vec::new(),
                presence: Vec::new(),
            },
        })
    }
    pub fn observe(
        &mut self,
        checkpoint: &CheckpointMetadata,
        rows: ReplayRecords<'_>,
    ) -> Result<()> {
        sticky!(self, {
            if !self.key.accept(checkpoint) {
                return Err(Error::Incomplete);
            }
            let start = self.stream.record(rows).ok_or(Error::Incomplete)?;
            for input in window::inputs(rows.fields, start) {
                match input? {
                    Input::Cast(first, block) => self.capture(rows.schema, first, block)?,
                    Input::Other(at, row) => {
                        match self
                            .accounts
                            .observe(row, at, rows.schema, &self.stream.actors)?
                        {
                            Account::First => self.advance(RecordProvenance::of(row))?,
                            Account::Replacement => return Err(Error::Actor),
                            Account::Unrelated => {}
                        }
                        if let Some(write) =
                            Evidence::binding(&self.stream.actors, self.spawn, row, rows.schema, at)
                        {
                            write.value.ok_or(Error::Actor)?;
                            self.advance(write.source)?;
                            self.evidence.push(write);
                        }
                    }
                }
            }
            Ok(())
        })
    }

    fn advance(&mut self, source: RecordProvenance) -> Result<()> {
        let t = (source.time_ms, source.packet_id);
        if self
            .clock
            .replace(t)
            .is_some_and(|(ms, p)| ms != t.0 || p > t.1)
        {
            return Err(Error::Incomplete);
        }
        Ok(())
    }

    fn capture(
        &mut self,
        schema: PacketSchema<'_>,
        first: u64,
        block: &[FieldRecord],
    ) -> Result<()> {
        let mut observed = Update::new(first, block)?;
        let at = observed.source;
        self.advance(at)?;
        if !self
            .seen
            .insert((at.actor_net_guid, at.object_net_guid.ok_or(Error::Actor)?))
        {
            return Err(Error::Baseline);
        }
        let decoder = window::Decoder {
            schema,
            accounts: &self.accounts,
            actors: &self.stream.actors,
            legacy: self.legacy,
        };
        let states = decoder.decode(&mut self.stage, &mut observed, block, Vec::new())?;
        let start = self.snapshot.frames.len();
        for (i, state) in states.into_iter().enumerate() {
            let offset = state
                .values
                .player
                .ordinal
                .checked_sub(first)
                .ok_or(Error::Window)?;
            let row = block.get(offset as usize).ok_or(Error::Window)?;
            self.subjects.push(read_account(row).ok_or(Error::Actor)?);
            self.snapshot.presence.push(state.presence);
            self.snapshot.frames.push(SavedFrame {
                update: self.snapshot.updates.len(),
                position: i as u8,
                values: state.values,
                player: None,
                source: None,
            });
        }
        observed.frames = start..self.snapshot.frames.len();
        self.snapshot.updates.push(SavedUpdate {
            observed,
            body: None,
        });
        Ok(())
    }

    pub fn finish(mut self, summary: &CheckpointSummary) -> Result<Snapshot> {
        if let Some(e) = self.error {
            return Err(e);
        }
        if summary.non_finite_frame_times != 0 {
            return Err(Error::Clock);
        }
        if !self.key.matches(&summary.metadata)
            || !self
                .stream
                .covers(summary.field_rows, summary.actor_rows, summary.packets)
            || self
                .clock
                .zip(summary.frame_time_ms())
                .is_some_and(|((ms, _), frame)| ms != frame)
        {
            return Err(Error::Incomplete);
        }
        self.stage.finish(&self.branch, true)?;
        let actors = &self.stream.actors;
        let mut complete = Prior::new(actors);
        let mut unique = BTreeSet::new();
        for row in &self.evidence {
            if !unique.insert((row.source.actor_net_guid, row.kind)) {
                return Err(Error::Actor);
            }
            complete.insert(row);
        }
        let mut past = Prior::new(actors);
        let mut writes = self.evidence.iter().peekable();
        for saved in &mut self.snapshot.updates {
            let obs = &mut saved.observed;
            let source = obs.source;
            let id = source.actor_net_guid;
            let actor = actors.get(id).ok_or(Error::Actor)?;
            if !actor.active(source) || sources::alternate(&actor.class).is_some() {
                return Err(Error::Actor);
            }
            while let Some(row) = writes.next_if(|e| e.row_ordinal < obs.fields.start) {
                past.insert(row)
            }
            obs.body = past.body(id, source);
            let end = RecordProvenance {
                packet_id: self.clock.ok_or(Error::Incomplete)?.1,
                ..source
            };
            saved.body = complete.body(id, end);
            for i in obs.frames.clone() {
                let f = &mut self.snapshot.frames[i];
                f.player =
                    self.accounts
                        .resolve(&self.subjects[i], end, summary.field_rows, actors);
                f.source = f.player.and_then(|p| {
                    saved
                        .body
                        .filter(|b| b.player_state_net_guid == p.player_state_net_guid)
                });
            }
        }
        Ok(self.snapshot)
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
) -> std::result::Result<(Snapshot, CheckpointSummary), ReadError<Error>> {
    let mut builder = SnapshotBuilder::new(branch, index).map_err(ReadError::Consumer)?;
    let summary = reader(index, crate::counts_only(), &mut |event| {
        if let CheckpointEvent::Records {
            checkpoint,
            records,
            ..
        } = event
        {
            builder.observe(checkpoint, records)?
        }
        Ok(())
    })?;
    Ok((
        builder.finish(&summary).map_err(ReadError::Consumer)?,
        summary,
    ))
}
