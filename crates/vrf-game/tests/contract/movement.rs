#![forbid(unsafe_code)]

//! Transport ranges set identity boundaries, independently of server ticks
//! and the actor that carried the RPC.
use super::support::*;
use vrf_engine::ReplayRecords;
use vrf_game::{
    ActorReference, IdentityError as Error, IdentityResolution as Resolution,
    IdentityUnresolved as Reason, MainIdentityTimeline, spawned_character_observation,
};
use vrf_records::{FieldValue, MovementProvenance, MovementRecord, MovementSource};
const BODY: &str = "/Game/Characters/Example.Example_C";

fn initial() -> MainIdentityTimeline {
    let mut t = MainIdentityTimeline::new();
    t.observe_packet(
        0,
        &[open(2, PLAYER), open(4, BODY), open(6, PLAYER)],
        &[spawned(2, 4)],
    )
    .unwrap();
    t
}
fn movement(packet: u32) -> MovementRecord {
    MovementRecord {
        time_ms: 1,
        packet_id: packet,
        character_net_guid: 4,
        pos_x: 0.,
        pos_y: 0.,
        pos_z: 0.,
        yaw: 0.,
        pitch: 0.,
        vel_x: 0.,
        vel_y: 0.,
        vel_z: 0.,
        timestamp: 100_000,
        movement_state: 0,
        move_type: 0,
    }
}
fn transport(first: u32, last: u32) -> MovementProvenance {
    MovementProvenance {
        source: Some(MovementSource {
            initial_packet_id: first,
            completion_packet_id: last,
            channel_index: 20,
            actor_net_guid: 32,
            object_net_guid: None,
            bunch_index: 5,
            block_index: 3,
            rpc_index: 2,
            rpc_handle: 7,
        }),
        array_ordinal: 2,
        update_ordinal: 1,
        update_index: 4,
        component_ordinal: 3,
        move_index: 0,
    }
}
const PAWN: ActorReference = ActorReference { net_guid: 4 };

#[test]
fn partial_transport_uses_only_a_preexisting_relation_and_returns_aligned_evidence() {
    let mut t = initial();
    let moves = [movement(3)];
    let origins = [transport(1, 3)];
    let packet = ReplayRecords {
        movement: &moves,
        movement_provenance: &origins,
        ..Default::default()
    };
    assert_eq!(
        t.movement_identity(&packet, 0).unwrap_err(),
        Error::MovementProvenance
    );
    t.observe_packet(2, &[], &[at(spawned(6, 8), 2)]).unwrap();
    t.observe_records(&packet).unwrap();
    let id = t.movement_identity(&packet, 0).unwrap();
    assert!(std::ptr::eq(id.movement, &moves[0]));
    assert!(std::ptr::eq(id.provenance, &origins[0]));
    let Resolution::Resolved(body) = id.identity else {
        panic!()
    };
    assert_eq!(
        (body.player_state_net_guid, body.character_net_guid),
        (2, 4)
    );
    assert_eq!(body.declaration.packet_id, 0);
    assert!(matches!(
        t.resolve_before_packet(PAWN, 0),
        Resolution::Unresolved(Reason::NoReference)
    ));
}

#[test]
fn intervening_moves_of_the_same_body_and_reasserted_links_remain_unresolved() {
    for i in 0..4 {
        let mut t = initial();
        match i {
            0 => t.observe_packet(1, &[], &[at(spawned(2, 4), 1)]),
            1 => t.observe_packet(2, &[], &[at(spawned(6, 4), 2)]),
            2 => t.observe_packet(2, &[boundary(4, BODY, "close", 2)], &[]),
            _ => t.observe_packet(2, &[boundary(4, BODY, "open", 2)], &[]),
        }
        .unwrap();
        let moves = [movement(3)];
        let origins = [transport(1, 3)];
        let packet = ReplayRecords {
            movement: &moves,
            movement_provenance: &origins,
            ..Default::default()
        };
        t.observe_records(&packet).unwrap();
        assert!(matches!(
            t.movement_identity(&packet, 0).unwrap().identity,
            Resolution::Unresolved(Reason::ConcurrentChange)
        ));
    }
}
#[test]
fn provenance_alignment_is_checked_before_attempting_resolution() {
    let mut t = initial();
    t.observe_packet(3, &[], &[]).unwrap();
    let moves = [movement(3)];
    for origins in [
        vec![],
        vec![transport(1, 2)],
        vec![transport(4, 3)],
        vec![transport(1, 3); 2],
        vec![MovementProvenance {
            source: None,
            ..transport(1, 3)
        }],
    ] {
        let packet = ReplayRecords {
            movement: &moves,
            movement_provenance: &origins,
            ..Default::default()
        };
        assert_eq!(
            t.movement_identity(&packet, 0).unwrap_err(),
            Error::MovementProvenance
        );
    }
}
#[test]
fn an_earlier_lifetime_retires_a_claim_but_exactly_tied_writes_remain_candidates() {
    for tied in [false, true] {
        let mut t = initial();
        let fields = tied.then(|| at(spawned(2, 4), 1));
        t.observe_packet(1, &[boundary(4, BODY, "close", 1)], fields.as_slice())
            .unwrap();
        t.observe_packet(2, &[boundary(4, BODY, "open", 2)], &[at(spawned(6, 4), 2)])
            .unwrap();
        let id = t.resolve_before_packet(PAWN, 3);
        if tied {
            let Resolution::Ambiguous { declarations } = id else {
                panic!()
            };
            assert_eq!(
                declarations
                    .iter()
                    .map(|d| d.actor_net_guid)
                    .collect::<Vec<_>>(),
                [2, 6]
            );
        } else {
            assert!(matches!(id, Resolution::Resolved(v) if v.player_state_net_guid == 6));
        }
    }
}
#[test]
fn packed_guid_input_cannot_be_truncated_extended_or_self_referential() {
    for change in 0..7 {
        let mut f = spawned(2, 4);
        match change {
            0 => f.bit_count -= 1,
            1 => f.raw_bits.as_mut().unwrap().push(0),
            2 => f.value = FieldValue::I64(6),
            3 => f.value = FieldValue::I64(-1),
            4 => f = spawned(2, 2),
            5 => f.object_net_guid = Some(4),
            _ => f.raw_bits = Some(vec![9].into()),
        }
        let expected = match change {
            3 => Error::FieldValue,
            4 | 5 => Error::FieldIdentity,
            _ => Error::FieldRawValue,
        };
        assert_eq!(spawned_character_observation(&f).unwrap_err(), expected);
        let mut t = initial();
        f.packet_id = 1;
        assert_eq!(t.observe_packet(1, &[], &[f]), Err(expected));
        assert!(matches!(
            t.resolve_before_packet(PAWN, 1),
            Resolution::Unresolved(Reason::InvalidTimeline)
        ));
    }
}

#[test]
fn reverse_claims_follow_last_writes_without_losing_earlier_packet_boundaries() {
    let mut timeline = MainIdentityTimeline::new();
    timeline
        .observe_packet(
            0,
            &[
                open(2, PLAYER),
                open(4, BODY),
                open(6, PLAYER),
                open(8, BODY),
            ],
            &[spawned(6, 4)],
        )
        .unwrap();
    timeline
        .observe_packet(1, &[], &[at(spawned(2, 4), 1), at(spawned(6, 4), 1)])
        .unwrap();
    timeline
        .observe_packet(
            2,
            &[],
            &[
                at(spawned(6, 8), 2),
                at(spawned(6, 0), 2),
                at(spawned(2, 8), 2),
            ],
        )
        .unwrap();
    timeline
        .observe_packet(3, &[], &[at(spawned(2, 4), 3)])
        .unwrap();

    let other = ActorReference { net_guid: 8 };
    assert!(matches!(
        timeline.resolve_before_packet(PAWN, 4),
        Resolution::Resolved(id) if id.player_state_net_guid == 2 && id.declaration.packet_id == 3
    ));
    assert!(matches!(
        timeline.resolve_before_packet(other, 4),
        Resolution::Unresolved(Reason::NoReference)
    ));
    assert!(matches!(
        timeline.resolve_before_packet(PAWN, 3),
        Resolution::Unresolved(Reason::NoReference)
    ));
    assert!(matches!(
        timeline.resolve_before_packet(other, 3),
        Resolution::Resolved(id) if id.player_state_net_guid == 2
    ));
    let Resolution::Ambiguous { declarations } = timeline.resolve_before_packet(PAWN, 2) else {
        panic!()
    };
    assert_eq!(
        declarations
            .iter()
            .map(|r| r.actor_net_guid)
            .collect::<Vec<_>>(),
        [2, 6]
    );
    assert!(matches!(
        timeline.resolve_before_packet(PAWN, 1),
        Resolution::Resolved(id) if id.player_state_net_guid == 6 && id.declaration.packet_id == 0
    ));
}
