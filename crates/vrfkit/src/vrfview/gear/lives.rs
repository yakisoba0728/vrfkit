use super::{Entry, Key, Players, Timeline};
use crate::gameplay::{PhaseTransition, RoundPhase};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn resets(out: &Timeline, players: &Players, phases: &[PhaseTransition]) -> Vec<Entry> {
    let mut events = BTreeMap::<_, (bool, bool)>::new();
    for e in &out.events {
        match (e.kind, e.p, e.target) {
            ("kill", _, Some(p)) => events.entry((e.t, p)).or_default().0 = true,
            ("revive", Some(p), _) => events.entry((e.t, p)).or_default().1 = true,
            _ => {}
        }
    }
    let mut resets = BTreeSet::new();
    let mut dead = vec![BTreeSet::new(); out.rounds.len()];
    for ((t, p), (kill, revive)) in events {
        let Some(i) = out.rounds.partition_point(|r| r.start <= t).checked_sub(1) else {
            continue;
        };
        if u64::from(t) >= out.rounds[i].end {
            continue;
        }
        if revive {
            resets.insert((t, p));
        }
        // A tied kill and return leave the previous life state unchanged.
        if kill != revive {
            if kill {
                dead[i].insert(p);
            } else {
                dead[i].remove(&p);
            }
        }
    }
    for (pair, dead) in out.rounds.windows(2).zip(dead) {
        let (a, b) = (&pair[0], &pair[1]);
        let consecutive = a
            .source_number
            .zip(b.source_number)
            .is_some_and(|(x, y)| x.checked_add(1) == Some(y));
        if consecutive && a.attack.zip(b.attack).is_some_and(|(a, b)| a != b) {
            resets.extend(players.bodies.values().map(|&p| (b.start, p)));
        } else {
            resets.extend(dead.into_iter().map(|p| (b.start, p)));
        }
    }
    // The last balance and owner clear may precede a reset in the same millisecond.
    let ordinals: BTreeMap<_, _> = phases
        .iter()
        .filter(|e| e.phase == RoundPhase::Reset)
        .map(|e| (e.time_ms, e.field_row_ordinal))
        .collect();
    let mut writes = Vec::new();
    for (t, p) in resets {
        for (&body, &id) in &players.bodies {
            if id == p {
                writes.push(Entry {
                    t,
                    body,
                    ordinal: ordinals.get(&t).copied().unwrap_or_default(),
                    key: Key::Reset,
                    value: None,
                });
            }
        }
    }
    writes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vrfview::model::{Event, Round};

    #[test]
    fn ties_keep_the_prior_state_and_only_adjacent_verified_swaps_reset_survivors() {
        let mut out = Timeline::default();
        let players = Players {
            bodies: BTreeMap::from([(2, 1), (4, 2), (6, 3)]),
            ..Default::default()
        };
        for (i, (source, side)) in [
            (1, Some("Red")),
            (2, Some("Red")),
            (4, Some("Blue")),
            (5, None),
            (6, Some("Blue")),
            (7, Some("Red")),
        ]
        .into_iter()
        .enumerate()
        {
            out.rounds.push(Round {
                start: i as u32 * 100 + 10,
                end: i as u64 * 100 + 110,
                attack: side,
                source_number: Some(source),
                ..Default::default()
            });
        }
        for (t, p, kill) in [
            (9, 3, false),
            (14, 1, true),
            (35, 1, true),
            (35, 1, false),
            (35, 2, true),
            (35, 2, false),
            (130, 2, true),
            (140, 2, false),
            (210, 3, true),
            (610, 3, false),
        ] {
            out.events.push(Event {
                t,
                kind: if kill { "kill" } else { "revive" },
                target: kill.then_some(p),
                p: (!kill).then_some(p),
                ..Default::default()
            });
        }
        out.events.reverse();
        let writes = resets(
            &out,
            &players,
            &[
                PhaseTransition {
                    time_ms: 110,
                    field_row_ordinal: 20,
                    phase: RoundPhase::Reset,
                },
                PhaseTransition {
                    time_ms: 110,
                    field_row_ordinal: 21,
                    phase: RoundPhase::RoundStart,
                },
                PhaseTransition {
                    time_ms: 310,
                    field_row_ordinal: 65,
                    phase: RoundPhase::SideSwitch,
                },
            ],
        );
        assert!(
            writes
                .iter()
                .map(|w| w.ordinal)
                .eq([0, 0, 20, 0, 0, 0, 0, 0])
        );
        assert!(writes.iter().map(|w| (w.t, w.body)).eq([
            (35, 2),
            (35, 4),
            (110, 2),
            (140, 4),
            (310, 6),
            (510, 2),
            (510, 4),
            (510, 6)
        ]));
    }
}
