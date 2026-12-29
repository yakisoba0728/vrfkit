#![forbid(unsafe_code)]

use crate::row;
use smallvec::SmallVec;
use std::sync::Arc;
use vrf_records::{
    ActorRecord, CheckpointActorRecord, CheckpointBlockRecord, CheckpointFieldRecord,
    CheckpointIdentity, CheckpointNetGuidRecord, EventRecord, FieldRecord, FieldValue,
    MovementProvenance, MovementRecord, MovementSource, MovementWire, NetGuidRecord, PartialRecord,
    UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME,
};

#[test]
fn one_typed_column_at_a_time_and_raw_payload_is_independent() {
    assert!(size_of::<FieldRecord>() <= 128);
    assert!(size_of::<FieldValue>() <= 32);
    for columns in [
        (None, None, None, None),
        (Some(i64::MIN), None, None, None),
        (None, Some(-0.0), None, None),
        (None, None, Some(false), None),
        (None, None, None, Some(String::new())),
        (None, None, None, Some("\u{2603}".into())),
    ] {
        let mut field = row("G", 3, "X", 42);
        field.value = FieldValue::from_columns(columns.clone());
        field.raw_bits = Some(SmallVec::new());
        assert_eq!(field.value_i64(), columns.0);
        assert_eq!(
            field.value_f64().map(f64::to_bits),
            columns.1.map(f64::to_bits)
        );
        assert_eq!(field.value_bool(), columns.2);
        assert_eq!(field.value_str(), columns.3.as_deref());
        assert_eq!(field.value.is_none(), columns == (None, None, None, None));
        assert_eq!(field.raw_bits.as_deref(), Some(&[][..]));
        let n = 2 + columns.3.as_deref().map_or(0, str::len);
        assert_eq!(field.variable_bytes(), n);
        field.raw_bits = None;
        field.bit_count = 513;
        assert_eq!(field.variable_bytes(), n);
        assert_eq!(field.raw_bits, None);
    }
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "more than one typed value column set")]
fn invalid_scalar_union_is_detected_in_debug_builds() {
    let _ = FieldValue::from_columns((Some(1), None, Some(false), None));
}

#[test]
fn unresolved_payload_marker_and_row_byte_charge_survive_detachment() {
    let mut field = row(
        "G",
        u32::MAX,
        UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME,
        0,
    );
    field.compatible_checksum = None;
    field.bit_count = 129;
    field.raw_bits = Some(SmallVec::from_slice(&[1; 17]));
    field.object_net_guid = Some(0);
    let charge = 18 + "__vrfkit_unresolved_class_net_cache_payload__".len();
    assert_eq!(field.variable_bytes(), charge);
    let retained = field.clone();
    assert!(Arc::ptr_eq(&field.group_path, &retained.group_path));
    field.field_name = None;
    assert_eq!(field.variable_bytes(), 18);
    assert_eq!(retained.handle, field.handle);
    assert_eq!(
        retained.field_name.as_deref(),
        Some("__vrfkit_unresolved_class_net_cache_payload__")
    );
    assert_eq!(retained.object_net_guid, Some(0));
    assert_eq!(retained.compatible_checksum, None);
}

#[test]
fn checkpoint_wrappers_share_identity_and_keep_empty_block_ranges() {
    let id = CheckpointIdentity::new(2, "repeated");
    assert_ne!(id, CheckpointIdentity::new(3, "repeated"));
    let name: Arc<str> = "Entry".into();
    let actor = CheckpointActorRecord {
        checkpoint: id.clone(),
        actor: ActorRecord {
            event: "open",
            class_path: Some(name.clone()),
            archetype_path: Some(name.clone()),
            ..Default::default()
        },
    };
    assert_eq!(actor.actor.variable_bytes(), 10);
    assert_eq!(actor.actor.spawn_x, None);
    let mapping = CheckpointNetGuidRecord {
        checkpoint: id.clone(),
        net_guid: NetGuidRecord {
            net_guid: 7,
            path: name.clone(),
            outer_net_guid: None,
        },
    };
    let field = CheckpointFieldRecord {
        checkpoint: id.clone(),
        field: row("S.Entry", 3, "State", 0),
    };
    let block = CheckpointBlockRecord {
        checkpoint: id.clone(),
        block_index: 0,
        time_ms: field.field.time_ms,
        packet_id: field.field.packet_id,
        channel_index: field.field.channel_index,
        actor_net_guid: field.field.actor_net_guid,
        object_net_guid: Some(0),
        class_net_guid: None,
        outer_net_guid: Some(0),
        has_rep_layout: false,
        is_actor: false,
        is_deleted: true,
        is_stably_named: false,
        delete_flags: u8::MAX,
        resolved_group_path: name,
        group_resolution_source: "deleted",
        group_declared: false,
        resolution_memo_hit: false,
        function_count: 0,
        function_count_source: "unresolved_class_net_cache",
        actor_archetype_path: None,
        actor_archetype_outer_path: None,
        actor_guid_path: None,
        class_guid_path: None,
        object_guid_path: Some(mapping.net_guid.path.clone()),
        object_outer_path: None,
        field_row_start: u64::from(u32::MAX) + 1,
        field_row_count: 0,
    };
    assert_eq!(block.field_row_count, 0);
    assert_eq!(block.field_row_start, 1u64 << 32);
    assert_ne!(block.object_net_guid, block.class_net_guid);
    for identity in [
        mapping.checkpoint,
        actor.checkpoint,
        field.checkpoint,
        block.checkpoint,
    ] {
        assert!(Arc::ptr_eq(&identity.checkpoint_id, &id.checkpoint_id));
        assert_eq!(identity.checkpoint_index, 2);
    }
}

#[test]
fn movement_clock_provenance_and_wire_values_remain_separate() {
    let movement = MovementRecord {
        time_ms: 250,
        packet_id: 9,
        character_net_guid: 4,
        pos_x: 1.0,
        pos_y: -1.0,
        pos_z: 2.5,
        yaw: 270.0,
        pitch: 359.5,
        vel_x: 0.0,
        vel_y: 0.0,
        vel_z: 0.0,
        timestamp: u32::MAX,
        movement_state: u8::MAX,
        move_type: 0,
    };
    let source = MovementSource {
        initial_packet_id: 8,
        completion_packet_id: movement.packet_id,
        channel_index: 12,
        actor_net_guid: 7,
        object_net_guid: Some(0),
        bunch_index: u64::MAX,
        block_index: 5,
        rpc_index: 6,
        rpc_handle: 7,
    };
    let evidence = MovementProvenance {
        source: Some(source),
        array_ordinal: 0,
        update_ordinal: 1,
        update_index: 400,
        component_ordinal: 2,
        move_index: 257,
    };
    let wire = MovementWire {
        rotation_input: 0x6655_4433_2211,
        rotation_yaw_multiplier: 9,
        unused_byte: 10,
        optional_byte: Some(0),
        flag48: true,
        ..MovementWire::default()
    };
    assert_eq!(wire.rotation_input_bytes(), [17, 34, 51, 68, 85, 102]);
    assert_eq!(wire.rotation_input_words(), [0x2211, 0x4433, 0x6655]);
    assert_ne!(evidence.update_ordinal, evidence.update_index);
    assert_ne!(movement.time_ms, movement.timestamp);
    assert_eq!(
        evidence.source.unwrap().completion_packet_id,
        movement.packet_id
    );
    assert_eq!(wire.variant1_flag, None);
}

#[test]
fn event_and_partial_rows_preserve_signed_coordinates_and_nullability() {
    let event = EventRecord {
        id: "event".into(),
        group: "unclassified".into(),
        metadata: String::new(),
        time1: 100,
        time2: 120,
        payload_size: 2,
        raw_payload: vec![3, 4],
        word0: None,
        word1: None,
        payload_tag: None,
        payload_name: None,
        payload_seconds: None,
    };
    assert_eq!(event.payload_size, event.raw_payload.len() as i32);
    assert_eq!(event.payload_name, None);
    let partial = PartialRecord {
        source: "main",
        checkpoint_id: None,
        payload_kind: "accumulated_payload",
        reason: "incomplete",
        source_packet_id: -1,
        source_payload_bit_offset: i64::MAX,
        rejection_packet_id: None,
        channel_index: 4095,
        channel_sequence: i32::MIN,
        open: false,
        close: false,
        dormant: false,
        replication_paused: false,
        reliable: true,
        partial: true,
        partial_initial: true,
        partial_final: false,
        has_package_map_exports: true,
        has_must_be_mapped_guids: true,
        close_reason: u8::MAX,
        source_payload_bit_count: 8,
        bit_count: 9,
        raw_bits: vec![0xab, 1],
    };
    assert_eq!(partial.bit_count.div_ceil(8), partial.raw_bits.len() as u64);
    assert_eq!(partial.rejection_packet_id, None);
    assert_eq!(partial.source_packet_id, -1);
}
