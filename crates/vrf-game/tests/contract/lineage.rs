#![forbid(unsafe_code)]

//! Exercise the complete selective review path, including roster conflicts.
use super::support::*;
use vrf_engine::{ReplayEvent, ReplayRecords};
use vrf_game::{
    abilities::lineage::{History, Refusal, Role, WorldRole},
    review::{Builder, Selection},
};
use vrf_records::FieldRecord;
use vrf_testkit::schema::{Group, Snapshot};

const BODY: &str = "/Game/Characters/Hunter/Hunter_PC.Hunter_PC_C";
const DRONE: &str =
    "/Game/Characters/Hunter/S0/Ability_E/Drone/Pawn_Hunter_E_Drone.Pawn_Hunter_E_Drone_C";
const BOLT: &str = "/Game/Characters/Hunter/S0/Ability_Q/GameObject_Hunter_Q_SonarBolt.GameObject_Hunter_Q_SonarBolt_C";
const MANAGER: &str = "/Game/Characters/Paprika/S0/Ability_X/GameObject_Paprika_X_ForceProxyManager.GameObject_Paprika_X_ForceProxyManager_C";
const PROXY: &str = "/Game/Characters/Paprika/S0/Ability_X/Actor_Paprika_X_ForceModuleProxy.Actor_Paprika_X_ForceModuleProxy_C";

fn read(fields: &[FieldRecord]) -> History {
    let mut groups = Vec::new();
    for class in [BODY, DRONE, BOLT, PROXY] {
        let id = groups.len() as u32 + 1;
        groups.push(
            Group::new(id, class, 16)
                .field(11, "Owner", 1_022_089_157)
                .field(13, "Instigator", 220_456_479)
                .field(14, "PlayerState", 3_964_024_390),
        );
    }
    groups.push(
        Group::new(5, PLAYER, 200)
            .field(11, "Owner", 1_022_089_157)
            .field(198, "SpawnedCharacter", 1_413_303_948),
    );
    groups.push(
        Group::new(6, MANAGER, 16)
            .field(14, "Proxies", 3_196_290_948)
            .field(15, "Proxies", 220_253_179),
    );
    let registry = schema(&Snapshot {
        groups,
        guids: vec![],
    });
    let actors = [
        open(2, BODY),
        open(4, BODY),
        open(6, DRONE),
        open(8, BOLT),
        open(10, BOLT),
        open(12, PLAYER),
        open(14, PLAYER),
        open(42, MANAGER),
        open(40, PROXY),
    ];
    let mut builder = Builder::new(Selection {
        lineage: true,
        ..Default::default()
    });
    let mut summary = summary(builder.requirements().routes());
    builder
        .observe(&ReplayEvent::Metadata(&summary.metadata))
        .unwrap();
    builder
        .observe(&ReplayEvent::Records(ReplayRecords {
            actors: &actors,
            fields,
            schema: registry.packet_schema(),
            ..Default::default()
        }))
        .unwrap();
    count(&mut summary, fields, &actors, &[]);
    let review = builder.finish(&summary).unwrap();
    assert!(review.game.is_none() && review.ultimates.is_none());
    let lineage = review.lineage.unwrap();
    assert!(lineage.roster_error.is_none());
    lineage
}

fn link(id: u32, role: u32, target: u32) -> FieldRecord {
    let class = match id {
        2 | 4 => BODY,
        6 => DRONE,
        8 | 10 => BOLT,
        40 => PROXY,
        _ => PLAYER,
    };
    let (name, crc) = match role {
        11 => ("Owner", 1_022_089_157),
        13 => ("Instigator", 220_456_479),
        14 => ("PlayerState", 3_964_024_390),
        _ => unreachable!(),
    };
    reference(field(id, class, role, name, crc), target)
}
fn initial() -> Vec<FieldRecord> {
    vec![
        subject(12, 'a'),
        spawned(12, 2),
        link(2, 14, 12),
        link(2, 11, 20),
        link(12, 11, 20),
    ]
}
#[test]
fn reciprocal_evidence_does_not_backdate_a_branch() {
    let mut fields = vec![
        link(8, 11, 2),
        link(8, 13, 2),
        subject(12, 'b'),
        link(2, 14, 12),
    ];
    assert_eq!(
        read(&fields).for_actor(8).unwrap().refusal,
        Some(Refusal::NoLivePath)
    );
    fields.push(spawned(12, 2));
    let lineage = read(&fields);
    let record = lineage.for_actor(8).unwrap();
    assert_eq!(record.player(), Some(12));
    assert!(!record.existing());
    let obs = &record.observations[0];
    assert!(obs.deferred());
    assert_eq!(obs.at.field_row_ordinal, 4);
    assert_eq!(obs.primary.steps[0].at.field_row_ordinal, 1);
}
#[test]
fn a_nested_instigator_requires_a_second_path_and_later_control_stays_late() {
    let mut fields = initial();
    fields.extend([link(6, 13, 2), link(6, 11, 20), link(8, 13, 6)]);
    assert_eq!(
        read(&fields).for_actor(8).unwrap().refusal,
        Some(Refusal::NoLivePath)
    );
    fields.insert(7, link(8, 11, 6));
    fields.push(link(6, 14, 12));
    let h = read(&fields);
    let r = h.for_actor(8).unwrap();
    assert_eq!(r.role(), Role::Nested);
    assert_eq!(r.delayed_confirmation().unwrap().at.field_row_ordinal, 9);
    assert_eq!(r.observations[0].at.field_row_ordinal, 8);
    assert_eq!(r.player(), Some(12));
    fields.insert(9, link(6, 11, 8));
    assert!(
        read(&fields)
            .for_actor(8)
            .unwrap()
            .first_control()
            .is_none()
    );
    fields.truncate(7);
    fields.extend([link(6, 14, 12), link(8, 11, 6), link(8, 13, 6)]);
    let h = read(&fields);
    assert_eq!(h.for_actor(8).unwrap().role(), Role::Controlled);
}

#[test]
fn split_roles_and_unpaired_replacements_keep_the_original_evidence() {
    let mut rows = initial();
    rows.extend([
        subject(14, 'b'),
        spawned(14, 4),
        link(4, 14, 14),
        link(8, 11, 4),
        link(8, 13, 2),
    ]);
    let h = read(&rows);
    let r = h.for_actor(8).unwrap();
    assert_eq!(r.role(), Role::Split);
    assert_eq!(r.player(), None);
    assert_eq!(h.splits().count(), 1);
    rows.push(link(8, 13, 4));
    assert_eq!(
        read(&rows).for_actor(8).unwrap().refusal,
        Some(Refusal::UnpairedReplacement)
    );
    let mut rows = initial();
    rows.extend([
        link(8, 11, 2),
        link(8, 13, 2),
        link(8, 11, 0),
        link(8, 13, 0),
        spawned(12, 4),
        link(4, 14, 12),
        link(8, 11, 4),
        link(8, 13, 4),
    ]);
    let h = read(&rows);
    let r = h.for_actor(8).unwrap();
    assert_eq!(r.role(), Role::Replacement);
    assert_eq!(r.pairs.len(), 3);
    assert_eq!(r.player(), Some(12));
    rows.last_mut().unwrap().compatible_checksum = Some(0);
    let h = read(&rows);
    let r = h.for_actor(8).unwrap();
    assert_eq!(r.refusal, Some(Refusal::InvalidWrite));
    assert_eq!(r.references.last().unwrap().value, None);
}

#[test]
fn proxy_pool_requires_twenty_unique_reciprocal_members_and_no_trailing_bits() {
    let mut encoded = vec![40];
    for id in 1..=20 {
        encoded.extend([id * 2, 32, 16, id * 4, 0]);
    }
    encoded.push(0);
    let pool = |encoded: Vec<u8>| {
        let mut row = field(42, MANAGER, 14, "Proxies", 3_196_290_948);
        row.bit_count = encoded.len() as u32 * 8;
        row.raw_bits = Some(encoded.into());
        read(&[row, link(40, 11, 42)])
    };
    let good = pool(encoded.clone());
    let manager = good.for_actor(42).unwrap().infrastructure.as_ref().unwrap();
    assert_eq!(manager.kind, WorldRole::Manager);
    assert_eq!(manager.members.len(), 20);
    assert_eq!(
        good.for_actor(40)
            .unwrap()
            .infrastructure
            .as_ref()
            .unwrap()
            .kind,
        WorldRole::Proxy
    );
    for (offset, value) in [
        (0, 38),
        (1, 0),
        (2, 14),
        (3, 18),
        (4, 0),
        (4, 6),
        (4, 8),
        (5, 2),
    ] {
        let mut bad = encoded.clone();
        bad[offset] = value;
        let h = pool(bad);
        assert_eq!(h.refused, [0]);
        assert!(h.for_actor(40).unwrap().infrastructure.is_none());
    }
    encoded.push(0);
    assert!(
        pool(encoded)
            .for_actor(42)
            .unwrap()
            .infrastructure
            .is_none()
    );
}
