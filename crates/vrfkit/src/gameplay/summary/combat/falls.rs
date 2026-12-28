//! Victim self-reports and earlier incoming damage for a lethal fall.
//! The earlier dealer is a comparison against an independently observed
//! claim. Neither a recent hit nor a matching amount can establish credit.

use super::{Cause, Direction, History, Interaction, Position, scores::Hit};
use crate::gameplay::{DeathRound, RoundStart};

#[cfg(test)]
mod tests;

/// One earlier call with positive dealt and taken amounts on this life.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct EarlierHit {
    pub first: Position,
    pub last: Position,
    pub player: u32,
    pub dealt: f32,
    pub taken: f32,
}

/// The reporter and the participant are both the victim.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct FallReport {
    pub parent: Position,
    pub pair: Interaction,
}

/// The two regional changes relative to the victim as reporter. A rising
/// kill flag on a self-report is distinct from any opposing player flags.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct RegionalAmounts {
    pub dealt: f64,
    pub received: f64,
    pub dealt_kill: bool,
    pub received_kill: bool,
}

impl RegionalAmounts {
    /// Compare the two changes independently with one supplied RPC amount.
    #[must_use]
    pub fn both_equal(&self, value: f32) -> bool {
        self.dealt == f64::from(value) && self.received == f64::from(value)
    }
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct FallEvidence {
    /// Index in [`History::deaths`].
    pub death: usize,
    pub first: Position,
    pub last: Position,
    /// An explicit zero is retained. A nonzero causer requires the
    /// independent [`Cause`] check to identify a volume.
    pub causer: u32,
    pub base: bool,
    pub victim_respawn: i32,
    pub dealt: f32,
    pub taken: f32,
    /// All calls tied at the most recent earlier qualifying millisecond.
    pub latest: Vec<EarlierHit>,
    /// Every same-round victim self-interaction at the damage millisecond.
    pub reports: Vec<FallReport>,
}

impl FallEvidence {
    /// No tie-breaking by hit order, credited player or weapon.
    #[must_use]
    pub fn latest_player(&self) -> Option<u32> {
        let first = self.latest.first()?.player;
        self.latest
            .iter()
            .all(|h| h.player == first)
            .then_some(first)
    }

    /// Require a unique self-interaction in a later packet and one hit in
    /// each direction before comparing amounts or interpreting flags.
    #[must_use]
    pub fn regional_amounts(&self) -> Option<RegionalAmounts> {
        let [report] = self.reports.as_slice() else {
            return None;
        };
        if !self.last.precedes(report.parent)
            || report.parent.source.time_ms != self.first.source.time_ms
            || report.parent.source.packet_id <= self.last.source.packet_id
        {
            return None;
        }
        let amount = |direction| {
            let mut regions = report
                .pair
                .regions
                .iter()
                .filter(|r| r.direction == direction);
            let region = regions.next()?;
            let value = region.damage_change?;
            (regions.next().is_none() && region.hits_change == Some(1) && value.is_finite())
                .then_some((value, region.kill.is_some_and(|f| f.rising)))
        };
        let (dealt, dealt_kill) = amount(Direction::Dealt)?;
        let (received, received_kill) = amount(Direction::Received)?;
        Some(RegionalAmounts {
            dealt,
            received,
            dealt_kill,
            received_kill,
        })
    }
}

impl History {
    /// A zero-based lethal index, irrespective of attribution or team.
    #[must_use]
    pub fn fall_evidence(&self, death: usize) -> Option<&FallEvidence> {
        self.falls
            .binary_search_by_key(&death, |e| e.death)
            .ok()
            .map(|i| &self.falls[i])
    }
}

fn latest(earlier: &[Hit], hit: &Hit, start: RoundStart) -> Vec<EarlierHit> {
    let at = hit.position.source;
    let mut result = Vec::new();
    let mut last = None;
    for h in earlier {
        let p = h.position.source;
        let d = &h.damage;
        let player = d.damager_player_state;
        if h.victim_spawn.is_none()
            || h.victim_player_state != hit.victim_player_state
            || p.actor_net_guid != at.actor_net_guid
            || d.victim_respawn_number != hit.damage.victim_respawn_number
            || h.fields.end > hit.fields.start
            || p.packet_id >= at.packet_id
            || p.time_ms <= start.time_ms
            || p.time_ms >= at.time_ms
            || player == 0
            || player & 1 != 0
            || player == hit.victim_player_state
            || !(d.damage_taken > 0. && d.damage_dealt > 0.)
            || last.is_some_and(|t| t > p.time_ms)
        {
            continue;
        }
        let Some((first, end)) = h.call_bounds() else {
            continue;
        };
        if last != Some(p.time_ms) {
            result.clear();
            last = Some(p.time_ms);
        }
        result.push(EarlierHit {
            first,
            last: end,
            player,
            dealt: d.damage_dealt,
            taken: d.damage_taken,
        });
    }
    result
}

pub(super) fn collect(history: &History, starts: &[RoundStart]) -> Vec<FallEvidence> {
    let mut falls = Vec::new();
    for (death, fatal) in history.deaths.iter().enumerate() {
        if !matches!(
            fatal.cause,
            Cause::FallNull | Cause::FallVolume | Cause::FallOther
        ) {
            continue;
        }
        let hit = &history.scores.hits[fatal.hit];
        let Some((first, last)) = hit.call_bounds() else {
            continue;
        };
        let mut evidence = FallEvidence {
            death,
            first,
            last,
            causer: hit.damage.damage_causer,
            base: hit.damage.point.is_none(),
            victim_respawn: hit.damage.victim_respawn_number,
            dealt: hit.damage.damage_dealt,
            taken: hit.damage.damage_taken,
            latest: Vec::new(),
            reports: Vec::new(),
        };
        if let DeathRound::Resolved(start) = DeathRound::at(starts, first.source.time_ms) {
            evidence.latest = latest(&history.scores.hits[..fatal.hit], hit, start);
            evidence.reports = history
                .interactions_for(fatal.victim, fatal.victim)
                .filter(|(r, p)| {
                    r.position.source.time_ms == first.source.time_ms
                        && p.round_number == Some(start.round_number)
                })
                .map(|(r, p)| FallReport {
                    parent: r.position,
                    pair: p.clone(),
                })
                .collect();
        }
        falls.push(evidence);
    }
    falls
}
