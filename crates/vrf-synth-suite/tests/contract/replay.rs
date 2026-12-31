#![forbid(unsafe_code)]
use std::{collections::BTreeSet, fs, io::Cursor};
use vrf_base::{ByteLimit, ReadError};
use vrf_engine::{
    CheckpointEvent, CheckpointReader, MovementMode, ReadOptions, ReplayEvent, ReplayReader,
    Verdict,
};
use vrf_synth_suite::{
    CASES, CONTROLS,
    evidence::{Evidence, Facts, reader},
    generate, inventory, scale,
};
use vrf_testkit::{Replay, TestDir};

#[test]
fn all_cases_are_distinct_repeatable_and_match_each_source() {
    assert_eq!((CASES.len(), CONTROLS.len()), (19, 12));
    let dir = TestDir::temp();
    let path = dir.join("input.vrf");
    let mut unique = BTreeSet::new();
    for case in inventory() {
        let bytes = generate(case);
        assert!(bytes.len() < 50000 && bytes == generate(case));
        assert!(unique.insert(bytes.clone()), "duplicate recipe {case}");
        fs::write(&path, &bytes).unwrap();
        let decoder = reader();
        let mut ignore = |_: ReplayEvent<'_>| Ok::<_, ()>(());
        if matches!(case, "truncated" | "bad-gzip" | "future") {
            assert_eq!(decoder.read_metadata(&bytes).is_ok(), case != "bad-gzip");
            assert!(decoder.read(&bytes, &mut ignore).is_err());
            assert!(decoder.read_path(&path, &mut ignore).is_err());
            assert!(decoder.validate(&bytes).is_err());
            assert!(decoder.diagnose(&bytes, false).is_err());
            continue;
        }
        let mut e = Evidence::collect(&bytes).unwrap();
        e.check(case).unwrap_or_else(|msg| panic!("{case}: {msg}"));
        let serial = ReplayReader::new(decoder.options().with_serial(true));
        let expected = Facts::expected(case);
        for s in [
            decoder.read_path(&path, &mut ignore).unwrap(),
            serial.read_path(&path, &mut ignore).unwrap(),
            decoder.read_seek(Cursor::new(&bytes), &mut ignore).unwrap(),
            decoder
                .read_bounded(&bytes[..], ByteLimit::new(bytes.len()), &mut ignore)
                .unwrap(),
        ] {
            assert_eq!(Facts::observed(&s), expected, "{case}");
            assert_eq!(s.players, e.summary.players);
            assert_eq!(s.checkpoints, e.summary.checkpoints);
            assert_eq!(s.field_rows, e.summary.field_rows);
            assert_eq!(s.wire_counts, e.summary.wire_counts);
        }
        let v = decoder.validate(&bytes).unwrap();
        assert_eq!(v.block_verdict(), e.summary.block_verdict());
        assert_eq!(v.skipped_checkpoint_chunks, expected.snapshots);
        let diag = decoder.diagnose(&bytes, false).unwrap();
        assert_eq!(
            diag.sink_main.counters(),
            e.diagnostic_decode.counters(),
            "{case}"
        );
        assert_eq!(
            diag.checkpoint.sink.counters(),
            e.saved_decode.counters(),
            "{case}"
        );
        assert!(diag.main_failures.reconciles(&diag.net_main));
        assert!(diag.checkpoint.failures.reconciles(&diag.checkpoint.net));
        assert_eq!(diag.checkpoint.movement_rows, expected.saved);
        // A single changed report fact must cause a refusal in every case.
        e.summary.event_chunks += 1;
        assert!(e.check(case).is_err());
    }
}

#[test]
fn barrier_rotations_are_typed_only_in_the_record_catalog() {
    let e = Evidence::collect(&generate("s5")).unwrap();
    let rows = &e.summary.decode.overlay;
    let diag = &e.diagnostic_decode.overlay;
    assert_eq!(rows.decoded_ok, diag.decoded_ok + 3);
    assert_eq!(diag.not_in_table, rows.not_in_table + 3);
    assert_eq!(diag.raw_or_skip, rows.raw_or_skip);
}

#[test]
fn movement_modes_keep_packet_attribution_and_same_clock_corrections() {
    let bytes = generate("s1");
    for mode in [
        MovementMode::Counts,
        MovementMode::Rows,
        MovementMode::RowsWithWire,
    ] {
        let decoder = ReplayReader::new(ReadOptions::default().with_movement(mode));
        let mut times = vec![];
        let mut fragments = 0;
        let mut moves = 0;
        let result = decoder
            .read(&bytes, &mut |ev: ReplayEvent<'_>| {
                if let ReplayEvent::Records(rows) = ev {
                    moves += rows.movement_count;
                    assert_eq!(
                        rows.movement.is_empty(),
                        mode == MovementMode::Counts || rows.movement_count == 0
                    );
                    for (i, m) in rows.movement.iter().enumerate() {
                        let p = rows.movement_provenance[i].source.unwrap();
                        if p.initial_packet_id != p.completion_packet_id {
                            fragments += 1;
                            assert_eq!((m.time_ms, m.character_net_guid), (1125, 40));
                        }
                        if m.time_ms == 6500 {
                            times.push((m.packet_id, m.pos_x));
                        }
                        if mode == MovementMode::RowsWithWire {
                            let raw = rows.movement_wire.unwrap()[i];
                            assert_eq!(raw.rotation_input_words(), [32768; 3]);
                            assert_eq!(raw.variant1_flag, Some(true));
                        } else {
                            assert!(rows.movement_wire.is_none());
                        }
                    }
                }
                Ok::<_, ()>(())
            })
            .unwrap();
        assert_eq!(moves, 24);
        assert_eq!(result.network.partial_completed, 1);
        assert_eq!(result.players[0].1.character_net_guids, [40, 60]);
        if mode != MovementMode::Counts {
            assert_eq!(fragments, 1);
            assert_eq!(times.len(), 2);
            assert!(times[0].0 < times[1].0);
            assert_eq!((times[0].1, times[1].1), (59., 60.));
        }
    }
}

#[test]
fn reverse_and_repeated_seeks_never_carry_schema_or_partial_state() {
    let root = TestDir::temp();
    let input = root.join("input.vrf");
    for case in ["s6", "partial", "schema-loss"] {
        fs::write(&input, generate(case)).unwrap();
        assert!(CheckpointReader::open_with_limit(&input, 2).is_err());
        let mut index = CheckpointReader::open_with_limit(&input, 3).unwrap();
        assert_eq!(index.at_or_before(4999).unwrap().checkpoint_index, 0);
        assert_eq!(index.at_or_after(5001).unwrap().checkpoint_index, 2);
        assert_eq!(index.in_window(3001..7000).count(), 1);
        for i in [2, 1, 0, 1, 2] {
            let mut poses = vec![];
            let mut credits = vec![];
            let summary = index
                .read(i, reader().options(), |ev| {
                    if let CheckpointEvent::Records { records, .. } = ev {
                        for m in records.movement {
                            poses.push((m.character_net_guid, m.pos_x));
                        }
                        for row in records.fields {
                            if row.field_name.as_deref() == Some("Money") {
                                credits.push(row.value_i64().unwrap());
                            }
                        }
                    }
                    Ok::<_, ()>(())
                })
                .unwrap();
            assert_eq!(summary.frame_time_ms(), Some(3000 + i * 2000));
            assert_eq!(credits, [i64::from(900 + i), i64::from(901 + i)]);
            assert_eq!(summary.partial_rows, u64::from(i == 1 && case == "partial"));
            if case == "schema-loss" && i == 1 {
                assert!(poses.is_empty());
            } else {
                let base = (2000 + i * 100) as f32;
                assert_eq!(poses, [(40, base), (42, base + 1.)]);
            }
        }
    }
}

#[test]
fn refusal_order_and_truncation_do_not_poison_reuse() {
    let bytes = generate("s6");
    let decoder = reader();
    let mut delivered = 0;
    let mut short = Cursor::new(&bytes);
    let refused = decoder.read_bounded(
        &mut short,
        ByteLimit::new(bytes.len() - 2),
        &mut |_: ReplayEvent<'_>| {
            delivered += 1;
            Ok::<_, ()>(())
        },
    );
    assert!(matches!(refused, Err(ReadError::InputLimit { .. })));
    assert_eq!(short.position() as usize, bytes.len() - 1);
    assert_eq!(delivered, 0);
    let cut = &bytes[..bytes.len() - 1];
    let aborted = decoder.read(cut, &mut |_: ReplayEvent<'_>| {
        delivered += 1;
        Err("stop")
    });
    assert!(matches!(aborted, Err(ReadError::Consumer("stop"))));
    assert_eq!(delivered, 1);
    assert!(decoder.validate(cut).is_err());
    assert_eq!(
        decoder.validate(&bytes).unwrap().block_verdict(),
        Verdict::Passed
    );
    assert_eq!(
        decoder
            .validate(&Replay::default().finish())
            .unwrap()
            .block_verdict(),
        Verdict::NoContentBlocks
    );
}

#[test]
fn event_payload_mutation_is_detected_outside_framing() {
    let mut input = generate("s3");
    let start = vrf_container::preamble(&input).unwrap().remaining_offset;
    let first = vrf_container::ChunkIter::new(&input, start)
        .next_chunk()
        .unwrap()
        .unwrap();
    let last = first.data_offset + first.size_in_bytes as usize;
    input[last - 4..last].copy_from_slice(&42f32.to_le_bytes());
    assert_eq!(
        reader().validate(&input).unwrap().block_verdict(),
        Verdict::Passed
    );
    assert!(matches!(
        Evidence::collect(&input),
        Err("native event mismatch")
    ));
}

#[test]
fn fixed_workload_checks_every_serial_and_pose() {
    let mut input = scale::generate(1);
    assert!(input == scale::generate(1));
    let work = scale::witness(&input, 1).unwrap();
    assert_eq!(
        (work.ticks, work.motion, work.rpcs, work.serials),
        (1000, 10000, 17500, 7383)
    );
    assert_eq!((work.damage, work.life, work.saved_motion), (100, 10, 10));
    assert_eq!((work.fields, work.actors, work.chunks), (21795, 56, 4));
    assert_eq!((work.checkpoints, work.saved_fields), (1, 100));
    assert_eq!(scale::witness(&input, 0), Err("invalid block count"));
    assert!(scale::witness(&input, 2).is_err());
    assert!(scale::witness(&input[..input.len() - 1], 1).is_err());
    input.push(0);
    assert_eq!(scale::witness(&input, 1), Err("unexpected workload suffix"));
    input.pop();

    // Well-framed event with a different identity. This must fail before
    // the much larger replay-data payload is decoded.
    let start = vrf_container::preamble(&input).unwrap().remaining_offset;
    let event = vrf_container::ChunkIter::new(&input, start)
        .next_chunk()
        .unwrap()
        .unwrap();
    assert_eq!(event.chunk_type, vrf_container::ChunkType::Event);
    input[event.data_offset + 4] = b'x';
    assert_eq!(scale::witness(&input, 1), Err("native event mismatch"));
}
