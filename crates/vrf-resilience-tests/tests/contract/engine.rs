#![forbid(unsafe_code)]

#[path = "engine/movement.rs"]
mod movement;
#[path = "engine/streams.rs"]
mod streams;

use super::fixtures::{CLASS, NAME, populated, read, replay, schema};
use std::{cell::Cell, fs, io::Cursor, path::Path};
use vrf_container::{ChunkIter, preamble};
use vrf_engine::{
    ByteLimit, CheckpointEvent, CheckpointMode, CheckpointReader, Fault, MAX_SAMPLE_PAYLOAD_BYTES,
    MAX_SAMPLES_PER_CELL, MovementMode, ReadError, ReadOptions, RecordSink, ReplayEvent,
    ReplayReader, ReplaySummary, ReplayVisitor, Routes, SchemaLimits,
};
use vrf_testkit::{
    Build, Replay, TestDir, chunk, frame::Frame, movement::viewer_replay,
    packet::unresolved_packet_with,
};

fn snapshots() -> ReadOptions {
    ReadOptions::default().with_checkpoints(CheckpointMode::Include)
}

#[test]
fn truncations_commit_only_at_complete_container_boundaries() {
    for compressed in [false, true] {
        let bytes = populated(compressed);
        let start = preamble(&bytes).unwrap().remaining_offset;
        let mut chunks = ChunkIter::new(&bytes, start);
        let mut boundaries = vec![start];
        while chunks.next_chunk().unwrap().is_some() {
            boundaries.push(chunks.position());
        }
        assert_eq!(boundaries.len(), 4);
        let reader = ReplayReader::new(snapshots().with_serial(true));
        for end in 0..=bytes.len() {
            let mut metadata = 0;
            let mut observe = |event: ReplayEvent<'_>| {
                if let ReplayEvent::Metadata(_) = event {
                    metadata += 1;
                }
                Ok::<_, ()>(())
            };
            let part = &bytes[..end];
            let slice = reader.read(part, &mut observe);
            let seek = reader.read_seek(Cursor::new(part), &mut observe);
            assert_eq!(metadata, 2 * usize::from(end >= start), "end={end}");
            assert_eq!(slice.is_ok(), boundaries.contains(&end), "end={end}");
            assert_eq!(slice.is_ok(), seek.is_ok(), "end={end}");
            if end == bytes.len() {
                for summary in [slice.unwrap(), seek.unwrap()] {
                    assert_eq!(summary.metadata.info.friendly_name, NAME);
                    assert_eq!(
                        (summary.frames, summary.packets, summary.field_rows),
                        (2, 2, 2)
                    );
                    assert_eq!(summary.checkpoints.field_rows, 1);
                    assert_eq!(summary.checkpoints.block_rows, 1);
                }
            }
        }
    }
}

#[test]
fn bounded_reader_checks_one_past_the_limit_before_any_callback() {
    let mut bytes = populated(true);
    bytes.extend(chunk(42, &[0x47; 8192]));
    for n in [
        0,
        1,
        127,
        8191,
        8192,
        8193,
        bytes.len() - 1,
        bytes.len(),
        usize::MAX,
    ] {
        let limit = ByteLimit::new(n);
        let mut source = bytes.as_slice();
        let mut calls = 0;
        let result =
            ReplayReader::default().read_bounded(&mut source, limit, &mut |_: ReplayEvent<'_>| {
                calls += 1;
                Ok::<_, ()>(())
            });
        if n < bytes.len() {
            assert!(
                matches!(result, Err(ReadError::InputLimit { limit: given }) if given == limit)
            );
            assert_eq!(source.len(), bytes.len() - n - 1);
            assert_eq!(calls, 0);
        } else {
            assert_eq!(result.unwrap().unknown_chunks, 1);
            assert!(calls > 0 && source.is_empty());
        }
    }
}

struct Projection<'a> {
    finished: &'a Cell<u32>,
    reject_after: usize,
    visited: usize,
}

impl ReplayVisitor for Projection<'_> {
    type Error = usize;
    fn visit(&mut self, event: ReplayEvent<'_>) -> Result<(), Self::Error> {
        assert_eq!(matches!(event, ReplayEvent::Metadata(_)), self.visited == 0);
        self.visited += 1;
        if self.visited == self.reject_after {
            return Err(self.visited);
        }
        assert!(self.visited < self.reject_after);
        Ok(())
    }
}

impl RecordSink for Projection<'_> {
    type Output = usize;
    fn finish(self, summary: &ReplaySummary) -> Result<Self::Output, Self::Error> {
        self.finished.set(self.finished.get() + 1);
        assert_eq!(summary.checkpoints.chunks, 1);
        Ok(self.visited)
    }
}

#[test]
fn consumer_failure_wins_over_later_damage_and_prevents_finish() {
    let bytes = populated(true);
    let mut damaged = bytes.clone();
    damaged.push(0);
    let done = Cell::new(0);
    let make = |reject_after| Projection {
        finished: &done,
        reject_after,
        visited: 0,
    };
    let reader = ReplayReader::new(snapshots());
    let count = reader.project(&bytes, make(usize::MAX)).unwrap().value;
    assert!(count > 5);
    for reject in 1..=count {
        let result = reader.project(&damaged, make(reject));
        assert!(matches!(result, Err(ReadError::Consumer(n)) if n == reject));
    }
    assert!(matches!(
        reader.project(&damaged, make(usize::MAX)),
        Err(ReadError::Replay(_))
    ));
    assert_eq!(done.get(), 1);
}

#[test]
fn omitted_movement_and_optional_capture_are_observable() {
    let data = viewer_replay(Build::V1210);
    for mode in [
        MovementMode::Counts,
        MovementMode::Rows,
        MovementMode::RowsWithWire,
    ] {
        for routes in [Routes::NONE, Routes::all().union(Routes::grouped_rpcs())] {
            let options = ReadOptions::default()
                .with_routes(routes)
                .with_movement(mode);
            let mut moves = 0;
            let summary = ReplayReader::new(options)
                .read(&data, &mut |event: ReplayEvent<'_>| {
                    if let ReplayEvent::Records(batch) = event {
                        moves += batch.movement_count;
                        assert_eq!(batch.wire_values.is_none(), routes.is_empty());
                        assert_eq!(batch.movement.len(), batch.movement_provenance.len());
                        assert_eq!(
                            batch.movement_wire.is_some(),
                            mode == MovementMode::RowsWithWire
                        );
                        if mode == MovementMode::Counts {
                            assert!(batch.movement.is_empty());
                        } else {
                            assert_eq!(batch.movement.len() as u64, batch.movement_count);
                        }
                    }
                    Ok::<_, ()>(())
                })
                .unwrap();
            assert_eq!(moves, 2);
            assert_eq!(summary.movement_rows, moves);
            assert_eq!(summary.wire_counts.is_none(), routes.is_empty());
        }
    }
}

#[test]
fn non_finite_clocks_do_not_poison_main_frame_extrema() {
    let mut frames = Vec::new();
    for second in [
        4_294_967.,
        f32::NAN,
        0.,
        f32::INFINITY,
        0.5,
        f32::NEG_INFINITY,
    ] {
        Frame::new(second).write_to(&mut frames);
    }
    let summary = read(&replay(&frames)).unwrap();
    assert_eq!(summary.non_finite_frame_times, 3);
    let range = summary.frame_times.unwrap();
    assert_eq!((range.min_ms, range.max_ms), (0, 4_294_967_000));
    for second in [-1., 4_294_968., f32::MAX] {
        let data = replay(&Frame::new(second).encode());
        assert!(matches!(
            read(&data),
            Err(ReadError::Replay(Fault::Frame(_)))
        ));
    }
}

#[test]
fn damaged_snapshots_do_not_share_state_with_indexed_retries() {
    let good = schema().encode(&Frame::new(1.).encode());
    let mut invalid = good.clone();
    invalid[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    let mut file = Replay::stored(Build::V1311);
    file.checkpoint(0, 1000, &good)
        .checkpoint(1, 700, &invalid)
        .checkpoint(2, 1000, &good);
    let bytes = file.finish();
    let summary = read(&bytes).unwrap();
    assert_eq!(summary.skipped_checkpoint_chunks, 3);
    assert!(summary.net_guids.is_empty());
    let reader = ReplayReader::new(snapshots());
    assert!(reader.validate(&bytes).is_ok());
    assert!(matches!(
        reader.diagnose(&bytes, false),
        Err(Fault::Checkpoint {
            checkpoint_index: 1,
            ..
        })
    ));

    let root = TestDir::under(Path::new(env!("CARGO_TARGET_TMPDIR")), "index");
    let path = root.join("seek");
    fs::write(&path, &bytes).unwrap();
    assert!(matches!(
        CheckpointReader::open_with_limit(&path, 2),
        Err(Fault::CheckpointIndexLimit { limit: 2 })
    ));
    let mut index = CheckpointReader::open_with_limit(&path, 3).unwrap();
    assert_eq!(index.at_or_before(1000).unwrap().checkpoint_index, 2);
    assert_eq!(index.at_or_after(1000).unwrap().checkpoint_index, 0);
    let order: Vec<_> = index
        .in_window(700..=1000)
        .map(|at| at.checkpoint_index)
        .collect();
    assert_eq!(order, [0, 1, 2]);
    let accept = |_: CheckpointEvent<'_>| Ok::<_, ()>(());
    assert!(matches!(
        index.read(u32::MAX, snapshots(), accept),
        Err(ReadError::Replay(Fault::CheckpointIndex { count: 3, .. }))
    ));
    for ordinal in [0, 2, 0] {
        assert!(matches!(
            index.read(1, snapshots(), accept),
            Err(ReadError::Replay(Fault::Checkpoint {
                checkpoint_index: 1,
                ..
            }))
        ));
        let limit = SchemaLimits::default().with_max_field_slots(3);
        assert!(
            index
                .read(ordinal, snapshots().with_schema_limits(limit), accept)
                .is_err()
        );
        assert!(matches!(
            index.read(ordinal, snapshots(), |_| Err(77)),
            Err(ReadError::Consumer(77))
        ));
        let result = index.read(ordinal, snapshots(), accept).unwrap();
        assert_eq!(result.metadata.identity.checkpoint_index, ordinal);
        assert_eq!(result.frame_time_ms(), Some(1000));
        assert_eq!(result.net_guids.len(), 1);
    }
}

#[test]
fn serial_and_prefetched_readers_stop_at_the_same_consumer_error() {
    let root = TestDir::under(Path::new(env!("CARGO_TARGET_TMPDIR")), "reader");
    let path = root.join("prefetch");
    let mut bytes = populated(true);
    bytes.extend(chunk(1, &[1; 7]));
    fs::write(&path, bytes).unwrap();
    for serial in [false, true] {
        let reader = ReplayReader::new(snapshots().with_serial(serial));
        let mut count = 0;
        let stopped = reader.read_path(&path, &mut |event: ReplayEvent<'_>| {
            count += 1;
            if let ReplayEvent::Records(packet) = event {
                assert_eq!(packet.schema.field(CLASS, 2), Some(("Enabled", 17)));
                return Err(41);
            }
            Ok(())
        });
        assert!(matches!(stopped, Err(ReadError::Consumer(41))));
        assert_eq!(count, 3);
        assert!(matches!(
            reader.read_path(&path, &mut |_: ReplayEvent<'_>| Ok::<_, ()>(())),
            Err(ReadError::Replay(Fault::Container(_)))
        ));
    }
}

#[test]
fn unresolved_calls_keep_raw_evidence_but_diagnostic_samples_are_bounded() {
    let mut frame = Frame::new(1.);
    let total = MAX_SAMPLES_PER_CELL + 5;
    let payload = vec![true; (MAX_SAMPLE_PAYLOAD_BYTES + 19) * 8];
    for channel in 1..=total {
        frame.packet(unresolved_packet_with(channel as u32, &payload));
    }
    let data = replay(&frame.encode());
    let reader = ReplayReader::default();
    let mut raw_rows = 0;
    reader
        .read(&data, &mut |event: ReplayEvent<'_>| {
            if let ReplayEvent::Records(rows) = event {
                for field in rows.fields {
                    assert_eq!(field.bit_count as usize, payload.len());
                    assert_eq!(field.raw_bits.as_ref().unwrap().len(), payload.len() / 8);
                    raw_rows += 1;
                }
            }
            Ok::<_, ()>(())
        })
        .unwrap();
    assert_eq!(raw_rows, total);
    for enabled in [false, true] {
        let diagnostic = reader.diagnose(&data, enabled).unwrap();
        let failures = diagnostic.main_failures;
        assert!(failures.reconciles(&diagnostic.net_main));
        assert_eq!(failures.preserved_unresolved(), total as u64);
        let cells = failures.cells_sorted();
        assert_eq!(cells.len(), 1);
        let samples = &cells[0].1.samples;
        assert_eq!(
            samples.len(),
            if enabled { MAX_SAMPLES_PER_CELL } else { 0 }
        );
        for sample in samples {
            assert!(sample.payload_truncated);
            assert_eq!(sample.payload_hex.len(), 2 * MAX_SAMPLE_PAYLOAD_BYTES);
        }
    }
}
