#![forbid(unsafe_code)]

use super::*;
use vrf_engine::{
    CheckpointEvent as Cp, Fault, ReadError, RecordOrder, ReplayRecords, Routes, SchemaLimits,
};

#[test]
fn declaration_order_empty_blocks_and_independent_stream_lifetimes() {
    let mut order = Vec::new();
    let mut main = RecordOrder::default();
    let mut offsets = Vec::new();
    let mut cp_count = 0;
    let mut blocks = Vec::new();
    let mut visitor = |e: ReplayEvent<'_>| {
        order.push(match e {
            ReplayEvent::Metadata(_) => "metadata",
            ReplayEvent::ContainerEvent(event) => match event.group.as_str() {
                "roundStarted" => "round",
                "spikePlanted" => "spike",
                _ => panic!("unexpected event"),
            },
            ReplayEvent::Records(rows) => {
                assert_eq!(rows.schema.field(MAIN, 1), Some(("MainValue", 41)));
                assert!(rows.schema.group(SAVED).is_none());
                let offset = main.record(rows).unwrap();
                if let [field] = rows.fields {
                    assert_eq!(field.packet_id as u64, offset);
                    assert_eq!(field.field_name.as_deref(), Some("MainValue"));
                    assert_eq!(field.group_path.as_ref(), MAIN);
                    "main"
                } else {
                    assert_eq!(rows.partials.len(), 1);
                    assert_eq!(rows.partials[0].source, "main");
                    assert_eq!(rows.partials[0].checkpoint_id, None);
                    "drain"
                }
            }
            ReplayEvent::Checkpoint(event) => match event {
                Cp::Metadata(meta) => {
                    assert_eq!(meta.identity.checkpoint_index, cp_count);
                    assert_eq!(&*meta.identity.checkpoint_id, "checkpoint4");
                    "start"
                }
                Cp::GuidEntry(r) => {
                    assert_eq!((r.ordinal, r.net_guid), (0, 5));
                    "guid"
                }
                Cp::ExportGroup(r) => {
                    assert_eq!((r.ordinal, r.declared_slots), (0, 3));
                    "group"
                }
                Cp::ExportField(r) => {
                    assert_eq!((r.group_ordinal, r.slot, r.handle), (0, 1, 1));
                    "field"
                }
                Cp::Records {
                    checkpoint,
                    records,
                    blocks: batch,
                } => {
                    assert_eq!(checkpoint.identity.checkpoint_index, cp_count);
                    assert_eq!(records.schema.field(SAVED, 1), Some(("SavedValue", 41)));
                    assert!(records.schema.group(MAIN).is_none());
                    if records.partials.is_empty() {
                        assert_eq!(records.actors.len(), 1);
                        assert_eq!(records.actors[0].packet_id, 0);
                        assert_eq!(records.fields.len(), 3);
                        for b in batch {
                            assert_eq!(b.checkpoint, checkpoint.identity);
                            offsets.push(b.field_row_start);
                            blocks.push((b.block_index, b.field_row_count, b.resolution_memo_hit));
                            if b.is_deleted {
                                assert_eq!(b.group_resolution_source, "not_resolved_deleted");
                                assert_eq!(b.object_net_guid, Some(0));
                            } else {
                                assert!(b.group_declared);
                                assert_eq!(b.resolved_group_path.as_ref(), SAVED);
                                assert_eq!(b.object_net_guid, None);
                            }
                        }
                        "packet"
                    } else {
                        assert!(batch.is_empty() && records.fields.is_empty());
                        let p = &records.partials[0];
                        assert_eq!(p.source, "checkpoint");
                        assert_eq!(p.checkpoint_id.as_deref(), Some("checkpoint4"));
                        "truncated"
                    }
                }
                Cp::Summary(summary) => {
                    assert_eq!(summary.metadata.identity.checkpoint_index, cp_count);
                    assert_eq!(summary.frame_time_ms(), Some(2000));
                    assert_eq!(
                        (summary.field_rows, summary.block_rows, summary.partial_rows),
                        (3, 4, 1)
                    );
                    assert_eq!(summary.network.unfinished_partials, 1);
                    assert_eq!(summary.schema.groups, 1);
                    assert_eq!(summary.net_guids.len(), 1);
                    cp_count += 1;
                    "end"
                }
            },
        });
        Ok::<_, ()>(())
    };
    let result = reader().read(&timeline(), &mut visitor).unwrap();
    let snapshot = [
        "start",
        "guid",
        "group",
        "field",
        "packet",
        "truncated",
        "end",
    ];
    assert_eq!(
        order,
        [
            &["metadata", "main", "round"][..],
            &snapshot,
            &snapshot,
            &["main"],
            &snapshot,
            &["spike", "drain"]
        ]
        .concat()
    );
    assert_eq!(offsets, [0, 1, 1, 1, 3, 4, 4, 4, 6, 7, 7, 7]);
    assert_eq!(
        blocks,
        [(0, 1, false), (1, 0, true), (2, 0, false), (3, 2, true)].repeat(3)
    );
    assert_eq!(cp_count, 3);
    assert_eq!(
        (
            result.frames,
            result.packets,
            result.field_rows,
            result.actor_rows
        ),
        (2, 3, 2, 1)
    );
    assert!(main.covers(result.field_rows, result.actor_rows, result.packets));
    assert_eq!(
        (result.partial_rows, result.network.unfinished_partials),
        (1, 1)
    );
    assert_eq!(
        (
            result.unknown_chunks,
            result.event_chunks,
            result.skipped_checkpoint_chunks
        ),
        (1, 2, 0)
    );
    assert_eq!(
        (result.checkpoints.field_rows, result.checkpoints.block_rows),
        (9, 12)
    );
    assert_eq!(
        (result.checkpoints.chunks, result.checkpoints.partial_rows),
        (3, 3)
    );
}

#[test]
fn records_include_snapshot_block_with_no_rows() {
    let a = Actor::new(BUILD, 3, 5);
    let plain = Frame::new(1.0)
        .bunch(a.open(None, &[]))
        .bunch(a.update(a.properties(&[])))
        .encode();
    let mut replay = Replay::new(BUILD);
    replay.checkpoint(7, 500, &declarations(SAVED, "Value").encode(&plain));
    let mut saw_empty = false;
    let mut visit = |event: ReplayEvent<'_>| {
        if let ReplayEvent::Checkpoint(Cp::Records {
            records, blocks, ..
        }) = event
        {
            if records.is_empty() {
                assert_eq!(blocks.len(), 1);
                assert_eq!(blocks[0].field_row_count, 0);
                saw_empty = true;
            }
        }
        Ok::<_, ()>(())
    };
    reader().read(&replay.finish(), &mut visit).unwrap();
    assert!(saw_empty);
}

#[test]
fn skipped_snapshot_does_not_parse_its_body() {
    let mut replay = Replay::new(BUILD);
    replay.push_chunk(2, &[0; 3]).data(0, 1000, &first_frame());
    let bytes = replay.finish();
    let summary = ReplayReader::default().read(&bytes, &mut accept).unwrap();
    assert_eq!(
        (summary.skipped_checkpoint_chunks, summary.field_rows),
        (1, 1)
    );
    assert_eq!(summary.checkpoints.chunks, 0);
    assert!(matches!(
        reader().read(&bytes, &mut accept),
        Err(ReadError::Replay(Fault::Checkpoint {
            checkpoint_index: 0,
            ..
        }))
    ));
    assert!(reader().validate(&bytes).is_ok());
    assert!(matches!(
        reader().diagnose(&bytes, false),
        Err(Fault::Checkpoint { .. })
    ));
}

#[test]
fn snapshot_failures_keep_identity_and_consumer_error_value() {
    let mut replay = Replay::stored(BUILD);
    replay.checkpoint(8, 0, &saved());
    let bytes = replay.finish();
    let limits = SchemaLimits::default().with_max_groups(0);
    let restricted = ReplayReader::new(reader().options().with_schema_limits(limits));
    let error = restricted.read(&bytes, &mut accept).unwrap_err();
    assert!(matches!(error, ReadError::Replay(Fault::Checkpoint {
        checkpoint_index: 0, checkpoint_id: Some(id), ..
    }) if &*id == "checkpoint8"));
    for stop in 0..7 {
        let mut index = 0;
        let mut visitor = |e: ReplayEvent<'_>| {
            if let ReplayEvent::Checkpoint(_) = e {
                index += 1;
                if index == stop + 1 {
                    return Err(stop);
                }
            }
            Ok(())
        };
        assert!(
            matches!(reader().read(&bytes, &mut visitor), Err(ReadError::Consumer(n)) if n == stop)
        );
        assert_eq!(index, stop + 1);
    }
}

#[test]
fn disabled_capture_and_enabled_empty_capture_are_distinct_per_stream() {
    for routes in [Routes::NONE, Routes::GAMEPLAY] {
        let enabled = !routes.is_empty();
        let mut batches = 0;
        let mut check = |records: ReplayRecords<'_>| {
            batches += 1;
            assert_eq!(records.wire_routes, routes);
            assert_eq!(records.wire_values.map(<[_]>::len), enabled.then_some(0));
            assert!(records.wire_at(0).is_none());
        };
        let mut visitor = |e: ReplayEvent<'_>| {
            match e {
                ReplayEvent::Records(r)
                | ReplayEvent::Checkpoint(Cp::Records { records: r, .. }) => check(r),
                ReplayEvent::Checkpoint(Cp::Summary(s)) => {
                    assert_eq!(s.wire_counts.is_some(), enabled)
                }
                _ => {}
            }
            Ok::<_, ()>(())
        };
        let summary = ReplayReader::new(reader().options().with_routes(routes))
            .read(&timeline(), &mut visitor)
            .unwrap();
        assert_eq!(batches, 9);
        assert_eq!(summary.wire_counts.is_some(), enabled);
    }
}

#[test]
fn snapshot_clocks_include_empty_frames_and_require_a_single_finite_time() {
    let cases: [&[f32]; 5] = [
        &[],
        &[2.0, 2.0],
        &[1.0, 2.0],
        &[1.0, f32::NAN],
        &[f32::INFINITY],
    ];
    let mut replay = Replay::new(BUILD);
    for (i, times) in cases.iter().enumerate() {
        let mut frames = Vec::new();
        for &time in *times {
            Frame::new(time).write_to(&mut frames);
        }
        replay.checkpoint(i as u32, 123, &Snapshot::default().encode(&frames));
    }
    let mut result = Vec::new();
    let summary = reader()
        .read(&replay.finish(), &mut |event: ReplayEvent<'_>| {
            if let ReplayEvent::Checkpoint(Cp::Summary(s)) = event {
                result.push((s.frame_time_ms(), s.non_finite_frame_times));
            }
            Ok::<_, ()>(())
        })
        .unwrap();
    assert_eq!(
        result,
        [(None, 0), (Some(2000), 0), (None, 0), (None, 1), (None, 1)]
    );
    assert_eq!(summary.checkpoints.frames, 7);
    assert_eq!(summary.checkpoints.packets, 0);
    assert!(summary.frame_times.is_none());
}
