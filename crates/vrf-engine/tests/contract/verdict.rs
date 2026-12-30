#![forbid(unsafe_code)]

use super::*;
use vrf_engine::{NetStats, Verdict, verdict_from_stats};
use vrf_testkit::packet::unresolved_packet;

#[test]
fn framing_oracle_keeps_non_scoring_losses_out_of_the_predicate() {
    let mut n = NetStats::default();
    assert_eq!(verdict_from_stats(&n, u64::MAX).exit_code(), 2);
    n.class_net_cache_blocks = 1;
    n.partial_errors = 1;
    n.rpc_stream_failures = 3;
    n.unresolved_rpc_payloads_preserved = 3;
    n.actor_opens_missing_spawn = 2;
    n.failed_reopens_while_open = 1;
    assert_eq!(verdict_from_stats(&n, 0).exit_code(), 0);
    assert_eq!(verdict_from_stats(&n, 1).exit_code(), 1);
    n.unresolved_rpc_payloads_preserved = 4;
    assert_eq!(verdict_from_stats(&n, 0), Verdict::ValidationFailed);
    n.unresolved_rpc_payloads_preserved = 3;
    for name in [
        "malformed_packets",
        "unfinished_partials",
        "channel_state_limit_failures",
        "partial_resource_limit_failures",
        "bunch_header_failures",
        "bunches_on_unopened_channel",
        "package_map_exports",
        "content_block_framing_failures",
        "malformed_content_blocks",
        "transform_failures",
        "field_stream_failures",
    ] {
        let mut modified = n.clone();
        let (_, counter) = modified
            .counters_mut()
            .into_iter()
            .find(|(k, _)| *k == name)
            .unwrap();
        *counter = u64::MAX;
        assert_eq!(
            verdict_from_stats(&modified, 0),
            Verdict::ValidationFailed,
            "{name}"
        );
    }
}

#[test]
fn raw_payloads_are_preserved_and_diagnostics_can_omit_samples() {
    let data = data_replay(&Frame::new(1.0).packet(unresolved_packet()).encode());
    let validation = reader().validate(&data).unwrap();
    assert_eq!(validation.block_verdict(), Verdict::Passed);
    for samples in [false, true] {
        let diag = reader().diagnose(&data, samples).unwrap();
        assert_eq!(validation.network.counters(), diag.net_main.counters());
        let f = diag.main_failures;
        assert!(f.reconciles(&diag.net_main));
        assert_eq!(
            (f.total_failures(), f.preserved_unresolved(), f.real_loss()),
            (1, 1, 0)
        );
        assert_eq!(f.cells_sorted()[0].1.samples.len(), usize::from(samples));
        assert_eq!(diag.sink_main.counters().len(), 78);
        assert_eq!(diag.sink_main.fields_emitted, 1);
    }
}

#[test]
fn bounded_failure_keys_keep_existing_cells_and_limit_byte_samples() {
    use vrf_engine::{MAX_FAILURE_CELLS, MAX_SAMPLE_PAYLOAD_BYTES, MAX_SAMPLES_PER_CELL};
    use vrf_testkit::actor::Target;
    let actor = Actor::new(BUILD, 3, 5);
    let body = vec![true; MAX_SAMPLE_PAYLOAD_BYTES * 8 + 3];
    let first = actor.block(Target::Stable(9), false, &body);
    let mut frame = Frame::new(1.);
    frame.bunch(actor.open(None, &first));
    for i in 1..=MAX_FAILURE_CELLS + 1 {
        let block = actor.block(Target::Stable(9 + (i as u32 * 2)), false, &[true; 7]);
        frame.bunch(actor.update(block));
    }
    for _ in 0..MAX_SAMPLES_PER_CELL {
        frame.bunch(actor.update(first.clone()));
    }
    let data = data_replay(&frame.encode());
    let diag = reader().diagnose(&data, true).unwrap();
    let failures = diag.main_failures;
    assert!(failures.reconciles(&diag.net_main));
    assert_eq!(failures.real_loss(), 0);
    assert_eq!(failures.overflow().count, 2);
    assert!(failures.overflow().samples.is_empty());
    let cells = failures.cells_sorted();
    assert_eq!(cells.len(), MAX_FAILURE_CELLS);
    let (_, first) = cells[0];
    assert_eq!(first.count, (MAX_SAMPLES_PER_CELL + 1) as u64);
    assert_eq!(first.samples.len(), MAX_SAMPLES_PER_CELL);
    for sample in &first.samples {
        assert!(sample.payload_truncated);
        assert_eq!(sample.payload_hex, "ff".repeat(MAX_SAMPLE_PAYLOAD_BYTES));
        assert_eq!(sample.record_offset, Some(0));
    }
    let validation = reader().validate(&data).unwrap();
    let rows = reader().read(&data, &mut accept).unwrap();
    assert_eq!(validation.stream_failures.len(), 32);
    assert_eq!(validation.stream_failures, rows.stream_failures);
    assert_eq!(validation.network.counters(), rows.network.counters());
}

#[test]
fn standalone_sample_retains_the_decoded_envelope_including_its_high_bits() {
    use vrf_testkit::packet::unresolved_packet_with;
    let mut frame = Frame::new(1.);
    for i in 1..8 {
        frame.packet(unresolved_packet_with(i + 1, &vec![false; i as usize]));
    }
    let data = data_replay(&frame.encode());
    let mut raw = Vec::new();
    reader()
        .read(&data, &mut |event: ReplayEvent<'_>| {
            if let ReplayEvent::Records(batch) = event {
                for row in batch.fields {
                    raw.push((
                        row.bit_count,
                        vrf_base::json::hex_digits(row.raw_bits.as_ref().unwrap())
                            .collect::<String>(),
                    ));
                }
            }
            Ok::<_, ()>(())
        })
        .unwrap();
    let diag = reader().diagnose(&data, true).unwrap();
    let samples: Vec<_> = diag
        .main_failures
        .cells_sorted()
        .into_iter()
        .flat_map(|(_, cell)| cell.samples.iter())
        .collect();
    assert!(!samples.is_empty());
    for s in samples {
        assert!(raw.contains(&(s.bit_count, s.payload_hex.clone())));
    }
}

#[test]
fn checkpoint_overlay_cap_follows_first_observation_across_snapshots() {
    use vrf_decode::MAX_OVERLAY_ERROR_BUCKETS as CAP;
    use vrf_engine::CheckpointEvent;
    use vrf_testkit::{actor::Spawn, movement};
    let actor = Actor::new(BUILD, 4, 12);
    let saved = |widths: &[usize]| {
        let mut frame = Frame::new(1.);
        for (i, &width) in widths.iter().enumerate() {
            let block = actor.properties(&[(198, vec![true; width])]);
            if i == 0 {
                let spawn = Spawn {
                    archetype: 5,
                    ..Spawn::default()
                };
                frame.bunch(actor.open(Some(spawn), &block));
            } else {
                frame.bunch(actor.update(block));
            }
        }
        movement::player_schema(9, 5).encode(&frame.encode())
    };
    let mut replay = Replay::stored(BUILD);
    replay
        .checkpoint(0, 10, &saved(&(1..CAP).collect::<Vec<_>>()))
        .checkpoint(1, 20, &saved(&[CAP, CAP + 1, CAP + 1, 1]));
    let data = replay.finish();
    let mut local = Vec::new();
    reader()
        .read(&data, &mut |event: ReplayEvent<'_>| {
            if let ReplayEvent::Checkpoint(CheckpointEvent::Summary(snapshot)) = event {
                let e = &snapshot.decode.overlay.error_report;
                local.push((e.total_errors(), e.bucket_count(), e.overflow_errors()));
            }
            Ok::<_, ()>(())
        })
        .unwrap();
    assert_eq!(local, [(CAP as u64 - 1, CAP - 1, 0), (4, 3, 0)]);
    let combined = reader()
        .diagnose(&data, false)
        .unwrap()
        .checkpoint
        .sink
        .overlay
        .error_report;
    assert_eq!(combined.total_errors(), CAP as u64 + 3);
    assert_eq!(combined.bucket_count(), CAP);
    assert_eq!(combined.overflow_errors(), 2);
    let rows = combined.top_n(CAP);
    assert!(rows.iter().any(|row| row.bit_count == CAP as u32));
    assert!(rows.iter().all(|row| row.bit_count <= CAP as u32));
}

#[test]
fn archive_and_envelope_trailers_stay_with_their_own_namespaces() {
    use std::io::Cursor;
    use vrf_testkit::{
        archive_with_unread_input,
        container::{checkpoint, replay_data},
        event::event_body,
    };
    let frames = first_frame();
    let mut main = replay_data(&archive_with_unread_input(&frames, 2), frames.len());
    main.extend_from_slice(&[0; 4]);
    let cp = checkpoint(3, &archive_with_unread_input(&saved(), 5), 7);
    let mut event = event_body("event", "test", "", 1, 2, &[0x44, 0x45]);
    event.extend_from_slice(&[0; 3]);
    let mut replay = Replay::stored(BUILD);
    replay
        .push_chunk(1, &main)
        .push_chunk(2, &cp)
        .push_chunk(3, &event)
        .data(1001, 1002, &Frame::new(1.002).encode());
    let bytes = replay.finish();
    let engine = reader();
    let from_bytes = engine.read(&bytes, &mut accept).unwrap();
    let from_cursor = engine.read_seek(Cursor::new(&bytes), &mut accept).unwrap();
    for summary in [from_bytes, from_cursor] {
        assert_eq!(summary.replay_data_trailing_bytes, 6);
        assert_eq!(summary.checkpoints.trailing_bytes, 12);
        assert_eq!(summary.event_trailing_bytes, 3);
        assert_eq!(summary.frames, 2);
        assert_eq!(summary.block_verdict(), Verdict::ValidationFailed);
    }
    let diag = engine.diagnose_seek(Cursor::new(&bytes), false).unwrap();
    assert_eq!(diag.replay_data_trailing_bytes, 6);
    assert_eq!(diag.checkpoint.trailing_bytes, 12);
    let verdict = engine.validate_seek(Cursor::new(&bytes)).unwrap();
    assert_eq!(verdict.block_verdict().exit_code(), 1);
    assert_eq!(verdict.skipped_checkpoint_chunks, 1);
    let mut isolated = Replay::stored(BUILD);
    isolated
        .data(0, 1, &frames)
        .push_chunk(2, &cp)
        .push_chunk(3, &event);
    let bytes = isolated.finish();
    assert_eq!(
        engine.read(&bytes, &mut accept).unwrap().block_verdict(),
        Verdict::Passed
    );
}

#[test]
fn diagnostic_and_framing_passes_count_but_do_not_parse_native_event_bodies() {
    let mut replay = Replay::stored(BUILD);
    replay.push_chunk(3, &[0; 2]).data(0, 1, &first_frame());
    let data = replay.finish();
    assert_eq!(
        reader().validate(&data).unwrap().block_verdict(),
        Verdict::Passed
    );
    let diag = reader().diagnose(&data, false).unwrap();
    assert_eq!((diag.event_chunks, diag.sink_main.fields_emitted), (1, 1));
    let mut events = 0;
    let result = reader().read(&data, &mut |_: ReplayEvent<'_>| {
        events += 1;
        Ok::<_, ()>(())
    });
    assert!(matches!(result, Err(vrf_engine::ReadError::Replay(_))));
    assert_eq!(events, 1);
}
