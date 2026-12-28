use super::*;
use crate::gameplay::tests::{batch, group_sized};
use std::collections::{BTreeMap, BTreeSet};
use vrf_schema::NetGuidCache;

const ROLES: [(u32, &str, u32); 2] = [(3, "216", 4_109_980_037), (12, "215", 1_710_918_439)];

fn decoder(v: &str) -> Decoder {
    Decoder::for_branch(&format!("++Ares-Core+release-{v}")).unwrap()
}

fn group(path: &str, slots: u32, fields: &[(u32, &str, u32)]) -> NetGuidCache {
    let mut cache = NetGuidCache::new();
    group_sized(&mut cache, 1, path, slots, fields.iter().copied());
    cache
}

#[test]
fn client_slots_are_independent_of_the_live_catalog() {
    let mut counts = [0; 4];
    let mut different = BTreeMap::new();
    let mut agents = BTreeSet::new();
    for s in specs() {
        agents.insert(s.agent);
        assert_eq!(s.live, super::super::lookup(s.path));
        assert_eq!(s.ui_slot.is_some(), s.client_ability.is_some());
        match (s.live.and_then(|x| x.ability), s.ui_slot) {
            (Some(a), Some(slot)) if a.slot == slot => counts[0] += 1,
            (Some(a), Some(slot)) => {
                assert_eq!(a.slot, Slot::Passive);
                *different.entry((a.agent, slot)).or_insert(0) += 1;
                counts[1] += 1;
            }
            (Some(_), None) => counts[2] += 1,
            (None, Some(_)) => counts[3] += 1,
            _ => panic!("unlinked class"),
        }
        assert!(lookup(s.path.rsplit_once('.').unwrap().1).is_none());
        assert!(lookup(&s.path.to_ascii_lowercase()).is_none());
        assert!(lookup(&format!("{}_GEN_VARIABLE", s.path)).is_none());
        assert_eq!(
            s.path.split('/').nth(3),
            s.agent.character_class().split('/').nth(3)
        );
    }
    assert_eq!((specs().len(), agents.len()), (433, 30));
    assert_eq!(counts, [334, 8, 48, 43]);
    assert_eq!(
        different,
        BTreeMap::from([
            ((Agent::Rift, Slot::Ultimate), 5),
            ((Agent::Sequoia, Slot::Ability2), 1),
            ((Agent::Vampire, Slot::Ability1), 2),
        ])
    );
    let updraft = specs()
        .iter()
        .find(|s| s.client_ability == Some("Updraft"))
        .unwrap();
    assert_eq!(
        (updraft.agent, updraft.ui_slot),
        (Agent::Wushu, Some(Slot::Ability1))
    );
    let darts: Vec<_> = specs()
        .iter()
        .filter(|s| s.path.ends_with(".GameObject_Hunter_E_Drone_RevealDart_C"))
        .collect();
    assert_eq!(darts.len(), 2);
    assert!(darts[0].live.is_some());
    assert!(darts[1].path.contains("/Other/") && darts[1].live.is_none());
}

#[test]
fn no_implied_build_or_overwriting_repeated_supplementary_values() {
    assert_eq!(CLIENT_BUILD, None);
    let mut totals = [0; 4];
    for s in specs() {
        let mut fields = [0; 2];
        for m in s.measurements() {
            assert!(m.source_asset.starts_with("/Game/") && !m.field.is_empty());
            let index = usize::from(matches!(m.metric, Metric::Additional(_)));
            if index == 0 {
                assert_eq!(s.measurement(m.metric), Some(m));
            }
            fields[index] += 1;
        }
        for i in 0..2 {
            totals[i] += fields[i];
            totals[i + 2] += usize::from(fields[i] != 0);
        }
    }
    assert_eq!(totals, [143, 250, 73, 113]);
    assert_eq!(tuning().len(), 28);
    let smoke = specs()
        .iter()
        .find(|s| s.path.ends_with(".GameObject_Iris_E_Smoke_C"))
        .unwrap();
    let key = Metric::Additional("SmokeExpandDuration");
    assert!(smoke.measurement(key).is_none());
    let values: Vec<_> = smoke
        .measurements()
        .iter()
        .filter(|m| m.metric == key)
        .map(|m| (m.value, m.unit))
        .collect();
    assert_eq!(
        values,
        [(500.0, Unit::Milliseconds), (750.0, Unit::Milliseconds)]
    );
    assert!(smoke.measurement(Metric::Length).is_none());
}

#[test]
fn every_body_and_ability_group_resolves_only_in_its_own_scope() {
    let mut seen = [0; 5];
    let versions: Vec<_> = include_str!("classes.tsv")
        .lines()
        .nth(1)
        .unwrap()
        .strip_prefix("# ")
        .unwrap()
        .split_whitespace()
        .map(decoder)
        .collect();
    assert_eq!((versions.len(), data::BODIES.len()), (29, 30));
    for s in specs() {
        let mut opened = false;
        let mut referenced = false;
        for &d in &versions {
            for scope in [Scope::Main, Scope::Checkpoint] {
                let e = s.evidence(d, scope);
                opened |= e.opened;
                referenced |= e.static_reference;
                if let Some(slots) = e.slots {
                    let cache = group(s.path, slots, &ROLES);
                    let hit = registered(s.path, PacketSchema(&cache), d, scope).unwrap();
                    assert_eq!(hit.path, s.path);
                    seen[0] += 1;
                }
            }
        }
        seen[1] += usize::from(opened);
        seen[2] += usize::from(referenced);
        seen[3] += usize::from(referenced && s.live.is_none());
        assert!(!opened || s.live.is_some());
    }
    for (agent, groups) in data::BODIES.iter() {
        let path = agent.character_class();
        for &d in &versions {
            for scope in [Scope::Main, Scope::Checkpoint] {
                if let Some(slots) = groups.slots(d, scope) {
                    let cache = group(path, slots, &ROLES);
                    assert_eq!(
                        registered_agent(path, PacketSchema(&cache), d, scope),
                        Some(*agent)
                    );
                    assert!(registered(path, PacketSchema(&cache), d, scope).is_none());
                    seen[4] += 1;
                }
            }
        }
    }
    assert_eq!(seen[0] + seen[4], 11_714);
    assert_eq!(seen[1..4], [389, 134, 10]);
}

#[test]
fn opens_require_live_roles_exact_slot_count_and_independent_stream_evidence() {
    let s = specs()
        .iter()
        .find(|s| s.path.ends_with(".GameObject_Iris_E_Smoke_C"))
        .unwrap();
    let d = decoder("china-13.11");
    let cache = group(s.path, 17, &ROLES);
    let schema = PacketSchema(&cache);
    let rows = ["open", "dormant", "open", "close"].map(|event| ActorRecord {
        event,
        actor_net_guid: 14,
        class_path: Some(s.path.into()),
        ..Default::default()
    });
    let packet = ReplayRecords {
        schema,
        actors: &rows,
        ..batch(&[], &[])
    };
    assert_eq!(opens(packet, d, Scope::Main).count(), 2);
    assert_eq!(opens(packet, d, Scope::Checkpoint).count(), 0);
    assert!(registered(s.path, schema, d, Scope::Checkpoint).is_some());
    assert!(registered(s.path, schema, decoder("11.06"), Scope::Main).is_none());
    assert!(registered(s.path, schema, decoder("13.01"), Scope::Main).is_none());
    for (h, n, c) in [
        (3, "215", ROLES[0].2),
        (3, "216", 0),
        (2, "216", ROLES[0].2),
    ] {
        let cache = group(s.path, 17, &[(h, n, c), ROLES[1]]);
        assert!(registered(s.path, PacketSchema(&cache), d, Scope::Main).is_none());
    }
    assert!(registered(s.path, PacketSchema::empty(), d, Scope::Main).is_none());
}

#[test]
fn opening_codes_need_one_matching_open_and_the_live_component_or_smoke_class() {
    use crate::gameplay::tests::{open, packet};
    use crate::{FieldRecord, FieldValue};
    let d = decoder("13.11");
    let smoke = specs()
        .iter()
        .find(|s| s.path.ends_with(".GameObject_Iris_E_Smoke_C"))
        .unwrap()
        .path;
    for (path, group_name, crc, h, name, obj, value, width, expected) in [
        (smoke, smoke, 2250887200, 15, "200", None, 1, 3, "State"),
        (
            ESCAPE,
            "/Script/ShooterGame.ExternalResourceComponent",
            4096927958,
            3,
            "ExternalSlot",
            Some(8),
            4,
            8,
            "ExternalSlot",
        ),
    ] {
        let actor = open(6, path);
        let mut cache = if path == group_name {
            group(path, 17, &[ROLES[0], ROLES[1], (h, name, crc)])
        } else {
            let mut cache = group(path, 64, &ROLES);
            group_sized(&mut cache, 2, group_name, 5, [(h, name, crc)]);
            cache
        };
        let row = FieldRecord {
            time_ms: 0,
            packet_id: 0,
            channel_index: 6,
            actor_net_guid: 6,
            object_net_guid: obj,
            group_path: group_name.into(),
            handle: h,
            field_name: Some(name.into()),
            compatible_checksum: Some(crc),
            bit_count: width,
            raw_bits: Some(vec![value].into()),
            value: FieldValue::None,
        };
        let actors = std::slice::from_ref(&actor);
        let rows = std::slice::from_ref(&row);
        let hit = opening_codes(packet(&cache, actors, rows), d, Scope::Main)
            .next()
            .unwrap();
        assert_eq!((hit.row_index, hit.spec.path), (0, path));
        assert!(std::ptr::eq(hit.actor, &actor));
        assert_eq!(
            (hit.code.signature.property, hit.code.value),
            (expected, value)
        );
        assert_eq!(
            opening_codes(packet(&cache, actors, rows), d, Scope::Checkpoint).count(),
            usize::from(obj.is_some())
        );
        for bad in [
            ActorRecord {
                event: "close",
                ..actor.clone()
            },
            ActorRecord {
                channel_index: 7,
                ..actor.clone()
            },
            ActorRecord {
                actor_net_guid: 8,
                ..actor.clone()
            },
            ActorRecord {
                packet_id: 1,
                ..actor.clone()
            },
            open(6, if obj.is_none() { ESCAPE } else { smoke }),
        ] {
            assert_eq!(
                opening_codes(packet(&cache, &[bad], rows), d, Scope::Main).count(),
                0
            );
        }
        assert_eq!(
            opening_codes(
                packet(&cache, &[actor.clone(), actor.clone()], rows),
                d,
                Scope::Main
            )
            .count(),
            0
        );
        let wrong = FieldRecord {
            value: FieldValue::I64(9),
            ..row.clone()
        };
        assert_eq!(
            opening_codes(packet(&cache, actors, &[wrong]), d, Scope::Main).count(),
            0
        );
        crate::gameplay::tests::set_field(&mut cache, 1, 3, "216", 1234);
        assert_eq!(
            opening_codes(packet(&cache, actors, rows), d, Scope::Main).count(),
            0
        );
    }
}
