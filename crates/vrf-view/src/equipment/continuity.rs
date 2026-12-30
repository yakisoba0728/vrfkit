#![forbid(unsafe_code)]

//! Life boundaries invalidate held items and attachments. A survivor
//! carries equipment unless a gap or a corroborated side switch intervenes.

use super::{Change, Edit, Players, Timeline, Write};
use crate::model::Activity;
use std::collections::{BTreeMap, BTreeSet};
use vrf_game::{PhaseTransition, RoundPhase};
use vrf_records::{FxHashMap, FxHashSet};

#[derive(Default)]
struct RoundLives {
    dead: FxHashSet<u32>,
    grants: FxHashMap<u32, (u32, i32)>,
    switched: bool,
    unknown: bool,
}

impl RoundLives {
    fn common_grant(&self) -> bool {
        let mut seen = FxHashSet::default();
        self.grants
            .values()
            .any(|&grant| grant.1 > 0 && !seen.insert(grant))
    }
}

pub(super) fn append(
    log: &mut Vec<Write>,
    players: &Players,
    phases: &[PhaseTransition],
    out: &Timeline,
) {
    let mut rounds = Vec::new();
    rounds.resize_with(out.rounds.len(), RoundLives::default);
    for &clock in &out.uncertain {
        if let Some(i) = out.round_index(clock) {
            rounds[i].unknown = true;
        }
    }
    let mut edges = BTreeMap::<_, (bool, bool)>::new();
    for event in &out.events {
        if !matches!(
            event.action,
            Activity::Switch | Activity::Kill { .. } | Activity::Revive { .. }
        ) {
            continue;
        }
        let Some(i) = out.round_index(event.t) else {
            continue;
        };
        match (&event.action, event.p) {
            (Activity::Switch, _) => rounds[i].switched = true,
            (
                Activity::Kill {
                    target: Some(id), ..
                },
                _,
            ) => edges.entry((i, event.t, *id)).or_default().0 = true,
            (Activity::Revive { .. }, Some(id)) => {
                edges.entry((i, event.t, id)).or_default().1 = true
            }
            _ => rounds[i].unknown = true,
        }
    }
    for state in &out.states {
        let Change::Credits(amount) = state.change else {
            continue;
        };
        let Some(i) = out.round_index(state.t) else {
            continue;
        };
        if out.rounds[i].live.is_some_and(|live| state.t <= live) {
            rounds[i].grants.entry(state.p).or_insert((state.t, amount));
        }
    }
    let mut resets = BTreeSet::new();
    for ((i, t, p), (killed, revived)) in edges {
        if revived {
            resets.insert((t, p));
        }
        // Tied events leave the previous dead/alive status unchanged.
        match (killed, revived) {
            (true, false) => {
                rounds[i].dead.insert(p);
            }
            (false, true) => {
                rounds[i].dead.remove(&p);
            }
            _ => {}
        }
    }
    let all = |t| players.bodies.values().map(move |&p| (t, p));
    if let Some(first) = out.rounds.first().filter(|r| r.start > 0) {
        resets.extend(all(first.start));
    }
    for (i, pair) in out.rounds.windows(2).enumerate() {
        let (a, b) = (&pair[0], &pair[1]);
        let next = a
            .source_number
            .zip(b.source_number)
            .map(|(x, y)| x.checked_add(1) == Some(y));
        let interrupted = rounds[i].unknown || a.end != u64::from(b.start) || next == Some(false);
        let swapped = rounds[i].switched
            && next == Some(true)
            && a.attack.zip(b.attack).is_some_and(|(x, y)| x != y)
            && rounds[i + 1].common_grant();
        if interrupted || swapped {
            resets.extend(all(b.start));
        } else {
            resets.extend(rounds[i].dead.iter().map(|&id| (b.start, id)));
        }
    }
    if resets.is_empty() {
        return;
    }
    // Preserve ascending body order for equal-time edits. Walk only this
    // player's bindings for each reset, including all their earlier bodies.
    let mut bindings: Vec<_> = players.bodies.iter().map(|(&body, &p)| (p, body)).collect();
    bindings.sort_unstable();
    let orders: FxHashMap<_, _> = phases
        .iter()
        .filter(|v| v.phase == RoundPhase::Reset)
        .map(|v| (v.time_ms, v.field_row_ordinal))
        .collect();
    for (t, player) in resets {
        let order = orders.get(&t).copied().unwrap_or_default();
        let start = bindings.partition_point(|&(p, _)| p < player);
        for &(_, actor) in bindings[start..].iter().take_while(|&&(p, _)| p == player) {
            log.push(Write {
                t,
                order,
                actor,
                edit: Edit::Reset,
                value: None,
            });
        }
    }
}
