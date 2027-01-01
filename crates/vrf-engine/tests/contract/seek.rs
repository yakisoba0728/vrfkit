#![forbid(unsafe_code)]

use super::*;
use vrf_engine::{Fault, ReadError, seek::*};
use vrf_testkit::container::replay_data_at;

fn interval(start_ms: u32, end_ms: u32) -> TimeInterval {
    TimeInterval { start_ms, end_ms }
}

fn update(seconds: f32) -> Vec<u8> {
    let actor = Actor::new(BUILD, 3, 5);
    Frame::new(seconds)
        .bunch(actor.update(actor.properties(&[(1, vec![true])])))
        .encode()
}

#[test]
fn physical_ranges_and_duplicate_checkpoint_clocks() {
    let bytes = timeline();
    let index = index_checkpoints(&bytes).unwrap();
    assert_eq!(index.checkpoints.len(), 3);
    assert_eq!(index.replay_data.len(), 2);
    assert!(index.at_or_before(1499).is_none());
    assert_eq!(index.at_or_before(1500).unwrap().checkpoint_index, 1);
    assert_eq!(index.at_or_before(2000).unwrap().checkpoint_index, 2);
    for (i, entry) in index.checkpoints.iter().enumerate() {
        assert_eq!(entry.checkpoint_index as usize, i);
        assert_eq!(entry.id, "checkpoint4");
        let begin = entry.byte_offset as usize;
        let end = begin + entry.byte_len as usize;
        let cp = vrf_container::parse_checkpoint_chunk(&bytes[begin + 8..end]).unwrap();
        assert_eq!((cp.time1, cp.time2), (entry.time1_ms, entry.time2_ms));
        assert_eq!(&bytes[begin..begin + 4], &2u32.to_le_bytes());
    }
    for (i, entry) in index.replay_data.iter().enumerate() {
        assert_eq!(entry.chunk_index as usize, i);
        let begin = entry.byte_offset as usize;
        let end = begin + entry.byte_len as usize;
        let data = vrf_container::parse_replay_data_meta(&bytes[begin + 8..end]).unwrap();
        assert_eq!((data.time1, data.time2), (entry.time1_ms, entry.time2_ms));
        assert_eq!(&bytes[begin..begin + 4], &1u32.to_le_bytes());
        assert_eq!(data.trailing_bytes, 0);
    }
}

fn window_replay() -> Vec<u8> {
    let mut replay = Replay::stored(BUILD);
    // Invalid compressed bodies prove that indexing, skipping and stopping
    // do not touch the previous or next streams.
    replay
        .push_chunk(1, &replay_data_at(0, 1500, &[1], 50))
        .checkpoint(1, 2000, b"invalid tables")
        .checkpoint(1, 2000, &saved())
        .event(&EventKind::RoundStarted(0).at(2999))
        .event(&EventKind::SpikePlanted.at(3000))
        .data(2000, 3000, &[update(2.5), update(3.)].concat())
        .checkpoint(2, 3500, b"invalid tables")
        .data(
            3000,
            5000,
            &[Frame::new(3.5).encode(), update(4.), update(4.5)].concat(),
        )
        .event(&EventKind::SpikePlanted.at(4000))
        .event(&EventKind::SpikePlanted.at(4001))
        .push_chunk(1, &replay_data_at(5001, 6000, &[1], 50));
    replay.finish()
}

#[test]
fn hydrates_only_the_selected_snapshot_and_filters_inclusively() {
    let bytes = window_replay();
    let mut trace = Vec::new();
    let window = interval(3000, 4000);
    let summary = read_interval(&bytes, window, &mut |event: ReplayEvent<'_>| {
        match event {
            ReplayEvent::Metadata(_) => trace.push(("metadata", 0)),
            ReplayEvent::ContainerEvent(e) => trace.push(("event", e.time1)),
            ReplayEvent::Records(rows) => {
                assert!(rows.actors.is_empty() && rows.partials.is_empty());
                assert_eq!(rows.fields.len(), 1);
                let row = &rows.fields[0];
                assert_eq!(row.actor_net_guid, 5);
                assert_eq!(&*row.group_path, SAVED);
                assert_eq!(row.field_name.as_deref(), Some("SavedValue"));
                trace.push(("field", row.time_ms));
            }
            ReplayEvent::Checkpoint(_) => panic!("snapshot leaked"),
        }
        Ok::<_, ()>(())
    })
    .unwrap();
    assert_eq!(
        trace,
        [
            ("metadata", 0),
            ("event", 3000),
            ("field", 3000),
            ("field", 4000),
            ("event", 4000)
        ]
    );
    assert_eq!(summary.checkpoint_used, Some(1));
    assert_eq!((summary.chunks_skipped, summary.chunks_decoded), (2, 2));
    assert_eq!((summary.frames_visited, summary.packets_visited), (5, 4));
}

#[test]
fn no_eligible_checkpoint_walks_from_packet_zero_without_delivering_prefix() {
    let mut replay = Replay::new(BUILD);
    replay
        .data(0, 1000, &first_frame())
        .data(1000, 3000, &update(3.))
        .checkpoint(0, 3001, b"bad");
    let mut names = Vec::new();
    let summary = read_interval(
        &replay.finish(),
        interval(3000, 3000),
        &mut |e: ReplayEvent<'_>| {
            if let ReplayEvent::Records(rows) = e {
                assert!(rows.actors.is_empty());
                names.extend(rows.fields.iter().map(|f| f.field_name.clone().unwrap()));
            }
            Ok::<_, ()>(())
        },
    )
    .unwrap();
    assert_eq!(names.len(), 1);
    assert_eq!(&*names[0], "MainValue");
    assert_eq!(summary.checkpoint_used, None);
    assert_eq!(summary.chunks_decoded, 2);
}

#[test]
fn malformed_extents_intervals_and_selected_snapshots_fail() {
    let bytes = window_replay();
    assert!(index_checkpoints(&bytes[..bytes.len() - 1]).is_err());
    let mut short = Replay::new(BUILD);
    short.push_chunk(1, &[0; 15]).push_chunk(9, &[0; 100]);
    assert!(index_checkpoints(&short.finish()).is_err());
    assert!(
        read_interval(
            &bytes,
            interval(100, 99),
            &mut |_: ReplayEvent<'_>| -> Result<(), ()> { panic!() }
        )
        .is_err()
    );
    assert!(matches!(
        read_interval(&bytes, interval(3500, 4000), &mut accept),
        Err(ReadError::Replay(Fault::Checkpoint {
            checkpoint_index: 2,
            ..
        }))
    ));
}

#[test]
fn consumer_stop_preserves_the_error_and_prevents_later_callbacks() {
    let mut calls = 0;
    let result = read_interval(
        &window_replay(),
        interval(3000, 4000),
        &mut |e: ReplayEvent<'_>| {
            calls += 1;
            if matches!(e, ReplayEvent::Records(_)) {
                Err(42)
            } else {
                Ok(())
            }
        },
    );
    assert!(matches!(result, Err(ReadError::Consumer(42))));
    assert_eq!(calls, 3);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn file_and_slice_use_the_same_extents_and_window() {
    let dir = vrf_testkit::TestDir::temp();
    let path = dir.join("input");
    let bytes = window_replay();
    std::fs::write(&path, &bytes).unwrap();
    assert_eq!(
        index_checkpoints_path(&path).unwrap(),
        index_checkpoints(&bytes).unwrap()
    );
    let mut file = read_interval_path(&path, interval(3000, 4000), &mut accept).unwrap();
    let mut slice = read_interval(&bytes, interval(3000, 4000), &mut accept).unwrap();
    file.elapsed_ms = 0;
    slice.elapsed_ms = 0;
    assert_eq!(file, slice);
}

#[test]
fn restored_controller_matches_linear_movement_fields_and_close() {
    use vrf_testkit::movement::{self, Move, Update};

    let controller = Actor::new(BUILD, 2, 4);
    let schema = movement::schema(7, 3);
    let args = movement::rpc(
        1,
        &[(0, Update::new(54, [Move::new(123, [1., 2., 3.], 0)]))],
        None,
    );
    let mut open = Frame::new(1.);
    open.bunch(movement::opening(controller, 3, args.clone()));
    let snapshot = schema.encode(&open.encode());
    let follow = Frame::new(2.)
        .bunch(controller.update(controller.calls(movement::SLOTS, &[(0, args)])))
        .bunch(controller.destroy())
        .encode();
    let mut replay = Replay::new(BUILD);
    replay
        .data(0, 1000, &open.schema(&schema).encode())
        .checkpoint(0, 1000, &snapshot)
        .data(1000, 2000, &follow);
    let bytes = replay.finish();
    let collect = |seek: bool| {
        let mut actors = Vec::new();
        let mut fields = Vec::new();
        let mut moves = Vec::new();
        let mut visit = |event: ReplayEvent<'_>| {
            if let ReplayEvent::Records(r) = event {
                actors.extend(
                    r.actors
                        .iter()
                        .filter(|a| seek || a.time_ms == 2000)
                        .cloned(),
                );
                fields.extend(
                    r.fields
                        .iter()
                        .filter(|a| seek || a.time_ms == 2000)
                        .cloned(),
                );
                moves.extend(
                    r.movement
                        .iter()
                        .filter(|a| seek || a.time_ms == 2000)
                        .copied(),
                );
            }
            Ok::<_, ()>(())
        };
        if seek {
            read_interval(&bytes, interval(2000, 2000), &mut visit).unwrap();
        } else {
            ReplayReader::default().read(&bytes, &mut visit).unwrap();
        }
        (actors, fields, moves)
    };
    let linear = collect(false);
    assert_eq!(linear.0.len(), 1);
    assert!(!linear.1.is_empty());
    assert_eq!(linear.2.len(), 1);
    assert_eq!(collect(true), linear);
}

#[test]
fn inclusive_start_sees_closes_before_a_same_time_snapshot() {
    let actor = Actor::new(BUILD, 3, 5);
    let open = Frame::new(1.).bunch(actor.open(None, &[])).encode();
    let close = Frame::new(2.).bunch(actor.destroy()).encode();
    let mut replay = Replay::stored(BUILD);
    replay
        .data(0, 1000, &first_frame())
        .checkpoint(0, 1000, &declarations(MAIN, "MainValue").encode(&open))
        .data(1000, 2000, &close)
        .checkpoint(1, 2000, &Snapshot::default().encode(&[]))
        .data(2000, 3000, &Frame::new(3.).encode());
    let bytes = replay.finish();
    let mut closes = Vec::new();
    let mut visit = |e: ReplayEvent<'_>| {
        if let ReplayEvent::Records(rows) = e {
            closes.extend(rows.actors.iter().map(|r| (r.event, r.actor_net_guid)));
        }
        Ok::<_, ()>(())
    };
    let at = read_interval(&bytes, interval(2000, 2000), &mut visit).unwrap();
    assert_eq!(at.checkpoint_used, Some(0));
    assert_eq!(closes, [("close", 5)]);
    let after = read_interval(&bytes, interval(2001, 3000), &mut accept).unwrap();
    assert_eq!(after.checkpoint_used, Some(1));
    assert_eq!(after.chunks_decoded, 1);
}

#[test]
fn snapshot_fragments_do_not_leak_into_main_packet_rejections() {
    let fragment = |time| {
        Frame::new(time)
            .packet(unfinished_partial_packet())
            .encode()
    };
    let mut replay = Replay::new(BUILD);
    replay.checkpoint(0, 2000, &saved()).data(
        2000,
        4000,
        &[fragment(2.5), fragment(3.), fragment(4.)].concat(),
    );
    let bytes = replay.finish();
    let mut rejected = Vec::new();
    let mut visit = |event: ReplayEvent<'_>| {
        if let ReplayEvent::Records(rows) = event {
            rejected.extend(
                rows.partials
                    .iter()
                    .map(|row| (row.source, row.rejection_packet_id)),
            );
        }
        Ok::<_, ()>(())
    };
    read_interval(&bytes, interval(2000, 3000), &mut visit).unwrap();
    // The snapshot contains two packets, then the next two main packets
    // overlap. The third main packet and the final drain are out of range.
    assert_eq!(rejected, [("main", Some(3))]);
}
