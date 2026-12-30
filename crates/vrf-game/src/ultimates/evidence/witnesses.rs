#![forbid(unsafe_code)]

//! Respawn evidence is local to a single body, across the last reset.
use super::{Action, Change, Entry, History, Life, Marker, Position, Pulse, Return, Role, Signal};
use crate::projection::one;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbilityRule {
    pub at: Position,
    pub enabled: bool,
}
impl AbilityRule {
    pub fn before(&self, entry: &Entry) -> bool {
        self.at.precedes(entry.first)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RespawnEvidence<'a> {
    pub reset: &'a Life,
    pub change: &'a Marker,
    pub prior_death: Option<&'a Action>,
    pub death_reward: Option<&'a Pulse>,
    pub possession: Option<&'a Return>,
}
impl Marker {
    pub(super) fn incremented(&self) -> bool {
        matches!(
            self.signal,
            Signal::Respawn { previous: Some(old), value } if old.checked_add(1) == Some(value)
        )
    }
}
impl History {
    pub fn respawn_evidence(&self, index: usize) -> Option<RespawnEvidence<'_>> {
        let step = self.steps.get(index)?;
        if step.conditional
            != Some(Change {
                grant: 1,
                removed: 0,
            })
        {
            return None;
        }
        let reset = one(step
            .life
            .iter()
            .filter_map(|&i| self.life.get(i))
            .filter(|c| c.caster.is_none()))?;
        let body = reset.body;
        let change = one(step
            .markers
            .iter()
            .filter_map(|&i| self.markers.get(i))
            .filter(|v| {
                v.position.source.actor_net_guid == body
                    && matches!(v.signal, Signal::Respawn { .. })
            }))?;
        if !change.incremented() {
            return None;
        }
        let time = step.step.time_ms;
        let start = step
            .first
            .field_row_ordinal
            .min(reset.position.field_row_ordinal)
            .min(change.position.field_row_ordinal);
        let before = self
            .life
            .iter()
            .filter(|l| {
                l.player == step.player && l.position.source.time_ms < time && l.last_row < start
            })
            .map(|l| l.last_row)
            .max();
        let prior_death = one(self.actions.iter().filter(|a| {
            a.player == step.player
                && a.role == Role::Death
                && a.native_event.is_some()
                && a.witness.source.time_ms < time
                && a.last_row < start
                && before.is_none_or(|p| p < a.witness.field_row_ordinal)
        }))
        .filter(|a| a.witness.source.actor_net_guid == body);
        let death_reward = one(step
            .pulses
            .iter()
            .filter_map(|&i| self.pulses.get(i))
            .filter(|p| {
                p.player == Some(step.player)
                    && p.role == Some(Role::Death)
                    && p.position.source.time_ms == time
                    && p.amount == 1
            }));
        let possession = step
            .possession
            .and_then(|i| self.returns.get(i))
            .filter(|r| r.body.source.actor_net_guid == body);
        Some(RespawnEvidence {
            reset,
            change,
            prior_death,
            death_reward,
            possession,
        })
    }
    pub fn respawns(&self) -> impl Iterator<Item = (&Entry, RespawnEvidence<'_>)> {
        self.steps
            .iter()
            .enumerate()
            .filter_map(|(i, step)| Some((step, self.respawn_evidence(i)?)))
    }
}
