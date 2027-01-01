#![forbid(unsafe_code)]

//! Build each player's two balance series in physical order. Reward and
//! orb claims are compared independently, then annotated with local evidence.
mod patterns;
use super::{signals::Switch, *};
use crate::{
    RoundTable,
    context::Cursor,
    health::{EvidenceKind, EvidenceValue},
    projection::one,
};
use std::collections::BTreeMap;

impl Entry {
    fn new(player: u32, step: Step, chain: &mut arithmetic::Chain) -> Option<Self> {
        let first = step.held.or(step.acquired)?.position;
        let (status, conditional_status, conditional) = chain.observe(step, first);
        Some(Self {
            player,
            first,
            step,
            status,
            conditional_status,
            conditional,
            phase: None,
            round_number: None,
            cost: None,
            reset: None,
            possession: None,
            actions: Vec::new(),
            pulses: Vec::new(),
            markers: Vec::new(),
            life: Vec::new(),
            near_uses: Vec::new(),
            active: Vec::new(),
            reset_span: None,
            casts: Vec::new(),
            grant_pattern: None,
            debit_pattern: None,
            action_gate: None,
        })
    }
}

impl Comparison {
    fn read(
        steps: &[Entry],
        series: &[usize],
        time: u32,
        amount: u32,
        cost: Option<i32>,
        after: Option<u64>,
    ) -> Self {
        let offset = series.partition_point(|&i| steps[i].step.time_ms < time);
        let prior = series[..offset]
            .last()
            .copied()
            .filter(|&i| steps[i].status.valid());
        let at_cap = prior
            .and_then(|i| steps[i].step.balance.held)
            .zip(cost)
            .map(|(n, max)| n == max);
        let end = time.saturating_add(500);
        let candidates = series[offset..]
            .iter()
            .copied()
            .take_while(|&i| steps[i].step.time_ms <= end)
            .filter(|&i| {
                let entry = &steps[i];
                entry
                    .conditional
                    .is_some_and(|c| c.grant > 0 && c.removed == 0)
                    && after.is_none_or(|row| entry.first.field_row_ordinal > row)
            })
            .collect::<Vec<_>>();
        // Only the first candidate is allowed to satisfy the amount.
        let first = candidates.first().copied().filter(|&i| {
            steps[i]
                .conditional
                .is_some_and(|c| c.grant - c.removed == i64::from(amount))
        });
        Self {
            prior,
            cost,
            at_cap,
            candidates,
            first,
            delay_ms: first.map(|i| steps[i].step.time_ms - time),
        }
    }
}

struct Costs<'a> {
    ctx: &'a Context,
    mode: Option<Mode>,
    agents: BTreeMap<u32, Vec<(Position, Agent)>>,
}
impl<'a> Costs<'a> {
    fn new(ctx: &'a Context, mode: Option<Mode>) -> Self {
        let mut agents = BTreeMap::<u32, Vec<_>>::new();
        let mut cursor = ctx.cursor();
        for e in &ctx.bindings {
            let Some(EvidenceValue::Reference(id)) = e.value else {
                continue;
            };
            let pawn = match e.kind {
                EvidenceKind::PlayerState => e.source.actor_net_guid,
                EvidenceKind::SpawnedCharacter => id,
                _ => continue,
            };
            cursor.before(e.row_ordinal + 1);
            let Some(body) = cursor.prior.body(pawn, e.source) else {
                continue;
            };
            if let Some(agent) = ctx
                .actors()
                .get(pawn)
                .and_then(|a| Agent::from_character_class(&a.class))
            {
                let at = Position {
                    source: e.source,
                    field_row_ordinal: e.row_ordinal,
                };
                agents
                    .entry(body.player_state_net_guid)
                    .or_default()
                    .push((at, agent));
            }
        }
        Self { ctx, mode, agents }
    }
    fn cost(&self, prior: &mut Cursor<'_>, player: u32, at: Position) -> Option<i32> {
        prior.before(at.field_row_ordinal);
        let agent = if let Some(body) = prior.body(player, at.source) {
            Agent::from_character_class(&self.ctx.actors().get(body.character_net_guid)?.class)?
        } else {
            let mut candidates = self
                .agents
                .get(&player)?
                .iter()
                .filter_map(|&(p, a)| p.precedes(at).then_some(a));
            let first = candidates.next()?;
            candidates.all(|a| a == first).then_some(first)?
        };
        modeled_cost(self.ctx.stream.branch.as_deref()?, self.mode, agent)
    }
}
fn round(table: &RoundTable, ms: u32, tolerance: u32) -> Option<u32> {
    let end = ms.saturating_add(tolerance);
    table
        .starts
        .iter()
        .rev()
        .find(|s| s.time_ms <= end)
        .map(|s| s.round_number)
}
fn reset_reward(edit: &rewards::Edit, name: &str) -> bool {
    edit.value.name.as_deref() == Some(name)
        && edit.value.grant_strategy == Some(0)
        && edit.value.source == Some(0)
}

fn boundary(
    mode: Option<Mode>,
    step: &Entry,
    table: &RoundTable,
    switches: &[Switch],
    edits: &[&rewards::Edit],
) -> Option<Reset> {
    let ms = step.step.time_ms;
    let transition = one(table
        .transitions
        .iter()
        .filter(|p| p.time_ms == ms && p.phase == RoundPhase::Reset))?;
    let prior_starts = table.starts.iter().filter(|r| r.time_ms < ms).count();
    let switch = one(switches
        .iter()
        .filter(|e| matches!(ms.checked_sub(e.time_ms), Some(1..=50))))?;
    if usize::try_from(switch.completed).ok()?.checked_add(1)? != prior_starts {
        return None;
    }
    let (kind, label) = match (mode?, prior_starts, step.step.balance.held) {
        (Mode::Bomb, 24.., _) => (Boundary::Overtime, "OvertimeStart"),
        (Mode::Bomb, 12, Some(0)) => (Boundary::Half, "GameStart"),
        (Mode::Swiftplay, 4, Some(0)) => (Boundary::Half, "RoundNumStart"),
        _ => return None,
    };
    let reward = one(edits.iter().filter(|edit| reset_reward(edit, label)))?.position;
    Some(Reset {
        kind,
        switch_event: switch.event,
        switch_ms: switch.time_ms,
        transition_row: transition.field_row_ordinal,
        prior_starts,
        next_start: table
            .starts
            .iter()
            .find(|s| s.time_ms > ms)
            .map(|s| s.event_row_ordinal),
        reward,
        missing_player: edits
            .iter()
            .any(|e| e.value.name.as_deref() == Some("MissingPlayer(s)")),
    })
}

#[derive(Default)]
struct Series {
    steps: Vec<usize>,
    actions: Vec<usize>,
    pulses: Vec<usize>,
    markers: Vec<usize>,
    life: Vec<usize>,
    active: Vec<usize>,
    casts: Vec<usize>,
    uses: Vec<usize>,
    returns: Vec<usize>,
}

impl Series {
    fn select(&self, h: &History, step: &mut Entry, idx: usize) {
        let time = step.step.time_ms;
        let recent = |t: u32, limit: u32| time.checked_sub(t).is_some_and(|d| d <= limit);
        step.actions.extend(
            self.actions
                .iter()
                .copied()
                .filter(|&i| recent(h.actions[i].time_ms, 500)),
        );
        step.pulses.extend(self.pulses.iter().copied().filter(|&i| {
            let p = &h.pulses[i];
            p.comparison.first == Some(idx) || p.position.source.time_ms == time
        }));
        step.markers.extend(
            self.markers
                .iter()
                .copied()
                .filter(|&i| h.markers[i].position.source.time_ms == time),
        );
        step.life.extend(
            self.life
                .iter()
                .copied()
                .filter(|&i| h.life[i].position.source.time_ms == time),
        );
        step.possession = one(self
            .returns
            .iter()
            .copied()
            .filter(|&i| recent(h.returns[i].body.source.time_ms, 500)));
        step.active.extend(self.active.iter().copied().filter(|&i| {
            let s = &h.spans[i];
            s.start.source.time_ms <= time.saturating_add(50)
                && s.end
                    .is_none_or(|v| v.source.time_ms.saturating_add(50) >= time)
        }));
        step.casts.extend(
            self.casts
                .iter()
                .copied()
                .filter(|&i| Some(h.casts[i].round_number) == step.round_number),
        );
        step.near_uses.extend(
            self.uses
                .iter()
                .copied()
                .filter(|&i| recent(h.use_groups[i].time_ms, 50)),
        );
    }
}
impl History {
    fn series(&self) -> BTreeMap<u32, Series> {
        let mut series = BTreeMap::<u32, Series>::new();
        for (i, a) in self.actions.iter().enumerate() {
            series.entry(a.player).or_default().actions.push(i);
        }
        for (i, m) in self.markers.iter().enumerate() {
            if let Some(p) = m.player {
                series.entry(p).or_default().markers.push(i);
            }
        }
        for (i, l) in self.life.iter().enumerate() {
            series.entry(l.player).or_default().life.push(i);
        }
        for (i, s) in self.spans.iter().enumerate() {
            series.entry(s.player).or_default().active.push(i);
        }
        for (i, c) in self.casts.iter().enumerate() {
            series.entry(c.player).or_default().casts.push(i);
        }
        for (i, g) in self.use_groups.iter().enumerate() {
            series.entry(g.player).or_default().uses.push(i);
        }
        for (i, r) in self.returns.iter().enumerate() {
            series.entry(r.player).or_default().returns.push(i);
        }
        series
    }
    pub(super) fn account(
        &mut self,
        ctx: &Context,
        table: Option<&RoundTable>,
        switches: &[Switch],
        rewards: &rewards::History,
        orbs: &orbs::History,
    ) {
        let costs = Costs::new(ctx, self.mode);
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
                .sort_unstable_by_key(|e| e.first.field_row_ordinal);
        }
        let mut players = self.series();
        let mut prior = ctx.cursor();
        for (i, step) in self.steps.iter_mut().enumerate() {
            players.entry(step.player).or_default().steps.push(i);
            step.cost = costs.cost(&mut prior, step.player, step.first);
        }
        let mut edits = BTreeMap::<(u32, u32), Vec<_>>::new();
        let mut prior = ctx.cursor();
        for (edit, r) in rewards.edits.iter().enumerate() {
            let player = r.binding.player();
            let time = r.position.source.time_ms;
            if let Some(p) = player {
                edits.entry((p, time)).or_default().push(r);
            }
            let Some(amount) = r.amount() else { continue };
            let comparison = if let Some(p) = player {
                let series = players.entry(p).or_default();
                series.pulses.push(self.pulses.len());
                Comparison::read(
                    &self.steps,
                    &series.steps,
                    time,
                    amount,
                    costs.cost(&mut prior, p, r.position),
                    None,
                )
            } else {
                Comparison::default()
            };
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
        let mut prior = ctx.cursor();
        for (receipt, r) in orbs.receipts.iter().enumerate() {
            let call = orbs.calls[r.first];
            let after = orbs.calls[r.second].last_row();
            let series = players.entry(call.player).or_default();
            let cost = costs.cost(&mut prior, call.player, call.first);
            let comparison = Comparison::read(
                &self.steps,
                &series.steps,
                call.first.source.time_ms,
                1,
                cost,
                Some(after),
            );
            self.pickups.push(Pickup {
                receipt,
                comparison,
            });
        }
        let ordered = std::mem::take(&mut self.steps);
        self.steps.reserve(ordered.len());
        for (i, mut step) in ordered.into_iter().enumerate() {
            let time = step.step.time_ms;
            let rows = edits
                .get(&(step.player, time))
                .map_or(&[][..], Vec::as_slice);
            step.phase = table.and_then(|t| t.phase_at(time)).map(|t| t.phase);
            step.round_number = table.and_then(|t| round(t, time, 1));
            step.reset = table.and_then(|t| boundary(self.mode, &step, t, switches, rows));
            let opening = table
                .and_then(|t| one(t.starts.iter().filter(|s| s.time_ms.abs_diff(time) <= 1)))
                .map(|s| s.round_number);
            let overtime = step.reset.is_none()
                && step.phase == Some(RoundPhase::Reset)
                && rows.iter().any(|r| reset_reward(r, "OvertimeStart"));
            let series = &players[&step.player];
            series.select(self, &mut step, i);
            self.classify(&mut step, series, table, opening, overtime);
            self.steps.push(step);
        }
    }
}
