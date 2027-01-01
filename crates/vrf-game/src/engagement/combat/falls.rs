#![forbid(unsafe_code)]

//! Fall evidence is descriptive. Retain all hits tied at the latest
//! eligible time and both directions of any same-frame self report.
use super::{Cause, Direction, History, Interaction};
use crate::{
    DeathRound, RoundStart,
    scores::{Hit, Position},
};

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct EarlierHit {
    pub first: Position,
    pub last: Position,
    pub player: u32,
    pub dealt: f32,
    pub taken: f32,
}
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct FallReport {
    pub parent: Position,
    pub pair: Interaction,
}
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct RegionalAmounts {
    pub dealt: f64,
    pub received: f64,
    pub dealt_kill: bool,
    pub received_kill: bool,
}
impl RegionalAmounts {
    pub fn both_equal(&self, value: f32) -> bool {
        self.dealt == self.received && self.dealt == f64::from(value)
    }
}
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct FallEvidence {
    pub death: usize,
    pub first: Position,
    pub last: Position,
    pub causer: u32,
    pub base: bool,
    pub victim_respawn: i32,
    pub dealt: f32,
    pub taken: f32,
    pub latest: Vec<EarlierHit>,
    pub reports: Vec<FallReport>,
}

impl FallEvidence {
    pub fn latest_player(&self) -> Option<u32> {
        let id = self.latest.first()?.player;
        self.latest.iter().all(|h| h.player == id).then_some(id)
    }
    pub fn regional_amounts(&self) -> Option<RegionalAmounts> {
        let [patch] = &*self.reports else { return None };
        let at = patch.parent.source;
        if !self.last.precedes(patch.parent)
            || at.time_ms != self.first.source.time_ms
            || at.packet_id <= self.last.source.packet_id
        {
            return None;
        }
        let delta = |direction| {
            let mut cells = patch
                .pair
                .regions
                .iter()
                .filter(|v| v.direction == direction);
            let row = cells.next()?;
            let value = row.damage_change?;
            if !value.is_finite() || row.hits_change != Some(1) || cells.next().is_some() {
                return None;
            }
            Some((value, row.kill.is_some_and(|flag| flag.rising)))
        };
        let (dealt, dealt_kill) = delta(Direction::Dealt)?;
        let (received, received_kill) = delta(Direction::Received)?;
        Some(RegionalAmounts {
            dealt,
            received,
            dealt_kill,
            received_kill,
        })
    }
}

impl History {
    pub fn fall_evidence(&self, death: usize) -> Option<&FallEvidence> {
        self.falls
            .binary_search_by_key(&death, |f| f.death)
            .ok()
            .map(|i| &self.falls[i])
    }
}

fn latest(hits: &[Hit], end: &Hit, start: RoundStart) -> Vec<EarlierHit> {
    let at = end.position.source;
    let mut rows = Vec::new();
    let mut time = start.time_ms;
    for h in hits {
        let p = h.position.source;
        let d = &h.damage;
        let player = d.damager_player_state;
        if p.time_ms < time
            || p.time_ms <= start.time_ms
            || p.time_ms >= at.time_ms
            || p.packet_id >= at.packet_id
            || h.fields.end > end.fields.start
            || p.actor_net_guid != at.actor_net_guid
            || h.victim_spawn.is_none()
            || h.victim_player_state != end.victim_player_state
            || d.victim_respawn_number != end.damage.victim_respawn_number
            || player == 0
            || player & 1 != 0
            || player == end.victim_player_state
            || !(d.damage_taken > 0. && d.damage_dealt > 0.)
        {
            continue;
        }
        let Some((first, last)) = h.call_bounds() else {
            continue;
        };
        if p.time_ms > time {
            time = p.time_ms;
            rows.clear();
        }
        rows.push(EarlierHit {
            first,
            last,
            player,
            dealt: d.damage_dealt,
            taken: d.damage_taken,
        });
    }
    rows
}

pub(super) fn collect(history: &History, starts: &[RoundStart]) -> Vec<FallEvidence> {
    let hits = &history.scores.hits;
    history
        .deaths
        .iter()
        .enumerate()
        .filter_map(|(death, fatal)| {
            if !matches!(
                fatal.cause,
                Cause::FallVolume | Cause::FallNull | Cause::FallOther
            ) {
                return None;
            }
            let hit = &hits[fatal.hit];
            let (first, last) = hit.call_bounds()?;
            let d = &hit.damage;
            let mut evidence = FallEvidence {
                death,
                first,
                last,
                causer: d.damage_causer,
                base: d.point.is_none(),
                victim_respawn: d.victim_respawn_number,
                dealt: d.damage_dealt,
                taken: d.damage_taken,
                latest: Vec::new(),
                reports: Vec::new(),
            };
            if let DeathRound::Resolved(start) = DeathRound::at(starts, first.source.time_ms) {
                evidence.latest = latest(&hits[..fatal.hit], hit, start);
                evidence.reports = history
                    .interactions_for(fatal.victim, fatal.victim)
                    .filter(|(p, v)| {
                        p.position.source.time_ms == first.source.time_ms
                            && v.round_number == Some(start.round_number)
                    })
                    .map(|(p, v)| FallReport {
                        parent: p.position,
                        pair: v.clone(),
                    })
                    .collect();
            }
            Some(evidence)
        })
        .collect()
}
