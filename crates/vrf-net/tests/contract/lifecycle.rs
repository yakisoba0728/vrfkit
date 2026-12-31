#![forbid(unsafe_code)]

use super::support::{BUILD, Rig, actor, fragment};
use vrf_base::{Fault, MAX_ACTIVE_CHANNELS, MAX_GUID_COUNT, ReadError};
use vrf_net::{ActorChannelState, BlockDecision, BlockEvent, FrameError};
use vrf_records::{NetGuid, Registry, SchemaError, SchemaLimits};
use vrf_testkit::actor::{Actor, Spawn, SpawnVector};
use vrf_testkit::packet::{Bunch, packet};
use vrf_testkit::schema::Guid;
use vrf_testkit::{BitBuf, BitWrite};

#[test]
fn channel_retirement_follows_any_actor_close_and_survives_a_failed_reopen() {
    let mut rig = Rig::default();
    let a = actor(3);
    rig.send(a.open(None, &[]));
    rig.send(Bunch::close(a.channel, 1));
    assert!(rig.trace.retired.is_empty());
    rig.send(a.destroy());
    assert_eq!(rig.trace.retired, [(a.channel, 1)]);

    rig.send(a.open(None, &[]));
    rig.send(a.destroy());
    assert_eq!(rig.trace.retired[1], (a.channel, 2));

    rig.send(a.open(None, &[]));
    let mut failed = a.destroy();
    failed.open = true;
    rig.send(failed);
    assert_eq!(rig.reader.stats().failed_reopens_while_open, 1);
    assert_eq!(rig.reader.stats().actor_closes, 2);
    assert_eq!(rig.trace.retired[2], (a.channel, 2));
}

#[test]
fn static_and_dynamic_opens_have_distinct_spawn_defaults_and_wire_clocks() {
    let mut rig = Rig::default();
    let a = actor(333);
    let b = actor(202);
    let c = actor(212);
    rig.at(&a.open(None, &[]).packet(), 1003);
    rig.at(&b.open(Some(Spawn::default()), &[]).packet(), 1009);
    let spawn = Spawn {
        archetype: 99,
        level: 701,
        location: Some(SpawnVector::Exact([0.125, -127.75, 11.5])),
        rotation: Some([Some(16384), None, Some(32768)]),
        scale: Some(SpawnVector::Tenths([11, 12, 13])),
        velocity: Some(SpawnVector::Tenths([9999, -1, -101])),
        player_index: None,
    };
    rig.at(
        &c.open(Some(spawn), &c.properties(&[(19, vec![])])).packet(),
        1010,
    );
    assert_eq!(rig.trace.names, ["open", "open", "open", "block", "field"]);
    assert_eq!(
        rig.trace.opens[0],
        ActorChannelState {
            channel_index: 7,
            actor_net_guid: NetGuid(333),
            open_packet_id: 1003,
            ..Default::default()
        }
    );
    assert_eq!(
        rig.trace.opens[1],
        ActorChannelState {
            channel_index: 7,
            actor_net_guid: NetGuid(202),
            open_packet_id: 1009,
            spawn_location: Some([0.; 3]),
            spawn_scale: Some([1.; 3]),
            spawn_velocity: Some([0.; 3]),
            ..Default::default()
        }
    );
    assert_eq!(
        rig.trace.opens[2],
        ActorChannelState {
            channel_index: 7,
            actor_net_guid: NetGuid(212),
            open_packet_id: 1010,
            archetype_net_guid: NetGuid(99),
            level_guid: NetGuid(701),
            spawn_location: Some([0.125, -127.75, 11.5]),
            spawn_rotation: Some([90., 0., 180.]),
            spawn_scale: Some([1.1, 1.2, 1.3]),
            spawn_velocity: Some([999.9, -0.1, -10.1]),
        }
    );
    assert_eq!(rig.trace.blocks[0].0.archetype_net_guid, NetGuid(99));
    assert_eq!(rig.trace.fields[0].handle, 19);
    assert_eq!(rig.reader.stats().channel_reopens_while_open, 2);
}

#[test]
fn controllers_use_either_path_and_only_consume_a_present_full_byte() {
    for (id, path) in [
        (4, "BaseJanusController"),
        (5, "/Script/Test.Default__BaseReplayController_C"),
    ] {
        let mut rig = Rig::default();
        let a = actor(4);
        rig.registry.set_net_guid_path(id, path, None).unwrap();
        let mut spawn = Spawn {
            archetype: 5,
            ..Spawn::default()
        };
        rig.send(a.open(Some(spawn), &[]));
        spawn.player_index = Some(0x55);
        rig.send(a.open(Some(spawn), &a.properties(&[(9, vec![])])));
        spawn.player_index = None;
        rig.send(a.open(Some(spawn), &[true; 7]));
        rig.send(a.destroy());
        assert_eq!(rig.trace.names, ["open", "open", "block", "field"]);
        assert_eq!(rig.trace.fields[0].handle, 9);
        let s = rig.reader.stats();
        assert_eq!(s.bunch_header_failures, 1);
        assert_eq!(s.failed_reopens_while_open, 1);
        assert_eq!(s.content_block_framing_failures, 0);
        assert_eq!(s.actor_closes, 0);
    }
}

#[test]
fn every_truncated_dynamic_spawn_retires_the_old_actor_and_charges_the_bunch() {
    let a = actor(4);
    let spawn = Spawn {
        archetype: 481,
        level: 202,
        location: Some(SpawnVector::Tenths([35, -21, 7])),
        rotation: Some([Some(1), Some(2), None]),
        scale: Some(SpawnVector::Exact([1.25, 1.5, 0.5])),
        velocity: Some(SpawnVector::Tenths([30, 0, -20])),
        player_index: None,
    };
    let open = a.open(Some(spawn), &[]);
    for n in 0..open.payload.len() {
        let mut rig = Rig::default();
        let mut cut = open.clone();
        cut.payload.truncate(n);
        cut.close = Some(0);
        rig.packet(&packet(&[actor(7).open(None, &[]), cut]));
        rig.send(a.update([true; 5]));
        let s = rig.reader.stats();
        assert_eq!(rig.trace.names, ["open"]);
        assert_eq!(s.actor_opens_missing_spawn, u64::from(n == 8));
        assert_eq!(s.bunch_header_failures, 1);
        assert_eq!(s.failed_reopens_while_open, 1);
        assert_eq!(s.skipped_bits, n as u64);
        assert_eq!(s.unopened_channel_bits, 5);
    }
}

#[test]
fn destruction_and_dormancy_close_the_actor_and_only_once() {
    let mut rig = Rig::default();
    let a = actor(3);
    let b = actor(5);
    let mut replacement = b.open(None, &b.properties(&[(0, vec![true])]));
    replacement.close = Some(7);
    rig.packet(&packet(&[
        a.open(None, &[]),
        Bunch::close(7, 1),
        Bunch::close(7, 1),
        a.update([true; 5]),
        a.open(None, &[]),
        replacement,
        a.destroy(),
    ]));
    assert_eq!(
        rig.trace.names,
        ["open", "dormant", "open", "open", "block", "field", "close"]
    );
    assert_eq!(
        rig.trace.closes,
        [(7, NetGuid(3), true), (7, NetGuid(5), false)]
    );
    assert_eq!(rig.trace.blocks[0].0.actor_net_guid, NetGuid(5));
    let stats = rig.reader.stats();
    assert_eq!(stats.bunches_on_unopened_channel, 1);
    assert_eq!(stats.unopened_channel_bits, 5);
    assert_eq!(stats.channel_reopens_while_open, 1);
    assert_eq!(stats.actor_closes, 2);
}

fn exports(payload: BitBuf) -> Bunch {
    let mut b = Bunch::new(7, payload);
    b.package_map = true;
    b
}

#[test]
fn nested_exports_register_outers_first_and_inline_changes_are_event_local() {
    let outer = Guid::new(23, 0, "Outer").export(Some(10));
    let child = Guid::new(3, 23, "Original").export_nested(Some(42), Some(&outer));
    let mut bits = BitBuf::new();
    bits.bit(false).i32(1).bytes(&child).extend_bits(&[true; 7]);
    let a = actor(3);
    let mut rig = Rig::default();
    let data = packet(&[
        exports(bits),
        a.open(None, &a.properties(&[(1, vec![true])])),
        Bunch::exports(7, &[Guid::new(3, 0, "Updated")]),
        a.update(a.properties(&[(2, vec![true])])),
    ]);
    let mut snapshots = vec![];
    let mut sink = |event: BlockEvent<'_>, registry: &Registry| {
        if let BlockEvent::Field { handle, .. } = event {
            let entry = registry.guid_entry(3).unwrap();
            snapshots.push((handle, entry.path.to_owned(), entry.outer_net_guid));
            assert_eq!(registry.get_path_by_guid(23), Some("Outer"));
        }
        Ok::<_, ()>(BlockDecision::Continue)
    };
    rig.reader
        .process_packet(&data, 38, &mut rig.registry, &mut sink)
        .unwrap();
    assert_eq!(
        snapshots,
        [
            (1, "Original".into(), Some(23)),
            (2, "Updated".into(), None)
        ]
    );
    let s = rig.reader.stats();
    assert_eq!(s.exported_guids, 2);
    assert_eq!(s.package_map_exports, 2);
    assert_eq!(s.framing_residuals.package_map_tails, 1);
    assert_eq!(s.framing_residuals.package_map_tail_bits, 7);
    assert_eq!(s.skipped_bits, 0);
}

#[test]
fn the_default_guid_can_carry_an_inline_path_outside_a_package_map() {
    let mut rig = Rig::default();
    let mut body = BitBuf::new();
    body.bytes(&Guid::new(1, 0, "Default__Actor").export(Some(123)));
    let mut open = Bunch::new(123, body);
    open.open = true;
    rig.send(open);
    assert_eq!(rig.trace.opens[0].actor_net_guid, NetGuid(1));
    assert_eq!(rig.registry.get_path_by_guid(1), Some("Default__Actor"));
    assert_eq!(rig.reader.stats().exported_guids, 0);
}

#[test]
fn registry_refusal_latches_first_error_through_the_packet_only() {
    let a = actor(3);
    let mut rig = Rig::default();
    rig.registry = Registry::with_limits(SchemaLimits::default().with_max_guids(1));
    let data = packet(&[
        Bunch::exports(7, &[Guid::new(3, 0, "First"), Guid::new(4, 0, "Refused")]),
        Bunch::exports(7, &[Guid::new(3, 0, "AfterRefusal")]),
        a.open(None, &[]),
    ]);
    let error = rig
        .reader
        .process_packet(&data, 19, &mut rig.registry, &mut rig.trace)
        .unwrap_err();
    let ReadError::Replay(Fault::Frame(cause)) = error else {
        panic!("wrong error")
    };
    assert!(matches!(
        cause.downcast_ref::<FrameError>(),
        Some(FrameError::Schema(SchemaError::ResourceLimit {
            requested: 2,
            limit: 1,
            ..
        }))
    ));
    assert_eq!(rig.registry.get_path_by_guid(3), Some("First"));
    assert_eq!(rig.registry.get_path_by_guid(4), None);
    assert_eq!(rig.trace.names, ["open"]);
    assert_eq!(rig.reader.stats().exported_guids, 3);
    rig.send(Bunch::exports(7, &[Guid::new(3, 0, "NextPacket")]));
    assert_eq!(rig.registry.get_path_by_guid(3), Some("NextPacket"));
}

#[test]
fn invalid_export_counts_and_incomplete_preambles_are_bunch_failures() {
    let mut rig = Rig::default();
    let mut charged = 0;
    for count in [-1, MAX_GUID_COUNT as i32 + 1, i32::MIN] {
        let mut body = BitBuf::new();
        body.bit(false).i32(count);
        charged += body.len() as u64;
        rig.send(exports(body));
    }
    let mut body = BitBuf::new();
    body.bit(false)
        .i32(2)
        .bytes(&Guid::new(3, 0, "ValidPrefix").export(None))
        .bit(true);
    charged += body.len() as u64;
    rig.send(exports(body));
    rig.send(exports(vec![]));
    let mut empty = Bunch::new(7, []);
    empty.must_map = true;
    rig.send(empty.clone());
    empty.payload.u16(2).int_packed(1234).bit(false);
    charged += empty.payload.len() as u64;
    rig.send(empty);
    let mut invalid = Bunch::new(7, [false; 8]);
    invalid.open = true;
    rig.send(invalid);
    charged += 8;
    let s = rig.reader.stats();
    assert_eq!(s.bunch_header_failures, 8);
    assert_eq!(s.malformed_packets, 0);
    assert_eq!(s.package_map_exports, 0);
    assert_eq!(s.must_be_mapped_guids, 1);
    assert_eq!(s.exported_guids, 1);
    assert_eq!(rig.registry.get_path_by_guid(3), Some("ValidPrefix"));
    assert_eq!(s.skipped_bits, charged);
}

#[test]
fn guid_count_and_inline_path_limits_are_inclusive() {
    let mut rig = Rig::default();
    let mut body = BitBuf::new();
    body.bit(false).u32(MAX_GUID_COUNT);
    for _ in 0..MAX_GUID_COUNT {
        body.int_packed(0);
    }
    rig.send(exports(body));
    for len in [4095, 4096] {
        rig.send(Bunch::exports(7, &[Guid::new(5, 0, "z".repeat(len))]));
    }
    let s = rig.reader.stats();
    assert_eq!(s.exported_guids, u64::from(MAX_GUID_COUNT) + 1);
    assert_eq!(s.package_map_exports, 2);
    assert_eq!(s.bunch_header_failures, 1);
    assert_eq!(rig.registry.get_path_by_guid(5).unwrap().len(), 4095);
    assert_eq!(s.partial_completed, 3);
}

#[test]
fn a_package_map_open_cannot_leave_a_previous_actor_live() {
    let mut rig = Rig::default();
    let a = actor(7);
    rig.send(a.open(None, &[]));
    let mut map = exports(vec![true; 17]);
    map.open = true;
    map.must_map = true;
    map.close = Some(1);
    rig.send(map);
    rig.send(a.update([true; 3]).requiring(&[0, u32::MAX]));
    rig.send(a.update([]).requiring(&[3]));
    assert_eq!(rig.trace.names, ["open"]);
    let s = rig.reader.stats();
    assert_eq!(s.framing_residuals.rep_layout_export_bits, 17);
    assert_eq!(s.rep_layout_export_bunches, 1);
    assert_eq!(s.failed_reopens_while_open, 1);
    assert_eq!(s.package_map_exports, 1);
    assert_eq!(s.must_be_mapped_guids, 3);
    assert_eq!(s.bunches_on_unopened_channel, 1);
    assert_eq!(s.unopened_channel_bits, 3);
    assert_eq!(s.bunch_header_failures, 0);
    assert_eq!(s.skipped_bits, 0);
}

#[test]
fn actor_admission_has_its_own_cap_and_destruction_releases_a_slot() {
    let mut rig = Rig::default();
    for id in 0..MAX_ACTIVE_CHANNELS as u32 {
        let mut b = Bunch::new(id, []);
        b.reliable = false;
        rig.send(b);
    }
    let new = Actor::new(BUILD, u32::MAX, 3);
    let b = fragment(u32::MAX, true, true, &[true; 3]);
    rig.send(b);
    rig.send(Bunch::close(0, 1));
    rig.send(new.open(None, &[]));
    assert!(rig.trace.opens.is_empty());
    rig.send(Bunch::close(0, 0));
    rig.send(new.open(None, &[]));
    assert_eq!(rig.trace.names, ["partial", "open"]);
    assert_eq!(rig.trace.partials[0].reason, "channel_state_limit");
    assert_eq!(rig.trace.partials[0].channel_sequence, 1);
    assert_eq!(rig.trace.partials[0].raw_bits, [7]);
    let s = rig.reader.stats();
    assert_eq!(s.channel_state_limit_failures, 2);
    assert_eq!(s.bunch_header_failures, 2);
    assert_eq!(s.partial_errors, 0);
    assert_eq!(s.partial_bunches, 1);
    assert_eq!(s.partial_fragments, 0);
    assert_eq!(s.skipped_bits, 11);
}

#[test]
fn a_refused_reopen_must_not_accidentally_close_the_old_actor() {
    for initial in [false, true] {
        let mut rig = Rig::default();
        let mut open = actor(3).open(None, &[]);
        open.reliable = false;
        rig.send(open);
        // The old actor consumes an actor slot but no reliable slot.
        // The last new channel here fills reliable state despite being
        // refused by the already full actor table.
        for n in 0..MAX_ACTIVE_CHANNELS as u32 {
            rig.send(Bunch::new(8 + n, []));
        }
        let mut denied = fragment(7, initial, true, &[true; 5]);
        denied.open = true;
        denied.close = Some(0);
        rig.send(denied);
        let s = rig.reader.stats();
        assert_eq!(s.channel_state_limit_failures, 2);
        assert_eq!(s.failed_reopens_while_open, u64::from(initial));
        assert_eq!(s.actor_closes, u64::from(!initial));
        assert_eq!(rig.trace.partials[0].reason, "channel_state_limit");
        assert_eq!(rig.trace.partials[0].close_reason, 0);
        assert_eq!(rig.trace.partials[0].bit_count, 5);
        if !initial {
            assert_eq!(rig.trace.closes, [(7, NetGuid(3), false)]);
        }
    }
}
