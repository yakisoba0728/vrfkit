use super::*;
use capture::Index;

fn at(id: u32, packet: u32, ms: u32) -> Position {
    let f = FieldRecord {
        time_ms: ms,
        ..declaration(packet, id, 0)
    };
    Position::new(&f, packet.into())
}
fn mark(packet: u32) -> Position {
    at(130, packet, 1000)
}

fn chain(recon: bool) -> (History, Index, Actors) {
    let mut a = Actors::default();
    let mut x = Index::default();
    let mut h = History::default();
    let (class, source) = if recon {
        (RECON, REVEAL)
    } else {
        (SHOCK, EXPLOSIVE)
    };
    for op in [
        open(2, CONTROLLER),
        open(200, source),
        ActorRecord {
            packet_id: 90,
            time_ms: 900,
            ..open(130, class)
        },
        ActorRecord {
            packet_id: 140,
            time_ms: 1100,
            event: "close",
            ..open(130, class)
        },
    ] {
        a.observe(&op, |_| true);
        x.channels.insert(op.actor_net_guid, op.channel_index);
    }
    let p = x.life(&a, 130).unwrap();
    h.projectiles.push(p.clone());
    x.projectiles.insert(130, p.clone());
    x.owners.insert(130, vec![(at(130, 91, 900), Some(200))]);
    let s = at(200, 85, 850);
    x.states.insert(
        200,
        vec![(
            s,
            Some(Selection {
                at: s,
                state: State::One,
            }),
        )],
    );
    let point = [12., -2., 0.];
    let cue = Cue {
        first: at(2, 101, 1000),
        last: at(2, 107, 1000),
        projectile: p,
        status: Status::Live,
        role: CueRole::Ricochet,
        package: EFFECT.into(),
        sound: None,
        intensity: None,
        location: point,
        rotation: [0.; 3],
        start_movement_time: 0.5,
    };
    let hit = Cue {
        first: at(2, 109, 1000),
        last: at(2, 115, 1000),
        role: CueRole::Hit,
        location: [9., 9., 10.],
        ..cue.clone()
    };
    h.cues.extend([cue, hit]);
    h.trails.extend([
        Trail {
            at: at(130, 92, 900),
            location: [0.; 3],
        },
        Trail {
            at: mark(119),
            location: point,
        },
    ]);
    h.stops.push(Stop {
        at: mark(116),
        handle: 3,
    });
    h.movement.push(Motion {
        at: mark(118),
        location: [1., 2., 3.],
        velocity: [4., 5., 6.],
    });
    h.collisions.push(Collision {
        at: mark(120),
        count: if recon { 2 } else { 1 },
        previous: None,
        initial: true,
    });
    h.indicators.extend([
        Indicator {
            at: mark(108),
            role: IndicatorRole::Bounce,
            location: [7., 8., 9.],
        },
        Indicator {
            at: mark(117),
            role: IndicatorRole::Bounce,
            location: [11., 12., 13.],
        },
        Indicator {
            at: at(130, 140, 1100),
            role: IndicatorRole::Destroy,
            location: [11., 12., 13.],
        },
    ]);
    (h, x, a)
}

#[test]
fn coalesced_counter_preserves_both_sides_of_stop_and_separate_positions() {
    for recon in [true, false] {
        let (mut h, x, a) = chain(recon);
        bolts::collect(&mut h, &x, &a);
        let b = h.bolt(130).unwrap();
        assert_eq!(b.selected_matches(), Some(true));
        let r = h.ricochets().next().unwrap();
        assert_eq!(r.cue.location, r.trail.location);
        assert_ne!(r.indicator.location, r.trail.location);
        assert_ne!(r.movement.location, r.trail.location);
        let t = b.terminal.as_ref().unwrap();
        assert_eq!(t.indicator.location, b.destroy.location);
        assert_ne!(t.hit.location, b.destroy.location);
        assert!(before_packet(r.indicator.at, b.stop.at));
        assert!(before_packet(b.stop.at, t.indicator.at));
        assert_eq!(r.indicator.at.source.time_ms, t.indicator.at.source.time_ms);
    }
}

#[test]
fn packet_ties_and_contrary_clocks_cannot_split_a_stop() {
    for mut bad in [mark(116), at(130, 108, 1001), mark(108)] {
        let (mut h, x, a) = chain(true);
        if bad == mark(108) {
            bad.field_row_ordinal = 116;
        }
        h.indicators[0].at = bad;
        bolts::collect(&mut h, &x, &a);
        assert!(h.bolts.is_empty());
        assert_eq!(h.partial_bolts[0].issue, BoltIssue::PacketOrder);
        assert!(h.partial_bolts[0].ricochets.is_empty());
    }
}

#[test]
fn launch_is_excluded_and_trail_requires_unique_bit_identity() {
    for issue in 0..4 {
        let (mut h, x, a) = chain(true);
        match issue {
            0 => {
                h.trails.pop();
            }
            1 => h.trails.push(h.trails[1]),
            2 => h.trails[1].location[2] = -0.,
            _ => h.trails[1].at = mark(105),
        }
        bolts::collect(&mut h, &x, &a);
        assert!(h.bolts.is_empty());
        let part = &h.partial_bolts[0];
        assert!(part.ricochets.is_empty() && part.terminal.is_some());
    }
}

#[test]
fn explicit_range_is_required_to_replace_a_missing_terminal() {
    for limit in [None, Some(115), Some(122)] {
        let (mut h, x, a) = chain(true);
        h.cues.pop();
        h.indicators.remove(1);
        h.collisions[0].count = 1;
        h.maximum_range.extend(limit.map(mark));
        bolts::collect(&mut h, &x, &a);
        if limit == Some(122) {
            assert_eq!(h.bolts[0].maximum_range, Some(mark(122)));
            assert!(h.bolts[0].terminal.is_none());
        } else {
            assert_eq!(h.partial_bolts[0].issue, BoltIssue::MaximumRange);
            assert_eq!(h.partial_bolts[0].ricochets.len(), 1);
        }
    }
}

#[test]
fn partial_traces_keep_only_proved_subsequences() {
    for issue in [
        BoltIssue::Owner,
        BoltIssue::Stop,
        BoltIssue::Destroy,
        BoltIssue::Hit,
        BoltIssue::Rival,
        BoltIssue::CounterTotal,
    ] {
        let (mut h, mut x, a) = chain(true);
        match issue {
            BoltIssue::Owner => {
                x.owners.clear();
            }
            BoltIssue::Stop => {
                h.stops.clear();
            }
            BoltIssue::Destroy => {
                h.indicators.pop();
            }
            BoltIssue::Hit => {
                h.cues.pop();
            }
            BoltIssue::Rival => h.refused.push(Refusal {
                at: mark(103),
                projectile: Some(130),
                field: Field::Cue,
                issue: Issue::Context,
            }),
            BoltIssue::CounterTotal => h.collisions[0].count = 1,
            _ => unreachable!(),
        }
        bolts::collect(&mut h, &x, &a);
        assert!(h.bolts.is_empty());
        let part = &h.partial_bolts[0];
        assert_eq!(part.issue, issue);
        assert_eq!(part.terminal.is_some(), issue == BoltIssue::CounterTotal);
        assert_eq!(
            part.ricochets.len(),
            usize::from(matches!(
                issue,
                BoltIssue::Destroy | BoltIssue::Hit | BoltIssue::CounterTotal
            ))
        );
    }
}

#[test]
fn select_bounce_is_prior_and_independent_of_realized_count() {
    for (state, result) in [
        (Some(State::One), Some(true)),
        (Some(State::Two), Some(false)),
        (Some(State::Return), Some(false)),
        (Some(State::Clear), None),
        (None, None),
    ] {
        let (mut h, mut x, a) = chain(true);
        let before = at(200, 89, 890);
        let after = at(200, 93, 900);
        x.states.entry(200).or_default().extend([
            (before, state.map(|state| Selection { at: before, state })),
            (
                after,
                Some(Selection {
                    at: after,
                    state: State::One,
                }),
            ),
        ]);
        bolts::collect(&mut h, &x, &a);
        assert_eq!(h.bolts[0].selected_matches(), result);
    }
}

#[test]
fn continued_requires_later_nonzero_motion_before_a_verified_stop() {
    let (mut h, _, _) = chain(false);
    h.groups = groups::build(&h);
    let g = h.for_projectile(130).next().unwrap();
    assert!(g.unit_from_zero() && !g.unit() && g.later_moving.is_none());
    h.collisions[0].previous = Some(0);
    h.collisions[0].initial = false;
    h.stops[0].at = at(130, 124, 1050);
    for (i, t, speed) in [
        (121, 1000, 1.),
        (122, 1001, 0.),
        (123, 1002, 1.),
        (125, 1060, 2.),
    ] {
        h.movement.push(Motion {
            at: at(130, i, t),
            location: [0.; 3],
            velocity: [speed; 3],
        });
    }
    h.groups = groups::build(&h);
    assert_eq!(
        h.continued(false).next().unwrap().later_moving.unwrap().at,
        at(130, 123, 1002)
    );
    h.refused.push(Refusal {
        at: mark(121),
        projectile: Some(130),
        field: Field::Stop,
        issue: Issue::Window,
    });
    h.groups = groups::build(&h);
    assert_eq!(h.continued(true).count(), 0);
}

#[test]
fn hit_placement_needs_a_unique_target_point_instigator_and_packet() {
    let path = "/Game/Characters/Hunter/S0/Ability_Q/GameObject_Hunter_Q_SonarBolt.GameObject_Hunter_Q_SonarBolt_C";
    for case in [
        "shared",
        "direct",
        "duplicate",
        "early",
        "shifted",
        "rotated",
    ] {
        let (mut h, mut x, mut a) = chain(true);
        x.instigators.insert(130, vec![(at(130, 93, 900), Some(2))]);
        for child in [300, 302] {
            let packet = if case == "early" { 116 } else { 125 };
            let op = ActorRecord {
                packet_id: packet,
                time_ms: 1000,
                ..open(child, path)
            };
            a.observe(&op, |_| true);
            let pos = at(child, packet, 1000);
            x.channels.insert(child, child);
            x.spawns
                .insert(child, [9., if case == "shifted" { 9.1 } else { 9. }, 10.]);
            x.instigators.insert(
                child,
                vec![(pos, Some(if case == "rotated" { 200 } else { 2 }))],
            );
            x.owners.insert(
                child,
                vec![(pos, Some(if case == "shared" { 200 } else { 130 }))],
            );
            if case != "duplicate" {
                break;
            }
        }
        bolts::collect(&mut h, &x, &a);
        let paired = placements::collect(&h, &x, &a);
        if matches!(case, "direct" | "shared") {
            assert_eq!(paired.len(), 1);
            assert_eq!(paired[0].direct_owner, case == "direct");
            assert_eq!(paired[0].shared_owner, case == "shared");
            assert!(matches!(paired[0].reported, Reported::Hit(_)));
        } else {
            assert!(paired.is_empty(), "{case}");
        }
    }
}
