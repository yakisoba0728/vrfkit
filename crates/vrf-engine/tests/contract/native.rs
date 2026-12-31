#![forbid(unsafe_code)]

use super::*;
use std::fs;
use vrf_engine::{
    CheckpointEvent as Cp, CheckpointReader, Fault, ReadError, ReplayFile, TableEvent,
};
use vrf_testkit::TestDir;

#[test]
fn independent_cursors_keep_the_original_input_across_a_directory_change() {
    // Change the process-wide working directory only inside this test's child.
    const CHILD: &str = "VRFKIT_CURSOR_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let root = TestDir::temp();
        for (dir, seconds) in [("first", 1), ("second", 2)] {
            let actor = Actor::new(BUILD, 3, 5);
            let frame = Frame::new(seconds as f32)
                .schema(&declarations(MAIN, "MainValue"))
                .bunch(actor.open(None, &actor.properties(&[(1, vec![true])])))
                .encode();
            let mut replay = Replay::new(BUILD);
            replay
                .data(0, 2000, &frame)
                .checkpoint(0, seconds * 1000, &saved());
            fs::create_dir(root.join(dir)).unwrap();
            fs::write(root.join(dir).join("input"), replay.finish()).unwrap();
        }
        assert_eq!(
            fs::metadata(root.join("first/input")).unwrap().len(),
            fs::metadata(root.join("second/input")).unwrap().len()
        );
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg(std::thread::current().name().unwrap())
            .current_dir(root.join("first"))
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        assert!(root.join("second/verified").is_file());
        return;
    }

    let input = ReplayFile::open("input").unwrap();
    let serial = ReplayFile::open("input").unwrap();
    let mut index = CheckpointReader::open("input").unwrap();
    // Even the absolute path from the first open now resolves to the
    // equal-length replacement. The original handle must remain authoritative.
    #[cfg(unix)]
    {
        fs::rename("input", "original").unwrap();
        std::os::unix::fs::symlink("../second/input", "input").unwrap();
    }
    std::env::set_current_dir("../second").unwrap();
    let reopened = input.reopen().unwrap();
    for (file, serial) in [(serial, true), (input, false)] {
        let mut times = Vec::new();
        file.read(
            ReadOptions::default().with_serial(serial),
            &mut |event: ReplayEvent<'_>| {
                if let ReplayEvent::Records(rows) = event {
                    times.extend(rows.fields.iter().map(|f| f.time_ms));
                }
                Ok::<_, ()>(())
            },
            |_, _| Ok(()),
        )
        .unwrap();
        assert_eq!(times, [1000]);
    }
    let options = ReadOptions::default();
    let mut times = Vec::new();
    reopened
        .write_checkpoints(
            options,
            |event| {
                if let TableEvent::CheckpointEnd { checkpoint, .. } = event {
                    times.push(checkpoint.time1);
                }
                Ok::<_, ()>(())
            },
            |_, _| Ok(()),
        )
        .unwrap();
    assert_eq!(times, [1000]);
    let first = index.read(0, options, |_| Ok::<_, ()>(())).unwrap();
    assert_eq!(first.metadata.time1, 1000);
    fs::write("verified", []).unwrap();
}

#[test]
fn reopening_rejects_a_length_change() {
    let root = TestDir::temp();
    let path = root.join("input");
    fs::write(&path, timeline()).unwrap();
    let file = ReplayFile::open(&path).unwrap();
    fs::write(&path, []).unwrap();
    assert!(matches!(file.reopen(), Err(Fault::Io(_))));
}

#[test]
fn checkpoint_ties_original_ordinals_retries_and_local_offsets() {
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    fs::write(&path, timeline()).unwrap();
    assert!(matches!(
        CheckpointReader::open_with_limit(&path, 2),
        Err(Fault::CheckpointIndexLimit { limit: 2 })
    ));
    let mut index = CheckpointReader::open(&path).unwrap();
    assert_eq!(index.checkpoints().len(), 3);
    assert!(index.at_or_before(1499).is_none());
    assert!(index.at_or_after(2001).is_none());
    assert_eq!(index.at_or_before(2000).unwrap().checkpoint_index, 2);
    assert_eq!(index.at_or_after(2000).unwrap().checkpoint_index, 0);
    assert_eq!(
        index
            .in_window(1500..2000)
            .map(|c| c.checkpoint_index)
            .collect::<Vec<_>>(),
        [1]
    );
    assert_eq!(
        index
            .in_window(2000..)
            .rev()
            .map(|c| c.checkpoint_index)
            .collect::<Vec<_>>(),
        [2, 0]
    );
    let opts = ReadOptions::default();
    assert!(matches!(
        index.read(4, opts, |_| Ok::<_, ()>(())),
        Err(ReadError::Replay(Fault::CheckpointIndex {
            index: 4,
            count: 3
        }))
    ));
    assert!(matches!(
        index.read(2, opts, |_| Err(7)),
        Err(ReadError::Consumer(7))
    ));
    for id in [2, 0, 1, 2] {
        let mut offsets = Vec::new();
        let summary = index
            .read(id, opts, |event| {
                if let Cp::Records { blocks, .. } = event {
                    offsets.extend(blocks.iter().map(|b| b.field_row_start));
                }
                Ok::<_, ()>(())
            })
            .unwrap();
        assert_eq!(summary.metadata.identity.checkpoint_index, id);
        assert_eq!(offsets, [0, 1, 1, 1]);
    }
}

#[test]
fn visitor_stop_is_immediate_and_writer_stop_is_deferred_to_frame_end() {
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    let mut bytes = first_frame();
    bytes.extend_from_slice(&[0; 5]);
    fs::write(&path, data_replay(&bytes)).unwrap();
    for serial in [false, true] {
        let options = ReadOptions::default().with_serial(serial);
        let mut visitor = |event: ReplayEvent<'_>| {
            if matches!(event, ReplayEvent::Records(_)) {
                Err(13)
            } else {
                Ok(())
            }
        };
        assert!(matches!(
            ReplayReader::new(options).read_path(&path, &mut visitor),
            Err(ReadError::Consumer(13))
        ));
        let mut records = 0;
        let written = ReplayFile::open(&path).unwrap().write_main(
            options,
            |event| {
                if matches!(event, TableEvent::Records(_)) {
                    records += 1;
                }
                Err(13)
            },
            |_, _| Ok(()),
        );
        assert!(matches!(written, Err(ReadError::Replay(_))));
        assert_eq!(records, 1);
    }
}

#[test]
fn main_writers_can_keep_the_checkpoint_preamble_shared_through_completion() {
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    fs::write(&path, timeline()).unwrap();
    for serial in [true, false] {
        let file = ReplayFile::open(&path).unwrap();
        let saved = file.reopen().unwrap();
        let stats = file
            .write_main_shared(
                reader().options().with_serial(serial),
                |_| Ok::<_, ()>(()),
                |_, _| Ok(()),
            )
            .unwrap();
        assert!(std::ptr::eq(stats.metadata.as_ref(), saved.metadata()));
        let owned: vrf_engine::MainStats = saved
            .write_main(reader().options(), |_| Ok::<_, ()>(()), |_, _| Ok(()))
            .unwrap();
        assert_eq!(owned.metadata, *stats.metadata);
        assert_eq!(owned.sink, stats.sink);
    }
}

#[test]
fn export_can_drain_buffers_and_reopen_an_independent_cursor() {
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    let data = timeline();
    fs::write(&path, &data).unwrap();
    let input = ReplayFile::open(&path).unwrap();
    let other = input.reopen().unwrap();
    let mut headers = Vec::new();
    input
        .reopen()
        .unwrap()
        .for_each_header(|kind, _| headers.push(kind.to_raw()))
        .unwrap();
    assert_eq!(headers, [1, 3, 2, 1337, 2, 1, 2, 3]);
    let mut events = 0;
    let mut fields = Vec::new();
    let mut progress = Vec::new();
    let options = reader().options();
    let main = input
        .write_main(
            options,
            |event| {
                match event {
                    TableEvent::ContainerEvent(_) => events += 1,
                    TableEvent::Records(batch) => {
                        assert!(batch.checkpoint.is_none());
                        fields.append(batch.fields);
                        batch.actors.clear();
                        batch.partials.clear();
                        assert!(batch.blocks.is_empty());
                    }
                    _ => panic!("snapshot row in main tables"),
                }
                Ok::<_, ()>(())
            },
            |pos, total| {
                assert_eq!(total, data.len() as u64);
                progress.push(pos);
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(progress.len(), 8);
    assert!(progress.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(progress.last(), Some(&main.file_size));
    assert_eq!((events, fields.len(), main.partial_rows), (2, 2, 1));
    assert_eq!(main.registry.get_path_by_guid(5), Some(MAIN));
    let mut offset = 0;
    let mut declarations = 0;
    let mut ended = 0;
    let snapshots = other
        .write_checkpoints(
            options,
            |event| {
                match event {
                    TableEvent::Records(batch) => {
                        assert!(batch.checkpoint.is_some());
                        assert!(batch.movement.is_empty());
                        let before = offset;
                        for block in batch.blocks.drain(..) {
                            assert_eq!(block.field_row_start, offset);
                            offset += u64::from(block.field_row_count);
                        }
                        assert_eq!(batch.fields.len() as u64, offset - before);
                        batch.fields.clear();
                    }
                    TableEvent::CheckpointEnd {
                        checkpoint,
                        registry,
                    } => {
                        assert_eq!(checkpoint.identity.checkpoint_index, ended);
                        assert_eq!(registry.get_path_by_guid(5), Some(SAVED));
                        ended += 1;
                    }
                    TableEvent::Declaration(_) => declarations += 1,
                    TableEvent::ContainerEvent(_) => panic!("timeline event in snapshot tables"),
                }
                Ok::<_, ()>(())
            },
            |_, _| Ok(()),
        )
        .unwrap();
    assert_eq!((offset, declarations, ended), (9, 9, 3));
    assert_eq!(
        (
            snapshots.block_rows,
            snapshots.field_rows,
            snapshots.partial_rows
        ),
        (12, 9, 3)
    );
    assert_eq!(snapshots.sink.fields_emitted, 9);
}

#[test]
fn cancelled_prefetch_joins_on_consumer_error_unwind_and_progress_stop() {
    use std::{cell::Cell, panic::catch_unwind, rc::Rc};
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    let mut replay = Replay::stored(BUILD);
    replay.data(0, 1, &first_frame());
    for _ in 0..12 {
        replay.data(1, 2, &Frame::new(2.0).encode());
    }
    replay.push_chunk(1, &[0; 6]);
    let data = replay.finish();
    fs::write(&path, &data).unwrap();
    let calls = Rc::new(Cell::new(0));
    let local = calls.clone();
    let mut visitor = move |_: ReplayEvent<'_>| {
        local.set(local.get() + 1);
        Ok::<_, u32>(())
    };
    let result =
        ReplayFile::open(&path)
            .unwrap()
            .read(ReadOptions::default(), &mut visitor, |_, _| Err(19));
    assert!(matches!(result, Err(ReadError::Consumer(19))));
    assert_eq!(calls.get(), 2);
    let mut stop = |e: ReplayEvent<'_>| {
        if matches!(e, ReplayEvent::Records(_)) {
            Err(21)
        } else {
            Ok(())
        }
    };
    assert!(matches!(
        reader().read(&data, &mut stop),
        Err(ReadError::Consumer(21))
    ));
    let panic = catch_unwind(|| {
        let _ = reader().read_path(&path, &mut |e: ReplayEvent<'_>| {
            assert!(
                !matches!(e, ReplayEvent::Records(_)),
                "stop inside consumer"
            );
            Ok::<_, ()>(())
        });
    });
    assert!(panic.is_err());
    assert!(reader().validate_path(&path).is_err());
    assert!(reader().read_path(&dir, &mut accept).is_err());
}

#[test]
fn diagnostic_prefetch_keeps_physical_order_for_checkpoint_errors() {
    let good = timeline();
    let ahead = reader().diagnose(&good, true).unwrap();
    let serial = ReplayReader::new(reader().options().with_serial(true));
    let sequential = serial.diagnose(&good, true).unwrap();
    assert_eq!(ahead.net_main.counters(), sequential.net_main.counters());
    assert_eq!(
        ahead.checkpoint.net.counters(),
        sequential.checkpoint.net.counters()
    );
    assert_eq!(ahead.checkpoint.sink, sequential.checkpoint.sink);
    assert_eq!(ahead.checkpoint.partial_rows, 3);
    for before in [true, false] {
        let mut bad = Replay::stored(BUILD);
        if !before {
            bad.push_chunk(1, &[0; 3]);
        }
        bad.checkpoint(1, 0, &saved())
            .checkpoint(2, 1, &[1])
            .push_chunk(1, &[0; 3]);
        let bytes = bad.finish();
        for engine in [reader(), serial] {
            let err = engine.diagnose(&bytes, true).unwrap_err();
            assert_eq!(
                matches!(
                    err,
                    Fault::Checkpoint {
                        checkpoint_index: 1,
                        ..
                    }
                ),
                before
            );
        }
    }
}

#[test]
fn armor_projection_only_enriches_the_table_value_and_preserves_raw_markers() {
    use vrf_testkit::{actor::Spawn, replication::layout};
    let class = "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C";
    let schema = Snapshot {
        groups: vec![Group::cache(1, class, 2).field(0, "OnArmorBreak", 2036006895)],
        guids: vec![
            Guid::new(5, 7, "Default__HeavyArmorItem_C"),
            Guid::new(7, 0, "/Game/Gear/HeavyArmorItem"),
        ],
    };
    let actor = Actor::new(BUILD, 3, 4);
    let spawn = Spawn {
        archetype: 5,
        ..Spawn::default()
    };
    let mut invalid = layout(&[]);
    invalid[0] = true;
    let calls = actor.calls(2, &[(0, layout(&[])), (0, invalid), (0, vec![])]);
    let frame = Frame::new(1.)
        .schema(&schema)
        .bunch(actor.open(Some(spawn), &calls))
        .encode();
    let data = data_replay(&frame);
    let mut fields = Vec::new();
    let summary = reader()
        .read(&data, &mut |event: ReplayEvent<'_>| {
            if let ReplayEvent::Records(rows) = event {
                fields.extend_from_slice(rows.fields);
            }
            Ok::<_, ()>(())
        })
        .unwrap();
    assert_eq!(fields.len(), 3);
    assert!(fields.iter().all(|r| r.value.is_none()));
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    fs::write(&path, data).unwrap();
    let mut actual = Vec::new();
    let stats = ReplayFile::open(&path)
        .unwrap()
        .write_main(
            ReadOptions::default(),
            |event| {
                if let TableEvent::Records(rows) = event {
                    actual.append(rows.fields);
                }
                Ok::<_, ()>(())
            },
            |_, _| Ok(()),
        )
        .unwrap();
    assert_eq!(stats.sink, summary.decode);
    assert_eq!(actual[0].value_bool(), Some(true));
    actual[0].value = Default::default();
    assert_eq!(actual, fields);
}

const LARGE_PARAMETER_BITS: usize = 64 * 1024 * 8 + 5;

fn movement_stream() -> Vec<u8> {
    use vrf_testkit::{
        BitWrite,
        movement::{self, Move, SLOTS, Update},
        schema::export_field_with_checksum,
    };
    let actor = Actor::new(BUILD, 2, 4);
    let update = Update::new(38, [Move::new(1000, [0., 1., 0.], 121)]);
    let args = movement::rpc(1, &[(0, update)], Some(false));
    let mut partial = args[..args.len() - 8].to_vec();
    partial.field(5, &[true, true, false]);
    let block = actor.calls(SLOTS, &[(0, args)]);
    let mut replay = Replay::stored(BUILD);
    // Exercise the parallel schedule even with small synthetic frame bodies.
    replay.push_chunk(1337, &vec![0; 1 << 20]);
    let mut frame = Frame::new(1.);
    frame
        .schema(&movement::schema(7, 3))
        .bunch(movement::opening(actor, 3, partial));
    for _ in 0..780 {
        frame.bunch(actor.update(block.clone()));
    }
    // One assembled, unaligned call exceeds the batch byte budget. It must
    // be processed alone and leave the next declaration check in order.
    let wide = vrf_testkit::replication::layout(&[(5, vec![true; LARGE_PARAMETER_BITS])]);
    let parts = actor
        .update(actor.calls(SLOTS, &[(0, wide)]))
        .fragments(1024);
    for part in parts {
        frame.packet(part.packet());
    }
    replay.data(0, 1000, &frame.encode());
    for (i, crc) in [10, 639_077_222].into_iter().enumerate() {
        let mut frame = Frame::new(2.);
        frame
            .commands
            .push(export_field_with_checksum(8, 3, "ComponentDataStream", crc));
        frame.bunch(actor.update(block.clone()));
        replay.data(1000 + i as u32, 1001 + i as u32, &frame.encode());
    }
    replay.finish()
}

#[test]
fn table_movement_rows_and_raw_markers_match_the_record_visitor() {
    use vrf_engine::MovementMode;
    let data = movement_stream();
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    fs::write(&path, &data).unwrap();
    let mut moves = Vec::new();
    let mut fields = Vec::new();
    let options = ReadOptions::default()
        .with_serial(true)
        .with_movement(MovementMode::RowsWithWire);
    let summary = ReplayReader::new(options)
        .read(&data, &mut |event: ReplayEvent<'_>| {
            if let ReplayEvent::Records(rows) = event {
                moves.extend_from_slice(rows.movement);
                fields.extend_from_slice(rows.fields);
            }
            Ok::<_, ()>(())
        })
        .unwrap();
    assert!(!moves.is_empty());
    assert!(fields.iter().any(|f| f.raw_bits.is_none()));
    assert!(
        fields
            .iter()
            .any(|f| f.raw_bits.as_ref().is_some_and(|b| b.len() > 64 * 1024))
    );
    // Table readers always emit main movements, regardless of the visitor's
    // request for counts or a separate wire plane.
    let mut actual_moves = Vec::new();
    let mut actual_fields = Vec::new();
    let stats = ReplayFile::open(&path)
        .unwrap()
        .write_main(
            ReadOptions::default().with_movement(MovementMode::Counts),
            |event| {
                if let TableEvent::Records(rows) = event {
                    actual_moves.append(rows.movement);
                    actual_fields.append(rows.fields);
                }
                Ok::<_, ()>(())
            },
            |_, _| Ok(()),
        )
        .unwrap();
    assert_eq!(stats.movement_rows, summary.movement_rows);
    assert_eq!(stats.sink, summary.decode);
    assert_eq!(actual_moves, moves);
    assert_eq!(actual_fields, fields);
}

#[test]
fn counts_preserve_row_summaries_and_all_raw_markers_in_both_schedules() {
    use vrf_engine::MovementMode;
    let dir = TestDir::temp();
    let path = dir.join("movement");
    fs::write(&path, movement_stream()).unwrap();
    let walk = |mode, serial| {
        let mut markers = Vec::new();
        let mut moves = 0;
        let options = ReadOptions::default()
            .with_movement(mode)
            .with_serial(serial);
        let summary = ReplayReader::new(options)
            .read_path(&path, &mut |event: ReplayEvent<'_>| {
                if let ReplayEvent::Records(rows) = event {
                    if mode == MovementMode::Counts {
                        assert!(rows.movement.is_empty() && rows.movement_provenance.is_empty());
                        assert!(rows.movement_wire.is_none());
                    } else {
                        assert_eq!(rows.movement.len() as u64, rows.movement_count);
                    }
                    moves += rows.movement_count;
                    markers.extend_from_slice(rows.fields);
                }
                Ok::<_, ()>(())
            })
            .unwrap();
        assert_eq!(moves, summary.movement_rows);
        assert!(moves > 0 && summary.decode.movement_rpc_errors > 0);
        (summary, markers)
    };
    let (rows, expected) = walk(MovementMode::Rows, true);
    for serial in [false, true] {
        let (counts, markers) = walk(MovementMode::Counts, serial);
        assert_eq!(markers, expected);
        assert_eq!(counts.decode, rows.decode);
        assert_eq!(counts.decode_counters, rows.decode_counters);
        assert_eq!(counts.decode_error_count, rows.decode_error_count);
        assert_eq!(counts.first_movement_error, rows.first_movement_error);
        assert_eq!(counts.movement_rows, rows.movement_rows);
        assert_eq!(counts.partial_rows, rows.partial_rows);
        assert_eq!(counts.field_rows, rows.field_rows);
        assert_eq!(counts.network.counters(), rows.network.counters());
        assert_eq!(counts.block_verdict(), rows.block_verdict());
    }
}

#[test]
fn batched_movement_counts_follow_declarations_and_keep_the_first_error() {
    let data = movement_stream();
    let serial = ReplayReader::new(ReadOptions::default().with_serial(true))
        .diagnose(&data, false)
        .unwrap();
    assert_eq!(serial.sink_main.movement_component_streams, 782);
    assert_eq!(serial.sink_main.movement_rpc_errors, 2);
    assert_eq!(
        serial.sink_main.movement_skipped_property_bits,
        LARGE_PARAMETER_BITS as u64 + 3
    );
    assert!(
        serial
            .sink_main
            .movement_first_error
            .as_deref()
            .unwrap()
            .contains("one RPC batch")
    );
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    fs::write(&path, &data).unwrap();
    for parallel in [
        reader().diagnose(&data, false).unwrap(),
        reader().diagnose(&data, true).unwrap(),
        reader().diagnose_path(path, false).unwrap(),
    ] {
        assert_eq!(parallel.sink_main, serial.sink_main);
        assert_eq!(parallel.net_main.counters(), serial.net_main.counters());
    }
    // The inflate and movement workers must both terminate if the next
    // body is truncated while a batch is in flight.
    let mut truncated = data;
    truncated.extend_from_slice(&[1, 0, 0, 0, 16, 0, 0, 0, 1]);
    let expected = ReplayReader::new(ReadOptions::default().with_serial(true))
        .diagnose(&truncated, true)
        .unwrap_err();
    let actual = reader().diagnose(&truncated, true).unwrap_err();
    assert_eq!(actual.to_string(), expected.to_string());
}

#[test]
fn malformed_checkpoint_and_changed_file_do_not_poison_other_index_entries() {
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    let mut replay = Replay::new(BUILD);
    replay
        .checkpoint(1, 3, &[0x55; 3])
        .checkpoint(1, 4, &saved());
    let bytes = replay.finish();
    fs::write(&path, &bytes).unwrap();
    let mut index = CheckpointReader::open(&path).unwrap();
    let opts = ReadOptions::default();
    for _ in 0..2 {
        assert!(matches!(
            index.read(0, opts, |_| Ok::<_, ()>(())),
            Err(ReadError::Replay(_))
        ));
        let ok = index.read(1, opts, |_| Ok::<_, ()>(())).unwrap();
        assert_eq!(ok.metadata.identity.checkpoint_index, 1);
        assert_eq!(ok.field_rows, 3);
    }
    fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
    assert!(matches!(
        index.read(1, opts, |_| Ok::<_, ()>(())),
        Err(ReadError::Replay(Fault::Io(_)))
    ));
    fs::write(&path, &bytes).unwrap();
    let ok = index.read(1, opts, |_| Ok::<_, ()>(())).unwrap();
    assert_eq!(ok.partial_rows, 1);
}

#[test]
fn checkpoint_writer_defers_only_record_errors_and_labels_structural_faults() {
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    let mut replay = Replay::stored(BUILD);
    let mut broken = saved();
    broken.extend_from_slice(&[0; 3]);
    replay.checkpoint(7, 600, &broken);
    fs::write(&path, replay.finish()).unwrap();
    let mut index = CheckpointReader::open(&path).unwrap();
    let options = ReadOptions::default();
    let indexed = index.read(0, options, |e| {
        if matches!(e, Cp::Records { .. }) {
            Err(33)
        } else {
            Ok(())
        }
    });
    assert!(matches!(indexed, Err(ReadError::Consumer(33))));
    let mut record_calls = 0;
    let tables = ReplayFile::open(&path).unwrap().write_checkpoints(
        options,
        |e| {
            if matches!(e, TableEvent::Records(_)) {
                record_calls += 1;
                Err(34)
            } else {
                Ok(())
            }
        },
        |_, _| Ok(()),
    );
    assert_eq!(record_calls, 1);
    assert!(matches!(tables, Err(ReadError::Replay(Fault::Checkpoint {
        checkpoint_index:0,checkpoint_id:Some(id),..
    })) if &*id == "checkpoint7"));
    let declaration_error =
        ReplayFile::open(&path)
            .unwrap()
            .write_checkpoints(options, |_| Err(35), |_, _| Ok(()));
    assert!(matches!(declaration_error, Err(ReadError::Consumer(35))));
}

#[test]
fn table_companions_keep_raw_arguments_and_never_join_across_blocks() {
    use vrf_records::FieldValue;
    use vrf_testkit::{
        actor::Spawn,
        movement::{CONTROLLER, SLOTS, opening},
        replication::{layout, uint},
    };
    const CLASS: &str = "/Game/Equippables/Guns/Sidearms/BasePistol/BasePistol.BasePistol_C";
    const RPC: &str = "ClientReplayReceiveInputEventProcessingCapture";
    let schema = Snapshot {
        groups: vec![
            Group::new(1, CLASS, 60)
                .field(25, "A", 2532819111)
                .field(26, "B", 2485766016)
                .field(27, "C", 2510043805)
                .field(28, "D", 2442512846),
            Group::cache(2, CONTROLLER, SLOTS).field(0, RPC, 1158893449),
            Group::new(
                3,
                format!("/Script/ShooterGame.ReplayPlayerController:{RPC}"),
                2,
            )
            .field(0, "PlayerID", 2396673102)
            .field(1, "InputEventData", 2690731358),
        ],
        guids: vec![Guid::new(5, 0, CLASS), Guid::new(7, 0, CONTROLLER)],
    };
    let actor = Actor::new(BUILD, 2, 4);
    let words = [25, 26, 27, 28].map(|h| (h, uint(h.into(), 32)));
    let blocks = [
        actor.properties(&words[..2]),
        actor.properties(&words[2..]),
        actor.properties(&words),
    ]
    .concat();
    let controller = Actor::new(BUILD, 3, 6);
    let input = |jump: u64| layout(&[(0, uint(9, 32)), (1, uint(12 | (jump << 8), 24))]);
    let frame = Frame::new(1.)
        .schema(&schema)
        .bunch(actor.open(
            Some(Spawn {
                archetype: 5,
                ..Spawn::default()
            }),
            &blocks,
        ))
        .bunch(opening(controller, 7, input(19)))
        .bunch(controller.update(controller.calls(SLOTS, &[(0, input(147))])))
        .encode();
    let replay = data_replay(&frame);
    let mut expected = vec![];
    let stats = reader()
        .read(&replay, &mut |event: ReplayEvent<'_>| {
            if let ReplayEvent::Records(rows) = event {
                expected.extend_from_slice(rows.fields);
            }
            Ok::<_, ()>(())
        })
        .unwrap();
    assert_eq!(expected.len(), 12);
    assert!(expected[..8].iter().all(|r| r.value.is_none()));
    assert_eq!(expected[8].value, FieldValue::I64(9));
    assert!(expected[9].value.is_none() && expected[11].value.is_none());
    for row in &mut expected[4..8] {
        row.value = FieldValue::I64(row.handle.into());
    }
    expected[9].value =
        FieldValue::Str(r#"{"tag":3,"bit_length":6,"kind":"jump","pressed":true}"#.into());
    let dir = TestDir::temp();
    let path = dir.join("synthetic.vrf");
    fs::write(&path, replay).unwrap();
    let mut emitted = vec![];
    let written = ReplayFile::open(path)
        .unwrap()
        .write_main(
            ReadOptions::default(),
            |event| {
                if let TableEvent::Records(rows) = event {
                    emitted.append(rows.fields);
                }
                Ok::<_, ()>(())
            },
            |_, _| Ok(()),
        )
        .unwrap();
    assert_eq!(written.sink, stats.decode);
    assert_eq!(emitted, expected);
}
