#![forbid(unsafe_code)]

use super::*;
use std::collections::BTreeMap;
use vrf_decode::wire::ResetPose;
use vrf_game::{RecordProvenance, health::Body};
use vrf_records::ActorRecord;

pub(crate) fn movement(ms: u32, packet: u32, body: u32, x: f32) -> MovementRecord {
    MovementRecord {
        time_ms: ms,
        packet_id: packet,
        character_net_guid: body,
        pos_x: x,
        pos_y: -0.0,
        pos_z: 0.0,
        yaw: 270.0,
        pitch: 0.0,
        vel_x: 0.0,
        vel_y: 0.0,
        vel_z: 0.0,
        timestamp: 0,
        movement_state: 0,
        move_type: 0,
    }
}

pub(crate) fn actors() -> Classes {
    let mut result = Classes::default();
    result.observe(&[2, 4, 6].map(|actor_net_guid| ActorRecord {
        actor_net_guid,
        channel_index: actor_net_guid,
        event: "open",
        class_path: Some("/Game/Characters/Hunter/Hunter_PC.Hunter_PC_C".into()),
        ..ActorRecord::default()
    }));
    result
}

pub(crate) fn reset(ms: u32, packet: u32, x: f64) -> lives::Call {
    let mut source = RecordProvenance::default();
    source.packet_id = packet;
    source.time_ms = ms;
    lives::Call {
        position: lives::Position {
            field_row_ordinal: 0,
            source,
        },
        event: lives::Event::Reset(ResetPose {
            translation: [x, 3.0, 4.0],
            scale: [1.0; 3],
            rotation_xyz: [0.0, 0.0, 0.5],
            character_net_guid: 2,
            yaw_degrees: (2.0 * 0.5_f64.asin()).to_degrees(),
        }),
        target: Some(Body {
            character_net_guid: 2,
            player_state_net_guid: 10,
            player_state_row_ordinal: 1,
            spawned_row_ordinal: 2,
        }),
    }
}

fn project(
    rows: &[MovementRecord],
    hz: u16,
    edges: &[u32],
    resets: &[lives::Call],
) -> (Vec<Track>, Counters) {
    let players = Players::fixture();
    let classes = actors();
    let mut counts = Counters::default();
    let mut motion = Motion::default();
    for records in rows.chunks(11) {
        motion.record(records);
    }
    let plan = Sampling::new(
        &players,
        &classes,
        edges.to_vec(),
        resets,
        hz,
        &mut counts,
        None,
    )
    .unwrap();
    (motion.project(plan).unwrap(), counts)
}

fn samples(track: &Track) -> Vec<(u32, f64)> {
    let values = serde_json::to_value(&track.samples).unwrap();
    values
        .as_array()
        .unwrap()
        .chunks_exact(6)
        .map(|row| (row[0].as_u64().unwrap() as u32, row[1].as_f64().unwrap()))
        .collect()
}

#[test]
fn last_valid_correction_across_bodies_uses_packet_then_physical_ordinal() {
    let rows = [
        movement(3, 1, 2, 3.0),
        movement(2, 18, 4, 4.0),
        movement(2, 18, 2, 0.1),
        movement(2, 17, 4, 7.0),
        movement(2, 19, 4, f32::NAN),
        movement(1, 2, 2, 1.0),
        movement(2, 17, 6, 9.0),
    ];
    let (tracks, diagnostics) = project(&rows, 0, &[], &[]);
    assert_eq!(tracks.len(), 2);
    assert_eq!(
        samples(&tracks[0]),
        [(1, 1.0), (2, f64::from(0.1_f32)), (3, 3.0)]
    );
    assert_eq!(samples(&tracks[1]), [(2, 9.0)]);
    assert!(tracks[0].cuts.is_empty());
    assert_eq!(diagnostics["duplicateTimes"], 2);
    assert_eq!(diagnostics["invalidPose"], 1);
    let encoded = serde_json::to_string(&tracks[1]).unwrap();
    assert_eq!(encoded, r#"{"p":2,"samples":[2,9.0,-0.0,0.0,270.0,0.0]}"#);
}

#[test]
fn invalid_unknown_parked_and_single_axis_samples_are_distinct() {
    let hidden = MovementRecord {
        pos_z: -47_900.0,
        ..movement(7, 1, 2, -52_000.0)
    };
    let rows = [
        hidden,
        MovementRecord {
            pos_x: 3.0,
            ..hidden
        },
        movement(9, 2, 2, -52_000.0),
        movement(11, 3, 18, 5.0),
        movement(14, 4, 18, f32::INFINITY),
        movement(15, 5, 18, 9_007_199_254_740_992.0),
    ];
    let (tracks, counts) = project(&rows, 12, &[], &[]);
    assert_eq!(samples(&tracks[0]), [(7, 3.0), (9, -52_000.0)]);
    assert_eq!(counts["invalidPose"], 2);
    assert_eq!(counts["parked"], 1);
    assert_eq!(counts["unknownPawn"], 1);
}

#[test]
fn brackets_edges_jumps_body_changes_and_long_pauses_before_sampling() {
    let points = [
        (1, 2, 1.0),
        (2, 2, 2.0),
        (3, 2, 3.0),
        (4, 2, 4.0),
        (5, 2, 5.0),
        (6, 2, 505.0),
        (7, 2, 506.0),
        (8, 4, 508.0),
        (9, 4, 509.0),
        (1010, 4, 510.0),
        (1011, 4, 511.0),
        (1012, 4, 512.0),
    ];
    let rows = points.map(|(ms, body, x)| movement(ms, ms, body, x));
    let (tracks, _) = project(&rows, 1, &[u32::MAX, 4, 4, 1], &[]);
    assert_eq!(
        samples(&tracks[0]).iter().map(|p| p.0).collect::<Vec<_>>(),
        [1, 3, 4, 5, 6, 7, 8, 9, 1010, 1012]
    );
    assert_eq!(tracks[0].cuts, [8]);
    let (all, _) = project(&rows, 0, &[], &[]);
    let (every_ms, _) = project(&rows, 1000, &[], &[]);
    assert_eq!(samples(&all[0]), samples(&every_ms[0]));
    assert_eq!(all[0].len(), rows.len() as u64);
}

#[test]
fn reset_retains_the_exact_transform_at_480_ms_and_requires_an_open_body() {
    let x = 42.000_000_000_000_01;
    let calls = [reset(200, 2, x), reset(800, 4, x), reset(1500, 6, x)];
    let rows = [
        movement(1, 1, 2, 1.0),
        movement(680, 3, 2, 2.0),
        movement(1281, 5, 2, 3.0),
        movement(1530, 7, 4, 4.0),
    ];
    let (tracks, counts) = project(&rows, 0, &[], &calls);
    assert_eq!(
        samples(&tracks[0]),
        [(1, 1.0), (200, x), (680, 2.0), (1281, 3.0), (1530, 4.0)]
    );
    assert_eq!(tracks[0].respawns(), 1);
    assert_eq!(tracks[0].cuts, [200, 1530]);
    assert_eq!(tracks[0].gaps, [800, 1500]);
    assert_eq!(counts["resetGaps"], 2);
    let (every_ms, other) = project(&rows, 1000, &[203, 5, 1200], &calls);
    assert_eq!(
        serde_json::to_vec(&tracks).unwrap(),
        serde_json::to_vec(&every_ms).unwrap()
    );
    assert_eq!(counts, other);

    let players = Players::fixture();
    let classes = Classes::default();
    let mut diag = Counters::new();
    let mut motion = Motion::default();
    motion.record(&rows);
    let closed = Sampling::new(&players, &classes, vec![], &calls, 12, &mut diag, None).unwrap();
    assert_eq!(motion.project(closed).unwrap()[0].respawns(), 0);
}

#[test]
fn reset_consumes_even_an_excluded_first_move_and_ignores_prior_life_at_same_ms() {
    let calls = [reset(50, 2, 1.0), reset(100, 6, 2.0), reset(300, 9, 3.0)];
    let rows = [
        movement(10, 1, 2, 1.0),
        movement(53, 3, 2, f32::NAN),
        movement(55, 4, 2, 5.0),
        movement(100, 5, 2, 6.0),
        movement(100, 7, 2, 7.0),
        movement(150, 8, 2, 8.0),
    ];
    let (tracks, diag) = project(&rows, 1, &[], &calls);
    assert_eq!(
        samples(&tracks[0]),
        [(10, 1.0), (55, 5.0), (100, 7.0), (150, 8.0)]
    );
    assert_eq!(tracks[0].gaps, [50, 300]);
    assert_eq!(tracks[0].cuts, [100]);
    assert_eq!(tracks[0].respawns(), 0);
    assert_eq!(diag["previousLifeSamples"], 1);
    assert_eq!(diag["resetCorrections"], 1);
    let (empty, diag) = project(&[], 12, &[], &calls);
    assert!(empty.is_empty());
    assert_eq!(diag["resetWithoutTrack"], 3);
}

#[test]
fn stable_page_merge_matches_a_per_player_correction_map_under_clock_regressions() {
    let mut rows = Vec::new();
    let mut expected = BTreeMap::<(u32, u32), (u32, f64)>::new();
    let mut seed = 19_u32;
    for ordinal in 0..13_841 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let time = if ordinal % 37 == 0 {
            u32::MAX
        } else {
            seed % 5603
        };
        let packet = if ordinal % 37 == 0 {
            5
        } else {
            (seed >> 14) % 31
        };
        let body = [2, 4, 6][(seed as usize >> 22) % 3];
        let player = if body == 6 { 2 } else { 1 };
        rows.push(movement(time, packet, body, ordinal as f32));
        let best = expected.entry((player, time)).or_default();
        if best.0 <= packet {
            *best = (packet, f64::from(ordinal));
        }
    }
    let (tracks, diag) = project(&rows, 0, &[], &[]);
    assert_eq!(tracks.len(), 2);
    for track in tracks {
        let positions: Vec<_> = expected
            .range((track.p, 0)..=(track.p, u32::MAX))
            .map(|(&(_, t), &(_, x))| (t, x))
            .collect();
        assert_eq!(samples(&track), positions);
    }
    assert_eq!(diag["duplicateTimes"] as usize, rows.len() - expected.len());
}

#[test]
fn budgets_include_final_samples_and_only_mapped_resets() {
    let players = Players::fixture();
    let classes = actors();
    let mut diag = Counters::new();
    let mapped = reset(50, 5, 5.0);
    let calls = [
        lives::Call {
            target: None,
            ..mapped
        },
        mapped,
    ];
    assert!(matches!(
        Sampling::new(
            &players,
            &classes,
            vec![],
            &calls,
            12,
            &mut diag,
            Some((0, 2))
        ),
        Err(ViewError::Capacity)
    ));
    for limit in [1, 2] {
        let sampling = Sampling::new(
            &players,
            &classes,
            vec![],
            &calls,
            12,
            &mut diag,
            Some((1, limit)),
        )
        .unwrap();
        let mut motion = Motion::default();
        motion.record(&[movement(51, 6, 2, 0.0)]);
        let result = motion.project(sampling);
        if limit == 2 {
            assert_eq!(result.unwrap()[0].len(), 2);
        } else {
            assert!(matches!(result, Err(ViewError::Capacity)));
        }
    }
}

#[test]
fn track_chunks_keep_all_timestamp_bits_and_restart_at_their_own_pose() {
    const COUNT: usize = 16_384;
    let mut samples = Samples::default();
    let mut remaining = COUNT;
    let reset_values = [1.000_000_000_000_000_2, -0.0, 0.0, -179.9, 0.0];
    let reset = [Reset {
        ms: 0,
        packet: 0,
        body: 2,
        transform: Some(reset_values),
    }];
    let mut expected = Vec::new();
    for i in 0..COUNT {
        let ms = if i == COUNT - 1 {
            u32::MAX
        } else {
            packed::KEY - 8192 + i as u32
        };
        let values = if i % 257 == 0 {
            expected.push((ms, reset_values.map(f64::to_bits)));
            Values::Reset(0)
        } else {
            let pose = [
                (i / 9) as f32,
                if i % 5 == 0 { -0.0 } else { 0.0 },
                (i / 71) as f32,
                -1.75,
                (i / 29) as f32,
            ];
            expected.push((ms, pose.map(|v| f64::from(v).to_bits())));
            Values::Move(pose)
        };
        samples
            .keep(
                Pose {
                    ms,
                    body: 2,
                    values,
                },
                &reset,
                &mut remaining,
            )
            .unwrap();
    }
    assert_eq!(remaining, 0);
    assert_eq!(samples.first(), Some(expected[0].0));
    let mut offset = 0;
    for chunk in samples.chunks() {
        let rows: Vec<_> = chunk
            .map(|(ms, values)| (ms, values.map(f64::to_bits)))
            .collect();
        assert!((1..=1024).contains(&rows.len()));
        assert_eq!(rows, &expected[offset..offset + rows.len()]);
        offset += rows.len();
    }
    assert_eq!(offset, COUNT);

    let mut tail = Samples::default();
    let mut remaining = 1;
    let last = Pose {
        ms: u32::MAX,
        body: 2,
        values: Values::Move([1.0; 5]),
    };
    tail.keep(last, &[], &mut remaining).unwrap();
    assert_eq!(tail.first(), Some(u32::MAX));
    assert_eq!(tail.chunks().flatten().next(), Some((u32::MAX, [1.0; 5])));
    assert!(matches!(
        tail.keep(last, &[], &mut remaining),
        Err(ViewError::Capacity)
    ));
}
