//! Exercise companion values through real RPC, frame and checkpoint dispatch.

#![forbid(unsafe_code)]

mod common;

use common::*;
use std::convert::Infallible;
use vrfkit::wire::{Counts, Error, Route, Value};
use vrfkit::{CheckpointEvent, ReadOptions, ReplayEvent, ReplayReader, ValidationVerdict};

/// Three independent copies of one call. The middle scope declares a
/// different checksum for a member that is empty on the wire.
fn replay() -> Vec<u8> {
    const CLASS: &str = "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C";
    const FUNCTION: &str = "TriggerVOLineToTeam";
    let mut data = replay_preamble();
    let mut switches = BitWriter::new();
    switches.int_packed(1).int_packed(1);
    for slot in [9, 10] {
        switches.int_packed(slot + 1).int_packed(32).i32(0);
    }
    switches.int_packed(0).int_packed(0);
    let mut rpc = BitWriter::new();
    rpc.bit(false)
        .int_packed(9)
        .int_packed(switches.bit_len())
        .extend_bits(&switches)
        .int_packed(0);
    let mut plain = BitWriter::new();
    plain
        .serialized_int(2, 3)
        .int_packed(rpc.bit_len())
        .extend_bits(&rpc);
    // Handle 1 occupies one bit. Empty calls make a whole number of words.
    while plain.len() % 64 != 0 {
        plain.serialized_int(1, 3).int_packed(0);
    }
    let packet = reliable_packet(
        2,
        BitWriter::new()
            .int_packed(3)
            .extend_bits(&actor_block(&plain, 3)),
        true,
        None,
    );
    let frames = |crc| {
        actor_frame(
            2.0,
            &[
                declare_export_group(1, &format!("{CLASS}_ClassNetCache"), 3),
                export_field_with_checksum(1, 2, FUNCTION, 2373596187),
                declare_export_group(2, &format!("{CLASS}:{FUNCTION}"), 11),
                export_field_with_checksum(2, 8, "AKSwitchArray", 529631908),
                export_field_with_checksum(
                    2,
                    9,
                    "Group_4_2284C73E48C4CFE92376BB9EBCB23D16",
                    4015796765,
                ),
                export_field_with_checksum(2, 10, "State_5_0CB1F7E342A29E59B5B9D880FA5BEB5A", crc),
            ],
            3,
            CLASS,
            &[&packet, &[1]],
        )
    };
    let valid = frames(90970890);
    data.extend(chunk(1, &replay_data(&valid, valid.len())));
    for (index, frame) in [frames(0), valid].into_iter().enumerate() {
        data.extend(chunk(
            2,
            &checkpoint(index as u32, &checkpoint_tables(&frame), 0),
        ));
    }
    data
}

fn check_counts(counts: Option<&Counts>, enabled: bool, valid: bool) {
    assert_eq!(counts.is_some(), enabled);
    if let Some(counts) = counts {
        assert!(counts.iter().map(|(route, _)| route).eq(Route::ALL));
        for (route, c) in counts.iter() {
            assert_eq!(c, counts.get(route));
            if route != Route::TeamSwitches {
                assert_eq!(*c, Default::default());
                continue;
            }
            assert_eq!(c.observed, 1);
            assert_eq!(c.decoded, u64::from(valid));
            assert_eq!(c.declaration_refusals, u64::from(!valid));
            assert_eq!((c.unmeasured, c.wire_errors), (0, 0));
            assert_eq!(
                (c.consumed_bits, c.elements, c.leaves),
                if valid { (128, 1, 2) } else { (0, 0, 0) }
            );
        }
    }
}

#[test]
fn wire_values_preserve_raw_rows_and_follow_each_snapshots_declarations() {
    let data = replay();
    let mut observations = Vec::new();
    for enabled in [false, true] {
        let mut batches = Vec::new();
        let mut scopes = Vec::new();
        let options = ReadOptions::default()
            .with_checkpoints(true)
            .with_wire_values(enabled);
        let summary = ReplayReader
            .read_with_options(&data, options, |event| {
                let (batch, index) = match event {
                    ReplayEvent::Records(batch) => (batch, None),
                    ReplayEvent::Checkpoint(CheckpointEvent::Records {
                        checkpoint,
                        records,
                        ..
                    }) => (records, Some(checkpoint.identity.checkpoint_index)),
                    ReplayEvent::Checkpoint(CheckpointEvent::Summary(s)) => {
                        check_counts(
                            s.wire_counts.as_ref(),
                            enabled,
                            s.metadata.identity.checkpoint_index != 0,
                        );
                        return Ok::<(), Infallible>(());
                    }
                    _ => return Ok(()),
                };
                batches.push(format!("{:?}", batch.fields));
                assert_eq!(batch.wire_values.is_some(), enabled);
                if let Some(rows) = batch.wire_values {
                    if batch.fields.is_empty() {
                        assert!(rows.is_empty());
                        return Ok(());
                    }
                    assert_eq!(rows.len(), 1);
                    let row = &rows[0];
                    scopes.push(index);
                    assert_eq!(row.route, Route::TeamSwitches);
                    assert_eq!(row.fields, 0..1);
                    let source = &batch.fields[row.fields.start];
                    assert_eq!(source.handle, 2);
                    assert_eq!(
                        source.field_name.as_deref(),
                        Some("TriggerVOLineToTeam.AKSwitchArray")
                    );
                    assert_eq!(source.raw_bits.as_ref().unwrap().len(), 16);
                    if index == Some(0) {
                        assert_eq!(row.value, Err(Error::Declaration));
                    } else {
                        let Ok(Value::VoiceSwitches(pairs)) = &row.value else {
                            panic!("{row:?}")
                        };
                        assert_eq!(pairs.len(), 1);
                        assert!(pairs[0].group.is_empty() && pairs[0].state.is_empty());
                    }
                }
                Ok(())
            })
            .unwrap();
        assert_eq!(summary.block_verdict(), ValidationVerdict::Passed);
        assert_eq!(summary.checkpoints.chunks, 2);
        check_counts(summary.wire_counts.as_ref(), enabled, true);
        if enabled {
            assert_eq!(scopes, [None, Some(0), Some(1)]);
        }
        observations.push((batches, summary.network.counters(), summary.decode_counters));
    }
    assert_eq!(observations[0], observations[1]);
}
