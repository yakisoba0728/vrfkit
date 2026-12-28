use super::*;
use std::fs;
use vrfkit::CheckpointReader;

#[test]
fn direct_reads_keep_ordinals_and_local_ranges_despite_bad_unrelated_bodies() {
    let dir = scratch("checkpoint-index", "seek");
    let path = dir.join("input.vrf");
    let mut data = replay_preamble();
    data.extend(chunk(1, &[1]));
    data.extend(chunk(3, &[2]));
    data.extend(chunk(2, &checkpoint(7, &[3], 0)));
    let mut offsets = Vec::new();
    for (id, group) in [(4, "Earlier"), (1, "OutOfOrder"), (4, "Later")] {
        let plain = snapshot(group, &frame(1.5, &[], 0, &[&unresolved_packet()]));
        offsets.push((data.len() as u64, plain.len() as u32));
        data.extend(chunk(2, &checkpoint(id, &plain, 2)));
    }
    fs::write(&path, &data).unwrap();
    let mut reader = CheckpointReader::open(&path).unwrap();
    assert_eq!(reader.metadata().remaining_offset, replay_preamble().len());
    assert_eq!(reader.checkpoints().len(), 4);
    assert!(reader.at_or_before(1999).is_none());
    assert_eq!(reader.at_or_after(2001).unwrap().checkpoint_index, 1);
    assert_eq!(reader.at_or_after(5000).unwrap().checkpoint_index, 1);
    assert!(reader.at_or_after(8001).is_none());
    assert_eq!(
        reader
            .in_window(2000..8000)
            .map(|c| c.checkpoint_index)
            .collect::<Vec<_>>(),
        [1, 2, 3],
    );
    assert_eq!(reader.in_window(5000..=5000).count(), 2);
    assert_eq!(reader.in_window(5000..5000).count(), 0);
    for (ms, ordinal) in [
        (2000, 2),
        (4999, 2),
        (5000, 3),
        (7999, 3),
        (8000, 0),
        (u32::MAX, 0),
    ] {
        assert_eq!(reader.at_or_before(ms).unwrap().checkpoint_index, ordinal);
    }
    assert!(matches!(
        reader.read(0, options(), |_| Ok::<(), Infallible>(())),
        Err(ReadError::Replay(ReplayError::CheckpointSchema { .. }))
    ));
    for index in [3, 1, 2, 3] {
        let expected = offsets[index as usize - 1];
        let loc = reader.checkpoints()[index as usize];
        assert_eq!((loc.chunk_offset, loc.archive_size_bytes), expected);
        let mut blocks_seen = 0;
        let mut events = Vec::new();
        let options = ReadOptions::default()
            .with_movement_wire(true)
            .with_wire_values(true);
        let result = reader
            .read(index, options, |event| {
                match event {
                    CheckpointEvent::Metadata(meta) => {
                        events.push("metadata");
                        assert_eq!(meta.identity.checkpoint_index, index);
                        assert_eq!((meta.time1, meta.time2), (loc.time1, loc.time2));
                        assert_eq!(meta.trailing_bytes, 2);
                    }
                    CheckpointEvent::GuidEntry(_) => events.push("guid"),
                    CheckpointEvent::ExportGroup(_) => events.push("group"),
                    CheckpointEvent::ExportField(_) => events.push("field"),
                    CheckpointEvent::Records {
                        blocks, records, ..
                    } => {
                        events.push("batch");
                        assert_eq!(blocks[0].field_row_start, 0);
                        assert_eq!(records.fields.len(), 1);
                        assert!(records.wire_values.unwrap().is_empty());
                        assert!(records.movement_wire.unwrap().is_empty());
                        blocks_seen += blocks.len();
                    }
                    CheckpointEvent::Summary(_) => events.push("summary"),
                    _ => unreachable!(),
                }
                Ok::<(), Infallible>(())
            })
            .unwrap();
        assert_eq!(
            events,
            [
                "metadata", "guid", "guid", "group", "field", "batch", "summary"
            ]
        );
        assert_eq!(blocks_seen, 1);
        assert_eq!(result.metadata.identity.checkpoint_index, index);
        assert_eq!(result.frame_time_ms(), Some(1500));
        assert_eq!(
            result.net_guids[0].path.as_ref(),
            ["Earlier", "OutOfOrder", "Later"][index as usize - 1]
        );
        assert!(
            result
                .wire_counts
                .unwrap()
                .iter()
                .all(|(_, c)| c.observed == 0)
        );
    }
    assert_eq!(fs::read(&path).unwrap(), data);
}

#[test]
fn empty_and_limited_indices_refuse_unavailable_ordinals_without_callbacks() {
    let dir = scratch("checkpoint-index", "limits");
    let path = dir.join("input.vrf");
    let mut data = replay_preamble();
    for count in 0..=2 {
        fs::write(&path, &data).unwrap();
        let mut reader = CheckpointReader::open_with_limit(&path, count).unwrap();
        assert_eq!(reader.checkpoints().len(), count);
        if count == 0 {
            assert!(reader.at_or_before(u32::MAX).is_none());
        } else {
            assert!(
                matches!(CheckpointReader::open_with_limit(&path,count-1),Err(ReplayError::CheckpointIndexLimit{limit}) if limit==count-1)
            );
        }
        for index in [count as u32, u32::MAX] {
            assert!(
                matches!(reader.read::<Infallible>(index, options(), |_|panic!()),
               Err(ReadError::Replay(ReplayError::CheckpointIndex{index:i,count:c})) if i==index && c==count)
            );
        }
        data.extend(chunk(2, &checkpoint(0, &checkpoint_tables(&[]), 0)));
    }
}

#[test]
fn a_stopped_callback_or_schema_limit_does_not_poison_a_later_seek() {
    let dir = scratch("checkpoint-index", "recovery");
    let path = dir.join("input.vrf");
    let mut broken = frame(1.0, &[], 0, &[&unresolved_packet()]);
    broken.push(0xff);
    let mut data = input_with_checkpoint(&checkpoint_tables(&broken));
    data.extend(chunk(2, &checkpoint(1, &snapshot("Good", &[]), 0)));
    fs::write(&path, data).unwrap();
    let mut reader = CheckpointReader::open(&path).unwrap();
    let result = reader.read(0, options(), |event| {
        if matches!(event, CheckpointEvent::Records { .. }) {
            Err("stop")
        } else {
            Ok(())
        }
    });
    assert!(matches!(result, Err(ReadError::Consumer("stop"))));
    assert!(matches!(
        reader.read(0, options(), |_| Ok::<(), Infallible>(())),
        Err(ReadError::Replay(ReplayError::Checkpoint {
            checkpoint_index: 0,
            ..
        }))
    ));
    let limited = options().with_schema_limits(SchemaLimits::default().with_max_field_slots(1));
    assert!(matches!(
        reader.read(1, limited, |_| Ok::<(), Infallible>(())),
        Err(ReadError::Replay(ReplayError::CheckpointSchema {
            error: SchemaError::ResourceLimit { .. },
            ..
        }))
    ));
    assert!(matches!(
        reader.read(1, options(), |event| {
            if matches!(event, CheckpointEvent::Summary(_)) {
                Err("stop after summary")
            } else {
                Ok(())
            }
        }),
        Err(ReadError::Consumer("stop after summary"))
    ));
    let summary = reader
        .read(1, options(), |_| Ok::<(), Infallible>(()))
        .unwrap();
    assert_eq!(summary.net_guids[0].path.as_ref(), "Good");
    assert_eq!(summary.frame_time_ms(), None);
}

#[test]
fn indexing_reports_the_checkpoint_header_identity_and_bad_outer_extents() {
    let dir = scratch("checkpoint-index", "headers");
    let path = dir.join("input.vrf");
    for (mut payload, expected) in [
        (vec![1, 0], None),
        (checkpoint(7, &[1, 2, 3], 0), Some("checkpoint7")),
    ] {
        let mut data = input_with_checkpoint(&checkpoint_tables(&[]));
        payload.pop();
        data.extend(chunk(2, &payload));
        fs::write(&path, &data).unwrap();
        assert!(
            matches!(CheckpointReader::open(&path),Err(ReplayError::Checkpoint{checkpoint_index:1,checkpoint_id,..}) if checkpoint_id.as_deref()==expected)
        );
        data.pop();
        fs::write(&path, data).unwrap();
        assert!(matches!(
            CheckpointReader::open(&path),
            Err(ReplayError::Container(_))
        ));
    }
}

#[test]
fn changed_extents_types_and_timestamps_stop_before_metadata() {
    use std::io::{Seek, SeekFrom, Write};
    let dir = scratch("checkpoint-index", "changed");
    let path = dir.join("input.vrf");
    let archive = checkpoint_tables(&[]);
    let data = input_with_checkpoint(&archive);
    for offset in [
        replay_preamble().len(),
        data.len() - archive.len() - 12,
        data.len(),
    ] {
        fs::write(&path, &data).unwrap();
        let mut index = CheckpointReader::open(&path).unwrap();
        let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.seek(SeekFrom::Start(offset as u64)).unwrap();
        file.write_all(&[3]).unwrap();
        drop(file);
        assert!(matches!(
            index.read::<Infallible>(0, options(), |_| panic!()),
            Err(ReadError::Replay(ReplayError::Io(_)))
        ));
    }
}

#[test]
fn ability_lookup_opens_only_the_requested_snapshot_and_resets_after_errors() {
    use vrfkit::gameplay::abilities::read_checkpoint;
    let dir = scratch("checkpoint-index", "ability");
    let path = dir.join("ability.vrf");
    let mut data = replay_preamble();
    let plain = snapshot("Other", &frame(2.0, &[], 0, &[&unresolved_packet()]));
    data.extend(chunk(2, &checkpoint(7, &plain, 0)));
    data.extend(chunk(2, &checkpoint(7, &[3], 0)));
    data.extend(chunk(1, &[0]));
    data.extend(chunk(2, &checkpoint(7, &plain, 0)));
    fs::write(&path, data).unwrap();
    let mut reader = CheckpointReader::open(&path).unwrap();
    assert!(matches!(
        read_checkpoint(&mut reader, 3),
        Err(ReadError::Replay(ReplayError::CheckpointIndex { .. }))
    ));
    for i in [2, 0, 2] {
        assert!(matches!(
            read_checkpoint(&mut reader, 1),
            Err(ReadError::Replay(ReplayError::CheckpointSchema { .. }))
        ));
        let (snapshot, summary) = read_checkpoint(&mut reader, i).unwrap();
        assert_eq!(snapshot.checkpoint_index, i);
        assert_eq!(summary.field_rows, 1);
        assert_eq!(summary.metadata.identity.checkpoint_index, i);
        assert!(snapshot.updates().is_empty() && snapshot.frames().is_empty());
    }
}
