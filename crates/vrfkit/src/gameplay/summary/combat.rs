//! Independent, main-stream combat evidence. The optional review builder
//! keeps native instigation, damage, replication, pair reports, spotting and
//! the score ledger separate. A time match alone never grants credit.
//!
//! See [`crate::gameplay::review::read_path`] and [`History::for_player`].
mod claims;
mod falls;
mod markers;
mod reports;
mod signals;

pub use falls::{EarlierHit, FallEvidence, FallReport, RegionalAmounts};
pub use markers::{AssistEvidence, Associated, Marker, MarkerKind, Markers};
pub(in crate::gameplay) use reports::Reports;
pub use reports::{Direction, Flag, Interaction, Region, Report};
pub use signals::{Notification, Sighting, Spotting};

use super::{Association, Associations, KillMatch, MatchSummary, review::Context};
use crate::gameplay::{
    abilities::lineage::Source, counters::Position, health::Controller, lives, scores,
};
use crate::{ReplayEvent, ReplaySummary};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Side {
    Opposed,
    Friendly,
    SamePlayer,
    Null,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Cause {
    Other,
    Blast,
    FallVolume,
    FallNull,
    FallOther,
}

/// A contradiction does not discard the source observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Issue {
    Native,
    Source,
    Owner,
    Credit,
    Opposition,
    Coordinates,
    Damage,
    DifferentElement,
    MissingElement,
    AmbiguousClaim,
    AssisterMembership,
    AssisterOrder,
    Fall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Tuple {
    /// Index in [`History::reports`].
    pub report: usize,
    pub interaction: usize,
    pub parent_row: u64,
    pub code: u8,
    pub delay_ms: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Agreement {
    Missing,
    Ambiguous,
    Agrees(Tuple),
    Conflict(Tuple),
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Assist {
    pub player_state: u32,
    pub rpc_type: u8,
    pub opposed_credit: Option<bool>,
    pub report: Agreement,
    /// A separately proven later update never changes the timely verdict.
    pub delayed: Option<Tuple>,
}

impl Assist {
    #[must_use]
    pub fn consensus_type(&self) -> Option<u8> {
        if let Agreement::Agrees(t) = self.report {
            Some(t.code)
        } else {
            None
        }
    }
}

/// One eligible lethal call. Raw parameters, tags and score terms remain in
/// [`History::scores`]. Indices into the event and KillData vectors refer to
/// the unfiltered [`super::DeathLedger`] from the same review.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Fatal {
    pub hit: usize,
    pub position: Position,
    pub round_number: Option<u32>,
    pub native: Association,
    pub strict: Option<KillMatch>,
    pub victim_join: Association,
    pub claim: Association,
    pub victim: u32,
    pub source: Source,
    pub dealer: u32,
    pub explicit_credit: Option<u32>,
    pub owner: Option<u32>,
    pub side: Side,
    pub cause: Cause,
    pub checks: Vec<Issue>,
    pub pair_flags: bool,
    pub verified_owner: Option<u32>,
    pub death_credit: bool,
    pub assists: Vec<Assist>,
    pub victim_controller: Option<Controller>,
    pub dealer_controller: Option<Controller>,
    /// Prior eligible same-round death with no intervening reset or resurrection.
    pub dealer_died_earlier: Option<bool>,
    /// Index into [`History::spotting`]. The call concerns the victim and
    /// does not supply an instigator, a damage dealer or a kill.
    pub alarm: Option<usize>,
    /// Index into [`History::notifications`] with the same sender proof
    /// before the call and before damage.
    pub notification: Option<usize>,
}

#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub scores: scores::History,
    /// Native deaths to damage call indices and the reverse.
    pub native_hits: Associations,
    /// Native deaths to complete KillData elements, independent of instigation.
    pub victim_matches: Associations,
    /// Exact damage-time claims to complete elements, independent of native events.
    pub claims: Associations,
    pub deaths: Vec<Fatal>,
    /// Independent self-report and damage history for measured lethal falls.
    pub falls: Vec<FallEvidence>,
    pub spotting: Vec<Spotting>,
    pub notifications: Vec<Notification>,
    pub reports: Vec<Report>,
    pub refused_reports: Vec<u64>,
    pub refused_signals: u64,
}

impl History {
    /// A caller and a reciprocal victim body, unique in both directions,
    /// in distinct ordered packets of the same millisecond. An omitted list
    /// is preserved even when the caller and lethal are confirmed.
    pub fn confirmed_alarms(&self) -> impl Iterator<Item = (&Fatal, &Spotting)> {
        self.deaths
            .iter()
            .filter_map(|d| Some((d, self.spotting.get(d.alarm?)?)))
    }

    pub fn confirmed_notifications(&self) -> impl Iterator<Item = (&Fatal, &Notification)> {
        self.deaths
            .iter()
            .filter_map(|d| Some((d, self.notifications.get(d.notification?)?)))
    }

    /// Only interactions with both participants resolved at the parent.
    pub fn bound_interactions(&self) -> impl Iterator<Item = (&Report, &Interaction)> {
        self.reports
            .iter()
            .filter(|r| r.reporter.is_some())
            .flat_map(|r| {
                r.interactions
                    .iter()
                    .filter(|p| p.participant.is_some())
                    .map(move |p| (r, p))
            })
    }

    pub fn interactions_for(
        &self,
        reporter: u32,
        participant: u32,
    ) -> impl Iterator<Item = (&Report, &Interaction)> {
        self.bound_interactions().filter(move |(r, p)| {
            r.reporter == Some(reporter) && p.participant == Some(participant)
        })
    }

    pub fn for_player(&self, state: u32) -> impl Iterator<Item = &Fatal> {
        self.deaths.iter().filter(move |d| {
            state != 0
                && (d.dealer == state
                    || d.victim == state
                    || d.assists.iter().any(|a| a.player_state == state))
        })
    }
    pub fn for_round(&self, number: u32) -> impl Iterator<Item = &Fatal> {
        self.deaths
            .iter()
            .filter(move |d| d.round_number == Some(number))
    }
    pub fn conflicts(&self) -> impl Iterator<Item = &Fatal> {
        self.deaths.iter().filter(|d| {
            !d.checks.is_empty()
                || d.assists
                    .iter()
                    .any(|a| matches!(a.report, Agreement::Conflict(_) | Agreement::Ambiguous))
        })
    }
    pub fn credited_to(&self, state: u32) -> impl Iterator<Item = &Fatal> {
        self.deaths
            .iter()
            .filter(move |d| d.verified_owner == Some(state))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum Error {
    #[error("native death evidence unavailable")]
    Match,
    #[error(transparent)]
    Score(#[from] scores::Error),
    #[error(transparent)]
    Lives(#[from] lives::Error),
}

#[derive(Default)]
pub(super) struct Builder {
    scores: scores::Builder,
    lives: lives::Builder,
    signals: signals::Signals,
    reports: reports::Reports,
    volumes: std::collections::BTreeSet<(u32, u32)>,
}

impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>, first: Option<u64>, context: &Context) {
        // Each builder retains its own first callback error.
        let _ = self.scores.observe(event);
        let _ = self.lives.observe(event);
        if let (ReplayEvent::Records(batch), Some(first)) = (event, first) {
            for (i, row) in batch.fields.iter().enumerate() {
                match row.field_name.as_deref() {
                    Some("Rounds")
                        if row.group_path.as_ref() == crate::groups::BOMB_COMBAT_REPORT =>
                    {
                        self.reports.observe(context, *batch, i, first + i as u64)
                    }
                    Some(
                        "SoundTheAlarm.CallingCharacter"
                        | "MulticastNotifyKilledEnemy.KillerCharacter",
                    ) => self.signals.observe(context.actors(), *batch, i, first),
                    Some(name) if name.ends_with(".DamageCauser") => {
                        if let Some(id) = super::review::rpc::reference(row)
                            .filter(|id| claims::volume(batch.schema, *id))
                        {
                            self.volumes.insert((row.packet_id, id));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    pub fn finish(
        mut self,
        replay: &ReplaySummary,
        context: &Context,
        game: Option<&MatchSummary>,
    ) -> Result<History, Error> {
        let game = game.ok_or(Error::Match)?;
        let scores = self.scores.finish(replay, scores::Origin::FirstWrite)?;
        let lives = self.lives.finish(replay)?;
        self.signals.resolve(context);
        self.reports.resolve(context);
        Ok(claims::build(
            context,
            game,
            scores,
            &lives,
            self.signals,
            self.reports,
            &self.volumes,
        ))
    }
}
