//! Whole-main-stream projections. All source ordinals are zero-based physical
//! rows in the corresponding export table. No export files are needed.

pub(in crate::gameplay) mod association;
pub mod combat;
mod custody;
pub mod review;

pub use association::{Association, Associations};
mod ledger;
pub(in crate::gameplay) mod rewards;
mod rounds;
mod spike;

use thiserror::Error;

use super::{
    GameplayError, GameplayKind, Roster, RosterBuilder, RosterError, checked_payload, native_event,
    records::{parent, same_source},
};
use crate::sink::ArrayRoutePlan;
use crate::wire::Route;
use crate::{EventChunk, ReadOptions, ReplayEvent, ReplaySummary};

pub use custody::{CustodyInterval, CustodySource, SpikeCarrier, SpikeCustody, SpikeHolder};
pub use ledger::{
    Death, DeathIdentity, DeathLedger, DeathRound, IdentityStatus, KillMatch, KillObservation,
};
pub use rewards::{RewardEnd, RewardLedger, RewardLife, RewardPosition};
pub use rounds::{
    AresRoundOutcome, AresTeamRole, PhaseTransition, PlayedRound, RoundCounts, RoundStart,
    RoundTable, RoundWin, Team,
};
pub use spike::evidence as spike_evidence;
pub use spike::{DefuseEvidence, PlantSite, SiteSource, Spike};

/// Contradictory, incomplete or malformed evidence. No account identifiers,
/// field payloads or file names are retained in these errors.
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

/// One completed main-stream analysis. These are observations of the input.
/// Inspect the accompanying [`ReplaySummary`] for transport or decoding losses.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct MatchSummary {
    pub roster: Roster,
    pub rounds: RoundTable,
    pub custody: SpikeCustody,
    pub ledger: DeathLedger,
    /// Available with [`Route::TrackedRewards`] selected, including
    /// when using [`read_path`]. No balance or currency inference is made.
    pub rewards: Option<RewardLedger>,
    /// Native Event groups outside the seven measured layouts.
    pub unknown_events: u64,
}

/// Collect one replay's main-stream player, round, spike and death evidence.
/// Storage grows with the selected observations and actor histories. Movement,
/// unrelated fields and checkpoint snapshots are never copied.
///
/// ```no_run
/// use vrfkit::{ReplayReader, gameplay::MatchBuilder};
/// let mut builder = MatchBuilder::default();
/// let replay = ReplayReader.read_path("match.vrf", |event| builder.observe(&event))?;
/// let game = builder.finish(&replay)?;
/// println!("{} played rounds", game.rounds.played.len());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Default)]
pub struct MatchBuilder {
    roster: RosterBuilder,
    shared_roster: bool,
    rounds: rounds::Builder,
    custody: custody::Builder,
    ledger: ledger::Builder,
    rewards: rewards::Builder,
    branch: Option<String>,
    actors: u64,
    fields: u64,
    events: u64,
    unknown_events: u64,
    error: Option<MatchError>,
}

impl MatchBuilder {
    /// Companion routes for rewards and explicit eliminated-team lists.
    pub const WIRE_ROUTES: &'static [Route] = &[Route::TrackedRewards, Route::RoundResults];

    /// The caller feeds one RosterBuilder first, including metadata, and
    /// propagates its errors before passing records here.
    pub(crate) fn without_roster() -> Self {
        Self {
            shared_roster: true,
            ..Self::default()
        }
    }

    /// Treat matching Spike and proxy opens after dormancy as wakes.
    /// A wake can change channel and retains the prior proxy instigator.
    /// The default v1 behavior resets proxies on every open and requires
    /// exactly one physical Spike open. A real close always ends that life.
    #[must_use]
    pub fn with_custody_wakes(mut self, enabled: bool) -> Self {
        self.custody.fold_wakes = enabled;
        self
    }

    /// Observe every Reader callback in file order, including metadata.
    ///
    /// # Errors
    ///
    /// A refusal makes the result unusable even if the caller keeps reading.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), MatchError> {
        checked_observation!(self, self.record(event))
    }

    fn record(&mut self, event: &ReplayEvent<'_>) -> Result<(), MatchError> {
        if let ReplayEvent::Metadata(metadata) = event {
            if self.branch.is_some() {
                return Err(MatchError::Incomplete);
            }
            if !self.shared_roster {
                self.roster.observe(event)?;
            }
            self.branch = Some(metadata.header.replay_version.branch.clone());
            return Ok(());
        }
        if self.branch.is_none() {
            return Err(MatchError::Incomplete);
        }
        match event {
            ReplayEvent::ContainerEvent(chunk) => {
                self.event(chunk)?;
                self.events += 1;
            }
            ReplayEvent::Records(records) => {
                if !self.shared_roster {
                    self.roster.observe(event)?;
                }
                let rewards = records.wire_routes.contains(Route::TrackedRewards);
                if rewards {
                    let values = records.wire_values.ok_or(MatchError::Incomplete)?;
                    self.rewards.observe(records.fields, values, self.fields)?;
                }
                for actor in records.actors {
                    self.rounds.actor(actor);
                    self.custody.actor(actor, self.actors);
                    self.ledger.actor(actor, self.actors)?;
                    self.actors += 1;
                }
                for (index, field) in records.fields.iter().enumerate() {
                    let Some(name) = field.field_name.as_deref() else {
                        continue;
                    };
                    let ordinal = self.fields + index as u64;
                    match name {
                        "Owner" => {
                            self.custody.field(field, ordinal)?;
                            if rewards {
                                self.rewards.owner(field)?;
                            }
                        }
                        "Instigator" | "CurrentEquippable" | "NewCurrentEquippable" => {
                            self.custody.field(field, ordinal)?;
                        }
                        "PlayerState" => self.ledger.mapping(field, ordinal)?,
                        "KillData" => self
                            .ledger
                            .kills(parent(records.fields, index, name), ordinal)?,
                        "RoundResults" => self.rounds.results(
                            field,
                            super::round_result_update(*records, index)
                                .ok_or(MatchError::Result)?,
                        )?,
                        _ => self.rounds.field(
                            field,
                            name,
                            records.fields[..index].last(),
                            ordinal,
                        )?,
                    }
                }
                self.fields += records.fields.len() as u64;
            }
            ReplayEvent::Metadata(_) | ReplayEvent::Checkpoint(_) => {}
        }
        Ok(())
    }

    fn event(&mut self, chunk: &EventChunk<'_>) -> Result<(), MatchError> {
        let time = chunk.time1;
        match native_event(chunk)?.map(|e| e.kind) {
            Some(GameplayKind::CharacterDeath { killer, victim }) => {
                self.ledger.death(self.events, time, killer, victim);
            }
            Some(GameplayKind::RoundStarted { round_number }) => {
                self.rounds.starts.push(RoundStart {
                    event_row_ordinal: self.events,
                    time_ms: time,
                    round_number,
                });
            }
            Some(GameplayKind::SpikePlanted) => self.rounds.spike.planted(time),
            Some(GameplayKind::SpikeDefused) => self.rounds.spike.defused(time),
            Some(GameplayKind::SpikeExploded) => self.rounds.spike.exploded(time),
            None if matches!(
                chunk.group.as_str(),
                "characterUltimateUsed" | "switchTeams"
            ) =>
            {
                // Only their timestamps have a role in the summary.
                checked_payload(chunk)?;
                self.rounds.activity(time, chunk.group == "switchTeams");
            }
            _ => self.unknown_events += 1,
        }
        Ok(())
    }

    /// Complete the joins after a successful read. Use the summary from the
    /// same read. Branch and row totals catch missing batches, but cannot
    /// authenticate two inputs that happen to have identical counts.
    ///
    /// # Errors
    ///
    /// Rejects an earlier refusal, missing input or inconsistent joins.
    pub fn finish(self, replay: &ReplaySummary) -> Result<MatchSummary, MatchError> {
        self.complete(replay, None)
    }

    /// Use only the completed roster from the same callbacks.
    pub(crate) fn finish_with_roster(
        self,
        replay: &ReplaySummary,
        roster: &Roster,
    ) -> Result<MatchSummary, MatchError> {
        self.complete(replay, Some(roster))
    }

    fn complete(
        self,
        replay: &ReplaySummary,
        shared: Option<&Roster>,
    ) -> Result<MatchSummary, MatchError> {
        super::check_clock(self.error, replay.non_finite_frame_times, MatchError::Clock)?;
        let branch = &replay.metadata.header.replay_version.branch;
        if self.shared_roster != shared.is_some()
            || self.branch.as_ref() != Some(branch)
            || self.events != replay.event_chunks
            || self.actors != replay.actor_rows
            || self.fields != replay.field_rows
        {
            return Err(MatchError::Incomplete);
        }
        let rounds = self.rounds.finish()?;
        let supported = ArrayRoutePlan::for_branch(branch).supports_kill_data();
        let ledger = self.ledger.finish(&rounds.starts, supported)?;
        let rewards = replay
            .wire_counts
            .as_ref()
            .filter(|counts| counts.routes.contains(Route::TrackedRewards))
            .map(|counts| self.rewards.finish(counts.get(Route::TrackedRewards)))
            .transpose()?;
        let roster = match shared {
            Some(roster) => roster.clone(),
            None => self.roster.finish()?,
        };
        let custody = self.custody.finish(&roster, &rounds.starts)?;
        Ok(MatchSummary {
            roster,
            custody,
            rounds,
            ledger,
            rewards,
            unknown_events: self.unknown_events,
        })
    }
}

/// Read a complete match and its main-stream decode summary without an export.
/// Selects only [`MatchBuilder::WIRE_ROUTES`] for the wire counts.
/// For bounded input, custom options or additional observations, feed a
/// [`MatchBuilder`] to [`crate::ReplayReader`] directly.
///
/// ```no_run
/// let (game, replay) = vrfkit::gameplay::read_path("match.vrf")?;
/// println!("{} played, {} deaths corroborated, blocks {:?}",
///          game.rounds.played.len(), game.ledger.matched(), replay.block_verdict());
/// for update in game.ledger.unmatched() {
///     let alternatives = game.ledger.different_killers(update).count();
///     println!("row {} has {alternatives} other killer(s)", update.parent_row_ordinal);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Returns the reader error or a [`MatchError`] as [`crate::ReadError::Consumer`].
pub fn read_path(
    path: impl AsRef<std::path::Path>,
) -> Result<(MatchSummary, ReplaySummary), crate::ReadError<MatchError>> {
    let options = ReadOptions::default().with_wire_routes(MatchBuilder::WIRE_ROUTES);
    super::read_history(path, options, MatchBuilder::observe, MatchBuilder::finish)
}

#[cfg(test)]
mod tests;
