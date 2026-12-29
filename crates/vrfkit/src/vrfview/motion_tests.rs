use super::*;

fn row(i: u32) -> MovementRecord {
    let tick = i / 10;
    let position = (tick - u32::from(tick % 43 == 1)) * 33;
    MovementRecord {
        time_ms: position,
        packet_id: i / 5,
        character_net_guid: (i % 10) * 2 + 2,
        pos_x: tick as f32,
        pos_y: (tick % 100) as f32,
        pos_z: ((tick / 500) % 2 * 500) as f32,
        yaw: (i % 360) as f32,
        pitch: 0.,
        vel_x: 0.,
        vel_y: 0.,
        vel_z: 0.,
        timestamp: 0,
        movement_state: 0,
        move_type: 0,
    }
}

fn ten_players() -> Players {
    Players {
        bodies: (1..=10).map(|id| (2 * id, id)).collect(),
        ..Default::default()
    }
}

// Run one release process per MOTION_ROWS and MOTION_HZ pair to measure peak
// RSS separately. The ordinary suite exercises a smaller deterministic case.
// Only one batch of generated input and one output buffer are live at a time.
#[test]
fn benchmark_motion() {
    use std::hash::{DefaultHasher, Hasher};
    use std::io::{BufWriter, Write};
    use std::time::Instant;

    #[derive(Default)]
    struct Digest(DefaultHasher);
    impl Write for Digest {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.write(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let rows = std::env::var("MOTION_ROWS").map_or(20_000, |s| s.parse::<u32>().unwrap());
    let hz = std::env::var("MOTION_HZ").map_or(12, |s| s.parse::<u16>().unwrap());
    let mut diag = Counters::new();
    let mut input = Movement::default();
    let players = ten_players();
    let start = Instant::now();
    for first in (0..rows).step_by(128) {
        let batch: Vec<_> = (first..rows.min(first + 128)).map(row).collect();
        input.observe(&batch, &mut diag);
    }
    let read = start.elapsed();
    let tracks = input.tracks(
        &players,
        &Classes::default(),
        hz,
        &[659, 16000, 16333, 70001, 65555],
        &[],
        &mut diag,
    );
    let group = start.elapsed() - read;
    let mut digest = BufWriter::with_capacity(65536, Digest::default());
    serde_json::to_writer(&mut digest, &(&tracks, &diag)).unwrap();
    digest.flush().unwrap();
    let json = start.elapsed() - read - group;
    assert_eq!(tracks.len(), 10);
    let samples = tracks.iter().map(Track::len).sum::<u64>();
    // Independently recorded from the pre-regrouping producer.
    match (rows, hz) {
        (20_000, 0) => assert_eq!(samples, 19_530),
        (20_000, 12) => assert_eq!(samples, 8_020),
        (200_000, 0) => assert_eq!(samples, 195_340),
        (200_000, 12) => assert_eq!(samples, 79_650),
        (300_000, 0) => assert_eq!(samples, 293_020),
        (300_000, 12) => assert_eq!(samples, 119_440),
        _ => assert!(samples > 0 && samples <= u64::from(rows)),
    }
    println!(
        "rows={rows} hz={hz} samples={samples} move_bytes={} sample_bytes={} read_us={} group_us={} write_us={} digest={:016x}",
        size_of::<Move>(),
        size_of::<Sample>(),
        read.as_micros(),
        group.as_micros(),
        json.as_micros(),
        digest.get_ref().0.finish(),
    );
}

fn single_player(rows: Vec<Move>, hz: u16, boundaries: &[u32]) -> (Track, Counters) {
    let players = Players {
        bodies: BTreeMap::from([(2, 1), (4, 1)]),
        ..Default::default()
    };
    let mut d = Counters::new();
    let mut tracks =
        Movement::from(rows).tracks(&players, &Classes::default(), hz, boundaries, &[], &mut d);
    assert_eq!(tracks.len(), 1);
    (tracks.pop().unwrap(), d)
}

fn moved(t: u32, packet: Option<u32>, x: f32) -> Move {
    Move {
        t,
        packet,
        body: 2,
        pose: Some([x, 0., 0., 0., 0.]),
    }
}

#[test]
fn packet_and_physical_order_win_across_chunk_boundaries_and_bodies() {
    for hz in [0, 12] {
        let mut moves: Vec<_> = (0..(CHUNK_ROWS - 1))
            .map(|i| moved(i as u32, Some(1), 0.))
            .collect();
        let t = CHUNK_ROWS as u32;
        moves.push(moved(t, Some(8), -1.));
        moves.push(Move {
            body: 4,
            ..moved(t, Some(8), 1.)
        });
        // Equal packet, physically later and invalid: keep the last valid pose.
        moves.push(Move {
            pose: None,
            ..moved(t, Some(8), 99.)
        });
        moves.push(moved(t, None, 2.));
        moves.push(moved(t, Some(7), 3.));
        moves.push(moved(t - 1, Some(9), 4.));
        moves.push(moved(t + 1, Some(10), 5.));
        let (track, diag) = single_player(moves, hz, &[]);
        let tail = &track.samples[track.samples.len() - 3..];
        assert_eq!(
            tail.iter().map(|s| s.t).collect::<Vec<_>>(),
            [t - 1, t, t + 1]
        );
        assert_eq!(
            tail.iter().map(|s| s.pose.values()[0]).collect::<Vec<_>>(),
            [4., 1., 5.]
        );
        assert_eq!(track.cuts, [t, t + 1]);
        assert_eq!(diag["duplicateTimes"], 3);
        if hz == 0 {
            assert!(track.samples.iter().map(|s| s.t).eq(0..=t + 1));
        }
    }
}

#[test]
fn only_a_gap_over_one_second_forces_the_preceding_neighbor() {
    for hz in [0, 12] {
        for gap in [1000, 1001] {
            let ts = [0, 5, 5 + gap, 10 + gap];
            let moves = ts.map(|t| moved(t, None, 0.)).into();
            let (track, d) = single_player(moves, hz, &[]);
            let want = ts.into_iter().filter(|&t| hz == 0 || gap == 1001 || t != 5);
            assert!(track.samples.iter().map(|s| s.t).eq(want));
            assert!(track.cuts.is_empty());
            assert_eq!(d["duplicateTimes"], 0);
            assert_eq!(d["resetGaps"], 0);
        }
    }
}

#[test]
fn jump_uses_three_dimensions_after_the_last_correction() {
    for hz in [0, 12] {
        for dy in [239., 240.] {
            let mut moves: Vec<_> = [0, 10, 20, 20, 30, 40, 50, 60, 70, 80]
                .into_iter()
                .map(|t| moved(t, Some(t), 0.))
                .collect();
            moves[2].pose = Some([501., 0., 0., 0., 0.]);
            for m in &mut moves[3..] {
                // 180^2 + 240^2 + 400^2 == 500^2.
                m.pose = Some([180., dy, 400., 0., 0.]);
            }
            let (track, d) = single_player(moves, hz, &[65, 0, 90, 40, 40, 65]);
            let want = [0, 10, 20, 30, 40, 50, 60, 70, 80]
                .into_iter()
                .filter(|&t| {
                    hz == 0
                        || matches!(t, 0 | 30 | 40 | 60 | 70 | 80)
                        || dy == 240. && (t == 10 || t == 20)
                });
            assert!(track.samples.iter().map(|s| s.t).eq(want));
            assert_eq!(d["duplicateTimes"], 1);
        }
    }
}

#[test]
fn regrouping_preserves_every_sorted_row_and_tie_for_each_player() {
    let mut movements = Movement::default();
    let mut d = Counters::new();
    let count = (CHUNK_ROWS * 35 + 3) as u32;
    let mut rows: Vec<_> = (0..count).map(row).collect();
    for i in (1..rows.len()).step_by(439) {
        rows.swap(i, i / 2);
    }
    for part in rows.chunks(37) {
        movements.observe(part, &mut d);
    }
    let tracks = movements.tracks(&ten_players(), &Classes::default(), 0, &[], &[], &mut d);
    assert_eq!(tracks.len(), 10);
    let mut duplicates = 0;
    for track in tracks {
        let mut expected = BTreeMap::new();
        for (i, r) in rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.character_net_guid == track.p * 2)
        {
            let candidate = (r.packet_id, i);
            let old = expected.entry(r.time_ms).or_insert(candidate);
            *old = (*old).max(candidate);
        }
        duplicates += rows
            .iter()
            .filter(|r| r.character_net_guid == track.p * 2)
            .count()
            - expected.len();
        assert_eq!(track.samples.len(), expected.len());
        for (s, (t, (_, i))) in track.samples.iter().zip(expected) {
            let r = rows[i];
            assert_eq!((s.t, s.body), (t, r.character_net_guid));
            assert_eq!(
                s.pose.values(),
                [r.pos_x, r.pos_y, r.pos_z, r.yaw, r.pitch].map(f64::from)
            );
        }
    }
    assert_eq!(d["duplicateTimes"], duplicates as u64);
}
