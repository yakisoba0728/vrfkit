#![forbid(unsafe_code)]

//! Main-stream match builder. Packet observations are borrowed and may be
//! offered to independent projections before the reader releases the packet.
mod fields;

use crate::{
    GameplayError, GameplayKind, RewardLedger, Roster, RosterBuilder, RosterError, RoundStart,
    RoundTable, SpikeCustody,
    custody::Possession,
    events::{Activity, project_native},
    ledger::{ActorChange, DeathLedger, Ledger},
    records::{parent, round_result_update},
    rewards::Rewards,
    roster::has_combat_rows,
    rounds::Rounds,
    spike_summary::Signal,
};
use thiserror::Error;
use vrf_decode::{Route, Routes};
use vrf_engine::{
    Decoded, EventChunk, ReadError, ReadOptions, ReplayEvent, ReplayReader, ReplayRecords,
    ReplaySummary,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum MatchError {
    #[error("non-finite replay frame time")]
    Clock,
    #[error(transparent)]
    Roster(#[from] RosterError),
    #[error(transparent)]
    Event(#[from] GameplayError),
    #[error("main-stream notifications do not match the completed replay")]
    Incomplete,
    #[error("unsupported source or inconsistent value for {0}")]
    Field(&'static str),
    #[error("round openings are not strictly increasing")]
    OpeningOrder,
    #[error("round phase disagrees with {0}")]
    Phase(&'static str),
    #[error("incomplete, conflicting or unplaced round result")]
    Result,
    #[error("the two replicated plant sites disagree")]
    Site,
    #[error("the two plant locations disagree")]
    Location,
    #[error("KillData has an incomplete base, duplicate key, changed owner or orphan revision")]
    KillData,
    #[error("TrackedRewards has an invalid parent or a refused update")]
    Rewards,
    #[error("inconsistent Spike owner, proxy or inventory evidence")]
    Custody,
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct MatchSummary {
    pub roster: Roster,
    pub rounds: RoundTable,
    pub custody: SpikeCustody,
    pub ledger: DeathLedger,
    /// None when a custom traversal did not capture TrackedRewards.
    pub rewards: Option<RewardLedger>,
    pub unknown_events: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Options {
    fold_wakes: bool,
}

pub type MatchOptions = Options;

impl Options {
    /// Opt in to folding matching Spike and proxy wakes after dormancy.
    /// The v1 default requires a single physical Spike open.
    #[must_use]
    pub const fn with_custody_wakes(mut self, enabled: bool) -> Self {
        self.fold_wakes = enabled;
        self
    }
    pub fn requirements(self) -> ReadOptions {
        requirements()
    }
    pub fn read(self, bytes: &[u8]) -> Result<Decoded<MatchSummary>, ReadError<MatchError>> {
        ReplayReader::new(self.requirements()).project(bytes, MatchBuilder::new(self))
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_path(
        self,
        path: impl AsRef<std::path::Path>,
    ) -> Result<Decoded<MatchSummary>, ReadError<MatchError>> {
        crate::paths::project(
            ReplayReader::new(self.requirements()),
            path,
            MatchBuilder::new(self),
        )
    }
}

/// Main only, with movement counts and two optional array companions.
pub fn requirements() -> ReadOptions {
    crate::counts_only().with_routes(Routes::GAMEPLAY)
}

pub fn read(bytes: &[u8]) -> Result<Decoded<MatchSummary>, ReadError<MatchError>> {
    Options::default().read(bytes)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn read_path(
    path: impl AsRef<std::path::Path>,
) -> Result<Decoded<MatchSummary>, ReadError<MatchError>> {
    Options::default().read_path(path)
}

#[derive(Default)]
pub struct MatchBuilder {
    roster: RosterBuilder,
    shared: bool,
    rounds: Rounds,
    custody: Possession,
    deaths: Ledger,
    rewards: Rewards,
    branch: Option<String>,
    actors: Vec<ActorChange>,
    fields: u64,
    events: u64,
    unknown: u64,
    error: Option<MatchError>,
}

impl MatchBuilder {
    pub const WIRE_ROUTES: &'static [Route] = &[Route::TrackedRewards, Route::RoundResults];

    pub fn new(options: Options) -> Self {
        Self::default().with_custody_wakes(options.fold_wakes)
    }

    pub fn requirements(&self) -> ReadOptions {
        requirements()
    }

    /// A caller sharing a roster must feed it first and finish it separately.
    pub fn without_roster() -> Self {
        Self {
            shared: true,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn with_custody_wakes(mut self, enabled: bool) -> Self {
        self.custody.fold_wakes = enabled;
        self
    }

    /// A refusal permanently poisons this projection.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), MatchError> {
        sticky!(self, self.accept(event))
    }

    fn accept(&mut self, event: &ReplayEvent<'_>) -> Result<(), MatchError> {
        match (self.branch.is_some(), event) {
            (false, ReplayEvent::Metadata(preamble)) => {
                if !self.shared {
                    self.roster.observe(event)?;
                }
                self.branch = Some(preamble.header.replay_version.branch.clone());
            }
            (true, ReplayEvent::ContainerEvent(chunk)) => self.native(chunk)?,
            (true, ReplayEvent::Records(rows)) => self.packet(rows)?,
            (true, ReplayEvent::Checkpoint(_)) => {}
            _ => return Err(MatchError::Incomplete),
        }
        Ok(())
    }

    fn native(&mut self, chunk: &EventChunk<'_>) -> Result<(), MatchError> {
        let time = chunk.time1;
        let kind = project_native(chunk, Activity::ClockOnly)?.map(|e| e.kind);
        match kind {
            Some(GameplayKind::RoundStarted { round_number }) => {
                self.rounds.table.starts.push(RoundStart {
                    round_number,
                    time_ms: time,
                    event_row_ordinal: self.events,
                })
            }
            Some(GameplayKind::CharacterDeath { killer, victim }) => {
                self.deaths.death(self.events, time, killer, victim)
            }
            Some(GameplayKind::CharacterUltimateUsed { .. }) => self.rounds.ultimates.push(time),
            Some(GameplayKind::SwitchTeams { .. }) => self.rounds.switches.push(time),
            Some(GameplayKind::SpikePlanted) => {
                self.rounds.spike.events.push((time, Signal::Plant))
            }
            Some(GameplayKind::SpikeDefused) => {
                self.rounds.spike.events.push((time, Signal::Defuse))
            }
            Some(GameplayKind::SpikeExploded) => {
                self.rounds.spike.events.push((time, Signal::Explosion))
            }
            _ => self.unknown += 1,
        }
        self.events += 1;
        Ok(())
    }

    #[inline(never)]
    fn prepare(&mut self, rows: &ReplayRecords<'_>, rewards: bool) -> Result<(), MatchError> {
        if !self.shared {
            self.roster.actors(rows.actors);
        }
        if rewards {
            self.rewards.record(
                rows.fields,
                rows.wire_values.ok_or(MatchError::Incomplete)?,
                self.fields,
            )?;
        }
        for actor in rows.actors {
            self.rounds.actor(actor);
            self.actors.push(ActorChange::try_from(actor)?);
        }
        Ok(())
    }

    fn packet(&mut self, rows: &ReplayRecords<'_>) -> Result<(), MatchError> {
        let rewards = rows.wire_routes.contains(Route::TrackedRewards);
        let mut result =
            if rows.actors.is_empty() && (!rewards || matches!(rows.wire_values, Some([]))) {
                Ok(())
            } else {
                self.prepare(rows, rewards)
            };
        for (i, row) in rows.fields.iter().enumerate() {
            if let Some(target) = row.field_name.as_deref().and_then(fields::classify) {
                self.selected(rows, i, target, &mut result)?;
            }
        }
        self.fields += rows.fields.len() as u64;
        result
    }

    // Keep the stack and branches for sparse evidence off the common packet
    // path. Roster errors have packet-wide precedence over earlier refusals.
    #[inline(never)]
    fn selected(
        &mut self,
        rows: &ReplayRecords<'_>,
        i: usize,
        target: fields::Target,
        result: &mut Result<(), MatchError>,
    ) -> Result<(), RosterError> {
        use fields::Target;
        let row = &rows.fields[i];
        let ordinal = self.fields + i as u64;
        *result = match target {
            Target::Roster => {
                if !self.shared {
                    self.roster.field(rows.fields, i, ordinal)?;
                }
                return Ok(());
            }
            _ if result.is_err() => return Ok(()),
            Target::Owner if rows.wire_routes.contains(Route::TrackedRewards) => self
                .custody
                .field(row, ordinal)
                .and_then(|()| self.rewards.owner(row)),
            Target::Owner | Target::Custody => self.custody.field(row, ordinal),
            Target::PlayerState => self.deaths.links.write(row, ordinal),
            Target::KillData => self
                .deaths
                .record(parent(rows.fields, i, "KillData"), ordinal),
            Target::Results => round_result_update(*rows, i)
                .ok_or(MatchError::Result)
                .and_then(|edits| self.rounds.results(row, edits)),
            Target::Round(field) => self.rounds.field(row, field, ordinal),
            Target::Spike(field) => self.rounds.spike.field(row, field, rows.fields[..i].last()),
        };
        Ok(())
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<MatchSummary, MatchError> {
        self.complete(replay, None)
    }

    pub fn finish_with_roster(
        self,
        replay: &ReplaySummary,
        roster: &Roster,
    ) -> Result<MatchSummary, MatchError> {
        self.complete(replay, Some(roster))
    }

    fn complete(
        self,
        replay: &ReplaySummary,
        roster: Option<&Roster>,
    ) -> Result<MatchSummary, MatchError> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if replay.non_finite_frame_times != 0 {
            return Err(MatchError::Clock);
        }
        let branch = replay.metadata.header.replay_version.branch.as_str();
        if self.shared != roster.is_some()
            || self.branch.as_deref() != Some(branch)
            || self.actors.len() as u64 != replay.actor_rows
            || self.fields != replay.field_rows
            || self.events != replay.event_chunks
        {
            return Err(MatchError::Incomplete);
        }
        let rounds = self.rounds.finish()?;
        let ledger = self
            .deaths
            .finish(&self.actors, &rounds.starts, has_combat_rows(branch))?;
        let rewards = replay
            .wire_counts
            .as_ref()
            .filter(|counts| counts.routes.contains(Route::TrackedRewards))
            .map(|counts| self.rewards.finish(counts.get(Route::TrackedRewards)))
            .transpose()?;
        let roster = match roster {
            Some(shared) => shared.clone(),
            None => self.roster.finish()?,
        };
        let custody = self.custody.finish(&self.actors, &roster, &rounds.starts)?;
        Ok(MatchSummary {
            roster,
            rounds,
            ledger,
            custody,
            rewards,
            unknown_events: self.unknown,
        })
    }
}

sink!(MatchBuilder, MatchSummary, MatchError);
