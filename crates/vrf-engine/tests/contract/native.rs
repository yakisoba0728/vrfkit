#![forbid(unsafe_code)]

use super::*;
use std::fs;
use vrf_engine::{
    CheckpointEvent as Cp, CheckpointReader, Fault, ReadError, ReplayFile, TableEvent,
};
use vrf_testkit::TestDir;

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
