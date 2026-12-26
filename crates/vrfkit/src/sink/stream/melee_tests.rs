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
