use super::{Change, Entry, Key, Players, Timeline};
use crate::gameplay::{PhaseTransition, RoundPhase};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Continuity {
    dead: BTreeSet<u32>,
    grants: BTreeMap<u32, (u32, i32)>,
    uncertain: bool,
    switched: bool,
}

impl Continuity {
    fn common_grant(&self) -> bool {
        let mut seen = BTreeSet::new();
        self.grants
            .values()
            .any(|&pair| pair.1 > 0 && !seen.insert(pair))
    }
}

pub(super) fn resets(out: &Timeline, players: &Players, phases: &[PhaseTransition]) -> Vec<Entry> {
    let mut rounds: Vec<_> = out.rounds.iter().map(|_| Continuity::default()).collect();
    let index = |t| {
        out.rounds
            .partition_point(|r| r.start <= t)
            .checked_sub(1)
            .filter(|&i| u64::from(t) < out.rounds[i].end)
    };
    for &t in &out.uncertain_lives {
        if let Some(i) = index(t) {
            rounds[i].uncertain = true;
        }
    }
    let mut events = BTreeMap::<_, (bool, bool)>::new();
    for e in &out.events {
        if !matches!(e.kind, "kill" | "revive" | "switch") {
            continue;
        }
        let Some(i) = index(e.t) else { continue };
        match (e.kind, e.p, e.target) {
            ("switch", _, _) => rounds[i].switched = true,
            ("kill", _, Some(p)) => events.entry((i, e.t, p)).or_default().0 = true,
            ("revive", Some(p), _) => events.entry((i, e.t, p)).or_default().1 = true,
            _ => rounds[i].uncertain = true,
        }
    }
    for s in &out.states {
        let Change::Credits(n) = s.change else {
            continue;
        };
        let Some(i) = index(s.t) else { continue };
        if out.rounds[i].live.is_some_and(|end| s.t <= end) {
            rounds[i].grants.entry(s.p).or_insert((s.t, n));
        }
    }
    let mut resets = BTreeSet::new();
    for ((i, t, p), (kill, revive)) in events {
        if revive {
            resets.insert((t, p));
        }
        // A tied kill and return leave the previous life state unchanged.
        if kill != revive {
            if kill {
                rounds[i].dead.insert(p);
            } else {
                rounds[i].dead.remove(&p);
            }
        }
    }
    let all = |t| players.bodies.values().map(move |&p| (t, p));
    if let Some(first) = out.rounds.first().filter(|r| r.start != 0) {
        resets.extend(all(first.start));
    }
    for (i, pair) in out.rounds.windows(2).enumerate() {
        let (a, b) = (&pair[0], &pair[1]);
        let prev = &rounds[i];
        let consecutive = a
            .source_number
            .zip(b.source_number)
            .map(|(x, y)| x.checked_add(1) == Some(y));
        let gap = prev.uncertain || a.end != u64::from(b.start) || consecutive == Some(false);
        let swap = prev.switched
            && consecutive == Some(true)
            && a.attack.zip(b.attack).is_some_and(|(x, y)| x != y)
            && rounds[i + 1].common_grant();
        if gap || swap {
            resets.extend(all(b.start));
        } else {
            resets.extend(prev.dead.iter().map(|&p| (b.start, p)));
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
                    actor: body,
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
        out.events.push(Event {
            t: 450,
            kind: "switch",
            ..Default::default()
        });
        out.rounds[5].live = Some(520);
        for p in [1, 2] {
            out.state(511, 70, p, Change::Credits(800));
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
                .eq([0, 0, 0, 0, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0])
        );
        assert!(writes.iter().map(|w| (w.t, w.actor)).eq([
            (10, 2),
            (10, 4),
            (10, 6),
            (35, 2),
            (35, 4),
            (110, 2),
            (140, 4),
            (210, 2),
            (210, 4),
            (210, 6),
            (310, 6),
            (510, 2),
            (510, 4),
            (510, 6)
        ]));
    }

    #[test]
    fn survivors_need_a_gap_or_corroborated_economy_transition() {
        let players = Players {
            bodies: BTreeMap::from([(2, 1), (4, 2)]),
            ..Default::default()
        };
        for case in [
            "grant",
            "zero",
            "only_one",
            "duplicate",
            "different_time",
            "different_value",
            "late",
            "no_live",
            "not_first",
            "no_switch",
            "switch_at_next",
            "no_side",
            "same_side",
            "unknown_source",
            "time_gap",
            "unresolved",
            "revival",
            "outside",
        ] {
            let mut out = Timeline::default();
            for (i, attack) in [
                Some("Red"),
                match case {
                    "same_side" => Some("Red"),
                    "no_side" => None,
                    _ => Some("Blue"),
                },
            ]
            .into_iter()
            .enumerate()
            {
                out.rounds.push(Round {
                    start: i as u32 * 100,
                    end: if i == 0 && case == "time_gap" {
                        99
                    } else {
                        (i as u64 + 1) * 100
                    },
                    live: (case != "no_live").then_some(i as u32 * 100 + 20),
                    attack,
                    source_number: (case != "unknown_source").then_some(i as u32),
                    ..Default::default()
                });
            }
            if case != "no_switch" {
                out.events.push(Event {
                    t: if case == "switch_at_next" { 100 } else { 99 },
                    kind: "switch",
                    ..Default::default()
                });
            }
            match case {
                "unresolved" => out.events.push(Event {
                    t: 99,
                    kind: "kill",
                    ..Default::default()
                }),
                "revival" => out.uncertain_lives.push(80),
                "outside" => out.uncertain_lives.push(200),
                "not_first" => out.state(100, 1, 1, Change::Credits(0)),
                _ => {}
            }
            if !matches!(case, "time_gap" | "unresolved" | "revival" | "outside") {
                let amount = if case == "zero" { 0 } else { 800 };
                let t = if case == "late" { 121 } else { 120 };
                out.state(t, 2, 1, Change::Credits(amount));
                if case != "only_one" {
                    out.state(
                        t - u32::from(case == "different_time"),
                        3,
                        if case == "duplicate" { 1 } else { 2 },
                        Change::Credits(amount + i32::from(case == "different_value")),
                    );
                }
            }
            let observed: Vec<_> = resets(&out, &players, &[])
                .iter()
                .map(|w| (w.t, w.actor))
                .collect();
            if matches!(case, "grant" | "time_gap" | "unresolved" | "revival") {
                assert_eq!(observed, [(100, 2), (100, 4)], "{case}");
            } else {
                assert!(observed.is_empty(), "{case}");
            }
        }
    }
}
