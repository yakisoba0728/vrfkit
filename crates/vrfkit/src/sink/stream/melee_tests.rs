//! Complete calls and live references for the optional melee observation.

use super::*;
use crate::sink::test_fixtures::Rig;
use crate::wire::{Error, MELEE_RPC, Route, Value};
use vrf_testkit::replay::{melee_hit, melee_rpc};
use vrf_testkit::{BitWrite, BitWriter, pack};

const CNC: &str = "/Script/ShooterGame.MeleeAttackStateComponent_ClassNetCache";
const ARGS: &str = "/Script/ShooterGame.MeleeAttackStateComponent:MulticastHitImpact";

fn fixture(version: &str, optional: bool) -> Rig {
    let mut rig = Rig::default();
    rig.records.set_wire_capture(
        crate::wire::Routes::ALL,
        &format!("++Ares-Core+release-{version}"),
    );
    rig.declare_group(1, CNC, 2, [(1, MELEE_RPC, 1_443_370_584)]);
    let fields = [
        (0, "HitResult", 39_301_996),
        (1, "bWasBackstab", 1_816_745_053),
    ];
    rig.declare_group(
        2,
        ARGS,
        2,
        fields.into_iter().take(1 + usize::from(optional)),
    );
    for (guid, path, outer) in [
        (42, "MeleeAttackState_Alt", Some(22)),
        (299, "/Game/Environment/PhysicalMaterials/M_Synthetic", None),
        (301, "M_Synthetic", Some(299)),
        (502, "CharacterMesh0", Some(500)),
    ] {
        rig.cache
            .set_net_guid_path(guid, path, outer.map(NetworkGuid))
            .unwrap();
    }
    rig
}

fn emit(sink: &mut ExportSink<'_>, bits: &BitWriter) {
    let (raw, n) = bits.finish();
    sink.set_current_group_path(CNC.into());
    sink.current_actor_guid = 22;
    sink.current_object_guid = Some(42);
    sink.on_rpc(1, n, BitReader::with_bit_len(&raw, n.into()).unwrap());
}

#[test]
fn impact_parameters_stay_with_their_original_call_and_raw_row() {
    let mut rig = fixture("13.11", true);
    let mut sink = rig.sink();
    let hit = melee_hit(0x69, Some("Head"));
    for backstab in [None, Some(true), None] {
        emit(&mut sink, &melee_rpc(&hit, backstab));
    }
    sink.records.finish_wire_block(sink.cache);
    let wire = sink.records.wire.as_ref().unwrap();
    assert_eq!(wire.rows.len(), 3);
    assert_eq!(sink.records.fields.len(), 4);
    for (obs, range) in wire.rows.iter().zip([0..1, 1..3, 3..4]) {
        assert_eq!(obs.route, Route::MeleeImpact);
        assert_eq!(obs.fields, range);
        let Ok(Value::MeleeImpact(impact)) = &obs.value else {
            panic!("{:?}", obs.value);
        };
        let first = &sink.records.fields[range.start];
        assert!(first.value.is_none());
        assert_eq!(first.raw_bits.as_deref(), Some(pack(&hit).as_slice()));
        assert_eq!(first.actor_net_guid, 22);
        assert_eq!(impact.was_backstab, (range.len() == 2).then_some(true));
        assert_eq!(impact.hit.actor_net_guid, 500);
        assert_eq!(impact.hit.bone_name.as_deref(), Some("Head"));
    }
    let n = wire.counts.get(Route::MeleeImpact);
    assert_eq!((n.observed, n.decoded, n.elements, n.leaves), (3, 3, 3, 4));
    assert_eq!(n.consumed_bits, 3 * hit.len() as u64 + 1);
}

#[test]
fn impacts_require_the_measured_branch_and_each_written_member() {
    let hit = melee_hit(0x79, None);
    for version in [
        "11.06",
        "12.09",
        "12.10",
        "12.11",
        "13.00",
        "13.01",
        "china-13.11",
    ] {
        let mut rig = fixture(version, false);
        let mut sink = rig.sink();
        emit(&mut sink, &melee_rpc(&hit, None));
        emit(&mut sink, &melee_rpc(&hit, Some(true)));
        let wire = sink.records.wire.as_ref().unwrap();
        assert_eq!(wire.rows.len(), 2);
        let n = wire.counts.get(Route::MeleeImpact);
        if matches!(version, "12.10" | "12.11" | "13.00") {
            assert_eq!((n.unmeasured, n.decoded, n.leaves), (2, 0, 0));
        } else {
            assert!(wire.rows[0].value.is_ok());
            assert_eq!(wire.rows[1].value, Err(Error::Declaration));
            assert_eq!((n.decoded, n.declaration_refusals, n.leaves), (1, 1, 1));
        }
    }
}

#[test]
fn changed_live_signature_state_material_or_component_owner_is_refused() {
    let rpc = melee_rpc(&melee_hit(0x61, Some("Spine1")), Some(true));
    for change in 0..9 {
        let mut rig = fixture("13.05", true);
        if change < 3 {
            let (group, handle, name) = [
                (1, 1, MELEE_RPC),
                (2, 0, "HitResult"),
                (2, 1, "bWasBackstab"),
            ][change];
            rig.cache
                .set_field_on_group(
                    group,
                    vrf_schema::NetFieldExport {
                        handle,
                        name: name.into(),
                        compatible_checksum: 1,
                    },
                )
                .unwrap();
        } else {
            let (guid, path, outer) = match change {
                3 => (42, "Other", Some(22)),
                4 => (42, "MeleeAttackState_Alt", Some(24)),
                5 => (301, "Other", Some(299)),
                6 => (299, "/Other/M_Synthetic", None),
                7 => (502, "Mesh", None),
                _ => (502, "Mesh", Some(504)),
            };
            rig.cache
                .set_net_guid_path(guid, path, outer.map(NetworkGuid))
                .unwrap();
        }
        let mut sink = rig.sink();
        emit(&mut sink, &rpc);
        let wire = sink.records.wire.as_ref().unwrap();
        assert_eq!(wire.rows[0].value, Err(Error::Declaration), "{change}");
        let n = wire.counts.get(Route::MeleeImpact);
        assert_eq!((n.declaration_refusals, n.consumed_bits), (1, 0));
    }
}

#[test]
fn a_broken_impact_does_not_capture_a_later_flag() {
    let mut rig = fixture("13.05", true);
    let mut sink = rig.sink();
    let hit = melee_hit(0x79, None);
    let mut truncated = melee_rpc(&hit, None);
    truncated.pop();
    let mut suffix = melee_rpc(&hit, Some(true));
    suffix.push(false);
    for bad in [truncated, suffix, melee_rpc(&hit, Some(false)), vec![]] {
        emit(&mut sink, &bad);
        emit(&mut sink, &melee_rpc(&hit, None));
    }
    let wire = sink.records.wire.as_ref().unwrap();
    let mut start = 0;
    for (i, obs) in wire.rows.iter().enumerate() {
        assert_eq!(obs.fields.start, start);
        assert!(!obs.fields.is_empty());
        start = obs.fields.end;
        assert_eq!(matches!(obs.value, Err(Error::Melee(_))), i % 2 == 0);
    }
    assert_eq!(start, sink.records.fields.len());
    let n = wire.counts.get(Route::MeleeImpact);
    assert_eq!(
        (n.observed, n.decoded, n.wire_errors, n.leaves),
        (8, 4, 4, 4)
    );
}

fn ability_hit(flags: u8, marker: bool, face: Option<i32>) -> BitWriter {
    let mut bits = melee_hit(flags, None);
    let material = bits.len() - (16 + 16 + 8 + 32 + 16 + 9 + 8);
    if marker {
        bits[material + 17] = true;
        bits[material + 73] = true;
    }
    if face.is_none() {
        bits.splice(material..material + 16, [false; 8]);
    }
    if let Some(index) = face {
        let code = bits.split_off(bits.len() - 8);
        bits.i32(index).extend_bits(&code);
    }
    bits
}

fn receiver(slot: &str, second: bool) -> String {
    let suffix = if second { "_SecondWire" } else { "" };
    let name = format!("GameObject_Gumshoe_{slot}_TripWire{suffix}");
    format!("/Game/Characters/Gumshoe/S0/Ability_{slot}/{name}.{name}_C")
}

fn tripwire(version: &str, slot: &str, second: bool) -> (Rig, String) {
    let mut rig = fixture(version, false);
    let path = format!("{}_ClassNetCache", receiver(slot, second));
    let args = format!("{}:SetTripWireLocation", receiver(slot, false));
    rig.cache
        .set_net_guid_path(503, "Body", Some(NetworkGuid(501)))
        .unwrap();
    rig.declare_group(3, &path, 2, [(1, "SetTripWireLocation", 129904656)]);
    rig.declare_group(
        4,
        args,
        2,
        [
            (0, "HitResultMarker1", 1782917251),
            (1, "HitResultMarker2", 748101095),
        ],
    );
    (rig, path)
}

fn markers(sink: &mut ExportSink<'_>, path: &str, one: &BitWriter, two: &BitWriter, mask: u32) {
    sink.current_actor_guid = 30;
    sink.set_current_group_path(path.into());
    let mut body = BitWriter::new();
    body.bit(false);
    for (h, bits) in [(1, one), (2, two)] {
        if mask & h != 0 {
            body.int_packed(h)
                .int_packed(bits.bit_len())
                .extend_bits(bits);
        }
    }
    let (raw, bits) = body.int_packed(0).finish();
    sink.on_rpc(1, bits, BitReader::with_bit_len(&raw, bits.into()).unwrap());
}

#[test]
fn both_tripwire_receivers_use_the_primary_group_without_crossing_call_boundaries() {
    let one = ability_hit(0x79, true, None);
    let two = ability_hit(0x59, true, Some(0));
    for second in [false, true] {
        let (mut rig, path) = tripwire("13.11", "4", second);
        let mut sink = rig.sink();
        for mask in [1, 2, 3] {
            markers(&mut sink, &path, &one, &two, mask);
        }
        let wire = sink.records.wire.as_ref().unwrap();
        assert_eq!(wire.rows.len(), 3);
        for (obs, range) in wire.rows.iter().zip([0..1, 1..2, 2..4]) {
            assert_eq!(obs.fields, range);
            if obs.fields.len() == 1 {
                assert_eq!(
                    obs.value,
                    Err(Error::Hit(vrf_decode::hit_result::Error::Framing))
                );
            }
        }
        let counts = wire.counts.get(Route::TripWire);
        assert_eq!(
            (counts.decoded, counts.wire_errors, counts.leaves),
            (1, 2, 2)
        );
        let obs = &wire.rows[2];
        let Ok(Value::TripWire(hits)) = &obs.value else {
            panic!("{:?}", obs.value)
        };
        assert_eq!(hits[0].physical_material_net_guid, 0);
        assert_eq!(hits[1].physical_material_net_guid, 301);
        assert_eq!(hits[1].face_index, Some(0));
        let source = obs.source(&sink.records.fields).unwrap();
        assert_eq!(source.len(), 2);
        assert_eq!(source[0].raw_bits.as_deref(), Some(pack(&one).as_slice()));
        assert_eq!(source[1].raw_bits.as_deref(), Some(pack(&two).as_slice()));
    }
}

#[test]
fn tripwire_receivers_require_the_build_layout_inherited_marker_and_matching_outer() {
    let one = ability_hit(0x79, true, None);
    let rejected = ability_hit(0x59, true, Some(7));
    let accepted = ability_hit(0x59, true, Some(13));
    for (version, slot, other) in [("11.06", "E", "4"), ("13.11", "4", "E")] {
        for second in [false, true] {
            let (mut rig, path) = tripwire("13.09", slot, second);
            let mut sink = rig.sink();
            markers(&mut sink, &path, &one, &rejected, 3);
            let wire = sink.records.wire.as_ref().unwrap();
            assert_eq!(wire.rows.len(), 1);
            assert_eq!(wire.rows[0].fields, 0..2);
            assert_eq!(wire.rows[0].value, Err(Error::Unmeasured));
            let n = wire.counts.get(Route::TripWire);
            assert_eq!((n.observed, n.decoded, n.unmeasured), (1, 0, 1));
            assert_eq!((n.leaves, n.consumed_bits), (0, 0));

            let (mut rig, path) = tripwire(version, slot, second);
            let wrong = format!("{}_ClassNetCache", receiver(other, second));
            rig.declare_group(5, &wrong, 2, [(1, "SetTripWireLocation", 129904656)]);
            let mut sink = rig.sink();
            markers(&mut sink, &path, &one, &accepted, 3);
            markers(&mut sink, &wrong, &one, &rejected, 3);
            markers(&mut sink, &path, &one, &accepted, 3);
            for (crc, marker) in [(748101096, &rejected), (748101095, &accepted)] {
                let changed = vrf_schema::NetFieldExport {
                    handle: 1,
                    name: "HitResultMarker2".into(),
                    compatible_checksum: crc,
                };
                assert!(sink.cache.set_field_on_group(4, changed).unwrap());
                markers(&mut sink, &path, &one, marker, 3);
            }
            for (outer, marker) in [(505, &rejected), (501, &accepted)] {
                sink.cache
                    .set_net_guid_path(503, "Body", Some(NetworkGuid(outer)))
                    .unwrap();
                markers(&mut sink, &path, &one, marker, 3);
            }
            let wire = sink.records.wire.as_ref().unwrap();
            assert_eq!(wire.rows.len(), 7);
            for (i, row) in wire.rows.iter().enumerate() {
                assert_eq!(row.fields, 2 * i..2 * i + 2);
                if i % 2 == 1 {
                    assert_eq!(row.value, Err(Error::Declaration), "{version} {second} {i}");
                } else {
                    let Ok(Value::TripWire(pair)) = &row.value else {
                        panic!("{version} {second} {i} {:?}", row.value)
                    };
                    assert_eq!(pair[1].face_index, Some(13));
                }
            }
            let n = wire.counts.get(Route::TripWire);
            assert_eq!((n.observed, n.decoded, n.leaves), (7, 4, 8));
            assert_eq!((n.declaration_refusals, n.wire_errors), (3, 0));
            assert_eq!(n.consumed_bits, 4 * (one.len() + accepted.len()) as u64);
        }
    }
}

#[test]
fn breach_properties_follow_projectile_slot_changes_and_live_references() {
    const SHOT: &str = "/Game/Characters/Breach/S0/Ability_Q/Projectile_Breach_Q_ThroughWalls_Flash.Projectile_Breach_Q_ThroughWalls_Flash_C";
    for (version, slot, wrong_outer, expected) in [
        ("11.06", 14, false, 2),
        ("11.06", 15, false, 0),
        ("13.11", 15, false, 2),
        ("13.11", 14, false, 0),
        ("13.11", 15, true, 0),
        ("13.09", 15, false, 0),
    ] {
        let mut rig = fixture(version, false);
        rig.declare_group(
            3,
            SHOT,
            slot + 2,
            [
                (slot, "EntranceResults", 2081587991),
                (slot + 1, "ExitResults", 3834864442),
            ],
        );
        if wrong_outer {
            rig.cache
                .set_net_guid_path(502, "Body", Some(NetworkGuid(504)))
                .unwrap();
        }
        let mut sink = rig.sink();
        sink.set_current_group_path(SHOT.into());
        sink.current_actor_guid = 30;
        for (h, flags) in [(slot, 0x79), (slot + 1, 0x78)] {
            let (raw, n) = ability_hit(flags, false, None).finish();
            sink.on_field(h, n, BitReader::with_bit_len(&raw, n.into()).unwrap());
        }
        sink.records.finish_wire_block(sink.cache);
        let wire = sink.records.wire.as_ref().unwrap();
        assert_eq!(wire.rows.len(), 2);
        assert_eq!(wire.rows[0].route, Route::EntranceResults);
        assert_eq!(wire.rows[1].route, Route::ExitResults);
        assert_eq!(
            wire.rows
                .iter()
                .filter(|v| matches!(v.value, Ok(Value::Hit(_))))
                .count(),
            expected
        );
        assert_eq!(sink.records.fields.len(), 2);
        if expected == 2 {
            for hit in &wire.rows {
                let Ok(Value::Hit(hit)) = &hit.value else {
                    panic!()
                };
                assert_eq!(hit.actor_net_guid, 500);
                assert_eq!(hit.component_net_guid, 502);
            }
        }
    }
}
