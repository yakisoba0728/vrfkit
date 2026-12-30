#![forbid(unsafe_code)]

//! Reciprocal combat claims. Native deaths, damage calls, KillData, and
//! the two player reports retain their original independent coordinates.
//! Only corroborated credit appears in [Fatal::verified_owner].
mod assists;
mod claims;
mod falls;
mod markers;
mod reports;
mod signals;
pub use crate::ownership::Source;
pub use falls::{EarlierHit, FallEvidence, FallReport, RegionalAmounts};
pub use markers::{AssistEvidence, Associated, Marker, MarkerKind, Markers};
pub(crate) use reports::Reports;
pub use reports::{Direction, Flag, Interaction, Region, Report};
pub use signals::{Notification, Sighting, Spotting};

use crate::{
    Association, Associations, KillMatch, MatchSummary, context::Context, counters::Position,
    groups, health::Controller, lives, rpc, scores,
};
use std::collections::BTreeSet;
use vrf_engine::{ReplayEvent, ReplaySummary};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Side {
    Opposed,
    Friendly,
    SamePlayer,
    Null,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Cause {
    Other,
    Blast,
    FallVolume,
    FallNull,
    FallOther,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Tuple {
    pub report: usize,
    pub interaction: usize,
    pub parent_row: u64,
    pub code: u8,
    pub delay_ms: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agreement {
    Missing,
    Ambiguous,
    Agrees(Tuple),
    Conflict(Tuple),
}
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Assist {
    pub player_state: u32,
    pub rpc_type: u8,
    pub opposed_credit: Option<bool>,
    pub report: Agreement,
    pub delayed: Option<Tuple>,
}
impl Assist {
    pub fn consensus_type(&self) -> Option<u8> {
        match self.report {
            Agreement::Agrees(entry) => Some(entry.code),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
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
    pub dealer_died_earlier: Option<bool>,
    pub alarm: Option<usize>,
    pub notification: Option<usize>,
}
#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub scores: scores::History,
    pub native_hits: Associations,
    pub victim_matches: Associations,
    pub claims: Associations,
    pub deaths: Vec<Fatal>,
    pub falls: Vec<FallEvidence>,
    pub spotting: Vec<Spotting>,
    pub notifications: Vec<Notification>,
    pub reports: Vec<Report>,
    pub refused_reports: Vec<u64>,
    pub refused_signals: u64,
}

impl History {
    pub fn confirmed_alarms(&self) -> impl Iterator<Item = (&Fatal, &Spotting)> {
        self.deaths
            .iter()
            .filter_map(|v| Some((v, self.spotting.get(v.alarm?)?)))
    }
    pub fn confirmed_notifications(&self) -> impl Iterator<Item = (&Fatal, &Notification)> {
        self.deaths
            .iter()
            .filter_map(|v| Some((v, self.notifications.get(v.notification?)?)))
    }
    pub fn bound_interactions(&self) -> impl Iterator<Item = (&Report, &Interaction)> {
        self.reports
            .iter()
            .filter(|row| row.reporter.is_some())
            .flat_map(|row| {
                row.interactions
                    .iter()
                    .filter_map(move |p| p.participant.map(|_| (row, p)))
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
        self.deaths.iter().filter(move |f| {
            state != 0
                && (state == f.victim
                    || state == f.dealer
                    || f.assists.iter().any(|a| a.player_state == state))
        })
    }
    pub fn for_round(&self, number: u32) -> impl Iterator<Item = &Fatal> {
        self.deaths
            .iter()
            .filter(move |f| f.round_number == Some(number))
    }
    pub fn conflicts(&self) -> impl Iterator<Item = &Fatal> {
        self.deaths.iter().filter(|f| {
            !f.checks.is_empty()
                || f.assists
                    .iter()
                    .any(|a| matches!(a.report, Agreement::Ambiguous | Agreement::Conflict(_)))
        })
    }
    pub fn credited_to(&self, state: u32) -> impl Iterator<Item = &Fatal> {
        self.deaths
            .iter()
            .filter(move |f| f.verified_owner == Some(state))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("native death evidence unavailable")]
    Match,
    #[error(transparent)]
    Score(#[from] scores::Error),
    #[error(transparent)]
    Lives(#[from] lives::Error),
}

/// Collected only as part of a review with shared match evidence.
#[derive(Default)]
pub(crate) struct Builder {
    scores: scores::Builder,
    lives: lives::Builder,
    reports: Reports,
    signals: signals::Signals,
    volumes: BTreeSet<(u32, u32)>,
}

impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>, first: Option<u64>, ctx: &Context) {
        let _ = self.scores.observe(event);
        let _ = self.lives.observe(event);
        let (ReplayEvent::Records(batch), Some(base)) = (event, first) else {
            return;
        };
        for (i, row) in batch.fields.iter().enumerate() {
            match row.field_name.as_deref() {
                Some("Rounds") if row.group_path.as_ref() == groups::REPORT => {
                    self.reports.observe(ctx, *batch, i, base + i as u64)
                }
                Some(signals::CALLER | signals::KILLER) => {
                    self.signals.capture(ctx.actors(), *batch, i, base)
                }
                Some(name) if name.ends_with(".DamageCauser") => {
                    if let Some(id) =
                        rpc::reference(row).filter(|&id| claims::volume(batch.schema, id))
                    {
                        self.volumes.insert((row.packet_id, id));
                    }
                }
                _ => (),
            }
        }
    }

    pub fn finish(
        mut self,
        replay: &ReplaySummary,
        ctx: &Context,
        game: Option<&MatchSummary>,
    ) -> Result<History, Error> {
        let game = game.ok_or(Error::Match)?;
        let scores = self.scores.finish(replay, scores::Origin::FirstWrite)?;
        let lives = self.lives.finish(replay)?;
        self.reports.resolve(ctx);
        self.signals.resolve(ctx);
        Ok(claims::assemble(
            game,
            ctx,
            scores,
            &lives,
            self.reports,
            self.signals,
            &self.volumes,
        ))
    }
}
