//! Synthetic packet/lifecycle evidence, independent of the timeline storage.

use super::*;
use crate::{FieldValue, MovementSource};

const STATE: u32 = 12;
const BODY: u32 = 51;

fn packed(mut value: u32) -> Vec<u8> {
    let mut raw = Vec::new();
    loop {
        let part = ((value & 0x7f) as u8) << 1;
        value >>= 7;
        raw.push(part | u8::from(value != 0));
        if value == 0 {
            return raw;
        }
    }
}

fn declaration(packet: u32, state: u32, body: u32) -> FieldRecord {
    let raw = packed(body);
    FieldRecord {
        time_ms: 1000 - packet,
        packet_id: packet,
        channel_index: state,
        actor_net_guid: state,
        object_net_guid: None,
        group_path: BOMB_PLAYER_STATE.into(),
        handle: 14,
        field_name: Some("SpawnedCharacter".into()),
        compatible_checksum: Some(1_413_303_948),
        bit_count: raw.len() as u32 * 8,
        raw_bits: Some(raw.into()),
        value: FieldValue::I64(i64::from(body)),
    }
}

fn actor(packet: u32, guid: u32, channel: u32, event: &'static str) -> ActorRecord {
    ActorRecord {
        packet_id: packet,
        time_ms: 1000 - packet,
        actor_net_guid: guid,
        channel_index: channel,
        event,
        ..ActorRecord::default()
    }
}

fn known() -> MainIdentityTimeline {
    let mut timeline = MainIdentityTimeline::new();
    timeline
        .observe_packet(
            1,
            &[actor(1, STATE, STATE, "open"), actor(1, BODY, BODY, "open")],
            &[declaration(1, STATE, BODY)],
        )
        .unwrap();
    timeline
}

/// The outcome with its exact unresolved reason: the reasons are the contract.
fn status(timeline: &MainIdentityTimeline, guid: u32, packet: u32) -> &'static str {
    match timeline.resolve_before_packet(ActorReference { net_guid: guid }, packet) {
        IdentityResolution::Null => "null",
        IdentityResolution::Unresolved(reason) => match reason {
            IdentityUnresolved::NoReference => "no reference",
            IdentityUnresolved::UnobservedPacket => "unobserved",
            IdentityUnresolved::InvalidTimeline => "invalid",
            IdentityUnresolved::Lifecycle => "lifecycle",
            IdentityUnresolved::PreviousLifetime => "previous lifetime",
            IdentityUnresolved::ConcurrentChange => "concurrent",
        },
        IdentityResolution::Ambiguous { .. } => "ambiguous",
        IdentityResolution::Resolved(_) => "resolved",
    }
}

fn movement(packet: u32) -> MovementRecord {
    MovementRecord {
        time_ms: 250,
        packet_id: packet,
        character_net_guid: BODY,
        pos_x: 1.0,
        pos_y: 2.0,
        pos_z: 3.0,
        yaw: 4.0,
        pitch: 5.0,
        vel_x: 6.0,
        vel_y: 7.0,
        vel_z: 8.0,
        timestamp: 9,
        movement_state: 0,
        move_type: 1,
    }
}

fn provenance(initial: u32, completion: u32) -> MovementProvenance {
    MovementProvenance {
        source: Some(MovementSource {
            initial_packet_id: initial,
            completion_packet_id: completion,
            channel_index: 73,
            actor_net_guid: 999,
            object_net_guid: None,
            bunch_index: 3,
            block_index: 0,
            rpc_index: 1,
            rpc_handle: 4,
        }),
        array_ordinal: 0,
        update_ordinal: 0,
        update_index: 2,
        component_ordinal: 0,
        move_index: 1,
    }
}

fn batch<'a>(
    movement: &'a [MovementRecord],
    provenance: &'a [MovementProvenance],
) -> ReplayRecords<'a> {
    ReplayRecords {
        fields: &[],
        actors: &[],
        movement,
        movement_provenance: provenance,
        movement_wire: None,
        wire_values: None,
        partials: &[],
    }
}

#[test]
fn body_projection_preserves_complete_borrowed_evidence_and_null() {
    for value in [0, 51, 128, 65_535, u32::MAX] {
        let field = declaration(1, STATE, value);
        let observed = spawned_character_observation(&field).unwrap().unwrap();
        assert_eq!(observed.character.net_guid, value);
        assert_eq!(observed.player_state_net_guid, STATE);
        assert!(std::ptr::eq(observed.source, &field));
        assert_eq!(observed.source.raw_bits.as_deref().unwrap(), packed(value));
    }
    let mut swift = declaration(1, STATE, BODY);
    swift.group_path = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C".into();
    assert!(spawned_character_observation(&swift).unwrap().is_some());
    for name in ["Owner", "PossessedCharacter", "PlayerState"] {
        swift.field_name = Some(name.into());
        assert!(spawned_character_observation(&swift).unwrap().is_none());
    }
}

#[test]
fn identity_and_overlay_mutations_are_rejected_without_changing_raw() {
    let original = declaration(1, STATE, BODY);
    let mut variants = Vec::new();
    let mut row = original.clone();
    row.group_path = "/Game/Other.Other_C".into();
    variants.push(row);
    let mut row = original.clone();
    row.object_net_guid = Some(0);
    variants.push(row);
    let mut row = original.clone();
    row.actor_net_guid = 0;
    variants.push(row);
    let mut row = original.clone();
    row.compatible_checksum = None;
    variants.push(row);
    let mut row = original.clone();
    row.compatible_checksum = Some(17);
    variants.push(row);
    for row in variants {
        assert_eq!(
            spawned_character_observation(&row).unwrap_err(),
            IdentityError::FieldIdentity
        );
        assert_eq!(row.raw_bits, original.raw_bits);
    }
    for value in [None, Some(-1), Some(i64::from(u32::MAX) + 1)] {
        let mut row = original.clone();
        row.value = value.map_or(FieldValue::None, FieldValue::I64);
        assert_eq!(
            spawned_character_observation(&row).unwrap_err(),
            IdentityError::FieldValue
        );
    }
    let mut row = original.clone();
    row.value = FieldValue::Bool(false);
    assert_eq!(
        spawned_character_observation(&row).unwrap_err(),
        IdentityError::FieldValue
    );
    row.value = FieldValue::None;
    row.value = FieldValue::F64(51.0);
    assert_eq!(
        spawned_character_observation(&row).unwrap_err(),
        IdentityError::FieldValue
    );
    row.value = FieldValue::None;
    row.value = FieldValue::Str("51".into());
    assert_eq!(
        spawned_character_observation(&row).unwrap_err(),
        IdentityError::FieldValue
    );
}

#[test]
fn packed_guid_negative_controls_require_exact_value_width_and_termination() {
    for raw in [
        vec![],
        vec![0],
        vec![102, 0],
        vec![103],
        vec![103, 0], // Same GUID in a non-minimal two-group encoding.
        vec![103, 1, 1, 1, 0],
        vec![255; 5],
        vec![255, 255, 255, 255, 32],
    ] {
        let mut row = declaration(1, STATE, BODY);
        row.bit_count = raw.len() as u32 * 8;
        row.raw_bits = Some(raw.clone().into());
        assert_eq!(
            spawned_character_observation(&row).unwrap_err(),
            IdentityError::FieldRawValue
        );
        assert_eq!(row.raw_bits.as_deref().unwrap(), raw);
    }
    for width in [0, 7, 9, 16] {
        let mut row = declaration(1, STATE, BODY);
        row.bit_count = width;
        assert_eq!(
            spawned_character_observation(&row).unwrap_err(),
            IdentityError::FieldRawValue
        );
    }
    let mut row = declaration(1, STATE, BODY);
    row.raw_bits = None;
    assert_eq!(
        spawned_character_observation(&row).unwrap_err(),
        IdentityError::FieldRawValue
    );
}

#[test]
fn later_evidence_never_backfills_earlier_or_same_packet_boundaries() {
    let mut timeline = MainIdentityTimeline::new();
    timeline
        .observe_packet(
            1,
            &[actor(1, STATE, STATE, "open"), actor(1, BODY, BODY, "open")],
            &[],
        )
        .unwrap();
    assert_eq!(status(&timeline, BODY, 2), "no reference");
    timeline
        .observe_packet(2, &[], &[declaration(2, STATE, BODY)])
        .unwrap();
    assert_eq!(status(&timeline, BODY, 1), "no reference");
    assert_eq!(status(&timeline, BODY, 2), "no reference");
    assert_eq!(status(&timeline, BODY, 3), "resolved");
    assert_eq!(status(&timeline, BODY, 4), "unobserved");
    assert_eq!(status(&timeline, 0, 4), "null");
    let IdentityResolution::Resolved(body) =
        timeline.resolve_before_packet(ActorReference { net_guid: BODY }, 3)
    else {
        panic!()
    };
    assert_eq!(body.declaration.time_ms, 998); // Timestamp regressed; packet order wins.
    assert_eq!(body.declaration.packet_id, 2);
    assert_eq!(body.character_open.packet_id, 1);
    assert_eq!(body.player_state_net_guid, STATE);
}

#[test]
fn timeline_owns_reused_callback_buffers_and_requires_observed_lifetimes() {
    let mut timeline = MainIdentityTimeline::new();
    let mut field = declaration(1, STATE, BODY);
    timeline
        .observe_packet(1, &[], std::slice::from_ref(&field))
        .unwrap();
    assert_eq!(status(&timeline, BODY, 2), "lifecycle");
    field.raw_bits.as_mut().unwrap()[0] = 0;
    field.value = FieldValue::I64(0);
    timeline
        .observe_packet(
            2,
            &[actor(2, STATE, STATE, "open"), actor(2, BODY, BODY, "open")],
            &[],
        )
        .unwrap();
    assert_eq!(status(&timeline, BODY, 3), "previous lifetime"); // State lifetime starts after the write.
    timeline
        .observe_packet(3, &[], &[declaration(3, STATE, BODY)])
        .unwrap();
    assert_eq!(status(&timeline, BODY, 4), "resolved");
}

#[test]
fn null_then_reconnect_keeps_historical_relation_without_current_backfill() {
    let mut timeline = known();
    timeline
        .observe_packet(2, &[], &[declaration(2, STATE, 0)])
        .unwrap();
    assert_eq!(status(&timeline, BODY, 2), "resolved");
    assert_eq!(status(&timeline, BODY, 3), "no reference");
    timeline
        .observe_packet(3, &[actor(3, 75, 75, "open")], &[declaration(3, STATE, 75)])
        .unwrap();
    assert_eq!(status(&timeline, BODY, 4), "no reference");
    assert_eq!(status(&timeline, 75, 4), "resolved");
    assert_eq!(status(&timeline, 75, 2), "no reference");
    assert_eq!(status(&timeline, BODY, 2), "resolved");
}

#[test]
fn conflicting_states_are_explicit_and_preserve_both_source_declarations() {
    let mut timeline = known();
    timeline
        .observe_packet(2, &[actor(2, 19, 19, "open")], &[declaration(2, 19, BODY)])
        .unwrap();
    let IdentityResolution::Ambiguous { declarations } =
        timeline.resolve_before_packet(ActorReference { net_guid: BODY }, 3)
    else {
        panic!()
    };
    assert_eq!(
        declarations
            .iter()
            .map(|row| (row.actor_net_guid, row.packet_id))
            .collect::<Vec<_>>(),
        [(STATE, 1), (19, 2)]
    );
    assert_eq!(status(&timeline, BODY, 2), "resolved");
    timeline
        .observe_packet(3, &[actor(3, 19, 19, "close")], &[])
        .unwrap();
    assert_eq!(status(&timeline, BODY, 4), "resolved");
}

#[test]
fn ambiguity_orders_live_states_and_excludes_earlier_ended_or_retired_writes() {
    let mut timeline = known();
    let states = [19, 7, 30, 40];
    let opens = states.map(|g| actor(2, g, g, "open"));
    let writes = states.map(|s| declaration(2, s, BODY));
    timeline.observe_packet(2, &opens, &writes).unwrap();
    assert_eq!(status(&timeline, BODY, 2), "resolved");
    let order = |timeline: &MainIdentityTimeline, packet| {
        let IdentityResolution::Ambiguous { declarations } =
            timeline.resolve_before_packet(ActorReference { net_guid: BODY }, packet)
        else {
            panic!()
        };
        declarations
            .iter()
            .map(|row| (row.actor_net_guid, row.packet_id))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        order(&timeline, 3),
        [(7, 2), (STATE, 1), (19, 2), (30, 2), (40, 2)]
    );
    let closes = [30, 40].map(|g| actor(3, g, g, "close"));
    timeline.observe_packet(3, &closes, &[]).unwrap();
    timeline
        .observe_packet(4, &[actor(4, 40, 40, "open")], &[])
        .unwrap();
    assert_eq!(order(&timeline, 5), [(7, 2), (STATE, 1), (19, 2)]);
    assert_eq!(status(&timeline, BODY, 2), "resolved");
}

#[test]
fn dormancy_and_dormant_channel_reuse_do_not_destroy_identity() {
    let mut timeline = known();
    timeline
        .observe_packet(2, &[actor(2, BODY, BODY, "dormant")], &[])
        .unwrap();
    timeline
        .observe_packet(3, &[actor(3, 99, BODY, "open")], &[])
        .unwrap();
    assert_eq!(status(&timeline, BODY, 4), "resolved");
    timeline
        .observe_packet(4, &[actor(4, BODY, 72, "open")], &[])
        .unwrap();
    assert_eq!(status(&timeline, BODY, 5), "resolved");
    let IdentityResolution::Resolved(body) =
        timeline.resolve_before_packet(ActorReference { net_guid: BODY }, 5)
    else {
        panic!()
    };
    assert_eq!(body.character_open.packet_id, 1);
}

#[test]
fn close_and_active_channel_replacement_retire_lifetimes() {
    for event in [actor(2, BODY, BODY, "close"), actor(2, 99, BODY, "open")] {
        let mut timeline = known();
        timeline.observe_packet(2, &[event], &[]).unwrap();
        assert_eq!(status(&timeline, BODY, 2), "resolved");
        assert_eq!(status(&timeline, BODY, 3), "lifecycle");
        timeline
            .observe_packet(3, &[actor(3, BODY, 72, "open")], &[])
            .unwrap();
        assert_eq!(status(&timeline, BODY, 4), "previous lifetime");
        timeline
            .observe_packet(4, &[], &[declaration(4, STATE, BODY)])
            .unwrap();
        assert_eq!(status(&timeline, BODY, 5), "resolved");
    }
}

#[test]
fn same_packet_close_reopen_and_unknown_earlier_close_cannot_reuse_a_reference() {
    let mut timeline = known();
    timeline
        .observe_packet(
            2,
            &[actor(2, BODY, BODY, "close"), actor(2, BODY, BODY, "open")],
            &[declaration(2, STATE, BODY)],
        )
        .unwrap();
    assert_eq!(status(&timeline, BODY, 3), "previous lifetime");
    timeline
        .observe_packet(3, &[], &[declaration(3, STATE, BODY)])
        .unwrap();
    assert_eq!(status(&timeline, BODY, 4), "resolved");
    let mut timeline = MainIdentityTimeline::new();
    timeline
        .observe_packet(
            1,
            &[actor(1, STATE, STATE, "open")],
            &[declaration(1, STATE, BODY)],
        )
        .unwrap();
    timeline
        .observe_packet(2, &[actor(2, BODY, BODY, "close")], &[])
        .unwrap();
    timeline
        .observe_packet(3, &[actor(3, BODY, BODY, "open")], &[])
        .unwrap();
    assert_eq!(status(&timeline, BODY, 4), "previous lifetime");
}

#[test]
fn repeated_open_without_dormancy_is_unresolved_on_same_or_other_channel() {
    for channel in [BODY, 99] {
        let mut timeline = known();
        timeline
            .observe_packet(2, &[actor(2, BODY, channel, "open")], &[])
            .unwrap();
        assert_eq!(status(&timeline, BODY, 2), "resolved");
        assert_eq!(status(&timeline, BODY, 3), "lifecycle");
    }
}

#[test]
fn closed_player_state_declaration_is_a_lifecycle_absence_not_no_reference() {
    let mut timeline = known();
    timeline
        .observe_packet(2, &[actor(2, STATE, STATE, "close")], &[])
        .unwrap();
    assert_eq!(status(&timeline, BODY, 2), "resolved");
    // The declaration exists; only the PlayerState lifetime holding it ended.
    assert_eq!(status(&timeline, BODY, 3), "lifecycle");
    // A body nobody declared is still no reference beside it.
    assert_eq!(status(&timeline, 75, 3), "no reference");
}

#[test]
fn a_closed_actor_leaves_no_stale_channel_to_end_its_next_lifetime() {
    let mut timeline = known();
    timeline
        .observe_packet(2, &[actor(2, BODY, BODY, "close")], &[])
        .unwrap();
    timeline
        .observe_packet(
            3,
            &[actor(3, BODY, 72, "open")],
            &[declaration(3, STATE, BODY)],
        )
        .unwrap();
    assert_eq!(status(&timeline, BODY, 4), "resolved");
    // Another actor opening on the closed lifetime's old channel must not
    // close the reopened body on channel 72.
    timeline
        .observe_packet(4, &[actor(4, 99, BODY, "open")], &[])
        .unwrap();
    assert_eq!(status(&timeline, BODY, 5), "resolved");
}

#[test]
fn conflicting_opens_close_every_channel_before_a_fresh_lifetime() {
    let mut timeline = known();
    timeline
        .observe_packet(2, &[actor(2, BODY, BODY, "dormant")], &[])
        .unwrap();
    timeline
        .observe_packet(
            3,
            &[actor(3, BODY, 72, "open"), actor(3, BODY, 74, "open")],
            &[],
        )
        .unwrap();
    assert_eq!(status(&timeline, BODY, 4), "lifecycle");
    timeline
        .observe_packet(4, &[actor(4, BODY, 72, "close")], &[])
        .unwrap();
    timeline
        .observe_packet(
            5,
            &[actor(5, BODY, 73, "open")],
            &[declaration(5, STATE, BODY)],
        )
        .unwrap();
    assert_eq!(status(&timeline, BODY, 6), "resolved");
    timeline
        .observe_packet(
            6,
            &[actor(6, 99, 72, "open"), actor(6, 98, 74, "open")],
            &[],
        )
        .unwrap();
    assert_eq!(status(&timeline, BODY, 7), "resolved");
    let IdentityResolution::Resolved(body) =
        timeline.resolve_before_packet(ActorReference { net_guid: BODY }, 7)
    else {
        panic!()
    };
    assert_eq!(body.character_open.packet_id, 5);
}

#[test]
fn malformed_observation_poisoning_prevents_stale_resolution_after_ignored_errors() {
    for bad in [
        IdentityError::FieldRawValue,
        IdentityError::PacketMismatch,
        IdentityError::ActorLifecycle,
        IdentityError::PacketOrder,
    ] {
        let mut timeline = known();
        let result = match bad {
            IdentityError::FieldRawValue => {
                let mut row = declaration(2, STATE, 0);
                row.raw_bits = Some(vec![102].into());
                timeline.observe_packet(2, &[], &[row])
            }
            IdentityError::PacketMismatch => {
                timeline.observe_packet(2, &[], &[declaration(3, STATE, 0)])
            }
            IdentityError::ActorLifecycle => {
                timeline.observe_packet(2, &[actor(2, BODY, BODY, "mystery")], &[])
            }
            IdentityError::PacketOrder => timeline.observe_packet(1, &[], &[]),
            _ => unreachable!(),
        };
        assert_eq!(result.unwrap_err(), bad);
        assert!(matches!(
            timeline.resolve_before_packet(ActorReference { net_guid: BODY }, 2),
            IdentityResolution::Unresolved(IdentityUnresolved::InvalidTimeline)
        ));
        assert_eq!(
            timeline.observe_packet(3, &[], &[]).unwrap_err(),
            IdentityError::InvalidTimeline
        );
    }
}

#[test]
fn movement_joins_exact_aligned_source_without_controller_or_timestamp_guess() {
    let mut timeline = known();
    let moves = [movement(2)];
    let provenance = [provenance(2, 2)];
    let records = batch(&moves, &provenance);
    timeline.observe_records(&records).unwrap();
    let linked = timeline.movement_identity(&records, 0).unwrap();
    assert!(std::ptr::eq(linked.movement, &moves[0]));
    assert!(std::ptr::eq(linked.provenance, &provenance[0]));
    assert_eq!(linked.provenance.source.unwrap().actor_net_guid, 999);
    let IdentityResolution::Resolved(body) = linked.identity else {
        panic!()
    };
    assert_eq!(
        (body.character_net_guid, body.player_state_net_guid),
        (BODY, STATE)
    );
}

#[test]
fn movement_same_packet_or_partial_interval_changes_remain_unresolved() {
    for initial in [2, 3] {
        let mut timeline = known();
        timeline.observe_packet(2, &[], &[]).unwrap();
        let moves = [movement(3)];
        let provenance = [provenance(initial, 3)];
        let fields = [declaration(3, STATE, 0)];
        let records = ReplayRecords {
            fields: &fields,
            ..batch(&moves, &provenance)
        };
        timeline.observe_records(&records).unwrap();
        assert!(matches!(
            timeline.movement_identity(&records, 0).unwrap().identity,
            IdentityResolution::Unresolved(IdentityUnresolved::ConcurrentChange)
        ));
    }
    let mut timeline = known();
    timeline
        .observe_packet(2, &[actor(2, BODY, BODY, "close")], &[])
        .unwrap();
    let moves = [movement(3)];
    let provenance = [provenance(2, 3)];
    let records = batch(&moves, &provenance);
    timeline.observe_records(&records).unwrap();
    assert!(matches!(
        timeline.movement_identity(&records, 0).unwrap().identity,
        IdentityResolution::Unresolved(IdentityUnresolved::ConcurrentChange)
    ));
}

#[test]
fn movement_missing_misaligned_or_impossible_source_is_an_error() {
    let mut timeline = known();
    let moves = [movement(2)];
    let source = [provenance(2, 2)];
    let records = batch(&moves, &source);
    timeline.observe_records(&records).unwrap();
    assert_eq!(
        timeline.movement_identity(&records, 1).unwrap_err(),
        IdentityError::MovementProvenance
    );
    assert_eq!(
        timeline
            .movement_identity(&batch(&moves, &[]), 0)
            .unwrap_err(),
        IdentityError::MovementProvenance
    );
    for bad in [
        MovementProvenance {
            source: None,
            ..source[0]
        },
        provenance(3, 2),
        provenance(1, 1),
    ] {
        assert_eq!(
            timeline
                .movement_identity(&batch(&moves, &[bad]), 0)
                .unwrap_err(),
            IdentityError::MovementProvenance
        );
    }
    timeline.observe_packet(3, &[], &[]).unwrap();
    assert_eq!(
        timeline.movement_identity(&records, 0).unwrap_err(),
        IdentityError::MovementProvenance
    );
}

#[test]
fn a_wake_with_a_different_class_invalidates_an_existing_body() {
    let mut timeline = MainIdentityTimeline::new();
    let mut character = actor(1, BODY, BODY, "open");
    character.class_path = Some("/Game/Characters/First.First_C".into());
    timeline
        .observe_packet(
            1,
            &[actor(1, STATE, STATE, "open"), character],
            &[declaration(1, STATE, BODY)],
        )
        .unwrap();
    timeline
        .observe_packet(2, &[actor(2, BODY, BODY, "dormant")], &[])
        .unwrap();
    let mut wake = actor(3, BODY, 72, "open");
    wake.class_path = Some("/Game/Characters/Other.Other_C".into());
    timeline.observe_packet(3, &[wake], &[]).unwrap();
    assert_eq!(status(&timeline, BODY, 3), "resolved");
    assert_eq!(status(&timeline, BODY, 4), "lifecycle");
    let moves = [movement(3)];
    let source = [provenance(2, 3)];
    let records = batch(&moves, &source);
    assert!(matches!(
        timeline.movement_identity(&records, 0).unwrap().identity,
        IdentityResolution::Unresolved(IdentityUnresolved::ConcurrentChange)
    ));
}

mod roster {
    use super::*;
    use crate::ReplayEvent;
    use crate::gameplay::{BodyClaim, RosterBuilder, RosterError};

    fn subject(guid: u32, digit: &str) -> FieldRecord {
        let id = [8, 4, 4, 4, 12].map(|n| digit.repeat(n)).join("-");
        let mut raw = 37_i32.to_le_bytes().to_vec();
        raw.extend(id.as_bytes());
        raw.push(0);
        FieldRecord {
            handle: 23,
            bit_count: 328,
            compatible_checksum: Some(739_601_100),
            raw_bits: Some(raw.into()),
            field_name: Some("Subject".into()),
            value: FieldValue::Str(id),
            ..declaration(1, guid, 0)
        }
    }

    fn event(fields: &[FieldRecord]) -> ReplayEvent<'_> {
        ReplayEvent::Records(ReplayRecords {
            fields,
            ..batch(&[], &[])
        })
    }

    #[test]
    fn reconnects_preserve_packet_order_and_claims_across_null_writes() {
        let mut builder = RosterBuilder::default();
        let mut ignored = subject(8, "c");
        ignored.group_path =
            "/Game/GameModes/Common/BaseObserverPlayerState.BaseObserverPlayerState_C".into();
        let mut device = declaration(1, STATE, 16);
        device.field_name = Some("PossessedCharacter".into());
        builder.observe(&event(&[ignored, device])).unwrap();
        for (packet, body) in [(1, BODY), (2, 0), (3, 70), (4, BODY), (5, 0)] {
            builder
                .observe(&event(&[declaration(packet, STATE, body)]))
                .unwrap();
        }
        let account = subject(STATE, "b");
        builder
            .observe(&event(&[account.clone(), account.clone()]))
            .unwrap();
        assert!(!format!("{builder:?}").contains(account.value_str().unwrap()));
        let roster = builder.finish().unwrap();
        assert_eq!(roster.states().count(), 1);
        let player = roster.players().next().unwrap();
        assert_eq!(
            player.subject.as_ref().unwrap().as_str(),
            account.value_str().unwrap()
        );
        assert_eq!(player.character_net_guids, [70, BODY]);
        assert_eq!(
            player
                .history
                .iter()
                .map(|w| w.character_net_guid)
                .collect::<Vec<_>>(),
            [BODY, 0, 70, BODY, 0]
        );
        assert_eq!(roster.body(16), BodyClaim::Unknown);
        assert_eq!(roster.body(0), BodyClaim::Null);
        assert_eq!(roster.body(70), BodyClaim::Earlier(player));
        assert_eq!(roster.body(BODY), BodyClaim::LastNonzero(player));
        assert!(!format!("{roster:?}").contains(account.value_str().unwrap()));
    }

    #[test]
    fn ambiguous_and_unidentified_claims_are_never_assigned() {
        let mut builder = RosterBuilder::default();
        builder
            .observe(&event(&[
                subject(STATE, "a"),
                declaration(1, STATE, BODY),
                declaration(1, 77, BODY),
                declaration(2, 77, 91),
            ]))
            .unwrap();
        let roster = builder.finish().unwrap();
        assert_eq!(roster.players().count(), 1);
        assert_eq!(roster.states().count(), 2);
        assert_eq!(roster.body(BODY), BodyClaim::Conflict);
        assert_eq!(roster.conflicts().collect::<Vec<_>>(), [BODY]);
        assert_eq!(
            roster.body(91),
            BodyClaim::MissingSubject(roster.state(77).unwrap())
        );
    }

    #[test]
    fn malformed_or_conflicting_player_evidence_invalidates_the_builder() {
        for mutation in 0..9 {
            let mut builder = RosterBuilder::default();
            builder
                .observe(&event(&[subject(STATE, "b"), declaration(3, STATE, BODY)]))
                .unwrap();
            let mut row = subject(STATE, "a");
            let mut expected = RosterError::Subject;
            match mutation {
                0 => row.compatible_checksum = None,
                1 => row.handle += 1,
                2 => row.object_net_guid = Some(0),
                3 => row.actor_net_guid = 0,
                4 => row.raw_bits.as_mut().unwrap()[4] = b'c',
                5 => row.value = FieldValue::None,
                6 => expected = RosterError::Conflict,
                7 => {
                    row = declaration(2, STATE, BODY);
                    expected = RosterError::Order;
                }
                _ => {
                    row = declaration(4, STATE, 0);
                    row.raw_bits = None;
                    expected = RosterError::Character(IdentityError::FieldRawValue);
                }
            }
            assert_eq!(builder.observe(&event(&[row])), Err(expected));
            assert_eq!(builder.observe(&event(&[])), Err(expected));
            assert_eq!(builder.finish(), Err(expected));
        }
    }

    fn observed_teams(build: &str) -> RosterBuilder {
        let mut meta = vrf_container::parse_preamble(&vrf_testkit::replay_preamble()).unwrap();
        meta.header.replay_version.branch = format!("++Ares-Core+release-{build}");
        let mut b = RosterBuilder::default();
        b.observe(&ReplayEvent::Metadata(&meta)).unwrap();
        b
    }

    fn reporter(b: &mut RosterBuilder, event: &'static str, class: &str, channel: u32) {
        let mut actor = actor(1, 80, channel, event);
        actor.class_path = Some(class.into());
        b.observe(&ReplayEvent::Records(ReplayRecords {
            actors: &[actor],
            ..batch(&[], &[])
        }))
        .unwrap();
    }

    fn reports() -> RosterBuilder {
        let mut b = observed_teams("13.11");
        reporter(
            &mut b,
            "open",
            crate::groups::OWNER_EXCLUSIVE_PLAYER_INFO,
            80,
        );
        b
    }

    fn pair(digit: &str, team: &str) -> Vec<FieldRecord> {
        use vrf_testkit::{BitWrite, pack};
        let path = "Rounds[1].Reports[2].Interactions[3]";
        let mut who = subject(80, digit);
        who.group_path = crate::groups::BOMB_COMBAT_REPORT.into();
        who.object_net_guid = Some(82);
        who.field_name = Some(format!("{path}.ParticipantSubject").into());
        who.compatible_checksum = None;
        who.handle = 11;
        let mut bits = Vec::new();
        bits.bit(false).fstring(team).i32(0);
        let name = FieldRecord {
            field_name: Some(format!("{path}.ParticipantTeamName").into()),
            handle: 12,
            value: FieldValue::Str(team.into()),
            raw_bits: Some(pack(&bits).into()),
            bit_count: bits.len() as u32,
            ..who.clone()
        };
        // Build the three nested RepLayout arrays around the two writes.
        let mut inner = Vec::new();
        inner
            .int_packed(4)
            .int_packed(4)
            .int_packed(12)
            .int_packed(328)
            .bytes(who.raw_bits.as_deref().unwrap())
            .int_packed(13)
            .int_packed(bits.len() as u32)
            .extend_bits(&bits)
            .int_packed(0)
            .int_packed(0);
        for (slot, handle) in [(3, 10), (2, 4)] {
            let mut outer = Vec::new();
            outer
                .int_packed(slot)
                .int_packed(slot)
                .int_packed(handle + 1)
                .int_packed(inner.len() as u32)
                .extend_bits(&inner)
                .int_packed(0)
                .int_packed(0);
            inner = outer;
        }
        let parent = FieldRecord {
            field_name: Some("Rounds".into()),
            handle: 2,
            compatible_checksum: Some(3_363_157_907),
            value: FieldValue::None,
            raw_bits: Some(pack(&inner).into()),
            bit_count: inner.len() as u32,
            ..who.clone()
        };
        vec![who, name, parent]
    }

    #[test]
    fn participant_pairs_retain_source_indices_and_join_subjects_in_either_order() {
        use crate::gameplay::Team;
        let mut b = reports();
        let account = subject(STATE, "a");
        b.observe(&event(&[subject(74, "b")])).unwrap();
        b.observe(&event(&pair("a", "Red"))).unwrap();
        b.observe(&event(&pair("b", "Blue"))).unwrap();
        b.observe(&event(&[
            account.clone(),
            subject(70, "a"),
            subject(76, "c"),
        ]))
        .unwrap();
        b.observe(&event(&pair("d", "Blue"))).unwrap();
        let roster = b.finish().unwrap();
        assert!(!format!("{roster:?}").contains(account.value_str().unwrap()));
        assert!(roster.team_coverage.supported);
        assert_eq!(roster.team_coverage.pairs, 3);
        assert_eq!(roster.team_coverage.unmatched_pairs, 1);
        assert_eq!(roster.team_coverage.unpaired_fields, 0);
        let player = roster.state(STATE).unwrap();
        assert_eq!(player.team(), Some(Team::Red));
        assert_eq!(roster.state(74).unwrap().team(), Some(Team::Blue));
        assert_eq!(roster.state(76).unwrap().team(), None);
        assert!(std::sync::Arc::ptr_eq(
            &player.team_reports,
            &roster.state(70).unwrap().team_reports
        ));
        let r = player.team_reports[0];
        assert_eq!(
            (r.round_index, r.report_index, r.interaction_index),
            (1, 2, 3)
        );
        assert_eq!((r.subject_row_ordinal, r.parent_row_ordinal), (1, 3));
        assert_eq!(r.source.actor_net_guid, 80);
        assert_eq!(r.source.object_net_guid, Some(82));
    }

    #[test]
    fn a_team_conflict_is_not_resolved_by_majority_or_the_last_write() {
        use crate::gameplay::Team;
        let mut b = reports();
        b.observe(&event(&[subject(STATE, "a")])).unwrap();
        for value in ["Red", "Blue", "Red"] {
            b.observe(&event(&pair("a", value))).unwrap();
        }
        let roster = b.finish().unwrap();
        let p = roster.state(STATE).unwrap();
        assert_eq!(p.team(), None);
        assert_eq!(p.reports_for(Team::Red), 2);
        assert_eq!(p.reports_for(Team::Blue), 1);
    }

    #[test]
    fn team_fields_never_cross_an_invocation_an_index_or_a_nonparticipant_row() {
        let mut b = reports();
        let mut rows = pair("a", "Red");
        rows[1].field_name =
            Some("Rounds[1].Reports[2].Interactions[0].ParticipantTeamName".into());
        b.observe(&event(&rows)).unwrap();
        let mut rows = pair("a", "Red");
        let mut extra = rows[1].clone();
        extra.handle = 13;
        extra.field_name =
            Some("Rounds[1].Reports[2].Interactions[3].ParticipantCharacterIcon".into());
        rows.insert(1, extra);
        b.observe(&event(&rows)).unwrap();
        let rows = pair("a", "Red");
        b.observe(&event(&[rows[0].clone(), rows[2].clone()]))
            .unwrap();
        b.observe(&event(&rows[1..])).unwrap();
        let roster = b.finish().unwrap();
        assert_eq!(roster.team_coverage.pairs, 0);
        assert_eq!(roster.team_coverage.unpaired_fields, 6);
    }

    #[test]
    fn team_projection_requires_a_measured_build_and_a_compatible_reporting_actor() {
        for build in ["12.10", "12.11", "13.00", "unknown", "13.11-test"] {
            let mut b = observed_teams(build);
            b.observe(&event(&pair("a", "Blue"))).unwrap();
            let coverage = b.finish().unwrap().team_coverage;
            assert!(!coverage.supported);
            assert_eq!(coverage.pairs, 0);
        }
        let mut b = observed_teams("11.06");
        assert_eq!(
            b.observe(&event(&pair("a", "Blue"))),
            Err(RosterError::Team)
        );
        let mut b = reports();
        reporter(&mut b, "dormant", "", 80);
        reporter(
            &mut b,
            "open",
            crate::groups::OWNER_EXCLUSIVE_PLAYER_INFO,
            88,
        );
        let mut rows = pair("a", "Blue");
        for row in &mut rows {
            row.channel_index = 88;
        }
        b.observe(&event(&rows)).unwrap();
        reporter(&mut b, "dormant", "", 88);
        reporter(&mut b, "open", "Unrelated", 90);
        assert_eq!(b.finish(), Err(RosterError::Team));
    }

    #[test]
    fn team_source_path_and_raw_values_must_agree() {
        for mutation in 0..16 {
            let mut b = reports();
            let mut rows = pair("a", "Blue");
            match mutation {
                0 => rows[0].compatible_checksum = Some(1),
                1 => {
                    rows[1].field_name =
                        Some("Rounds[01].Reports[2].Interactions[3].ParticipantTeamName".into())
                }
                2 => rows[2].compatible_checksum = None,
                3 => rows[2].handle += 1,
                4 => rows[2].raw_bits = None,
                5 => rows[1].raw_bits.as_mut().unwrap()[13] |= 2,
                6 => rows[0].raw_bits.as_mut().unwrap()[4] = b'c',
                7 => rows[1].value = FieldValue::Str("Red".into()),
                8 => rows[1].raw_bits.as_mut().unwrap()[4] ^= 2,
                9 => rows[1].raw_bits.as_mut().unwrap()[10] = 2,
                10 => rows[1].bit_count -= 1,
                11 => rows = pair("a", "Green"),
                12 => {
                    for r in &mut rows {
                        r.object_net_guid = Some(80);
                    }
                }
                13 => {
                    for r in &mut rows {
                        r.object_net_guid = Some(81);
                    }
                }
                14 => {
                    for r in &mut rows {
                        r.channel_index = 27;
                    }
                }
                _ => {
                    for r in &mut rows {
                        r.actor_net_guid = 91;
                    }
                }
            }
            assert_eq!(
                b.observe(&event(&rows)),
                Err(RosterError::Team),
                "mutation {mutation}"
            );
            assert_eq!(b.finish(), Err(RosterError::Team));
        }
    }
}
