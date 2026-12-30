#![forbid(unsafe_code)]

use super::*;
use crate::{
    Counters,
    actors::Players,
    motion::{
        Motion,
        tests::{actors, movement, reset},
    },
};

fn convert(rows: &[MovementRecord], repeat: &[MovementRecord]) -> Result<Vec<Track>, Failure> {
    let players = Players::fixture();
    let classes = actors();
    let mut diag = Counters::new();
    let mut index = Index::default();
    for part in rows.chunks(53) {
        index.extend(part)?;
    }
    let plan = Sampling::new(&players, &classes, vec![], &[], 12, &mut diag, None)?;
    let mut stream = index.begin(plan)?;
    for part in repeat.chunks(71) {
        stream.extend(part)?;
    }
    stream.finish()
}

#[test]
fn a_late_minimum_defers_all_equal_times_even_at_the_end_of_u32() {
    let mut rows = vec![movement(u32::MAX, 4, 4, 1.0); MAX_PENDING];
    rows[MAX_PENDING - 1] = movement(u32::MAX, 4, 2, 3.0);
    let result = convert(&rows, &rows).unwrap();
    assert_eq!(result[0].len(), 1);
    assert_eq!(result[0].last(), u32::MAX);
    assert_eq!(serde_json::to_value(&result).unwrap()[0]["samples"][1], 3.0);

    // Invalid moves still carry reset evidence and count toward the queue.
    rows.push(movement(0, 0, 2, f32::NAN));
    assert!(matches!(convert(&rows, &rows), Err(Failure::OrderLimit)));
    rows.last_mut().unwrap().character_net_guid = 102;
    assert!(convert(&rows, &rows).is_ok());
}

#[test]
fn a_changed_length_or_block_minimum_is_a_read_failure() {
    let rows = vec![movement(40, 3, 2, 0.0); GROUP * 2 + 1];
    let mut changed = rows.clone();
    changed[GROUP].time_ms = 39;
    changed[GROUP].character_net_guid = 102;
    for (a, b) in [
        (&rows[..], &changed[..]),
        (&rows, &rows[1..]),
        (&rows[1..], &rows),
    ] {
        assert!(matches!(convert(a, b), Err(Failure::Read)));
    }
    let mut index = Index {
        len: MAX_MOVES,
        ..Index::default()
    };
    assert_eq!(index.extend(&rows[..1]), Err(Failure::Budget));
}

#[test]
fn native_and_two_pass_sampling_agree_under_repeated_clock_regressions() {
    let players = Players::fixture();
    let classes = actors();
    let mut rows = Vec::new();
    for i in 0..25_000u32 {
        let ms = (i / 1024) * 1000 + (i * 39) % 917;
        let body = if i % 17 == 0 {
            6
        } else if i % 199 == 0 {
            4
        } else {
            2
        };
        let x = if i % 317 == 0 {
            f32::NAN
        } else {
            (i % 512) as f32
        };
        rows.push(movement(ms, i / 12, body, x));
    }
    let calls = [
        reset(11, 2, 2.5),
        reset(987, 99, 1.0),
        reset(19_300, 1200, 2.5),
    ];
    for rate in [0, 1, 12, 120, 1000] {
        let mut native = Motion::default();
        let mut index = Index::default();
        let edges = vec![815, 1032, 9300, 9300, 22_200];
        for batch in rows.chunks(327) {
            native.record(batch);
            index.extend(batch).unwrap();
        }
        let mut direct = Counters::new();
        let mut streamed = Counters::new();
        let plan = Sampling::new(
            &players,
            &classes,
            edges.clone(),
            &calls,
            rate,
            &mut direct,
            None,
        )
        .unwrap();
        let tracks = native.project(plan).unwrap();
        let plan = Sampling::new(
            &players,
            &classes,
            edges,
            &calls,
            rate,
            &mut streamed,
            Some((4096, 384_000)),
        )
        .unwrap();
        let mut second = index.begin(plan).unwrap();
        for batch in rows.chunks(233) {
            second.extend(batch).unwrap();
        }
        let other = second.finish().unwrap();
        assert_eq!(direct, streamed);
        assert_eq!(
            serde_json::to_vec(&tracks).unwrap(),
            serde_json::to_vec(&other).unwrap()
        );
    }
}
