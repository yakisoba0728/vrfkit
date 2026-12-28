use super::{
    graph::{Claims, Graph},
    *,
};
use crate::{
    ActorRecord, ReplayRecords,
    gameplay::{
        health::{Evidence, EvidenceValue},
        tests::{batch, open},
    },
    groups::BOMB_PLAYER_STATE,
};
use EvidenceKind::{Instigator as I, Owner as O, PlayerState as P, SpawnedCharacter as S};

const BODY: &str = "/Game/Characters/Hunter/Hunter_PC.Hunter_PC_C";
const PAWN: &str =
    "/Game/Characters/Hunter/S0/Ability_E/Drone/Pawn_Hunter_E_Drone.Pawn_Hunter_E_Drone_C";
const CHILD: &str = "/Game/Characters/Hunter/S0/Ability_Q/GameObject_Hunter_Q_SonarBolt.GameObject_Hunter_Q_SonarBolt_C";

type Link = (u32, EvidenceKind, u32);
const START: &[Link] = &[
    (12, S, 2),
    (2, P, 12),
    (14, S, 4),
    (4, P, 14),
    (2, O, 20),
    (12, O, 20),
];
const PAWN_LINKS: &[Link] = &[(6, I, 2), (6, O, 20)];
const SOURCE: &[Link] = &[(8, O, 6), (8, I, 6)];

fn bindings(groups: &[&[Link]]) -> Vec<Evidence> {
    groups
        .iter()
        .flat_map(|g| g.iter())
        .enumerate()
        .map(|(i, &(actor, kind, value))| Evidence {
            row_ordinal: i as u64,
            kind,
            value: Some(EvidenceValue::Reference(value)),
            source: RecordProvenance {
                actor_net_guid: actor,
                object_net_guid: None,
                time_ms: 10,
                packet_id: 10,
                channel_index: actor,
            },
        })
        .collect()
}

fn record(data: &[Evidence], edit: impl FnOnce(&mut Actors, &mut Claims)) -> Record {
    let rows = [
        open(2, BODY),
        open(4, BODY),
        open(6, PAWN),
        open(8, CHILD),
        open(10, CHILD),
        open(12, BOMB_PLAYER_STATE),
        open(14, BOMB_PLAYER_STATE),
    ];
    let mut actors = Actors::default();
    for row in &rows {
        actors.observe(row, |_| true);
    }
    let mut builder = Builder::default();
    builder.observe(
        &actors,
        ReplayRecords {
            actors: &rows,
            ..batch(&[], &[])
        },
        0,
        "13.11",
    );
    let mut claims = Claims::default();
    claims.bodies.extend([(2, 12), (4, 14)]);
    edit(&mut actors, &mut claims);
    Graph::new(&actors, claims, builder)
        .finish(data)
        .for_actor(8)
        .unwrap()
        .clone()
}

fn proof(groups: &[&[Link]]) -> Record {
    record(&bindings(groups), |_, _| {})
}

#[test]
fn a_future_reciprocal_link_can_only_prove_a_later_observation() {
    let r = proof(&[&[(8, O, 2), (8, I, 2), (2, P, 12), (12, S, 2)]]);
    let f = &r.observations[0];
    assert_eq!(f.at.field_row_ordinal, 3);
    assert_eq!(f.primary.steps[0].at.field_row_ordinal, 1);
    assert_eq!(f.primary.body.player_state_row_ordinal, 2);
    assert_eq!(f.primary.body.spawned_row_ordinal, 3);
    assert!(f.deferred());
    assert_eq!(r.player(), Some(12));
    assert!(!r.existing());
    assert!(proof(&[&[(8, I, 2), (2, P, 12)]]).observations.is_empty());
}

#[test]
fn delayed_control_does_not_backdate_ownership_or_repeat_an_existing_proof() {
    let early = proof(&[START, PAWN_LINKS, &[(6, P, 12)], SOURCE]);
    assert!(early.existing());
    assert_eq!(early.role(), Role::Controlled);
    assert!(early.delayed_confirmation().is_none());
    let late = proof(&[START, PAWN_LINKS, SOURCE, &[(6, P, 12)]]);
    assert_eq!(late.observations[0].at.field_row_ordinal, 9);
    assert_eq!(
        late.delayed_confirmation().unwrap().at.field_row_ordinal,
        10
    );
    assert!(!late.existing());
    let deferred = proof(&[START, SOURCE, PAWN_LINKS, &[(6, P, 12)]]);
    assert_eq!(deferred.first_control().unwrap().at.field_row_ordinal, 10);
    assert!(deferred.delayed_confirmation().is_none());
}

#[test]
fn a_clear_or_a_conflicting_controller_blocks_later_possession() {
    for link in [
        (8, I, 0),
        (6, I, 0),
        (12, O, 0),
        (6, O, 8),
        (6, O, 3),
        (2, P, 0),
    ] {
        assert!(
            proof(&[START, PAWN_LINKS, SOURCE, &[link, (6, P, 12)]])
                .first_control()
                .is_none()
        );
    }
}

#[test]
fn indirect_instigator_requires_an_independent_owner_path() {
    for links in [
        &[][..],
        &[(8, O, 4)],
        &[(8, O, 8)],
        &[(8, O, 10), (10, I, 8)],
    ] {
        assert!(
            proof(&[START, PAWN_LINKS, links, &[(8, I, 6)]])
                .observations
                .is_empty()
        );
    }
    let r = proof(&[START, PAWN_LINKS, &[(10, I, 6), (8, O, 10), (8, I, 6)]]);
    let f = &r.observations[0];
    assert_eq!(f.primary.steps.len(), 2);
    assert_eq!(
        f.corroboration[0]
            .steps
            .iter()
            .map(|w| w.role)
            .collect::<Vec<_>>(),
        [O, I, I]
    );
    // Matching edges through an unapproved projectile are insufficient.
    assert!(
        proof(&[START, &[(10, I, 2), (8, O, 10), (8, I, 10)]])
            .observations
            .is_empty()
    );
}

#[test]
fn split_body_roles_do_not_create_a_scalar_player() {
    let r = proof(&[START, &[(8, O, 4), (8, I, 2)]]);
    assert_eq!(r.role(), Role::Split);
    assert_eq!(r.player(), None);
    let f = &r.observations[0];
    assert_eq!(f.owner.as_ref().unwrap().body.player_state_net_guid, 14);
    assert_eq!(f.primary.body.player_state_net_guid, 12);
    let attachment = proof(&[START, &[(8, O, 3), (8, I, 2)]]);
    assert!(attachment.existing());
    assert!(attachment.observations[0].owner.is_none());
    assert_eq!(attachment.references[0].value, Some(3));
}

#[test]
fn a_replaced_reserved_slot_cannot_leave_a_stale_instigator() {
    let mut data = bindings(&[START, SOURCE, &[(8, I, 6)], PAWN_LINKS]);
    data[8].value = None;
    let r = record(&data, |_, _| {});
    assert!(r.observations.is_empty());
    assert_eq!(r.refusal, Some(Refusal::InvalidWrite));
    assert_ne!(r.references.last().unwrap().value, Some(0));
}

#[test]
fn no_conflicting_claim_cycle_reopen_or_future_target() {
    let mut data = bindings(&[START, PAWN_LINKS, SOURCE]);
    let conflict = record(&data, |_, c| {
        c.bodies.remove(&2);
        c.conflict.insert(2);
    });
    assert!(conflict.player().is_none());
    for (event, ms) in [("open", 12), ("close", 9)] {
        let r = record(&data, |a, _| {
            a.observe(
                &ActorRecord {
                    event,
                    time_ms: ms,
                    packet_id: ms,
                    ..open(6, PAWN)
                },
                |_| true,
            )
        });
        assert!(r.player().is_none());
    }
    assert!(proof(&[START, &[(6, I, 8)], SOURCE]).player().is_none());
    assert!(
        proof(&[START, &[(14, S, 2)], PAWN_LINKS, SOURCE])
            .player()
            .is_none()
    );
    data[6].source.packet_id = 11;
    assert!(record(&data, |_, _| {}).player().is_none());
}

#[test]
fn replacements_require_ordered_same_packet_owner_instigator_pairs() {
    let mut data = bindings(&[
        &START[..2],
        &[
            (8, O, 2),
            (8, I, 2),
            (8, O, 0),
            (8, I, 0),
            (12, S, 4),
            (4, P, 12),
            (8, O, 4),
            (8, I, 4),
        ],
    ]);
    let set_state = |_: &mut Actors, c: &mut Claims| {
        c.bodies.insert(4, 12);
    };
    let r = record(&data, set_state);
    assert_eq!(r.role(), Role::Replacement);
    assert_eq!(r.player(), Some(12));
    assert_eq!(
        r.pairs
            .iter()
            .map(|p| p.owner.value.unwrap())
            .collect::<Vec<_>>(),
        [2, 0, 4]
    );
    assert_eq!(
        r.observations
            .iter()
            .map(|p| p.at.field_row_ordinal)
            .collect::<Vec<_>>(),
        [3, 9]
    );
    assert_eq!(r.observations[0].changed_at.unwrap().field_row_ordinal, 4);
    data[8].source.packet_id = 9;
    let r = record(&data, set_state);
    assert_eq!(r.refusal, Some(Refusal::UnpairedReplacement));
    assert!(r.player().is_none());
}

#[test]
fn explicit_role_clears_and_absence_are_different() {
    let r = proof(&[START, &[(8, O, 0), (8, I, 0)]]);
    assert_eq!(r.refusal, Some(Refusal::Cleared));
    assert_eq!(r.references[1].value, Some(0));
    assert_eq!(proof(&[START]).refusal, Some(Refusal::NoInstigator));
}

#[test]
fn a_restored_owner_path_does_not_confirm_an_earlier_censored_one() {
    let r = proof(&[
        START,
        PAWN_LINKS,
        SOURCE,
        &[(8, O, 0), (8, O, 6), (6, P, 12)],
    ]);
    assert_eq!(r.observations.len(), 2);
    assert!(r.first_control().is_none());
    assert!(r.observations[1].possession.is_some());
}
