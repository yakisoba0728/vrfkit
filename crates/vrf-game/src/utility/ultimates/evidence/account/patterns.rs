#![forbid(unsafe_code)]

//! Pattern priority is deliberate. A reset or temporary charge precedes
//! an action match. Supplemental evidence cannot replace a primary pattern.
use super::*;
use smallvec::SmallVec;
use std::collections::BTreeSet;

fn distinct(actions: &[&Action]) -> BTreeSet<Role> {
    actions.iter().map(|a| a.role).collect()
}

impl History {
    pub(super) fn classify(
        &self,
        s: &mut Entry,
        series: &Series,
        table: Option<&RoundTable>,
        open: Option<u32>,
        overtime: bool,
    ) {
        let ms = s.step.time_ms;
        let near = s
            .actions
            .iter()
            .map(|&i| &self.actions[i])
            .filter(|a| ms - a.time_ms <= 50)
            .collect::<SmallVec<[_; 4]>>();
        let same_round = series
            .uses
            .iter()
            .copied()
            .filter(|&i| {
                s.round_number.is_some()
                    && table.and_then(|t| round(t, self.use_groups[i].time_ms, 0)) == s.round_number
            })
            .collect::<BTreeSet<_>>();
        s.action_gate = self.gate(s, &near);
        s.grant_pattern = self
            .grant(s, &near, table, open, overtime)
            .or_else(|| self.additional(s, &near, open));
        s.debit_pattern = self.debit(s, open, &same_round, overtime);
        if s.debit_pattern == Some(Debit::Other)
            && s.phase == Some(RoundPhase::RoundStart)
            && open.is_some()
        {
            s.reset_span = table.and_then(|t| self.span_before_reset(t, s));
        }
    }

    fn span_before_reset(&self, table: &RoundTable, s: &Entry) -> Option<usize> {
        let time = s.step.time_ms;
        // Keep the physical order for phase_before. Adjacency here uses
        // phase_at's chronological order, including ordinal ties.
        let last = table.phase_at(time)?;
        let prior = table
            .transitions
            .iter()
            .filter(|p| (p.time_ms, p.field_row_ordinal) < (last.time_ms, last.field_row_ordinal))
            .max_by_key(|p| (p.time_ms, p.field_row_ordinal))?;
        if prior.phase != RoundPhase::Reset
            || last.phase != RoundPhase::RoundStart
            || last.time_ms != time
        {
            return None;
        }
        one(self.spans.iter().enumerate().filter_map(|(i, span)| {
            (span.player == s.player && span.end.is_some_and(|p| p.source.time_ms == prior.time_ms))
                .then_some(i)
        }))
    }

    pub(in crate::utility::ultimates::evidence) fn statistic(
        &self,
        s: &Entry,
        role: Role,
        count: i64,
    ) -> Option<bool> {
        if !matches!(role, Role::Kill | Role::Death) {
            return Some(false);
        }
        let (current, previous) = one(s.markers.iter().filter_map(|&i| {
            let marker = self.markers.get(i)?;
            match marker.signal {
                Signal::Statistic {
                    role: r,
                    value,
                    previous,
                } if r == role && marker.position.source.time_ms == s.step.time_ms => {
                    Some((value, previous))
                }
                _ => None,
            }
        }))?;
        (i64::from(current) - i64::from(previous.unwrap_or_default()) == count)
            .then_some(previous.is_none())
    }

    fn gate(&self, s: &Entry, near: &[&Action]) -> Option<Gate> {
        let change = s.conditional.filter(|c| c.grant > 0 && c.removed == 0)?;
        let time = s.step.time_ms;
        let role = near.first()?.role;
        if near.iter().any(|a| a.role != role) {
            return None;
        }
        let mut pulses = s
            .pulses
            .iter()
            .map(|&i| &self.pulses[i])
            .filter(|p| p.position.source.time_ms == time);
        if role == Role::Orb {
            return (near.len() == 1
                && change.grant == 1
                && pulses.next().is_none()
                && near[0].witness.source.time_ms == time
                && near[0].last_row < s.first.field_row_ordinal)
                .then_some(Gate {
                    role,
                    initial_stat: false,
                });
        }
        let pulse = one(pulses)?;
        if pulse.role != Some(role)
            || i64::from(pulse.amount) != change.grant
            || !(change.grant == 1 || role == Role::Kill && change.grant == 2)
            || near.len() as i64 != change.grant
            || (role != Role::Death && near.iter().any(|a| a.witness.source.time_ms != time))
        {
            return None;
        }
        Some(Gate {
            role,
            initial_stat: self.statistic(s, role, change.grant)?,
        })
    }

    fn returned(&self, s: &Entry, table: Option<&RoundTable>) -> Option<Grant> {
        let possession = &self.returns[s.possession?];
        let minimum = s
            .round_number
            .and_then(|n| n.checked_sub(1))
            .and_then(|n| table?.starts.get(n as usize))
            .map_or(0, |r| r.time_ms);
        let window = minimum..=possession.form.source.time_ms;
        if !self
            .actions
            .iter()
            .any(|a| a.player == s.player && a.role == Role::Death && window.contains(&a.time_ms))
        {
            return None;
        }
        let body = possession.body.source.actor_net_guid;
        let respawn = one(s.markers.iter().map(|&i| &self.markers[i]).filter(|m| {
            m.position.source.actor_net_guid == body && matches!(m.signal, Signal::Respawn { .. })
        }))?;
        if !respawn.incremented() {
            return None;
        }
        let calls = || {
            s.life
                .iter()
                .map(|&i| &self.life[i])
                .filter(|c| c.body == body)
        };
        one(calls().filter(|c| c.caster.is_none()))?;
        match s.phase? {
            RoundPhase::RoundStart if calls().all(|c| c.caster.is_none()) => Some(Grant::ReturnBuy),
            RoundPhase::BuyPhaseEnd
                if calls().any(|c| {
                    c.caster.is_some_and(|p| p != s.player)
                        && c.last_row < s.first.field_row_ordinal
                }) =>
            {
                Some(Grant::ReturnLive)
            }
            _ => None,
        }
    }

    fn grant(
        &self,
        s: &Entry,
        near: &[&Action],
        table: Option<&RoundTable>,
        open: Option<u32>,
        ot: bool,
    ) -> Option<Grant> {
        let c = s.conditional.filter(|c| c.grant > 0)?;
        if s.reset.is_some_and(|r| r.kind == Boundary::Overtime) {
            return Some(Grant::Overtime);
        }
        if ot {
            return Some(Grant::OvertimeReward);
        }
        if self.mode == Some(Mode::Swiftplay)
            && s.phase == Some(RoundPhase::RoundStart)
            && matches!(open, Some(0 | 4))
            && c.removed == 0
            && s.step.balance.held.map(i64::from) == Some(c.grant)
        {
            return Some(Grant::SwiftOpening);
        }
        if let Some(on) = one(s
            .markers
            .iter()
            .filter_map(|&i| match self.markers[i].signal {
                Signal::TemporaryCharge(v) => Some(v),
                _ => None,
            }))
        {
            return Some(if on {
                Grant::TemporaryOn
            } else {
                Grant::TemporaryOff
            });
        }
        if c.removed != 0 {
            return None;
        }
        if c.grant == 1 {
            if let Some(kind) = self.returned(s, table) {
                return Some(kind);
            }
        }
        let roles = if near.is_empty() {
            s.actions.iter().map(|&i| self.actions[i].role).collect()
        } else {
            distinct(near)
        };
        if roles == BTreeSet::from([Role::Kill, Role::Death]) {
            return Some(if near.is_empty() {
                Grant::LaterDeathKill
            } else {
                Grant::BothKillDeath
            });
        }
        let role = one(roles.into_iter())?;
        Some(match (role, near) {
            (_, []) => Grant::Later(role),
            (Role::Kill, [_, _]) if c.grant == 2 => Grant::DoubleKill,
            (Role::Orb, [action]) if action.time_ms != s.step.time_ms => Grant::Later(role),
            _ => Grant::Action(role),
        })
    }

    fn additional(&self, s: &Entry, near: &[&Action], open: Option<u32>) -> Option<Grant> {
        let c = s.conditional.filter(|c| c.grant > 0)?;
        let ms = s.step.time_ms;
        let pulse = one(s
            .pulses
            .iter()
            .map(|&i| &self.pulses[i])
            .filter(|p| i64::from(p.amount) == c.grant));
        let death = one(s
            .markers
            .iter()
            .filter_map(|&i| match self.markers[i].signal {
                Signal::Statistic {
                    role: Role::Death,
                    value,
                    previous,
                } => Some(i64::from(value) - i64::from(previous.unwrap_or_default())),
                _ => None,
            }));
        if let Some(p) = pulse.filter(|p| p.role == Some(Role::Death) && death == Some(c.grant)) {
            let at = p.position.source.time_ms;
            if at < ms
                && p.comparison
                    .delay_ms
                    .is_some_and(|d| d > 0 && at.saturating_add(d) == ms)
            {
                return Some(Grant::DelayedDeathReward);
            }
            if c.removed > 0
                && at == ms
                && one(s
                    .actions
                    .iter()
                    .map(|&i| &self.actions[i])
                    .filter(|a| a.role == Role::Death && a.witness.source.time_ms == ms))
                .is_some()
            {
                return Some(Grant::MixedDeath);
            }
        }
        if c.removed != 0 {
            return None;
        }
        if let Some(p) =
            pulse.filter(|p| p.position.source.time_ms == ms && distinct(near).len() > 1)
        {
            if let Some(a) = one(near.iter().filter(|a| a.witness.source.time_ms == ms)) {
                if p.role == Some(a.role) {
                    return Some(Grant::Overlap(a.role));
                }
            }
        }
        if open.is_some() && c.grant == 1 && s.phase == Some(RoundPhase::RoundStart) {
            let reset = one(s
                .life
                .iter()
                .map(|&i| &self.life[i])
                .filter(|l| l.caster.is_none()));
            let marker = one(s
                .markers
                .iter()
                .map(|&i| &self.markers[i])
                .filter(|v| matches!(v.signal, Signal::Respawn { .. })));
            if reset
                .zip(marker)
                .is_some_and(|(l, m)| l.body == m.position.source.actor_net_guid && m.incremented())
            {
                return Some(Grant::Respawn);
            }
        }
        (s.actions.is_empty()
            && s.pulses.is_empty()
            && s.markers.is_empty()
            && s.life.is_empty()
            && s.cost.is_some_and(|cost| {
                s.step.balance.held == Some(cost) && c.grant <= i64::from(cost)
            }))
        .then_some(Grant::BalanceFill)
    }

    fn debit(
        &self,
        s: &Entry,
        open: Option<u32>,
        same: &BTreeSet<usize>,
        ot: bool,
    ) -> Option<Debit> {
        s.conditional.filter(|v| v.removed > 0)?;
        if let Some(reset) = s.reset {
            return Some(match reset.kind {
                Boundary::Half => Debit::Half,
                Boundary::Overtime => Debit::Overtime,
            });
        }
        if ot {
            return Some(Debit::OvertimeReward);
        }
        let time = s.step.time_ms;
        let active = || s.active.iter().map(|&i| &self.spans[i]);
        let ending = active().any(|span| span.end.is_some_and(|v| v.source.time_ms == time));
        Some(if s.phase == Some(RoundPhase::Reset) && ending {
            Debit::OtherReset
        } else if s
            .markers
            .iter()
            .any(|&i| self.markers[i].signal == Signal::TemporaryCharge(false))
        {
            Debit::Recast
        } else if !s.near_uses.is_empty() {
            Debit::NearUse
        } else if active().any(|span| {
            span.end
                .is_some_and(|p| matches!(time.checked_sub(p.source.time_ms), Some(0..=50)))
                && span.uses.iter().any(|i| same.contains(i))
        }) {
            Debit::FlagEnd
        } else if active().any(|v| v.start.source.time_ms == time) {
            Debit::FlagStart
        } else if !same.is_empty() {
            Debit::OtherUse
        } else if ending && s.phase == Some(RoundPhase::RoundStart) && open.is_some() {
            Debit::CrossEnd
        } else if !s.casts.is_empty() {
            Debit::CastOnly
        } else {
            Debit::Other
        })
    }
}
