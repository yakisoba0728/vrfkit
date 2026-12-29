//! Additional witnesses for unusual gains. A game-wide flag or a respawn
//! description does not assign a reward to a prior event.
use super::{account::one, *};

/// Literal `bIsInfiniteAbilitiesEnabled` write on the game state.
/// The first observed true can follow a balance change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbilityRule {
    pub at: Position,
    pub enabled: bool,
}

impl AbilityRule {
    /// Physical order and both clocks. This makes no claim about how long a
    /// setting persisted or whether it caused any particular fill.
    #[must_use]
    pub fn before(&self, entry: &Entry) -> bool {
        self.at.precedes(entry.first)
    }
}

/// A single-point rise on an independently verified reset and respawn
/// increment. Possession, death and the exact reward remain separate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RespawnEvidence<'a> {
    pub reset: &'a Life,
    pub change: &'a Marker,
    /// A unique same-body death after the preceding observed life boundary.
    pub prior_death: Option<&'a Action>,
    /// One explicit same-millisecond, one-point Death reward.
    pub death_reward: Option<&'a Pulse>,
    pub possession: Option<&'a Return>,
}

impl History {
    /// Explain the life context of an entry without upgrading the action gate.
    #[must_use]
    pub fn respawn_evidence(&self, index: usize) -> Option<RespawnEvidence<'_>> {
        let e = self.steps.get(index)?;
        if e.conditional
            != Some(Change {
                grant: 1,
                removed: 0,
            })
        {
            return None;
        }
        let reset = one(e
            .life
            .iter()
            .filter_map(|&i| self.life.get(i))
            .filter(|l| l.caster.is_none()))?;
        let body = reset.body;
        let change = one(e
            .markers
            .iter()
            .filter_map(|&i| self.markers.get(i))
            .filter(|m| {
                matches!(m.signal, Signal::Respawn { .. })
                    && m.position.source.actor_net_guid == body
            }))?;
        if !matches!(change.signal,Signal::Respawn{previous:Some(old),value} if old.checked_add(1)==Some(value))
        {
            return None;
        }
        let ms = e.step.time_ms;
        let first = e
            .first
            .field_row_ordinal
            .min(reset.position.field_row_ordinal)
            .min(change.position.field_row_ordinal);
        let prior = self
            .life
            .iter()
            .filter(|l| {
                l.player == e.player && l.position.source.time_ms < ms && l.last_row < first
            })
            .map(|l| l.last_row)
            .max();
        let death = one(self.actions.iter().filter(|a| {
            a.player == e.player
                && a.role == Role::Death
                && a.native_event.is_some()
                && a.witness.source.time_ms < ms
                && a.last_row < first
                && prior.is_none_or(|r| r < a.witness.field_row_ordinal)
        }))
        .filter(|a| a.witness.source.actor_net_guid == body);
        let reward = one(e
            .pulses
            .iter()
            .filter_map(|&i| self.pulses.get(i))
            .filter(|p| {
                p.player == Some(e.player)
                    && p.role == Some(Role::Death)
                    && p.position.source.time_ms == ms
                    && p.amount == 1
            }));
        let possession = e
            .possession
            .and_then(|i| self.returns.get(i))
            .filter(|p| p.body.source.actor_net_guid == body);
        Some(RespawnEvidence {
            reset,
            change,
            prior_death: death,
            death_reward: reward,
            possession,
        })
    }

    /// All single-point rises meeting the same reset and counter conditions.
    pub fn respawns(&self) -> impl Iterator<Item = (&Entry, RespawnEvidence<'_>)> {
        self.steps
            .iter()
            .enumerate()
            .filter_map(|(i, e)| self.respawn_evidence(i).map(|v| (e, v)))
    }
}
