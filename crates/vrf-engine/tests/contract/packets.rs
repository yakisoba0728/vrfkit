#![forbid(unsafe_code)]

use super::*;
use vrf_engine::MovementMode;
use vrf_testkit::movement;

#[test]
fn destruction_retires_the_archetype_even_when_no_actor_is_open() {
    use vrf_testkit::{actor::Spawn, packet::Bunch};

    for channel in [3, u32::MAX] {
        for destroy in [false, true] {
            let actor = Actor::new(BUILD, channel, 4);
            let spawn = Spawn {
                archetype: 5,
                ..Spawn::default()
            };
            let mut frame = Frame::new(1.);
            frame
                .schema(&declarations(MAIN, "MainValue"))
                .bunch(actor.open(Some(spawn), &[]))
                .bunch(Bunch::close(channel, 1));
            if destroy {
                frame.bunch(actor.destroy());
            }
            let block = actor.properties(&[(1, vec![true])]);
            frame
                .bunch(actor.open(Some(Spawn::default()), &block))
                .bunch(actor.destroy());
            let mut events = Vec::new();
            let mut fields = Vec::new();
            let mut visitor = |event: ReplayEvent<'_>| {
                if let ReplayEvent::Records(rows) = event {
                    for row in rows.actors {
                        events.push((row.event, row.archetype_path.clone()));
                    }
                    fields.extend(rows.fields.iter().map(|row| row.field_name.clone()));
                }
                Ok::<_, ()>(())
            };
            reader()
                .read(&data_replay(&frame.encode()), &mut visitor)
                .unwrap();
            assert_eq!(events.len(), 4);
            assert_eq!(events[1].0, "dormant");
            assert_eq!(events[1].1.as_deref(), Some(MAIN));
            assert_eq!(events[3].0, "close");
            assert_eq!(events[3].1.as_deref(), (!destroy).then_some(MAIN));
            assert_eq!(fields.len(), 1);
            assert_eq!(fields[0].as_deref(), (!destroy).then_some("MainValue"));
        }
    }
}

#[test]
fn movement_counts_rows_wire_and_identity_share_one_batch() {
    let data = movement::viewer_replay(BUILD);
    for mode in [
        MovementMode::Counts,
        MovementMode::Rows,
        MovementMode::RowsWithWire,
    ] {
        let mut moves = 0;
        let mut visitor = |event: ReplayEvent<'_>| {
            if let ReplayEvent::Records(rows) = event {
                moves += rows.movement_count;
                if rows.movement_count > 0 {
                    assert_eq!(rows.movement_count, 2);
                    assert_eq!(rows.fields[0].field_name.as_deref(), Some(movement::RPC));
                    assert_eq!(rows.fields[0].raw_bits, None);
                    let retained = if mode == MovementMode::Counts { 0 } else { 2 };
                    assert_eq!(rows.movement.len(), retained);
                    assert_eq!(rows.movement_provenance.len(), retained);
                    assert_eq!(
                        rows.movement_wire.map(<[_]>::len),
                        (mode == MovementMode::RowsWithWire).then_some(2)
                    );
                    for (i, p) in rows.movement_provenance.iter().enumerate() {
                        let s = p.source.unwrap();
                        assert_eq!(
                            (s.channel_index, s.actor_net_guid, s.rpc_handle, s.rpc_index),
                            (2, 4, 0, 0)
                        );
                        assert_eq!(s.object_net_guid, None);
                        assert_eq!(p.move_index as usize, i);
                    }
                }
            }
            Ok::<_, ()>(())
        };
        let result = ReplayReader::new(ReadOptions::default().with_movement(mode))
            .read(&data, &mut visitor)
            .unwrap();
        assert_eq!(moves, 2);
        assert_eq!(result.movement_rows, moves);
        assert_eq!(result.decode.movement_rpc_errors, 0);
        assert_eq!(result.players.len(), 1);
        assert_eq!(result.players[0].0, 12);
        assert_eq!(result.players[0].1.character_net_guids, [54]);
    }
}

#[test]
fn inherited_rpc_arguments_consult_all_live_groups_and_refuse_a_late_conflict() {
    use vrf_engine::{Route, Routes};
    use vrf_testkit::{
        actor::{Spawn, Target},
        replication::{calls, guid, layout},
    };
    const CLASS: &str = "/Game/GameModes/Modifiers/GhostInputModifier.GhostInputModifier_C";
    const FUNCTION: &str = "ClientNotifyValueChanged";
    let params = |id, path: &str| {
        Group::new(id, path, 3)
            .field(0, "CallingPlayer", 1_044_773_357)
            .field(1, "NewValue", 2_686_166_430)
    };
    let base = "/Game/GameModes/Modifiers";
    let declared = Snapshot {
        guids: vec![
            Guid::new(68, 66, "GhostInputModifier"),
            Guid::new(69, 0, CLASS),
        ],
        groups: vec![
            Group::cache(1, CLASS, 1).field(0, FUNCTION, 1_213_481_835),
            params(
                2,
                &format!("{base}/BaseBoolInputModifier.BaseBoolInputModifier_C:{FUNCTION}"),
            ),
            params(
                3,
                &format!("{base}/BaseBoolModifier.BaseBoolModifier_C:{FUNCTION}"),
            ),
        ],
    };
    let conflict = Snapshot {
        guids: vec![],
        groups: vec![params(4, &format!("Other:{FUNCTION}"))],
    };
    let actor = Actor::new(Build::V1301, 4, 66);
    let body = calls(1, &[(0, layout(&[(0, guid(42))]))]);
    let block = actor.block(
        Target::Subobject {
            id: 68,
            class: 69,
            outer: None,
        },
        false,
        &body,
    );
    let open = actor.open(
        Some(Spawn {
            archetype: 7,
            ..Spawn::default()
        }),
        &block,
    );
    let mut frames = Frame::new(1.).schema(&declared).bunch(open).encode();
    Frame::new(2.)
        .schema(&conflict)
        .bunch(actor.update(block))
        .write_to(&mut frames);
    let mut replay = Replay::stored(actor.build);
    replay.data(0, 2000, &frames);
    let options = ReadOptions::default().with_routes(Routes::grouped_rpcs());
    let mut successes = Vec::new();
    let mut consumer = |event: ReplayEvent<'_>| {
        if let ReplayEvent::Records(rows) = event {
            assert_eq!(rows.fields.len(), 1);
            let arg = &rows.fields[0];
            assert_eq!(arg.object_net_guid, Some(68));
            assert_eq!(
                arg.field_name.as_deref(),
                Some("ClientNotifyValueChanged._h0")
            );
            let observation = rows.wire_at(0).unwrap();
            assert_eq!(observation.fields, 0..1);
            assert_eq!(observation.route, Route::DeclaredRpc);
            successes.push(observation.value.is_ok());
            assert!(rows.wire_at(1).is_none());
        }
        Ok::<_, ()>(())
    };
    let summary = ReplayReader::new(options)
        .read(&replay.finish(), &mut consumer)
        .unwrap();
    assert_eq!(successes, [true, false]);
    let counts = summary.wire_counts.unwrap();
    let count = counts.get(Route::DeclaredRpc);
    assert_eq!(
        (count.observed, count.decoded, count.declaration_refusals),
        (2, 1, 1)
    );
}

#[test]
fn partial_movement_keeps_the_envelope_and_a_late_parameter_edit_invalidates_the_plan() {
    use movement::{Move, SLOTS, Update};
    use vrf_testkit::{BitWrite, pack, schema::export_field_with_checksum};
    let actor = Actor::new(BUILD, 2, 4);
    let update = Update::new(38, [Move::new(1000, [0., 1., 0.], 121)]);
    let args = movement::rpc(1, &[(0, update)], None);
    let mut partial = args[..args.len() - 8].to_vec();
    partial.field(5, &[true, true, false]); // Unknown field and no terminator.
    let mut frames = Frame::new(1.)
        .schema(&movement::schema(7, 3))
        .bunch(movement::opening(actor, 3, partial.clone()))
        .encode();
    let mut changed = Frame::new(2.);
    changed
        .commands
        .push(export_field_with_checksum(8, 3, "ComponentDataStream", 10));
    changed
        .bunch(actor.update(actor.calls(SLOTS, &[(0, args.clone())])))
        .write_to(&mut frames);
    let data = data_replay(&frames);
    for mode in [MovementMode::RowsWithWire, MovementMode::Counts] {
        let mut calls = 0;
        let mut visitor = |event: ReplayEvent<'_>| {
            if let ReplayEvent::Records(batch) = event {
                let rpc = &batch.fields[0];
                let raw = if calls == 0 { &partial } else { &args };
                assert_eq!(rpc.bit_count, raw.len() as u32);
                assert_eq!(rpc.raw_bits.as_deref(), Some(pack(raw).as_slice()));
                let valid = usize::from(calls == 0);
                assert_eq!(batch.movement_count, valid as u64);
                if mode == MovementMode::RowsWithWire {
                    assert_eq!(batch.movement.len(), valid);
                    assert_eq!(batch.movement_provenance.len(), valid);
                    assert_eq!(batch.movement_wire.unwrap().len(), valid);
                } else {
                    assert!(batch.movement.is_empty() && batch.movement_wire.is_none());
                }
                calls += 1;
            }
            Ok::<_, ()>(())
        };
        let result = ReplayReader::new(ReadOptions::default().with_movement(mode))
            .read(&data, &mut visitor)
            .unwrap();
        assert_eq!((calls, result.movement_rows), (2, 1));
        assert_eq!(result.decode.movement_rpc_errors, 2);
        assert_eq!(result.decode.movement_skipped_properties, 1);
        assert_eq!(result.decode.movement_skipped_property_bits, 3);
        assert!(
            result
                .first_movement_error
                .unwrap()
                .contains("one RPC batch")
        );
        assert_eq!(
            reader().diagnose(&data, false).unwrap().sink_main,
            result.decode
        );
    }
}

#[test]
fn rpc_slots_follow_function_renames_parameter_edits_and_uncached_handles() {
    use vrf_testkit::{replication::layout, schema::export_field_with_checksum};
    let actor = Actor::new(BUILD, 3, 5);
    let schema = Snapshot {
        guids: vec![Guid::new(5, 0, MAIN)],
        groups: vec![
            Group::cache(1, MAIN, 1026)
                .field(1, "First", 4)
                .field(2, "Second", 4)
                .field(1025, "High", 5),
            Group::new(2, format!("{MAIN}:Renamed"), 1026)
                .field(7, "Prior", 9)
                .field(1025, "Extra", 10),
        ],
    };
    // Both ungrouped functions initially use the same parameter slot. Its
    // generated name must always follow the current function.
    let args = layout(&[(7, vec![true])]);
    let block = actor.calls(
        1026,
        &[
            (1, args.clone()),
            (2, args.clone()),
            (1, args.clone()),
            (1025, args),
        ],
    );
    let mut frames = Frame::new(1.)
        .schema(&schema)
        .bunch(actor.open(None, &block))
        .encode();
    let params = layout(&[(7, vec![false]), (1025, vec![true])]);
    let call = actor.calls(1026, &[(1, params)]);
    for (i, (group, slot, name, crc)) in [
        (1, 1, "Renamed", 4),
        (1, 2, "Other", 5),
        (2, 7, "Updated", 9),
        (2, 7, "Updated", 11),
    ]
    .into_iter()
    .enumerate()
    {
        let mut frame = Frame::new(i as f32 + 2.);
        frame
            .commands
            .push(export_field_with_checksum(group, slot, name, crc));
        frame
            .bunch(actor.update(call.clone()))
            .write_to(&mut frames);
    }
    let data = data_replay(&frames);
    let mut rows = Vec::new();
    let summary = reader()
        .read(&data, &mut |event: ReplayEvent<'_>| {
            if let ReplayEvent::Records(batch) = event {
                rows.extend_from_slice(batch.fields);
            }
            Ok::<_, ()>(())
        })
        .unwrap();
    let actual: Vec<_> = rows
        .iter()
        .map(|row| (row.field_name.as_deref().unwrap(), row.compatible_checksum))
        .collect();
    assert_eq!(
        actual,
        [
            ("First._h7", None),
            ("Second._h7", None),
            ("First._h7", None),
            ("High._h7", None),
            ("Renamed.Prior", Some(9)),
            ("Renamed.Extra", Some(10)),
            ("Renamed.Prior", Some(9)),
            ("Renamed.Extra", Some(10)),
            ("Renamed.Updated", Some(9)),
            ("Renamed.Extra", Some(10)),
            ("Renamed.Updated", Some(11)),
            ("Renamed.Extra", Some(10)),
        ]
    );
    assert_eq!(
        summary.decode,
        reader().diagnose(&data, false).unwrap().sink_main
    );
}

#[test]
fn valid_arguments_precede_raw_fallback_only_when_the_grammar_requires_it() {
    use vrf_engine::may_follow_rpc_params;
    use vrf_testkit::{pack, replication::layout};
    let actor = Actor::new(BUILD, 3, 5);
    let declared = Snapshot {
        guids: vec![Guid::new(5, 0, MAIN)],
        groups: vec![
            Group::cache(1, MAIN, 2).field(1, "Notify", 7),
            Group::new(2, format!("{MAIN}:Notify"), 3).field(2, "Flag", 9),
        ],
    };
    let mut padded = layout(&[(2, vec![true])]);
    let mut broken = padded[..padded.len() - 6].to_vec();
    padded.push(false);
    let mut extra = padded.clone();
    extra.push(true);
    broken.push(true);
    let block = actor.calls(
        2,
        &[
            (1, padded),
            (1, extra.clone()),
            (1, broken.clone()),
            (1, vec![]),
        ],
    );
    let frame = Frame::new(1.)
        .schema(&declared)
        .bunch(actor.open(None, &block))
        .encode();
    let data = data_replay(&frame);
    let mut rows = Vec::new();
    let summary = reader()
        .read(&data, &mut |event: ReplayEvent<'_>| {
            if let ReplayEvent::Records(batch) = event {
                rows.extend_from_slice(batch.fields);
            }
            Ok::<_, ()>(())
        })
        .unwrap();
    assert_eq!(rows.len(), 6);
    for index in [0, 1, 3] {
        let row = &rows[index];
        assert_eq!(row.field_name.as_deref(), Some("Notify.Flag"));
        assert_eq!(row.handle, 1);
        assert_eq!(row.compatible_checksum, Some(9));
    }
    for (index, payload) in [(2, &extra), (4, &broken)] {
        let row = &rows[index];
        assert_eq!(row.field_name.as_deref(), Some("Notify"));
        assert_eq!(row.raw_bits.as_deref(), Some(pack(payload).as_slice()));
        assert!(may_follow_rpc_params(row));
    }
    assert_eq!(rows[5].bit_count, 0);
    assert!(!may_follow_rpc_params(&rows[5]));
    assert_eq!(summary.decode.rpc_suffix_bits_dropped, 2);
    assert_eq!(summary.decode.truncated_rpcs, 1);
    assert_eq!(summary.decode.rpc_param_walks, 3);
}

#[test]
fn component_tail_decoding_requires_the_exact_component_and_one_verified_call() {
    use vrf_decode::wire::{
        ABILITIES_AND_BUFFS_COMPONENT, CHAINED_CNC_H1_FIELD_NAME,
        UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME,
    };
    use vrf_testkit::{
        actor::Target,
        pack,
        replication::{calls, layout},
    };
    let actor = Actor::new(BUILD, 3, 5);
    let mut declared = declarations(MAIN, "Value");
    declared
        .guids
        .push(Guid::new(9, 0, ABILITIES_AND_BUFFS_COMPONENT));
    let call = calls(34, &[(1, vec![true])]);
    let two = [call.clone(), call.clone()].concat();
    let block =
        |target, tail: &[bool]| actor.block(target, true, &[layout(&[]), tail.to_vec()].concat());
    let blocks = [
        block(Target::Stable(9), &call),
        block(Target::Stable(9), &two),
        block(Target::Actor, &call),
    ]
    .concat();
    let data = data_replay(
        &Frame::new(1.)
            .schema(&declared)
            .bunch(actor.open(None, &blocks))
            .encode(),
    );
    let mut rows = Vec::new();
    let summary = reader()
        .read(&data, &mut |event: ReplayEvent<'_>| {
            if let ReplayEvent::Records(batch) = event {
                rows.extend_from_slice(batch.fields);
            }
            Ok::<_, ()>(())
        })
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[0].field_name.as_deref(),
        Some(CHAINED_CNC_H1_FIELD_NAME)
    );
    assert_eq!(rows[0].bit_count, 1);
    assert_eq!(rows[0].raw_bits.as_deref(), Some([1].as_slice()));
    for (row, tail) in rows[1..].iter().zip([two, call]) {
        assert_eq!(
            row.field_name.as_deref(),
            Some(UNPARSED_REP_LAYOUT_TAIL_FIELD_NAME)
        );
        assert_eq!(row.raw_bits.as_deref(), Some(pack(&tail).as_slice()));
    }
    assert_eq!(summary.decode.rep_layout_cnc_tails_decoded, 1);
    assert_eq!(summary.decode.rep_layout_cnc_tails_preserved, 2);
    let diag = reader().diagnose(&data, true).unwrap();
    let validation = reader().validate(&data).unwrap();
    assert_eq!(diag.net_main.counters(), validation.network.counters());
    assert_eq!(diag.sink_main, summary.decode);
    assert_eq!(diag.main_failures.preserved_unresolved(), 2);
    for (_, failure) in diag.main_failures.cells_sorted() {
        assert_eq!(failure.samples[0].record_offset, None);
        let sample = &failure.samples[0];
        let row = rows
            .iter()
            .find(|r| r.bit_count == sample.bit_count)
            .unwrap();
        assert_eq!(
            sample.payload_hex,
            vrf_base::json::hex_digits(row.raw_bits.as_ref().unwrap()).collect::<String>()
        );
    }
}

#[test]
fn player_body_history_ignores_zero_and_moves_a_repeated_body_to_the_end() {
    use vrf_testkit::{BitWrite, actor::Spawn, replication::guid};
    let actor = Actor::new(BUILD, 4, 12);
    let fields = [54, 88, 54, 0].map(|id| (198, guid(id)));
    let spawn = Spawn {
        archetype: 5,
        ..Spawn::default()
    };
    let mut frame = Frame::new(1.)
        .schema(&movement::player_schema(9, 5))
        .bunch(actor.open(Some(spawn), &actor.properties(&fields)))
        .encode();
    let unbound = reader().read(&data_replay(&frame), &mut accept).unwrap();
    assert!(unbound.players.is_empty());
    let mut subject = Vec::new();
    subject.fstring("synthetic");
    Frame::new(2.)
        .bunch(actor.update(actor.properties(&[(23, subject)])))
        .write_to(&mut frame);
    let summary = reader().read(&data_replay(&frame), &mut accept).unwrap();
    assert_eq!(summary.players.len(), 1);
    assert_eq!(summary.players[0].1.character_net_guids, [88, 54]);
}

#[test]
fn end_of_packet_guid_exports_do_not_rewrite_earlier_rows_or_leave_a_stale_memo() {
    use vrf_testkit::packet::{Bunch, packet};
    let actor = Actor::new(BUILD, 3, 5);
    let mut declarations = declarations(MAIN, "Original");
    let exports = Bunch::exports(actor.channel, &declarations.guids);
    declarations.guids.clear();
    let block = actor.properties(&[(1, vec![true])]);
    let packet = packet(&[
        actor.open(None, &block),
        exports,
        actor.update(block.clone()),
    ]);
    let mut frames = Frame::new(1.).schema(&declarations).packet(packet).encode();
    let mut next = Frame::new(2.);
    next.commands
        .push(vrf_testkit::schema::export_field_with_checksum(
            1, 1, "Changed", 42,
        ));
    next.bunch(actor.update(block)).write_to(&mut frames);
    let mut saved = Vec::new();
    let summary = reader()
        .read(&data_replay(&frames), &mut |event: ReplayEvent<'_>| {
            if let ReplayEvent::Records(batch) = event {
                assert_eq!(batch.schema.guid(5), Some((MAIN, None)));
                if saved.is_empty() {
                    assert_eq!(batch.fields.len(), 2);
                    assert_eq!(batch.fields[0].field_name, None);
                    assert_eq!(batch.fields[1].field_name.as_deref(), Some("Original"));
                    assert_eq!(batch.schema.field(MAIN, 1), Some(("Original", 41)));
                    assert!(batch.schema.declaration(&batch.fields[1]).is_some());
                } else {
                    assert_eq!(batch.schema.field(MAIN, 1), Some(("Changed", 42)));
                    assert!(batch.schema.declaration(&saved[1]).is_none());
                    assert_eq!(batch.fields[0].compatible_checksum, Some(42));
                    assert_eq!(batch.fields[0].field_name.as_deref(), Some("Changed"));
                }
                saved.extend_from_slice(batch.fields);
            }
            Ok::<_, ()>(())
        })
        .unwrap();
    assert_eq!(saved.len(), 3);
    assert_eq!(saved[1].compatible_checksum, Some(41));
    assert_eq!(summary.schema.renamed_field_exports, 1);
}

#[test]
fn split_movement_keeps_initial_packet_and_completion_coordinates_across_chunks() {
    use movement::{Move, Update};
    let actor = Actor::new(BUILD, 2, 4);
    let update = Update::new(54, [Move::new(800, [0., 1., 2.], 64)]);
    let args = movement::rpc(1, &[(0, update)], None);
    let fragments = movement::opening(actor, 3, args).fragments(8);
    let mut replay = Replay::stored(BUILD);
    let mut first = Frame::new(1.);
    first
        .schema(&movement::schema(7, 3))
        .packet(fragments[0].packet());
    replay
        .data(0, 1000, &first.encode())
        .checkpoint(0, 1100, &saved());
    let mut rest = Frame::new(2.);
    for fragment in &fragments[1..] {
        rest.packet(fragment.packet());
    }
    replay.data(1000, 2000, &rest.encode());
    let mut sources = Vec::new();
    let summary = reader()
        .read(&replay.finish(), &mut |event: ReplayEvent<'_>| {
            if let ReplayEvent::Records(rows) = event {
                assert_eq!(rows.movement.len(), 1);
                assert_eq!(rows.movement[0].time_ms, 2000);
                sources.push(rows.movement_provenance[0].source.unwrap());
            }
            Ok::<_, ()>(())
        })
        .unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].initial_packet_id, 0);
    assert_eq!(
        sources[0].completion_packet_id as usize,
        fragments.len() - 1
    );
    assert_eq!(summary.partial_rows, 0);
    assert_eq!(summary.checkpoints.partial_rows, 1);
}
