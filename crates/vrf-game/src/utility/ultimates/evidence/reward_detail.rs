#![forbid(unsafe_code)]

//! Cases beyond the single-action gate. Pulses remain independent when
//! a full balance caps the grant or an edit arrives after the counter.
use super::{Entry, History, Pickup, Pulse, Role};
use crate::projection::one;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RewardPattern<'a> {
    LateEdit { pulse: &'a Pulse, delay_ms: u32 },
    KillAndDeath { kill: &'a Pulse, death: &'a Pulse },
    KillAndDeathAtCap { kill: &'a Pulse, death: &'a Pulse },
    DoubleKillAtCap { kill: &'a Pulse },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RewardDetail<'a> {
    pub pattern: RewardPattern<'a>,
    pub initial_stat: bool,
}

impl History {
    pub fn matching_pulses(&self, index: usize) -> impl Iterator<Item = &Pulse> {
        self.steps
            .get(index)
            .into_iter()
            .flat_map(|v| &v.pulses)
            .filter_map(|&i| self.pulses.get(i))
            .filter(move |p| p.comparison.first == Some(index))
    }
    pub fn matching_pickups(&self, index: usize) -> impl Iterator<Item = &Pickup> {
        self.pickups
            .iter()
            .filter(move |v| v.comparison.first == Some(index))
    }
    pub fn reward_details(&self) -> impl Iterator<Item = (&Entry, RewardDetail<'_>)> {
        self.steps
            .iter()
            .enumerate()
            .filter_map(|(i, s)| Some((s, self.reward_detail(i)?)))
    }
    pub fn reward_detail(&self, index: usize) -> Option<RewardDetail<'_>> {
        let step = self.steps.get(index)?;
        let c = step.conditional?;
        if step.action_gate.is_some() || c.removed != 0 || !(1..=2).contains(&c.grant) {
            return None;
        }
        let time = step.step.time_ms;
        let mut near = step
            .actions
            .iter()
            .filter_map(|&i| self.actions.get(i))
            .filter(|a| matches!(time.checked_sub(a.time_ms), Some(0..=50)));
        let a = near.next()?;
        let b = near.next();
        let verified = |a: &super::Action| {
            a.player == step.player && a.witness.source.time_ms == time && a.native_event.is_some()
        };
        if near.next().is_some() || !verified(a) || b.is_some_and(|v| !verified(v)) {
            return None;
        }
        let count = 1 + i64::from(b.is_some_and(|v| v.role == a.role));
        let mut initial_stat = self.statistic(step, a.role, count)?;
        let pattern = match b {
            Some(b) if a.native_event != b.native_event => {
                if a.role != b.role {
                    initial_stat |= self.statistic(step, b.role, 1)?;
                }
                self.pair_reward(index, step, a.role, b.role)?
            }
            None if c.grant == 1 && a.role != Role::Orb && step.pulses.is_empty() => {
                let pulse = one(self.pulses.iter().filter(|p| {
                    p.comparison.prior == Some(index)
                        && matches!(p.position.source.time_ms.checked_sub(time), Some(1..=1000))
                }))?;
                let last = step.step.acquired.or(step.step.held)?.position;
                if !pulse.comparison.candidates.is_empty()
                    || pulse.player != Some(step.player)
                    || pulse.prior_slot.is_some()
                    || pulse.amount != 1
                    || pulse.role != Some(a.role)
                    || pulse.position.field_row_ordinal <= last.field_row_ordinal
                    || pulse.position.source.packet_id < last.source.packet_id
                {
                    return None;
                }
                RewardPattern::LateEdit {
                    pulse,
                    delay_ms: pulse.position.source.time_ms - time,
                }
            }
            _ => return None,
        };
        Some(RewardDetail {
            pattern,
            initial_stat,
        })
    }
    fn pair_reward(
        &self,
        index: usize,
        step: &Entry,
        a: Role,
        b: Role,
    ) -> Option<RewardPattern<'_>> {
        use Role::{Death, Kill};
        let pulse = |i: usize| {
            self.pulses.get(i).filter(|p| {
                p.player == Some(step.player)
                    && p.prior_slot.is_none()
                    && p.position.source.time_ms == step.step.time_ms
                    && p.comparison.candidates.first() == Some(&index)
            })
        };
        let capped = |p: &Pulse| {
            let cost = step.cost?;
            let held = self.steps.get(p.comparison.prior?)?.step.balance.held?;
            (p.comparison.cost == Some(cost)
                && step.step.balance.held == Some(cost)
                && held.checked_add(1) == Some(cost))
            .then_some(())
        };
        match (a, b, step.conditional?.grant, &*step.pulses) {
            (Death, Kill, grant, &[i, j]) | (Kill, Death, grant, &[i, j]) => {
                let (x, y) = (pulse(i)?, pulse(j)?);
                let (kill, death) = if x.role == Some(Kill) { (x, y) } else { (y, x) };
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
                capped(kill)?;
                capped(death)?;
                (kill.comparison.prior == death.comparison.prior)
                    .then_some(RewardPattern::KillAndDeathAtCap { kill, death })
            }
            (Kill, Kill, 1, &[i]) => {
                let kill = pulse(i)?;
                capped(kill)?;
                (kill.amount == 2 && kill.role == Some(Kill))
                    .then_some(RewardPattern::DoubleKillAtCap { kill })
            }
            _ => None,
        }
    }
}
