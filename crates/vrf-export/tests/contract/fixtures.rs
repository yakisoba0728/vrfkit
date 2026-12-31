#![forbid(unsafe_code)]

use vrf_export::*;

pub fn id(i: u32) -> CheckpointIdentity {
    CheckpointIdentity::new(i, "same-id")
}

pub fn field(i: u32) -> FieldRecord {
    FieldRecord {
        time_ms: i * 7 + 500,
        packet_id: i,
        channel_index: 12,
        actor_net_guid: 33,
        object_net_guid: (i % 2 == 0).then_some(0),
        group_path: if i % 2 == 0 { "Test.A" } else { "Test.B" }.into(),
        handle: u32::MAX - i,
        field_name: (i % 3 != 0).then(|| "Test\0Name".into()),
        compatible_checksum: (i % 2 == 0).then_some(0xfff0_0101),
        bit_count: if i % 3 == 2 { 16 } else { 0 },
        raw_bits: match i % 3 {
            0 => None,
            1 => Some(Default::default()),
            _ => Some(smallvec::smallvec![0x80, 0xff]),
        },
        value: match i % 5 {
            0 => FieldValue::None,
            1 => FieldValue::I64(i64::MIN + i64::from(i)),
            2 => FieldValue::F64(-0.125),
            3 => FieldValue::Bool(i % 2 == 0),
            _ => FieldValue::Str("a\0\u{03bb}".into()),
        },
    }
}

pub fn movement(i: u32) -> MovementRecord {
    MovementRecord {
        time_ms: i + 123,
        packet_id: i / 7,
        character_net_guid: i % 11 + 10,
        pos_x: i as f32 + 0.25,
        pos_y: -12.5,
        pos_z: f32::MIN_POSITIVE,
        yaw: 92.0,
        pitch: 359.875,
        vel_x: -0.0,
        vel_y: 6.5,
        vel_z: -9.25,
        timestamp: u32::MAX - i,
        movement_state: (255 - i % 16) as u8,
        move_type: (i % 2) as u8,
    }
}

pub fn actor(i: u32) -> ActorRecord {
    let opening = i % 2 == 0;
    ActorRecord {
        time_ms: i + 101,
        packet_id: i + 10,
        channel_index: i + 1,
        actor_net_guid: 456,
        event: if opening { "open" } else { "dormant" },
        class_path: opening.then(|| "Class".into()),
        archetype_path: opening.then(|| "Archetype".into()),
        spawn_x: opening.then_some(-1.0),
        spawn_y: opening.then_some(2.5),
        spawn_z: opening.then_some(3.0),
        spawn_pitch: opening.then_some(4.0),
        spawn_yaw: opening.then_some(5.0),
        spawn_roll: opening.then_some(6.25),
        spawn_vx: opening.then_some(7.0),
        spawn_vy: opening.then_some(-8.0),
        spawn_vz: opening.then_some(9.5),
    }
}

pub fn guid(i: u32) -> NetGuidRecord {
    NetGuidRecord {
        net_guid: 17 + i,
        path: format!("Object{}", i % 3).into(),
        outer_net_guid: (i != 0).then_some(16 + i),
    }
}

pub fn partial(i: u32) -> PartialRecord {
    PartialRecord {
        source: "main",
        checkpoint_id: None,
        payload_kind: "current_fragment",
        reason: "missing_initial",
        source_packet_id: i as i32,
        source_payload_bit_offset: -32 + i64::from(i),
        rejection_packet_id: (i != 0).then_some(i as i32 + 5),
        channel_index: 55,
        channel_sequence: -111,
        open: false,
        close: true,
        dormant: false,
        replication_paused: true,
        reliable: true,
        partial: true,
        partial_initial: false,
        partial_final: true,
        has_package_map_exports: false,
        has_must_be_mapped_guids: true,
        close_reason: 5,
        source_payload_bit_count: 11,
        bit_count: 11,
        raw_bits: vec![i as u8, 7],
    }
}

pub fn block(i: u32) -> CheckpointBlockRecord {
    CheckpointBlockRecord {
        checkpoint: id(i),
        block_index: i + 3,
        time_ms: 567,
        packet_id: 12,
        channel_index: 66,
        actor_net_guid: 25,
        object_net_guid: Some(0),
        class_net_guid: Some(6),
        outer_net_guid: (i == 0).then_some(8),
        has_rep_layout: true,
        is_actor: false,
        is_deleted: false,
        is_stably_named: true,
        delete_flags: 0x83,
        resolved_group_path: "Test.Group".into(),
        group_resolution_source: "replay_declared_group",
        group_declared: true,
        resolution_memo_hit: i != 0,
        function_count: 31,
        function_count_source: "rep_layout_not_applicable",
        actor_archetype_path: Some("a".into()),
        actor_archetype_outer_path: Some("ao".into()),
        actor_guid_path: Some("b".into()),
        class_guid_path: Some("c".into()),
        object_guid_path: Some("d".into()),
        object_outer_path: (i == 0).then(|| "do".into()),
        field_row_start: u64::from(u32::MAX) + 10,
        field_row_count: i,
    }
}

pub fn entry(i: u32) -> CheckpointGuidEntryRecord {
    CheckpointGuidEntryRecord {
        checkpoint: id(1),
        ordinal: i,
        net_guid: 120,
        outer_net_guid: 100,
        path_is_string: i == 0,
        literal_path: (i == 0).then(|| "0".to_string()),
        name_index: (i != 0).then_some(0),
        flags: 250,
    }
}

pub fn group(i: u32) -> CheckpointExportGroupRecord {
    CheckpointExportGroupRecord {
        checkpoint: id(1),
        ordinal: i,
        path_name_index: i + 300,
        group_path: "Test.Item".into(),
        declared_slots: i * 20,
    }
}

pub fn slot(i: u32) -> CheckpointExportFieldRecord {
    CheckpointExportFieldRecord {
        checkpoint: id(1),
        group_ordinal: 1,
        path_name_index: 301,
        slot: 3 + i,
        handle: 6 + i,
        compatible_checksum: 720,
        rendered_name: "10".to_string(),
        exported_flag: 2,
        fname_kind: if i == 0 { 0 } else { 13 },
        fname_base: (i == 0).then(|| "10".to_string()),
        fname_index: (i != 0).then_some(10),
        fname_number: (i == 0).then_some(-3),
    }
}
