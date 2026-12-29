//! Associations use clock windows, exact field witnesses and explicit
//! baseline conventions. No arithmetic is changed by a modeled cost.
use super::{signals::Switch, *};
use crate::gameplay::{
    RoundTable,
    health::{EvidenceKind, EvidenceValue},
};
use std::collections::BTreeSet;

pub(super) fn one<T>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let item = values.next()?;
    values.next().is_none().then_some(item)
}

fn delta(c: Change) -> i64 {
    c.grant - c.removed
}

impl Entry {
    fn new(player: u32, step: Step, chain: &mut arithmetic::Chain) -> Option<Self> {
        let first = step.held.or(step.acquired)?.position;
        let (status, conditional_status, conditional) = chain.observe(step, first);
        Some(Self {
            player,
            step,
            first,
            status,
            conditional_status,
            conditional,
            phase: None,
            round_number: None,
            cost: None,
            reset: None,
            possession: None,
            actions: vec![],
            pulses: vec![],
            markers: vec![],
            life: vec![],
            near_uses: vec![],
            active: vec![],
            reset_span: None,
            casts: vec![],
            grant_pattern: None,
            debit_pattern: None,
            action_gate: None,
        })
    }
}

fn compare(
    rows: &[Entry],
    series: &[usize],
    ms: u32,
    amount: u32,
    cost: Option<i32>,
    after: Option<u64>,
) -> Comparison {
    let n = series.partition_point(|&i| rows[i].step.time_ms < ms);
    let prior = n
        .checked_sub(1)
        .map(|index| series[index])
        .filter(|&i| rows[i].status.valid());
    let at_cap = prior
        .and_then(|i| rows[i].step.balance.held)
        .zip(cost)
        .map(|(h, c)| h == c);
    let candidates: Vec<_> = series[n..]
        .iter()
        .copied()
        .take_while(|&i| rows[i].step.time_ms <= ms.saturating_add(500))
        .filter(|&i| {
            rows[i]
                .conditional
                .is_some_and(|c| c.grant > 0 && c.removed == 0)
                && after.is_none_or(|ordinal| rows[i].first.field_row_ordinal > ordinal)
        })
        .collect();
    let first = candidates.first().copied().filter(|&i| {
        rows[i]
            .conditional
            .is_some_and(|c| delta(c) == i64::from(amount))
    });
    Comparison {
        prior,
        cost,
        at_cap,
        candidates,
        first,
        delay_ms: first.map(|i| rows[i].step.time_ms - ms),
    }
}

/// An agent observed earlier remains useful for a later disconnected reset.
/// Conflicting ordinary bodies do not establish a unique historical agent.
#[derive(Default)]
struct Agents(BTreeMap<u32, Vec<(Position, Agent)>>);
impl Agents {
    fn collect(context: &Context) -> Self {
        let mut agents = Self::default();
        let mut cursor = context.cursor();
        for e in &context.bindings {
            let pawn = match (e.kind, e.value) {
                (EvidenceKind::PlayerState, Some(EvidenceValue::Reference(_))) => {
                    e.source.actor_net_guid
                }
                (EvidenceKind::SpawnedCharacter, Some(EvidenceValue::Reference(p))) => p,
                _ => continue,
            };
            cursor.before(e.row_ordinal + 1);
            let Some(body) = cursor.prior.body(pawn, e.source) else {
                continue;
            };
            if let Some(agent) = context
                .actors()
                .get(pawn)
                .and_then(|a| Agent::from_character_class(&a.class))
            {
                let at = Position {
                    field_row_ordinal: e.row_ordinal,
                    source: e.source,
                };
                agents
                    .0
                    .entry(body.player_state_net_guid)
                    .or_default()
                    .push((at, agent));
            }
        }
        agents
    }
    fn at(&self, state: u32, at: Position) -> Option<Agent> {
        let mut candidates = self
            .0
            .get(&state)?
            .iter()
            .filter(|(p, _)| p.precedes(at))
            .map(|(_, a)| *a);
        let first = candidates.next()?;
        candidates.all(|a| a == first).then_some(first)
    }
}

fn round(table: &RoundTable, ms: u32, tolerance: u32) -> Option<u32> {
    table
        .starts
        .iter()
        .rev()
        .find(|r| r.time_ms <= ms.saturating_add(tolerance))
        .map(|r| r.round_number)
}

fn opening(table: &RoundTable, ms: u32) -> Option<u32> {
    one(table.starts.iter().filter(|r| r.time_ms.abs_diff(ms) <= 1)).map(|r| r.round_number)
}

fn boundary(
    mode: Option<Mode>,
    s: &Entry,
    table: &RoundTable,
    switches: &[Switch],
    edits: &[&rewards::Edit],
) -> Option<Reset> {
    let ms = s.step.time_ms;
    let transition = one(table
        .transitions
        .iter()
        .filter(|p| p.phase == RoundPhase::Reset && p.time_ms == ms))?;
    let prior_starts = table.starts.iter().filter(|r| r.time_ms < ms).count();
    let switch = one(switches.iter().filter(|e| {
        ms.checked_sub(e.time_ms)
            .is_some_and(|d| (1..=50).contains(&d))
    }))?;
    if switch.completed as usize + 1 != prior_starts {
        return None;
    }
    let (kind, label) = match (mode?, prior_starts, s.step.balance.held) {
        (Mode::Bomb, 24.., _) => (Boundary::Overtime, "OvertimeStart"),
        (Mode::Bomb, 12, Some(0)) => (Boundary::Half, "GameStart"),
        (Mode::Swiftplay, 4, Some(0)) => (Boundary::Half, "RoundNumStart"),
        _ => return None,
    };
    let reward = one(edits.iter().filter(|e| {
        e.value.name.as_deref() == Some(label)
            && e.value.grant_strategy == Some(0)
            && e.value.source == Some(0)
    }))?
    .position;
    let next_start = table
        .starts
        .iter()
        .find(|r| r.time_ms > ms)
        .map(|r| r.event_row_ordinal);
    Some(Reset {
        kind,
        switch_event: switch.event,
        switch_ms: switch.time_ms,
        transition_row: transition.field_row_ordinal,
        prior_starts,
        next_start,
        reward,
        missing_player: edits
            .iter()
            .any(|e| e.value.name.as_deref() == Some("MissingPlayer(s)")),
    })
}

impl History {
    pub(super) fn account(
        &mut self,
        context: &Context,
        table: Option<&RoundTable>,
        switches: &[Switch],
        rewards: &rewards::History,
        orbs: &orbs::History,
    ) {
        let agents = Agents::collect(context);
        let cost = |cursor: &mut crate::gameplay::review::Cursor<'_>, player: u32, at: Position| {
            cursor.before(at.field_row_ordinal);
            let agent = if let Some(body) = cursor.body(player, at.source) {
                Agent::from_character_class(&context.actors().get(body.character_net_guid)?.class)?
            } else {
                agents.at(player, at)?
            };
            modeled_cost(context.stream.branch.as_deref()?, self.mode, agent)
        };
        if let Ok(balances) = &self.balances {
            for (&player, state) in &balances.players {
                let mut chain = arithmetic::Chain::default();
                self.steps.extend(
                    state
                        .steps()
                        .iter()
                        .filter_map(|&s| Entry::new(player, s, &mut chain)),
                );
            }
            self.steps
                .sort_unstable_by_key(|s| s.first.field_row_ordinal);
        }
        let mut series = BTreeMap::<u32, Vec<usize>>::new();
        let mut cursor = context.cursor();
        for (i, s) in self.steps.iter_mut().enumerate() {
            series.entry(s.player).or_default().push(i);
            s.cost = cost(&mut cursor, s.player, s.first);
        }
        let mut edits = BTreeMap::<(u32, u32), Vec<&rewards::Edit>>::new();
        let mut cursor = context.cursor();
        for (edit, r) in rewards.edits.iter().enumerate() {
            let player = r.binding.player();
            let ms = r.position.source.time_ms;
            if let Some(p) = player {
                edits.entry((p, ms)).or_default().push(r);
            }
            if let Some(amount) = r.amount() {
                let comparison = player
                    .map(|p| {
                        compare(
                            &self.steps,
                            series.entry(p).or_default(),
                            ms,
                            amount,
                            cost(&mut cursor, p, r.position),
                            None,
                        )
                    })
                    .unwrap_or_default();
                self.pulses.push(Pulse {
                    edit,
                    prior_slot: r.prior_slot,
                    player,
                    amount,
                    role: r.role(),
                    position: r.position,
                    comparison,
                });
            }
        }
        let mut cursor = context.cursor();
        for (receipt, c) in orbs.receipts.iter().enumerate() {
            let (a, b) = (orbs.calls[c.first], orbs.calls[c.second]);
            let comparison = compare(
                &self.steps,
                series.entry(a.player).or_default(),
                a.first.source.time_ms,
                1,
                cost(&mut cursor, a.player, a.first),
                Some(b.last_row()),
            );
            self.pickups.push(Pickup {
                receipt,
                comparison,
            });
        }
        for (i, mut entry) in std::mem::take(&mut self.steps).into_iter().enumerate() {
            let key = (entry.player, entry.step.time_ms);
            self.correlate(
                &mut entry,
                i,
                table,
                switches,
                edits.get(&key).map_or(&[], Vec::as_slice),
            );
            self.steps.push(entry);
        }
    }

    fn correlate(
        &self,
        s: &mut Entry,
        index: usize,
        table: Option<&RoundTable>,
        switches: &[Switch],
        edits: &[&rewards::Edit],
    ) {
        let player = s.player;
        let ms = s.step.time_ms;
        s.phase = table.and_then(|t| t.phase_at(ms)).map(|p| p.phase);
        s.round_number = table.and_then(|t| round(t, ms, 1));
        s.reset = table.and_then(|t| boundary(self.mode, s, t, switches, edits));
        let at_open = table.and_then(|t| opening(t, ms));
        s.actions = self
            .actions
            .iter()
            .enumerate()
            .filter_map(|(i, a)| {
                (a.player == player && a.time_ms <= ms && ms - a.time_ms <= 500).then_some(i)
            })
            .collect();
        s.pulses = self
            .pulses
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                (p.comparison.first == Some(index)
                    || p.player == Some(player) && p.position.source.time_ms == ms)
                    .then_some(i)
            })
            .collect();
        s.markers = self
            .markers
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                (m.player == Some(player) && m.position.source.time_ms == ms).then_some(i)
            })
            .collect();
        s.life = self
            .life
            .iter()
            .enumerate()
            .filter_map(|(i, l)| {
                (l.player == player && l.position.source.time_ms == ms).then_some(i)
            })
            .collect();
        s.possession = one(self.returns.iter().enumerate().filter_map(|(i, r)| {
            (r.player == player && r.body.source.time_ms <= ms && ms - r.body.source.time_ms <= 500)
                .then_some(i)
        }));
        s.active = self
            .spans
            .iter()
            .enumerate()
            .filter_map(|(i, f)| {
                (f.player == player
                    && f.start.source.time_ms <= ms.saturating_add(50)
                    && f.end
                        .is_none_or(|p| p.source.time_ms.saturating_add(50) >= ms))
                .then_some(i)
            })
            .collect();
        s.casts = self
            .casts
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                (c.player == player && Some(c.round_number) == s.round_number).then_some(i)
            })
            .collect();
        let same_round = self
            .use_groups
            .iter()
            .enumerate()
            .filter_map(|(i, u)| {
                (u.player == player
                    && s.round_number.is_some()
                    && table.and_then(|t| round(t, u.time_ms, 0)) == s.round_number)
                    .then_some(i)
            })
            .collect::<BTreeSet<_>>();
        s.near_uses = self
            .use_groups
            .iter()
            .enumerate()
            .filter_map(|(i, u)| {
                (u.player == player && u.time_ms <= ms && ms - u.time_ms <= 50).then_some(i)
            })
            .collect();
        let ot = s.reset.is_none()
            && s.phase == Some(RoundPhase::Reset)
            && edits.iter().any(|e| {
                e.value.name.as_deref() == Some("OvertimeStart")
                    && e.value.source == Some(0)
                    && e.value.grant_strategy == Some(0)
            });
        s.action_gate = self.gate(s);
        s.grant_pattern = self
            .grant(s, table, at_open, ot)
            .or_else(|| self.additional_pattern(s, at_open));
        s.debit_pattern = self.debit(s, at_open, &same_round, ot);
        if s.debit_pattern == Some(Debit::Other)
            && s.phase == Some(RoundPhase::RoundStart)
            && at_open.is_some()
        {
            s.reset_span = table.and_then(|t| self.prior_reset_span(t, s.player, s.step.time_ms));
        }
    }

    fn prior_reset_span(&self, table: &RoundTable, player: u32, ms: u32) -> Option<usize> {
        let end = table.transitions.partition_point(|p| p.time_ms <= ms);
        let [.., reset, buy] = &table.transitions[..end] else {
            return None;
        };
        if reset.phase != RoundPhase::Reset
            || buy.phase != RoundPhase::RoundStart
            || buy.time_ms != ms
        {
            return None;
        }
        one(self.spans.iter().enumerate().filter_map(|(i, s)| {
            (s.player == player && s.end.is_some_and(|e| e.source.time_ms == reset.time_ms))
                .then_some(i)
        }))
    }

    /// These are patterns only. The stricter, independent gate stays unchanged.
    fn additional_pattern(&self, s: &Entry, open: Option<u32>) -> Option<Grant> {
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
        let actions = || s.actions.iter().map(|&i| &self.actions[i]);
        if let Some(p) = pulse.filter(|p| p.role == Some(Role::Death) && death == Some(c.grant)) {
            if p.comparison.delay_ms.is_some_and(|lag| lag > 0)
                && p.position.source.time_ms < ms
                && p.position
                    .source
                    .time_ms
                    .saturating_add(p.comparison.delay_ms?)
                    == ms
            {
                return Some(Grant::DelayedDeathReward);
            }
            if c.removed > 0
                && p.position.source.time_ms == ms
                && one(actions().filter(|a| {
                    a.role == Role::Death && a.witness.source.time_ms == ms
                }))
                .is_some()
            {
                return Some(Grant::MixedDeath);
            }
        }
        if c.removed != 0 {
            return None;
        }
        if let Some(p) = pulse.filter(|p| p.position.source.time_ms == ms) {
            let close = || actions().filter(|a| ms - a.time_ms <= 50);
            if close().map(|a| a.role).collect::<BTreeSet<_>>().len() > 1 {
                if let Some(direct) = one(close().filter(|a| a.witness.source.time_ms == ms)) {
                    if p.role == Some(direct.role) {
                        return Some(Grant::Overlap(direct.role));
                    }
                }
            }
        }
        if open.is_some() && c.grant == 1 && s.phase == Some(RoundPhase::RoundStart) {
            let call = one(s
                .life
                .iter()
                .map(|&i| &self.life[i])
                .filter(|l| l.caster.is_none()));
            let marker = one(s
                .markers
                .iter()
                .map(|&i| &self.markers[i])
                .filter(|m| matches!(m.signal, Signal::Respawn { .. })));
            if let (Some(l), Some(m)) = (call, marker) {
                if l.body == m.position.source.actor_net_guid
                    && matches!(m.signal,Signal::Respawn{previous:Some(old),value} if old.checked_add(1)==Some(value))
                {
                    return Some(Grant::Respawn);
                }
            }
        }
        if s.actions.is_empty()
            && s.pulses.is_empty()
            && s.markers.is_empty()
            && s.life.is_empty()
            && s.cost
                .is_some_and(|cost| s.step.balance.held == Some(cost) && c.grant <= i64::from(cost))
        {
            return Some(Grant::BalanceFill);
        }
        None
    }

    pub(super) fn statistic(&self, step: &Entry, role: Role, count: i64) -> Option<bool> {
        if !matches!(role, Role::Kill | Role::Death) {
            return Some(false);
        }
        let (n, prior) = one(step.markers.iter().filter_map(|&i| {
            let m = self.markers.get(i)?;
            match m.signal {
                Signal::Statistic {
                    role: r,
                    value,
                    previous,
                } if r == role && m.position.source.time_ms == step.step.time_ms => {
                    Some((value, previous))
                }
                _ => None,
            }
        }))?;
        (i64::from(n) - i64::from(prior.unwrap_or_default()) == count).then_some(prior.is_none())
    }

    fn gate(&self, s: &Entry) -> Option<Gate> {
        let ms = s.step.time_ms;
        let c = s.conditional?;
        if c.removed != 0 || c.grant <= 0 {
            return None;
        }
        let near: Vec<_> = s
            .actions
            .iter()
            .map(|&i| &self.actions[i])
            .filter(|a| ms - a.time_ms <= 50)
            .collect();
        let role = near.first()?.role;
        if near.iter().any(|a| a.role != role) {
            return None;
        }
        let mut pulses = s
            .pulses
            .iter()
            .map(|&i| &self.pulses[i])
            .filter(|p| p.position.source.time_ms == ms);
        if role == Role::Orb {
            return (near.len() == 1
                && c.grant == 1
                && pulses.next().is_none()
                && near[0].witness.source.time_ms == ms
                && near[0].last_row < s.first.field_row_ordinal)
                .then_some(Gate {
                    role,
                    initial_stat: false,
                });
        }
        let pulse = one(pulses)?;
        if pulse.role != Some(role)
            || i64::from(pulse.amount) != c.grant
            || !(c.grant == 1 || role == Role::Kill && c.grant == 2)
            || near.len() as i64 != c.grant
            || role != Role::Death && near.iter().any(|a| a.witness.source.time_ms != ms)
        {
            return None;
        }
        let initial_stat = self.statistic(s, role, c.grant)?;
        Some(Gate { role, initial_stat })
    }

    fn returned(&self, s: &Entry, table: Option<&RoundTable>) -> Option<Grant> {
        let r = &self.returns[s.possession?];
        let minimum = s
            .round_number
            .and_then(|n| n.checked_sub(1))
            .and_then(|n| table?.starts.get(n as usize))
            .map_or(0, |start| start.time_ms);
        if !self.actions.iter().any(|a| {
            a.player == s.player
                && a.role == Role::Death
                && a.time_ms >= minimum
                && a.time_ms <= r.form.source.time_ms
        }) {
            return None;
        }
        let actor = r.body.source.actor_net_guid;
        let respawn = one(s.markers.iter().map(|&i| &self.markers[i]).filter(|m| {
            m.position.source.actor_net_guid == actor && matches!(m.signal, Signal::Respawn { .. })
        }))?;
        if !matches!(respawn.signal,Signal::Respawn{previous:Some(old),value} if old.checked_add(1)==Some(value))
        {
            return None;
        }
        let calls = || {
            s.life
                .iter()
                .map(|&i| &self.life[i])
                .filter(|l| l.body == actor)
        };
        one(calls().filter(|l| l.caster.is_none()))?;
        match s.phase? {
            RoundPhase::RoundStart if calls().all(|l| l.caster.is_none()) => Some(Grant::ReturnBuy),
            RoundPhase::BuyPhaseEnd
                if calls().any(|l| {
                    l.caster.is_some_and(|c| c != s.player)
                        && l.last_row < s.first.field_row_ordinal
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
                Signal::TemporaryCharge(value) => Some(value),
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
            if let Some(role) = self.returned(s, table) {
                return Some(role);
            }
        }
        let near: Vec<_> = s
            .actions
            .iter()
            .map(|&i| &self.actions[i])
            .filter(|a| s.step.time_ms - a.time_ms <= 50)
            .collect();
        let roles: BTreeSet<_> = near.iter().map(|a| a.role).collect();
        let kd = BTreeSet::from([Role::Kill, Role::Death]);
        if roles == kd {
            return Some(Grant::BothKillDeath);
        }
        if let Some(role) = one(roles.into_iter()) {
            if role == Role::Kill && near.len() == 2 && c.grant == 2 {
                return Some(Grant::DoubleKill);
            }
            if role == Role::Orb && near.len() == 1 && near[0].time_ms != s.step.time_ms {
                return Some(Grant::Later(role));
            }
            return Some(Grant::Action(role));
        }
        if near.is_empty() {
            let wide = s
                .actions
                .iter()
                .map(|&i| self.actions[i].role)
                .collect::<BTreeSet<_>>();
            if wide == kd {
                return Some(Grant::LaterDeathKill);
            }
            return one(wide.into_iter()).map(Grant::Later);
        }
        None
    }

    fn debit(
        &self,
        s: &Entry,
        open: Option<u32>,
        same: &BTreeSet<usize>,
        ot: bool,
    ) -> Option<Debit> {
        s.conditional.filter(|c| c.removed > 0)?;
        if let Some(r) = s.reset {
            return Some(match r.kind {
                Boundary::Half => Debit::Half,
                Boundary::Overtime => Debit::Overtime,
            });
        }
        if ot {
            return Some(Debit::OvertimeReward);
        }
        let ms = s.step.time_ms;
        let spans = || s.active.iter().map(|&i| &self.spans[i]);
        let ends = spans().any(|f| f.end.is_some_and(|p| p.source.time_ms == ms));
        Some(if s.phase == Some(RoundPhase::Reset) && ends {
            Debit::OtherReset
        } else if s
            .markers
            .iter()
            .any(|&i| self.markers[i].signal == Signal::TemporaryCharge(false))
        {
            Debit::Recast
        } else if !s.near_uses.is_empty() {
            Debit::NearUse
        } else if spans().any(|f| {
            f.end
                .is_some_and(|p| p.source.time_ms <= ms && ms - p.source.time_ms <= 50)
                && f.uses.iter().any(|i| same.contains(i))
        }) {
            Debit::FlagEnd
        } else if spans().any(|f| f.start.source.time_ms == ms) {
            Debit::FlagStart
        } else if !same.is_empty() {
            Debit::OtherUse
        } else if ends && s.phase == Some(RoundPhase::RoundStart) && open.is_some() {
            Debit::CrossEnd
        } else if !s.casts.is_empty() {
            Debit::CastOnly
        } else {
            Debit::Other
        })
    }
}

#[cfg(test)]
mod tests {
    mod reward_detail;

    use super::*;
    use crate::gameplay::{
        PhaseTransition, RoundStart,
        tests::declaration,
        ultimates::{Balance, Write},
    };
    use crate::wire::RewardWrite;

    fn at(ms: u32, index: u64) -> Position {
        let mut row = declaration(1, 2, 4);
        row.time_ms = ms;
        Position::new(&row, index)
    }

    fn entry(ms: u32, amount: i64) -> Entry {
        let write = Write {
            position: at(ms, 40),
            value: 4,
        };
        Entry::new(
            2,
            Step {
                time_ms: ms,
                held: Some(write),
                acquired: None,
                balance: Balance {
                    held: Some(4),
                    acquired: Some(12),
                },
                change: Some(Change {
                    grant: amount,
                    removed: 0,
                }),
            },
            &mut arithmetic::Chain::known(at(0, 0)),
        )
        .unwrap()
    }

    #[test]
    fn reset_detail_refines_only_other_and_preserves_the_base_pattern() {
        let mut step = entry(200, 0);
        step.debit_pattern = Some(Debit::Other);
        assert_eq!(step.debit_with_reset(), Some(Debit::Other));
        step.reset_span = Some(0);
        assert_eq!(step.debit_with_reset(), Some(Debit::ResetThenBuy));
        assert_eq!(step.debit_pattern, Some(Debit::Other));
        step.debit_pattern = None;
        assert_eq!(step.debit_with_reset(), None);
    }

    fn fixture() -> History {
        let sample = crate::gameplay::tests::sample("13.11", &[]);
        Builder::default().finish(
            &sample,
            &Context::default(),
            None,
            None,
            &rewards::History::default(),
            &orbs::History::default(),
        )
    }

    #[test]
    fn a_later_game_flag_does_not_explain_an_earlier_fill() {
        let s = entry(200, 1);
        for (t, row, expected) in [
            (199, 39, true),
            (200, 39, true),
            (200, 40, false),
            (200, 41, false),
            (201, 39, false),
        ] {
            let rule = AbilityRule {
                at: at(t, row),
                enabled: true,
            };
            assert_eq!(rule.before(&s), expected);
        }
    }

    #[test]
    fn reaching_cost_with_an_earlier_or_later_rule_cannot_establish_a_grant() {
        for (amount, cost) in [(7, 7), (2, 9)] {
            for (ms, row) in [(199, 39), (200, 39), (200, 41), (263, 41)] {
                let mut h = fixture();
                let mut s = entry(200, amount);
                s.cost = Some(cost);
                s.step.balance.held = Some(cost);
                h.ability_rules.push(AbilityRule {
                    at: at(ms, row),
                    enabled: true,
                });
                s.grant_pattern = h.additional_pattern(&s, None);
                assert_eq!(s.grant_pattern, Some(Grant::BalanceFill));
                assert_eq!(h.gate(&s), None);
                assert_eq!(h.grant(&s, None, None, false), None);
                h.steps.push(s.clone());
                assert_eq!(h.unattributed_grants().next(), Some(&s));
                s.step.balance.held = Some(cost - 1);
                assert_eq!(h.additional_pattern(&s, None), None);
            }
        }
    }

    #[test]
    fn same_body_death_and_its_reward_and_control_remain_independent() {
        let mut h = fixture();
        let mut e = entry(200, 1);
        let player = e.player;
        let change = Marker {
            player: Some(player),
            position: at(200, 36),
            signal: Signal::Respawn {
                previous: Some(1),
                value: 2,
            },
        };
        let body = change.position.source.actor_net_guid;
        h.markers.push(change);
        h.life.push(Life {
            player,
            body,
            position: at(200, 34),
            last_row: 35,
            caster: None,
        });
        h.actions.push(Action {
            player,
            role: Role::Death,
            time_ms: 75,
            native_event: Some(0),
            witness: at(80, 18),
            last_row: 18,
            indirect: false,
        });
        e.markers.push(0);
        e.life.push(0);
        e.phase = Some(RoundPhase::RoundStart);
        e.grant_pattern = h.additional_pattern(&e, Some(1));
        assert_eq!(e.grant_pattern, Some(Grant::Respawn));
        assert_eq!(h.grant(&e, None, Some(1), false), None);
        h.steps.push(e);
        let v = h.respawn_evidence(0).unwrap();
        assert_eq!(v.prior_death, Some(&h.actions[0]));
        assert!(v.possession.is_none() && v.death_reward.is_none());
        h.pulses.push(Pulse {
            edit: 0,
            player: Some(player),
            amount: 1,
            role: Some(Role::Death),
            position: at(200, 42),
            prior_slot: None,
            comparison: Comparison::default(),
        });
        h.steps[0].pulses.push(0);
        assert!(h.respawn_evidence(0).unwrap().death_reward.is_some());
        assert_eq!(h.unattributed_grants().count(), 1);
        assert_eq!(h.gate(&h.steps[0]), None);
        assert_eq!(h.returned(&h.steps[0], None), None);
        // Even a prior death and exact reward cannot replace the return link.
        h.returns.push(Return {
            player,
            form: at(100, 21),
            body: at(200, 32),
            controller: 16,
        });
        let mut with_return = h.steps[0].clone();
        with_return.possession = Some(0);
        assert_eq!(h.returned(&with_return, None), Some(Grant::ReturnBuy));
        h.returns[0].body.source.actor_net_guid += 2;
        assert_eq!(h.returned(&with_return, None), None);
        h.actions.push(h.actions[0]);
        assert!(h.respawn_evidence(0).unwrap().prior_death.is_none());
        h.actions.pop();
        h.actions[0].witness.source.actor_net_guid += 2;
        assert!(h.respawn_evidence(0).unwrap().prior_death.is_none());
        h.actions[0].witness.source.actor_net_guid = body;
        h.life.push(Life {
            player,
            body,
            position: at(120, 20),
            last_row: 21,
            caster: Some(8),
        });
        assert!(h.respawn_evidence(0).unwrap().prior_death.is_none());
        h.markers[0].signal = Signal::Respawn {
            previous: None,
            value: 2,
        };
        assert!(h.respawn_evidence(0).is_none());
        assert_eq!(h.respawns().count(), 0);
        assert!(h.respawn_evidence(1).is_none());
    }

    #[test]
    fn overlap_needs_one_same_time_wire_witness_and_preserves_the_gate() {
        let mut h = fixture();
        let mut s = entry(200, 1);
        s.cost = Some(4);
        assert_eq!(h.additional_pattern(&s, None), Some(Grant::BalanceFill));
        h.pulses.push(Pulse {
            edit: 0,
            player: Some(2),
            role: Some(Role::Kill),
            amount: 1,
            position: at(200, 46),
            prior_slot: None,
            comparison: Comparison::default(),
        });
        for (role, ms) in [(Role::Kill, 200), (Role::Plant, 210)] {
            h.actions.push(Action {
                player: 2,
                role,
                time_ms: 190,
                native_event: Some(1),
                witness: at(ms, 48),
                last_row: 48,
                indirect: false,
            });
        }
        s.pulses.push(0);
        s.actions.extend([0, 1]);
        assert_eq!(
            h.additional_pattern(&s, None),
            Some(Grant::Overlap(Role::Kill))
        );
        assert_eq!(h.gate(&s), None);
        h.actions[1].witness = at(200, 49);
        assert_eq!(h.additional_pattern(&s, None), None);
    }

    #[test]
    fn prior_flag_must_end_on_the_reset_itself() {
        let mut h = fixture();
        let mut table = RoundTable::default();
        table.transitions.extend([
            PhaseTransition {
                time_ms: 50,
                phase: RoundPhase::Reset,
                field_row_ordinal: 10,
            },
            PhaseTransition {
                time_ms: 200,
                phase: RoundPhase::RoundStart,
                field_row_ordinal: 50,
            },
        ]);
        h.spans.push(Active {
            player: 2,
            start: at(45, 9),
            end: Some(at(50, 11)),
            uses: vec![],
        });
        assert_eq!(h.prior_reset_span(&table, 2, 200), Some(0));
        assert_eq!(h.prior_reset_span(&table, 2, 201), None);
        assert_eq!(h.prior_reset_span(&table, 4, 200), None);
        h.spans[0].end = Some(at(51, 12));
        assert_eq!(h.prior_reset_span(&table, 2, 200), None);
    }

    #[test]
    fn a_later_amount_match_does_not_replace_an_earlier_candidate() {
        let rows = [entry(100, 1), entry(210, 2), entry(700, 1), entry(701, 1)];
        let c = compare(&rows, &[0, 1, 2, 3], 200, 1, Some(4), None);
        assert_eq!(c.prior, Some(0));
        assert_eq!(c.at_cap, Some(true));
        assert_eq!(c.candidates, [1, 2]);
        assert_eq!(c.first, None);
        assert_eq!(
            compare(&rows, &[2, 3], 200, 1, None, None).delay_ms,
            Some(500)
        );
        assert!(
            compare(&rows, &[2, 3], 200, 1, None, Some(40))
                .candidates
                .is_empty()
        );
    }

    #[test]
    fn a_complete_first_pair_is_conditional_and_one_sided_is_unknown() {
        let mut step = entry(10, 1).step;
        step.change = None;
        step.balance.acquired = Some(4);
        step.acquired = Some(Write {
            position: at(10, 41),
            value: 4,
        });
        let first = Entry::new(2, step, &mut arithmetic::Chain::default()).unwrap();
        assert!(first.measured().is_none());
        assert_eq!(
            first.conditional,
            Some(Change {
                grant: 4,
                removed: 0
            })
        );
        step.acquired = None;
        step.balance.acquired = None;
        assert_eq!(
            Entry::new(2, step, &mut arithmetic::Chain::default())
                .unwrap()
                .conditional,
            None
        );
    }

    fn checked(rows: &[(Option<i32>, Option<i32>)]) -> Vec<Entry> {
        let mut player = crate::gameplay::ultimates::Player::default();
        for (i, &(held, acquired)) in rows.iter().enumerate() {
            for (is_held, operand) in [(true, held), (false, acquired)] {
                if let Some(value) = operand {
                    let position = at((i + 1) as u32, i as u64 * 2 + u64::from(!is_held));
                    player.record(Write { position, value }, is_held).unwrap();
                }
            }
        }
        player.finish(Origin::FirstWrite);
        let mut chain = arithmetic::Chain::default();
        player
            .steps()
            .iter()
            .filter_map(|&s| Entry::new(2, s, &mut chain))
            .collect()
    }

    #[test]
    fn each_origin_requires_its_own_previous_valid_pair() {
        let s = checked(&[
            (Some(2), Some(4)),
            (Some(0), None),
            (Some(1), Some(7)),
            (Some(0), None),
        ]);
        assert_eq!(s[0].status, Check::Baseline);
        assert_eq!(s[0].conditional_status, Check::InitialMismatch);
        assert_eq!(s[1].measured().unwrap().removed, 2);
        assert_eq!(s[1].conditional_status, Check::MissingPair);
        assert_eq!(s[2].conditional_status, Check::Baseline);
        assert_eq!(s[3].conditional.unwrap().removed, 1);
        let zero = Totals::from_entries(&s, Origin::Zero);
        assert_eq!(
            (
                zero.observations,
                zero.changes,
                zero.baselines,
                zero.invalid
            ),
            (4, 1, 1, 2)
        );
        assert_eq!(zero.net(), -1);
    }

    #[test]
    fn bad_residuals_do_not_resurface_as_inherited_operands() {
        let s = checked(&[
            (Some(1), None),
            (None, Some(3)),
            (Some(2), Some(3)),
            (Some(3), None),
            (Some(1), None),
            (Some(1), Some(5)),
            (Some(10), None),
        ]);
        assert_eq!(s[0].status, Check::MissingPair);
        assert_eq!(s[1].status, Check::MissingPair);
        assert_eq!(s[2].status, Check::Baseline);
        assert_eq!(s[3].status, Check::NegativeResidual);
        assert_eq!(s[4].status, Check::MissingPair);
        // The original history still has its literal comparison.
        assert_eq!(s[4].step.change.unwrap().removed, 2);
        assert!(s[4].measured().is_none());
        assert_eq!(s[5].status, Check::Baseline);
        assert_eq!(s[6].status, Check::OutOfRange);
        assert_eq!(Totals::from_entries(&s, Origin::FirstWrite).changes, 0);
    }

    #[test]
    fn accounting_keeps_both_sides_of_a_flat_change_and_rejects_missing_coverage() {
        let mut h = fixture();
        h.balances = Ok(crate::gameplay::ultimates::History::default());
        h.steps = checked(&[
            (Some(4), Some(4)),
            (None, Some(12)),
            (Some(0), None),
            (Some(1), Some(13)),
        ]);
        let t = h.totals(Origin::FirstWrite).unwrap();
        assert_eq!(
            (t.granted, t.removed, t.mixed, t.flat_mixed, t.net()),
            (9, 12, 1, 1, -3)
        );
        assert_eq!(h.totals(Origin::Zero).unwrap().net(), 1);
        assert_eq!(
            Totals::from_entries(h.for_player(4), Origin::Zero).observations,
            0
        );
        h.balances = Err(crate::gameplay::ultimates::Error::Incomplete);
        assert!(h.totals(Origin::Zero).is_err());
    }

    #[test]
    fn later_parents_and_two_kills_need_a_single_matching_stat() {
        let mut h = fixture();
        let mut s = entry(200, 2);
        h.pulses.push(Pulse {
            edit: 0,
            player: Some(2),
            role: Some(Role::Kill),
            amount: 2,
            position: at(200, 46),
            prior_slot: None,
            comparison: Comparison::default(),
        });
        for (n, t) in [150, 190].into_iter().enumerate() {
            h.actions.push(Action {
                player: 2,
                role: Role::Kill,
                time_ms: t,
                native_event: Some(n as u64),
                witness: at(200, 42),
                last_row: 42,
                indirect: false,
            });
        }
        let stat = Marker {
            player: Some(2),
            position: at(200, 43),
            signal: Signal::Statistic {
                role: Role::Kill,
                value: 2,
                previous: None,
            },
        };
        h.markers.push(stat);
        s.pulses.push(0);
        s.actions.extend([0, 1]);
        s.markers.push(0);
        assert_eq!(
            h.gate(&s),
            Some(Gate {
                role: Role::Kill,
                initial_stat: true
            })
        );
        h.actions[0].time_ms = 149;
        assert!(h.gate(&s).is_none());
        h.actions[0].time_ms = 150;
        h.actions[1].role = Role::Death;
        assert!(h.gate(&s).is_none());
        h.actions[1].role = Role::Kill;
        s.markers.push(0);
        assert!(h.gate(&s).is_none());
        s.markers.pop();
        s.pulses.push(0);
        assert!(h.gate(&s).is_none());
    }

    #[test]
    fn orb_requires_both_calls_before_first_counter_and_no_competing_pulse() {
        let mut h = fixture();
        let mut s = entry(200, 1);
        h.actions.push(Action {
            player: 2,
            role: Role::Orb,
            time_ms: 200,
            native_event: None,
            witness: at(200, 36),
            last_row: 39,
            indirect: false,
        });
        s.actions.push(0);
        assert_eq!(h.gate(&s).unwrap().role, Role::Orb);
        h.actions[0].last_row = 40;
        assert!(h.gate(&s).is_none());
        h.actions[0].last_row = 39;
        h.pulses.push(Pulse {
            edit: 0,
            player: Some(2),
            role: Some(Role::Death),
            amount: 1,
            position: at(200, 46),
            prior_slot: None,
            comparison: Comparison::default(),
        });
        s.pulses.push(0);
        assert!(h.gate(&s).is_none());
    }

    #[test]
    fn trailing_overtime_clock_does_not_invent_a_round_or_a_switch() {
        let mut table = RoundTable {
            starts: (0..24)
                .map(|n| RoundStart {
                    event_row_ordinal: u64::from(n),
                    time_ms: n,
                    round_number: n,
                })
                .collect(),
            ..Default::default()
        };
        table.transitions.push(PhaseTransition {
            field_row_ordinal: 30,
            time_ms: 200,
            phase: RoundPhase::Reset,
        });
        let mut s = entry(200, 8);
        s.phase = Some(RoundPhase::Reset);
        let edit = rewards::Edit {
            position: at(200, 43),
            binding: rewards::Binding::default(),
            first_row: 43,
            presence: 1 << 9,
            value: RewardWrite {
                name: Some("OvertimeStart".into()),
                source: Some(0),
                grant_strategy: Some(0),
                ..Default::default()
            },
            previous_r5: None,
            prior_slot: None,
        };
        let test = |ms| {
            boundary(
                Some(Mode::Bomb),
                &s,
                &table,
                &[Switch {
                    event: 25,
                    time_ms: ms,
                    completed: 23,
                }],
                &[&edit],
            )
        };
        assert_eq!(test(150).unwrap().next_start, None);
        assert!(test(149).is_none() && test(200).is_none());
        let h = fixture();
        assert_eq!(
            h.grant(&s, Some(&table), None, true),
            Some(Grant::OvertimeReward)
        );
    }

    #[test]
    fn temporary_recast_and_swift_openings_do_not_fix_the_size_of_a_grant() {
        let mut h = fixture();
        let mut s = entry(200, 1);
        s.conditional = Some(Change {
            grant: 1,
            removed: 8,
        });
        h.markers.push(Marker {
            player: Some(2),
            position: at(200, 37),
            signal: Signal::TemporaryCharge(false),
        });
        s.markers.push(0);
        assert_eq!(h.grant(&s, None, None, false), Some(Grant::TemporaryOff));
        assert_eq!(
            h.debit(&s, None, &BTreeSet::new(), false),
            Some(Debit::Recast)
        );
        h.mode = Some(Mode::Swiftplay);
        for n in [2, 3] {
            let mut s = entry(200, n);
            s.step.balance.held = Some(n as i32);
            s.phase = Some(RoundPhase::RoundStart);
            assert_eq!(h.grant(&s, None, Some(4), false), Some(Grant::SwiftOpening));
            assert_ne!(h.grant(&s, None, Some(5), false), Some(Grant::SwiftOpening));
        }
    }

    #[test]
    fn costs_are_specific_to_version_and_mode() {
        let cost =
            |v: &str, a| modeled_cost(&format!("++Ares-Core+release-{v}"), Some(Mode::Bomb), a);
        for (early, late, agent, old, new) in [
            ("11.07", "11.08", Agent::Breach, 9, 8),
            ("12.01", "12.02", Agent::Vampire, 6, 7),
            ("13.01", "13.02", Agent::Phoenix, 6, 7),
        ] {
            assert_eq!(cost(early, agent), Some(old));
            assert_eq!(cost(late, agent), Some(new));
        }
        assert_eq!(cost("china-13.11", Agent::Phoenix), Some(7));
        assert_eq!(cost("14.00", Agent::Smonk), None);
        assert_eq!(
            modeled_cost("++Ares-Core+release-13.11", None, Agent::Smonk),
            None
        );
    }
}
