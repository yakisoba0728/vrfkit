//! Secondary comparisons for overlapping actions and delayed sparse edits.
//! These never modify the first-rise comparison, the action gate, or balances.
use super::{Action, Entry, History, Pickup, Pulse, Role, account::one};

/// A second explanation for a change without a single-action gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewardPattern<'a> {
    /// One edit followed its corroborated balance step by at most one second.
    LateEdit { pulse: &'a Pulse, delay_ms: u32 },
    /// Two separate +1 edits and statistics, one +2 point step.
    KillAndDeath { kill: &'a Pulse, death: &'a Pulse },
    /// Both +1 pulses match a single +1 step. Neither is the sole claimant.
    KillAndDeathAtCap { kill: &'a Pulse, death: &'a Pulse },
    /// Two kills and a +2 edit, but only one point of modeled headroom.
    DoubleKillAtCap { kill: &'a Pulse },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RewardDetail<'a> {
    pub pattern: RewardPattern<'a>,
    /// One of the combat statistics has no earlier observation.
    pub initial_stat: bool,
}

impl History {
    /// Every positive R5 pulse whose first unmixed candidate matches this step.
    /// This includes shared matches, modeled caps and repeated reward values.
    pub fn matching_pulses(&self, index: usize) -> impl Iterator<Item = &Pulse> {
        self.steps
            .get(index)
            .into_iter()
            .flat_map(|s| &s.pulses)
            .filter_map(|&i| self.pulses.get(i))
            .filter(move |p| p.comparison.first == Some(index))
    }

    /// Reverse lookup of paired orb receipts with an equal first candidate.
    pub fn matching_pickups(&self, index: usize) -> impl Iterator<Item = &Pickup> {
        self.pickups
            .iter()
            .filter(move |p| p.comparison.first == Some(index))
    }

    /// Inspect a step by index. Timing is measured relative to its balance
    /// write. The previous-write test never searches past an intervening step.
    #[must_use]
    pub fn reward_detail(&self, index: usize) -> Option<RewardDetail<'_>> {
        let step = self.steps.get(index)?;
        let c = step.conditional?;
        if c.removed != 0 || !(1..=2).contains(&c.grant) || step.action_gate.is_some() {
            return None;
        }
        let ms = step.step.time_ms;
        let mut actions = step
            .actions
            .iter()
            .filter_map(|&i| self.actions.get(i))
            .filter(|a| ms.checked_sub(a.time_ms).is_some_and(|lag| lag <= 50));
        let first = actions.next()?;
        let second = actions.next();
        let verified = |a: &Action| {
            a.player == step.player && a.witness.source.time_ms == ms && a.native_event.is_some()
        };
        if actions.next().is_some() || !verified(first) || second.is_some_and(|a| !verified(a)) {
            return None;
        }
        let role = first.role;
        let count = 1 + i64::from(second.is_some_and(|a| a.role == role));
        let mut initial_stat = self.statistic(step, role, count)?;
        let pattern = if let Some(other) = second {
            if first.native_event? == other.native_event? {
                return None;
            }
            if role != other.role {
                initial_stat |= self.statistic(step, other.role, 1)?;
            }
            self.two_actions(index, step, first, other)?
        } else if c.grant == 1 && role != Role::Orb && step.pulses.is_empty() {
            let pulse = one(self.pulses.iter().filter(|p| {
                p.comparison.prior == Some(index)
                    && matches!(p.position.source.time_ms.checked_sub(ms), Some(1..=1000))
            }))?;
            let last = step.step.acquired.or(step.step.held)?.position;
            if !pulse.comparison.candidates.is_empty()
                || pulse.player != Some(step.player)
                || pulse.prior_slot.is_some()
                || pulse.amount != 1
                || pulse.role != Some(role)
                || pulse.position.field_row_ordinal <= last.field_row_ordinal
                || pulse.position.source.packet_id < last.source.packet_id
            {
                return None;
            }
            RewardPattern::LateEdit {
                pulse,
                delay_ms: pulse.position.source.time_ms - ms,
            }
        } else {
            return None;
        };
        Some(RewardDetail {
            pattern,
            initial_stat,
        })
    }

    fn two_actions(
        &self,
        index: usize,
        step: &Entry,
        a: &Action,
        b: &Action,
    ) -> Option<RewardPattern<'_>> {
        let pulse = |i: usize| {
            let p = self.pulses.get(i)?;
            (p.player == Some(step.player)
                && p.prior_slot.is_none()
                && p.position.source.time_ms == step.step.time_ms
                && p.comparison.candidates.first() == Some(&index))
            .then_some(p)
        };
        let at_cap = |p: &Pulse| {
            let prior = p
                .comparison
                .prior
                .and_then(|i| self.steps.get(i))?
                .step
                .balance
                .held?;
            let cost = step.cost?;
            (p.comparison.cost == Some(cost)
                && step.step.balance.held == Some(cost)
                && prior.checked_add(1) == Some(cost))
            .then_some(())
        };
        use Role::{Death, Kill};
        match (
            a.role,
            b.role,
            step.conditional?.grant,
            step.pulses.as_slice(),
        ) {
            (Death, Kill, grant, &[i, j]) | (Kill, Death, grant, &[i, j]) => {
                let (p, q) = (pulse(i)?, pulse(j)?);
                let (kill, death) = if p.role == Some(Kill) { (p, q) } else { (q, p) };
                if kill.role != Some(Kill)
                    || death.role != Some(Death)
                    || kill.amount != 1
                    || death.amount != 1
                {
                    return None;
                }
                if grant == 2 {
                    return Some(RewardPattern::KillAndDeath { kill, death });
                }
                at_cap(kill)?;
                at_cap(death)?;
                (kill.comparison.prior == death.comparison.prior)
                    .then_some(RewardPattern::KillAndDeathAtCap { kill, death })
            }
            (Kill, Kill, 1, &[i]) => {
                let kill = pulse(i)?;
                at_cap(kill)?;
                (kill.role == Some(Kill) && kill.amount == 2)
                    .then_some(RewardPattern::DoubleKillAtCap { kill })
            }
            _ => None,
        }
    }

    /// Iterate additional patterns without changing the existing step list.
    pub fn reward_details(&self) -> impl Iterator<Item = (&Entry, RewardDetail<'_>)> {
        self.steps
            .iter()
            .enumerate()
            .filter_map(|(i, step)| self.reward_detail(i).map(|detail| (step, detail)))
    }
}
