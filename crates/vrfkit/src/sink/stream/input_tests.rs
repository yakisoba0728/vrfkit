//! Controller captures must remain inside the exact call that supplied
//! both parameters, even if the next call has identical coordinates.

use super::*;
use crate::sink::test_fixtures::Rig;
use crate::wire::{Error, INPUT_RPC, InputEvent, Route, Value};
use vrf_testkit::{BitWrite, BitWriter};

const BUILD: &str = "++Ares-Core+release-13.11";
const CNC: &str =
    "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C_ClassNetCache";

fn fixture(build: &str) -> Rig {
    let mut rig = Rig::default();
    rig.records
        .set_wire_capture(crate::wire::Routes::ALL, build);
    rig.declare_group(1, CNC, 1, [(0, INPUT_RPC, 1_158_893_449)]);
    rig.declare_group(
        2,
        format!("/Script/ShooterGame.ReplayPlayerController:{INPUT_RPC}"),
        2,
        [
            (0, "PlayerID", 2_396_673_102),
            (1, "InputEventData", 2_690_731_358),
        ],
    );
    rig
}

fn payload(handles: &[u32]) -> BitWriter {
    let mut bits = vec![false];
    for &h in handles {
        bits.int_packed(h + 1);
        match h {
            0 => bits.int_packed(32).i32(12),
            1 => bits
                .int_packed(24)
                .int_packed(6)
                .bits(3, 4)
                .bit(true)
                .bits(0, 11),
            _ => bits.int_packed(0),
        };
    }
    bits.int_packed(0);
    bits
}

fn emit(sink: &mut ExportSink<'_>, bits: &BitWriter) {
    let (raw, width) = bits.finish();
    sink.set_current_group_path(CNC.into());
    sink.current_actor_guid = 22;
    sink.on_rpc(
        0,
        width,
        BitReader::with_bit_len(&raw, width.into()).unwrap(),
    );
}

#[test]
fn partial_calls_and_ignored_outer_bits_are_not_input_pairs() {
    let mut rig = fixture(BUILD);
    let mut sink = rig.sink();
    let complete = payload(&[0, 1]);
    emit(&mut sink, &complete);
    for handles in [&[0][..], &[1], &[1, 0], &[0, 1, 1], &[0, 1, 2], &[]] {
        emit(&mut sink, &payload(handles));
    }
    for change in 0..4 {
        let mut bits = complete.clone();
        match change {
            0 => bits[0] = true,
            1 => bits.truncate(bits.len() - 8),
            2 => bits.push(false),
            _ => bits.clear(),
        }
        emit(&mut sink, &bits);
    }
    emit(&mut sink, &complete);
    sink.records.finish_wire_block(sink.cache);
    let wire = sink.records.wire.as_ref().unwrap();
    assert_eq!(wire.rows.len(), 12);
    let mut next = 0;
    for (i, observation) in wire.rows.iter().enumerate() {
        assert_eq!(observation.route, Route::InputCapture);
        assert_eq!(observation.fields.start, next);
        next = observation.fields.end;
        assert!(!observation.fields.is_empty());
        if i == 0 || i == 11 {
            let Ok(Value::InputCapture(capture)) = &observation.value else {
                panic!("expected complete capture, got {:?}", observation.value);
            };
            assert_eq!(capture.player_id, 12);
            assert_eq!(capture.event, InputEvent::Jump { pressed: true });
            assert_eq!(observation.fields.len(), 2);
        } else {
            assert!(
                matches!(observation.value, Err(Error::Input(_))),
                "index {i}"
            );
        }
    }
    assert_eq!(next, sink.records.fields.len());
    let counts = wire.counts.get(Route::InputCapture);
    assert_eq!(
        (counts.observed, counts.decoded, counts.wire_errors),
        (12, 2, 10)
    );
    assert_eq!(
        (counts.elements, counts.leaves, counts.consumed_bits),
        (2, 4, 112)
    );
}

#[test]
fn capture_requires_both_declarations_the_live_parameter_group_and_main_scope() {
    let complete = payload(&[0, 1]);
    for mutation in 0..8 {
        let mut rig = fixture(if mutation == 0 {
            "++Ares-Core+release-12.07"
        } else {
            BUILD
        });
        match mutation {
            2..=4 => {
                let (group, handle, name) = match mutation {
                    2 => (1, 0, INPUT_RPC),
                    3 => (2, 0, "PlayerID"),
                    _ => (2, 1, "InputEventData"),
                };
                assert!(
                    rig.cache
                        .set_field_on_group(
                            group,
                            vrf_schema::NetFieldExport {
                                handle,
                                name: name.into(),
                                compatible_checksum: 0,
                            }
                        )
                        .unwrap()
                );
            }
            5 | 6 => {
                let class = if mutation == 5 {
                    CNC.strip_suffix("_ClassNetCache").unwrap()
                } else {
                    "Other"
                };
                rig.declare_group(
                    3,
                    format!("{class}:{INPUT_RPC}"),
                    2,
                    [
                        (0, "PlayerID", 2_396_673_102),
                        (1, "InputEventData", 2_690_731_358),
                    ],
                );
            }
            _ => {}
        }
        let mut sink = rig.sink();
        if mutation == 1 {
            sink.enable_checkpoint_block_context(
                vrf_export::CheckpointIdentity::new(0, "snapshot"),
                0,
                0,
            );
        }
        if mutation == 7 {
            sink.current_object_guid = Some(28);
        }
        emit(&mut sink, &complete);
        let wire = sink.records.wire.as_ref().unwrap();
        assert_eq!(wire.rows.len(), 1);
        let expected = if mutation < 2 {
            Error::Unmeasured
        } else {
            Error::Declaration
        };
        assert_eq!(wire.rows[0].value, Err(expected), "mutation {mutation}");
        let n = wire.counts.get(Route::InputCapture);
        assert_eq!((n.observed, n.decoded, n.consumed_bits), (1, 0, 0));
        assert_eq!(n.unmeasured, u64::from(mutation < 2));
        assert_eq!(n.declaration_refusals, u64::from(mutation >= 2));
    }
}
