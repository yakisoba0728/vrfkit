use super::*;
use crate::{ActorRecord, gameplay::classes::Agent, vrfview::motion::Movement, wire::Route};

fn row(t: u32, packet_id: u32, x: f32) -> MovementRecord {
    MovementRecord {
        time_ms: t,
        packet_id,
        character_net_guid: 6,
        pos_x: x,
        pos_y: 2.,
        pos_z: 3.,
        yaw: 4.,
        pitch: 5.,
        vel_x: 0.,
        vel_y: 0.,
        vel_z: 0.,
        timestamp: 0,
        movement_state: 0,
        move_type: 0,
    }
}

fn players() -> Players {
    Players {
        states: BTreeMap::from([(8, 1)]),
        bodies: BTreeMap::from([(6, 1), (2, 1), (4, 2)]),
        ..Default::default()
    }
}

fn reset(t: u32, packet: u32) -> lives::Call {
    let mut call = lives::tests::collect(Route::ResetForRespawn, "")
        .unwrap()
        .calls()[0];
    call.position.source.time_ms = t;
    call.position.source.packet_id = packet;
    let lives::Event::Reset(ref mut pose) = call.event else {
        panic!()
    };
    pose.translation = [1. + f64::EPSILON, 2., 3.];
    call
}

fn plan(rows: &[MovementRecord]) -> Plan {
    let mut plan = Plan::default();
    for chunk in rows.chunks(79) {
        plan.observe(chunk).unwrap();
    }
    plan
}

fn compare(rows: &[MovementRecord], hz: u16, cuts: &[u32], calls: &[lives::Call], closed: bool) {
    let players = players();
    let mut classes = Classes::default();
    classes.observe(&[ActorRecord {
        actor_net_guid: 6,
        event: "open",
        class_path: Some(Agent::Grenadier.character_class().into()),
        ..Default::default()
    }]);
    if closed {
        classes.observe(&[ActorRecord {
            actor_net_guid: 6,
            event: "close",
            time_ms: 580,
            packet_id: 11,
            ..Default::default()
        }]);
    }
    let mut native = Movement::default();
    let mut expected = Counters::new();
    native.observe(rows, &mut expected);
    let reference = native.tracks(&players, &classes, hz, cuts, calls, &mut expected);
    let mut diag = Counters::new();
    let mut stream = Stream::new(
        plan(rows),
        &players,
        &classes,
        hz,
        cuts.to_vec(),
        calls,
        &mut diag,
    )
    .unwrap();
    for chunk in rows.chunks(17) {
        stream.observe(chunk).unwrap();
    }
    let actual = stream.finish().unwrap();
    assert_eq!(diag, expected);
    assert_eq!(
        serde_json::to_vec(&actual).unwrap(),
        serde_json::to_vec(&reference).unwrap()
    );
}

#[test]
fn strict_flush_carries_equal_times_and_negative_control_rejects_early_commit() {
    let players = players();
    let classes = Classes::default();
    let mut rows = vec![row(0, 1, 0.); BLOCK - 1];
    rows.extend([row(100, 10, 501.), row(100, 10, 1.), row(101, 11, 2.)]);
    let mut d = Counters::new();
    let mut stream = Stream::new(plan(&rows), &players, &classes, 12, vec![], &[], &mut d).unwrap();
    stream.observe(&rows[..BLOCK]).unwrap();
    assert_eq!(stream.pending.len(), 1);
    assert_eq!(stream.pending.first_key_value().unwrap().0.0, 100);
    // Deliberately model <= future_min. The next block would try to append
    // a second group at time 100 after the first, uncorrected 501 cm jump.
    stream.flush_before(101).unwrap();
    assert_eq!(stream.observe(&rows[BLOCK..]), Err(Failure::Read));
    for hz in [0, 1, 12, 1000] {
        compare(&rows, hz, &[], &[], false);
        compare(&rows, hz, &[], &[reset(100, 10)], false);
    }
}

#[test]
fn all_observations_contribute_to_the_index_including_rejected_and_unmapped() {
    let mut rows = vec![row(500, 1, 2.); BLOCK * 2 + 1];
    rows[BLOCK] = MovementRecord {
        character_net_guid: 999,
        ..row(99, 1, 7.)
    };
    rows[BLOCK * 2] = row(12, 2, f32::NAN);
    let plan = plan(&rows);
    assert_eq!(plan.minima, [500, 99, 12]);
    assert_eq!(plan.suffix().unwrap(), [12, 12, 12, END]);
    let players = players();
    let classes = Classes::default();
    let mut d = Counters::new();
    let mut stream = Stream::new(plan, &players, &classes, 12, vec![], &[], &mut d).unwrap();
    stream.observe(&rows[..BLOCK * 2]).unwrap();
    assert_eq!(stream.pending.len(), BLOCK * 2 - 1);
    rows[BLOCK * 2].time_ms = 13;
    assert_eq!(stream.observe(&rows[BLOCK * 2..]), Err(Failure::Read));
}

#[test]
fn mismatch_in_raw_totals_never_publishes_partial_tracks() {
    for n in [1, 3] {
        let rows = [row(u32::MAX, 5, 1.); 3];
        let players = players();
        let classes = Classes::default();
        let mut d = Counters::new();
        let mut stream = Stream::new(
            plan(&rows[..2]),
            &players,
            &classes,
            12,
            vec![],
            &[],
            &mut d,
        )
        .unwrap();
        assert!(matches!(
            stream.observe(&rows[..n]).and_then(|()| stream.finish()),
            Err(Failure::Read)
        ));
    }
}

#[test]
fn rejected_first_move_tied_packets_lifetimes_and_limits_match_batch_sampling() {
    let calls = [reset(100, 10), reset(u32::MAX, 19)];
    let base = [
        row(0, 0, 2.),
        row(100, 9, 5.),
        row(580, 11, 4.),
        row(899, 14, 4.),
    ];
    for hz in [0, 1, 12, 1000] {
        for closed in [true, false] {
            for t in [100, 101, 580, 581] {
                for (body, x, z) in [
                    (6, 4., 0.),
                    (2, 0., 0.),
                    (6, -50_000., -50_000.),
                    (6, f32::NAN, 1.),
                ] {
                    let mut rows = base;
                    rows[2] = MovementRecord {
                        character_net_guid: body,
                        pos_z: z,
                        ..row(t, 11, x)
                    };
                    compare(
                        &rows,
                        hz,
                        &[100, 580, 0, 500, 100, u32::MAX],
                        &calls,
                        closed,
                    );
                }
            }
        }
        compare(&[], hz, &[], &calls, false);
        compare(&[row(u32::MAX, 20, 5.)], hz, &[u32::MAX], &calls, false);
    }
}

#[test]
fn randomized_cross_block_order_matches_all_native_samples_cuts_gaps_and_diagnostics() {
    let mut state = 22_u32;
    let mut random = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        state
    };
    let mut unknown = reset(10, 10);
    unknown.target = None;
    let mut invalid = reset(400, 200);
    let lives::Event::Reset(ref mut pose) = invalid.event else {
        panic!()
    };
    pose.translation[1] = f64::NAN;
    let calls = [
        reset(250, 130),
        reset(100, 20),
        reset(100, 30),
        unknown,
        invalid,
        reset(4000, 5000),
    ];
    for n in [
        0, 1, 2, 127, 255, 256, 257, 511, 512, 513, 1023, 1024, 1025, 1600,
    ] {
        for i in 0..44 {
            let mut rows = Vec::with_capacity(n);
            for _ in 0..n {
                let mut m = row(random() % 1900, random() % 470, (random() % 1000) as f32);
                m.character_net_guid = [2, 4, 6, 6, 6, 999][random() as usize % 6];
                match random() % 12 {
                    0 => m.yaw = f32::INFINITY,
                    1 => {
                        m.pos_x = -50_000.;
                        m.pos_z = -50_000.;
                    }
                    _ => (),
                }
                rows.push(m);
            }
            if i % 2 == 1 {
                rows.sort_by_key(|r| r.time_ms);
            }
            let boundaries = [random() % 1900, 0, 500, 203, 38, 203, u32::MAX];
            for hz in [0, 1, 12, 1000] {
                compare(&rows, hz, &boundaries, &calls, i % 3 == 0);
            }
        }
    }
}

#[test]
fn exact_pending_and_sample_limits_fail_closed_one_over() {
    let players = players();
    let classes = Classes::default();
    for n in [MAX_PENDING, MAX_PENDING + 1] {
        let mut rows = vec![row(1, 1, f32::NAN); n];
        rows[0].pos_x = 3.;
        let mut d = Counters::new();
        let mut stream =
            Stream::new(plan(&rows), &players, &classes, 12, vec![], &[], &mut d).unwrap();
        let got = stream.observe(&rows).and_then(|()| stream.finish());
        if n == MAX_PENDING {
            assert_eq!(got.unwrap()[0].len(), 1);
        } else {
            assert!(matches!(got, Err(Failure::OrderLimit)));
        }
    }
    // All jumps are exactly 500 cm; no bin may drop either neighbor.
    for n in [MAX_SAMPLES, MAX_SAMPLES + 1] {
        let rows: Vec<_> = (0..n as u32)
            .map(|i| row(i, i, (i % 2 * 500) as f32))
            .collect();
        let mut d = Counters::new();
        let mut stream =
            Stream::new(plan(&rows), &players, &classes, 12, vec![], &[], &mut d).unwrap();
        let got = stream.observe(&rows).and_then(|()| stream.finish());
        if n == MAX_SAMPLES {
            assert_eq!(got.unwrap()[0].len(), n as u64);
        } else {
            assert!(matches!(got, Err(Failure::Budget)));
        }
    }
}

#[test]
fn index_and_reset_budgets_include_short_and_unplaceable_groups() {
    let mut plan = Plan::default();
    let block = [row(10, 1, 0.); BLOCK];
    for _ in 0..MAX_MOVES / BLOCK {
        plan.observe(&block).unwrap();
    }
    assert_eq!(plan.minima.len(), MAX_MOVES / BLOCK);
    assert_eq!(plan.observe(&block[..1]), Err(Failure::Budget));
    let players = players();
    let classes = Classes::default();
    let mut d = Counters::new();
    let mut call = reset(5, 3);
    let lives::Event::Reset(ref mut pose) = call.event else {
        panic!()
    };
    pose.translation = [-50_000.; 3];
    let calls = vec![call; MAX_RESETS + 1];
    assert!(
        Stream::new(
            Plan::default(),
            &players,
            &classes,
            12,
            vec![],
            &calls[..MAX_RESETS],
            &mut d
        )
        .is_ok()
    );
    assert!(matches!(
        Stream::new(
            Plan::default(),
            &players,
            &classes,
            12,
            vec![],
            &calls,
            &mut d
        ),
        Err(Failure::Budget)
    ));
}
