#![forbid(unsafe_code)]

use super::*;

#[test]
fn cached_decimal_spelling_agrees_with_serde_for_extremes_and_collisions() {
    let mut inputs = vec![
        0.0,
        -0.0,
        f64::MIN,
        f64::MAX,
        f64::MIN_POSITIVE,
        f64::from_bits(1),
        9_007_199_254_740_991.0,
        f64::from(0.1_f32),
        f64::EPSILON,
        f64::INFINITY,
        f64::NAN,
    ];
    let mut seed = 13_u64;
    for _ in 0..20_000 {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let n = f64::from_bits(seed);
        inputs.extend([n, n, f64::from_bits(seed ^ 1), n]);
    }
    let expected = serde_json::to_vec(&inputs).unwrap();
    for samples in [0, 255, 256, 4095, 4096, 16_383, 16_384, 1_000_000] {
        let mut actual = Vec::new();
        inputs
            .serialize(&mut serde_json::Serializer::with_formatter(
                &mut actual,
                Numbers::new(samples),
            ))
            .unwrap();
        assert_eq!(actual, expected);
    }
}

#[test]
fn multishot_vectors_remain_ordered_and_optional_fields_remain_absent() {
    let event = Event {
        t: 6,
        p: Some(2),
        order: 999,
        action: Activity::Shot(Box::new(Shot {
            count: 2,
            at: None,
            ammo: Some(0),
            burst: None,
            weapon: "sample \"label\"\n",
            vectors: Box::new([[1.0, 0.0, 0.0], [0.0, -1.0, 0.0]]),
        })),
    };
    assert_eq!(
        serde_json::to_string(&event).unwrap(),
        r#"{"t":6,"kind":"shot","p":2,"vector":[1.0,0.0,0.0],"extraVectors":[[0.0,-1.0,0.0]],"projectileCount":2,"ammo":0,"weapon":"sample \"label\"\n"}"#
    );
}

#[test]
fn clearing_state_and_missing_fields_have_different_json() {
    let mut timeline = Timeline::default();
    timeline.state(1, 11, 2, Change::Weapon(None));
    timeline.state(
        1,
        12,
        2,
        Change::Equipped {
            weapon: Some("Flash"),
            slot: 4,
        },
    );
    assert_eq!(
        serde_json::to_string(&timeline.states).unwrap(),
        r#"[{"t":1,"p":2,"weapon":null},{"t":1,"p":2,"weapon":"Flash","equippedSlot":4}]"#
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn alternating_chunks_preserve_resets_interleaved_tracks_and_writer_failures() {
    use crate::{
        Options,
        actors::Players,
        motion::{
            Motion, Sampling,
            tests::{actors, movement, reset},
        },
    };
    use std::io;
    use vrf_testkit::{Build, movement::viewer_replay};

    let players = Players::fixture();
    let classes = actors();
    let mut diagnostics = Counters::default();
    let calls = [127, 128, 639, 640, 1663, 1664, 2688, 3000]
        .map(|i| reset(i * 16 - 3, i * 6 - 1, 1.000_000_000_000_000_2));
    let mut motion = Motion::default();
    for n in 0..35_000 {
        let body = if (9000..10_000).contains(&n) { 4 } else { 2 };
        let x = match n % 37 {
            1 => 0.0,
            2 => -0.0,
            _ => -f32::MIN_POSITIVE,
        };
        motion.record(&[
            movement(n * 16, n * 6, body, n as f32 / 7.0),
            movement(n * 16 + 5, n * 6 + 1, 6, x),
        ]);
    }
    let plan = Sampling::new(
        &players,
        &classes,
        vec![],
        &calls,
        0,
        &mut diagnostics,
        None,
    )
    .unwrap();
    let mut bundle = Options::default()
        .read(&viewer_replay(Build::V1210))
        .unwrap()
        .value;
    bundle.tracks = motion.project(plan).unwrap();
    assert_eq!(bundle.tracks[0].respawns(), calls.len() as u64);
    assert!(!bundle.tracks[0].cuts.is_empty());
    bundle.tracks[1].gaps.push(111);
    bundle.players[0].label = "\"quoted\"\nlabel".into();
    let expected = serde_json::to_vec(&bundle).unwrap();
    let mut actual = Vec::new();
    bundle.native_json(&mut actual, true).unwrap();
    assert_eq!(actual.len(), expected.len());
    assert!(actual == expected);
    actual.clear();
    bundle.native_json(&mut actual, false).unwrap();
    assert!(actual == expected);
    actual.clear();
    bundle.write_json(&mut actual).unwrap();
    assert!(actual == expected);

    // The writer belongs to the calling thread. Its error must survive a
    // secondary BrokenPipe when the producer loses its receiver.
    struct Closed(std::rc::Rc<std::cell::Cell<usize>>);
    impl Write for Closed {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let remaining = self.0.get();
            if remaining == 0 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let n = bytes.len().min(remaining).min(51);
            self.0.set(remaining - n);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            panic!("plain JSON leaves flushing to the caller")
        }
    }
    for left in [0, 100_000, actual.len() - 1] {
        let mut out = Closed(std::rc::Rc::new(std::cell::Cell::new(left)));
        let err = bundle.native_json(&mut out, true).unwrap_err();
        assert_eq!(err.io_error_kind(), Some(io::ErrorKind::PermissionDenied));
        assert_eq!(out.0.get(), 0);
    }
}
