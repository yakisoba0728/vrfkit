//! Synthetic wire windows and independent projections for contacts.
use super::*;
use crate::{
    ActorRecord, FieldRecord, FieldValue,
    gameplay::{
        actors::Actors,
        tests::{declaration, group, open, packed, packet},
    },
};
use vrf_schema::{NetGuidCache, NetworkGuid};

mod chains;

const CONTROLLER: &str = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C";
const CUE: &str = "ReplayPlayOneShotEffectAtLocation";
const REPLAY: &str = "/Script/ShooterGame.ReplayEffectComponent";
const EFFECT: &str = "/Game/Characters/Hunter/S0/Ability_Q/FXC_Hunter_Q_SonarBoltRicochet";
const CURVE: &str = "/Game/Characters/Phoenix/S0/Ability_E/Production/Projectile_Phoenix_E_FlareCurve_Synced.Projectile_Phoenix_E_FlareCurve_Synced_C";
const STOP: &str = "MulticastStopProjectile";

fn row(
    id: u32,
    component: Option<u32>,
    group: &str,
    desc: (u32, &str, Option<u32>),
    raw: Vec<u8>,
) -> FieldRecord {
    FieldRecord {
        time_ms: 1000,
        object_net_guid: component,
        group_path: group.into(),
        handle: desc.0,
        field_name: Some(desc.1.into()),
        compatible_checksum: desc.2,
        bit_count: raw.len() as u32 * 8,
        raw_bits: Some(raw.into()),
        value: FieldValue::None,
        ..declaration(100, id, 0)
    }
}

fn subobject(c: &mut NetGuidCache, id: u32, outer: u32, name: &str) {
    c.set_net_guid_path(id, name, Some(NetworkGuid(outer)))
        .unwrap();
}

fn query(
    c: &NetGuidCache,
    entries: &[ActorRecord],
    rows: &[FieldRecord],
    version: &str,
) -> History {
    let mut actors = Actors::default();
    for op in entries {
        actors.observe(op, |_| true);
    }
    let mut b = Builder::default();
    b.observe(&actors, packet(c, entries, rows), 0, version);
    b.finish(&actors)
}

fn one_shot(outer: u32, tag: &str) -> (NetGuidCache, Vec<FieldRecord>) {
    let mut c = NetGuidCache::new();
    let cnc = format!("{REPLAY}_ClassNetCache");
    group(&mut c, 1, &cnc, &[(1, CUE, 4190414042)]);
    let fields = [
        (0, "EffectContainer", 2464220081),
        (1, "WaitOnReplicationActor", 320507500),
        (10, "ObjectValues", 2603685570),
        (22, "248", 598402184),
        (23, "249", 2526428638),
        (24, "AllianceFilter", 2270825073),
        (25, "StartMovementTime", 2613419017),
        (11, "58", 1012937640),
        (12, "100", 2873024973),
    ];
    group(&mut c, 2, &format!("{REPLAY}:{CUE}"), &fields);
    group(&mut c, 3, "NetworkGameplayTagNodeIndex", &[(150, tag, 0)]);
    subobject(&mut c, 10, outer, "ReplayEffect");
    subobject(&mut c, 301, 303, "FXC_Hunter_Q_SonarBoltRicochet_C");
    c.set_net_guid_path(303, EFFECT, None).unwrap();
    let objects = [1, 1, 12, 16, 150, 13, 16, 130, 0, 0]
        .into_iter()
        .flat_map(packed)
        .collect();
    let raw = [
        packed(301),
        packed(0),
        objects,
        [87.5_f64, -20., 8.]
            .into_iter()
            .flat_map(f64::to_le_bytes)
            .collect(),
        vec![0],
        vec![3],
        4.125_f32.to_le_bytes().to_vec(),
    ];
    let mut rows: Vec<_> = fields
        .into_iter()
        .zip(raw)
        .map(|((_, name, checksum), bytes)| {
            row(
                2,
                Some(10),
                &cnc,
                (1, &format!("{CUE}.{name}"), Some(checksum)),
                bytes,
            )
        })
        .collect();
    rows[4].bit_count = 3;
    rows[5].bit_count = 3;
    (c, rows)
}

#[test]
fn one_shot_needs_the_correct_controller_build_component_and_context() {
    for (outer, tag, version, class, accepted) in [
        (2, "FXC.EffectContext", "13.11", RECON, true),
        (2, "FXC.EffectContext", "12.06", RECON, false),
        (2, "FXC.EffectContext", "13.11", SHOCK, false),
        (2, "FXC.StartEvent", "13.11", RECON, false),
        (130, "FXC.EffectContext", "13.11", RECON, false),
    ] {
        let (c, rows) = one_shot(outer, tag);
        let h = query(&c, &[open(2, CONTROLLER), open(130, class)], &rows, version);
        assert_eq!(
            h.cues_for(130).count(),
            usize::from(accepted),
            "{:?}",
            h.refused
        );
        if accepted {
            let v = &h.cues[0];
            assert_eq!(v.location, [87.5, -20., 8.]);
            assert_eq!(v.role, CueRole::Ricochet);
            assert_eq!(v.last.field_row_ordinal, 6);
        } else {
            assert!(
                h.refused
                    .iter()
                    .any(|e| e.field == Field::Cue && e.projectile == Some(130))
            );
        }
    }
}

#[test]
fn later_open_is_a_reference_only_on_the_same_millisecond() {
    let (c, rows) = one_shot(2, "FXC.EffectContext");
    for t in [1000, 1001] {
        let later = ActorRecord {
            packet_id: 101,
            time_ms: t,
            ..open(130, RECON)
        };
        let h = query(&c, &[open(2, CONTROLLER), later], &rows, "13.10");
        assert_eq!(h.live_bounces().count(), 0);
        assert_eq!(
            h.cues.first().map(|v| v.status),
            (t == 1000).then_some(Status::Later)
        );
        assert!(h.groups.is_empty());
    }
}

#[test]
fn malformed_sibling_still_disputes_a_checked_cue() {
    let (c, rows) = one_shot(2, "FXC.EffectContext");
    for which in 0..5 {
        let mut copy = rows.clone();
        match which {
            0 => copy[2].value = FieldValue::Str("[]".into()),
            1 => copy[3].compatible_checksum = None,
            2 => copy[4].bit_count = 2,
            3 => copy[5].packet_id += 1,
            _ => {
                copy.remove(1);
            }
        }
        let mut batch = rows.clone();
        batch.extend(copy);
        let h = query(
            &c,
            &[open(2, CONTROLLER), open(130, RECON)],
            &batch,
            "13.10",
        );
        assert_eq!(h.live_bounces().count(), 1);
        assert!(h.groups[0].contested, "{which}");
    }
}

#[test]
fn equal_commands_are_independent_requests() {
    let (c, mut rows) = one_shot(2, "FXC.EffectContext");
    rows.extend_from_within(..);
    let h = query(&c, &[open(2, CONTROLLER), open(130, RECON)], &rows, "13.10");
    let g = &h.groups[0];
    assert_eq!(g.cues.len(), 2);
    assert_eq!(g.cues[1].first.field_row_ordinal, 7);
    assert!(!g.unit_from_zero());
}

#[test]
fn stops_are_empty_and_use_the_receiver_specific_handle() {
    let haunt = "/Game/Characters/BountyHunter/S0/Ability_E/Projectile_E_BountyHunter_Divebomb.Projectile_E_BountyHunter_Divebomb_C";
    for (class, slot) in [(haunt, 5), (RECON, 3)] {
        let cnc = format!("{class}_ClassNetCache");
        let mut c = NetGuidCache::new();
        group(
            &mut c,
            1,
            &cnc,
            &[(slot, STOP, 3372807587), (2, STOP, 3372807587)],
        );
        for (h, bytes, crc, accepted) in [
            (slot, vec![], None, true),
            (slot, vec![0], None, false),
            (slot, vec![], Some(3372807587), false),
            (2, vec![], None, false),
        ] {
            let stop = row(130, None, &cnc, (h, STOP, crc), bytes);
            let history = query(&c, &[open(130, class)], &[stop], "13.11");
            assert_eq!(history.stops.len(), usize::from(accepted));
        }
    }
}

#[test]
fn counter_decreases_component_switches_and_refusals_break_unit_increments() {
    let mut c = NetGuidCache::new();
    group(&mut c, 1, SPEED, &[(7, "NumCollisions", 4158096383)]);
    for id in [6, 8] {
        subobject(&mut c, id, 130, "FiniteSpeedMovement");
    }
    let inputs = [
        (6, 1_u32, 32),
        (6, 3, 32),
        (6, 2, 32),
        (8, 1, 32),
        (8, 2, 31),
        (8, 1, 32),
    ];
    let rows: Vec<_> = inputs
        .into_iter()
        .map(|(obj, n, width)| {
            let mut f = row(
                130,
                Some(obj),
                SPEED,
                (7, "NumCollisions", Some(4158096383)),
                n.to_le_bytes().to_vec(),
            );
            f.bit_count = width;
            f
        })
        .collect();
    let h = query(&c, &[open(130, RECON)], &rows, "11.06");
    let edits: Vec<_> = h
        .collisions
        .iter()
        .map(|v| (v.delta(), v.initial))
        .collect();
    assert_eq!(
        edits,
        [
            (None, true),
            (Some(2), false),
            (None, false),
            (None, false),
            (None, false)
        ]
    );
}

#[test]
fn precalculated_collision_counter_needs_its_own_declaration_and_component() {
    const CRC: u32 = 4158096383;
    for (outer, declaration, width, projected, issue) in [
        (130, CRC, 32, None, None),
        (130, CRC, 32, Some(1), None),
        (130, CRC, 31, None, Some(Issue::Window)),
        (132, CRC, 32, None, Some(Issue::Component)),
        (130, CRC + 1, 32, None, Some(Issue::Declaration)),
        (130, CRC, 32, Some(2), Some(Issue::Projection)),
    ] {
        let mut cache = NetGuidCache::new();
        group(&mut cache, 1, PRECALC, &[(7, "NumCollisions", declaration)]);
        subobject(&mut cache, 6, outer, "PrecalculatedProjectileMovement");
        let mut counter = row(
            130,
            Some(6),
            PRECALC,
            (7, "NumCollisions", Some(CRC)),
            1_u32.to_le_bytes().to_vec(),
        );
        counter.bit_count = width;
        if let Some(n) = projected {
            counter.value = FieldValue::I64(n);
        }
        let h = query(&cache, &[open(130, CURVE)], &[counter], "13.11");
        assert_eq!(h.refused.len(), usize::from(issue.is_some()));
        assert_eq!(h.refused.first().map(|r| r.issue), issue);
        assert_eq!(h.collisions.len(), usize::from(issue.is_none()));
        if let Some(c) = h.collisions.first() {
            assert_eq!((c.count, c.delta()), (1, None));
        }
    }
}

#[test]
fn trail_handle_changes_between_legacy_and_modern_builds() {
    let mut c = NetGuidCache::new();
    let fields = [
        (14, "TrailPosition", 3110715024),
        (15, "TrailPosition", 3110715024),
    ];
    group(&mut c, 1, RECON, &fields);
    for (version, h) in [("11.06", 14), ("11.10", 14), ("12.00", 15), ("13.11", 15)] {
        let rows: Vec<_> = fields
            .iter()
            .map(|&(slot, name, crc)| row(130, None, RECON, (slot, name, Some(crc)), vec![0; 24]))
            .collect();
        let history = query(&c, &[open(130, RECON)], &rows, version);
        assert_eq!(history.trails.len(), 1);
        assert_eq!(history.trails[0].at.field_row_ordinal, h - 14);
    }
}

fn predicted() -> (NetGuidCache, Vec<FieldRecord>) {
    let mut c = NetGuidCache::new();
    let cnc = format!("{PRECALC}_ClassNetCache");
    group(&mut c, 1, &cnc, &[(0, "MulticastSetPath", 2336552129)]);
    group(
        &mut c,
        2,
        &format!("{PRECALC}:MulticastSetPath"),
        &[
            (0, "NetworkedProjectilePath", 2930105559),
            (1, "Timestamp", 428236735),
            (2, "248", 3297288707),
            (3, "Velocity", 3164680651),
        ],
    );
    subobject(&mut c, 6, 130, "PrecalculatedProjectileMovement");
    let mut raw = [packed(1), packed(1)].concat();
    let mut rows = Vec::new();
    for (slot, label, bytes) in [
        (1, "ElapsedSeconds", vec![0; 4]),
        (
            2,
            "Location",
            [1., 2., 3.]
                .into_iter()
                .flat_map(f64::to_le_bytes)
                .collect(),
        ),
        (3, "Velocity", vec![0; 24]),
    ] {
        raw.extend(packed(slot + 1));
        raw.extend(packed(bytes.len() as u32 * 8));
        raw.extend_from_slice(&bytes);
        let key = format!("{}[0].{label}", forecast::PATH);
        rows.push(row(130, Some(6), &cnc, (0, &key, None), bytes));
    }
    raw.extend([0, 0]);
    rows.push(row(
        130,
        Some(6),
        &cnc,
        (0, forecast::PATH, Some(2930105559)),
        raw,
    ));
    (c, rows)
}

#[test]
fn relative_prediction_is_independent_of_optional_expansion() {
    let (c, mut rows) = predicted();
    for expected in [Expansion::Verified, Expansion::Invalid, Expansion::Absent] {
        if expected == Expansion::Invalid {
            let mut raw = vec![0; 24];
            raw[7] = 128;
            rows[2].raw_bits = Some(raw.into());
        }
        let inputs = if expected == Expansion::Absent {
            &rows[3..]
        } else {
            &rows
        };
        let h = query(&c, &[open(130, CURVE)], inputs, "12.01");
        assert_eq!(h.paths.len(), 1, "{:?}", h.refused);
        let plan = &h.paths[0];
        assert_eq!(plan.children, expected);
        assert_eq!(plan.points[0].location, [1., 2., 3.]);
        assert!(h.groups.is_empty() && h.trails.is_empty() && h.movement.is_empty());
    }
}

#[test]
fn wrong_projectile_or_bad_parent_disables_predictions() {
    let (c, mut rows) = predicted();
    assert!(
        query(&c, &[open(130, RECON)], &rows, "13.11")
            .paths
            .is_empty()
    );
    rows[3].bit_count -= 1;
    let h = query(&c, &[open(130, CURVE)], &rows, "13.11");
    assert_eq!(h.refused[0].field, Field::Prediction);
    assert!(h.paths.is_empty());
}
