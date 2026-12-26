//! Exercise the callbacks that actually own the parent bits. Every fixture
//! is synthetic, including the declarations and component registry.
use super::*;
use crate::sink::test_fixtures::{Rig, rpc_parameter};
use crate::wire::{Error, GameplayEffectSource::*, Routes, Value};
use vrf_testkit::{
    BitWrite, BitWriter,
    gameplay_effects::{body, fields, tail},
};

const COMPONENT: &str = "/Script/ShooterGame.AresAbilitySystemComponent";
const CNC: &str = "/Script/ShooterGame.AresAbilitySystemComponent_ClassNetCache";
const SYSTEM: &str = "AresAbilitySystem";
const TRAP: &str = "AbilitySystemComp";
const MEMBERS: &[(u32, &str, u32)] = &[
    (26, "Def", 570893483),
    (27, "ModifiedAttributes", 3258848653),
    (28, "AttributeName", 790947287),
    (29, "Attribute", 840314780),
    (30, "AttributeOwner", 3584088066),
    (31, "TotalMagnitude", 2062819912),
    (33, "Duration", 1438116795),
    (34, "Period", 3375425322),
    (35, "ChanceToApplyToTarget", 1101390352),
    (36, "DynamicGrantedTags", 1991420379),
    (37, "DynamicAssetTags", 4037501619),
    (38, "Modifiers", 2195913871),
    (39, "EvaluatedMagnitude", 3233976608),
    (41, "StackCount", 4254687405),
    (42, "GrantedAbilitySpecs", 2733838550),
    (45, "EffectContext", 176308257),
    (46, "Level", 2278404425),
    (47, "PredictionKey", 547449980),
    (48, "GrantedAbilityHandles", 3806340731),
    (51, "StartServerWorldTime", 3431521511),
];

fn fixture(version: &str, skip: &[u32]) -> Rig {
    let mut rig = Rig::default();
    rig.records
        .set_wire_capture(Routes::ALL, &format!("++Ares-Core+release-{version}"));
    rig.declare_group(
        1,
        CNC,
        37,
        [(1, "ActiveGameplayEffects", 1607966964)]
            .into_iter()
            .filter(|f| !skip.contains(&f.0)),
    );
    rig.declare_group(
        2,
        COMPONENT,
        63,
        MEMBERS.iter().copied().filter(|f| !skip.contains(&f.0)),
    );
    for (id, path, parent) in [
        (102, ABILITIES_AND_BUFFS_COMPONENT, Some(8)),
        (104, SYSTEM, Some(8)),
        (106, TRAP, Some(8)),
        (191, "AttributeOwner", None),
        (301, "Definition", None),
        (411, "Default__GameObject_Nox_WallTrap_C", Some(413)),
        (
            413,
            "/Game/Characters/Nox/S0/Ability_Q/GameObject_Nox_WallTrap",
            None,
        ),
    ] {
        if !skip.contains(&id) {
            rig.cache
                .set_net_guid_path(id, path, parent.map(NetworkGuid))
                .unwrap();
        }
    }
    set_channel_archetype(&mut rig.state, 9, NetworkGuid(8), NetworkGuid(411));
    rig
}

fn prepare(rig: &mut Rig, kind: GameplayEffectSource, cp: bool) -> ExportSink<'_> {
    let mut sink = rig.sink();
    let (id, group) = match kind {
        AbilitiesAndBuffs => (102, ABILITIES_AND_BUFFS_COMPONENT),
        Chained => (102, COMPONENT),
        RepLayoutTail => (104, COMPONENT),
        Named => (104, CNC),
        WallTrap | WallTrapTail => (106, TRAP),
    };
    if cp {
        sink.enable_checkpoint_block_context(
            vrf_export::CheckpointIdentity::new(1, "snapshot"),
            0,
            0,
        );
    }
    sink.set_current_group_path(group.into());
    sink.current_channel = 9;
    sink.current_actor_guid = 8;
    sink.current_object_guid = Some(id);
    sink
}

fn emit(
    rig: &mut Rig,
    kind: GameplayEffectSource,
    cp: bool,
    b: &BitWriter,
) -> Result<Value, Error> {
    let mut sink = prepare(rig, kind, cp);
    let (raw, n) = if kind == Named {
        b.finish()
    } else {
        tail(1, b).finish()
    };
    let bits = BitReader::with_bit_len(&raw, n.into()).unwrap();
    match kind {
        AbilitiesAndBuffs | WallTrap => {
            sink.on_unresolved_class_net_cache_payload(tests::unresolved_failure(8, n), &raw)
        }
        Named => sink.on_rpc(1, n, bits),
        _ => {
            sink.on_rep_layout_tail(NetworkGuid(8), n, bits);
        }
    }
    sink.records.finish_wire_block(sink.cache);
    let fields = &sink.records.fields;
    let expected = if matches!(kind, Chained | AbilitiesAndBuffs) {
        b.finish()
    } else {
        (raw, n)
    };
    let last = fields.last().unwrap();
    assert_eq!(last.bit_count, expected.1);
    assert_eq!(last.raw_bits.as_deref(), Some(expected.0.as_slice()));
    if kind == AbilitiesAndBuffs {
        assert_eq!(fields.len(), 2);
        assert_eq!(
            fields[0].field_name.as_deref(),
            Some(UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME)
        );
    }
    let wire = sink.records.wire.as_ref().unwrap();
    assert_eq!(wire.rows.len(), 1);
    let obs = &wire.rows[0];
    assert_eq!(obs.route, Route::GameplayEffects);
    assert_eq!(obs.fields, fields.len() - 1..fields.len());
    let count = wire.counts.get(obs.route);
    assert_eq!(count.observed, 1);
    assert_eq!(count.consumed_bits, u64::from(expected.1) * count.decoded);
    obs.value.clone()
}

#[test]
fn all_six_sources_observe_one_parent_or_body_and_never_double_count_fragments() {
    let b = body(&fields());
    for kind in [
        AbilitiesAndBuffs,
        Chained,
        RepLayoutTail,
        Named,
        WallTrap,
        WallTrapTail,
    ] {
        for cp in [false, true] {
            let mut rig = fixture("13.05", &[]);
            let v = emit(&mut rig, kind, cp, &b);
            if cp && !matches!(kind, Chained | RepLayoutTail) {
                assert_eq!(v, Err(Error::Unmeasured));
                continue;
            }
            let Ok(Value::GameplayEffects { source, delta }) = v else {
                panic!("{kind:?} {v:?}")
            };
            assert_eq!(source, kind);
            assert_eq!(delta.deleted_replication_ids, [55]);
            assert_eq!(
                delta.changed_items[0].modified_attributes[0].name,
                "Example"
            );
            assert_eq!(delta.changed_items[0].evaluated_magnitudes, [0.25, -0.5]);
            let t = rig
                .records
                .wire
                .as_ref()
                .unwrap()
                .counts
                .get(Route::GameplayEffects);
            assert_eq!((t.elements, t.leaves), (2, 16));
        }
    }
}

#[test]
fn verify_only_transmitted_declarations_and_resolve_every_definition_and_owner() {
    let b = body(&fields());
    for skip in MEMBERS.iter().map(|f| f.0).chain([1, 102, 191, 301]) {
        assert_eq!(
            emit(&mut fixture("13.05", &[skip]), AbilitiesAndBuffs, false, &b),
            Err(Error::Declaration),
            "skipped {skip}"
        );
    }
    let mut sparse = fields();
    for (slot, value) in &mut sparse {
        if matches!(slot, 27 | 38) {
            *value = vec![false; 16];
        }
    }
    assert!(
        emit(
            &mut fixture("13.05", &[28, 29, 30, 31, 39, 191]),
            Chained,
            true,
            &body(&sparse)
        )
        .is_ok()
    );
    let mut deletion = BitWriter::new();
    deletion.bit(true).i32(9).i32(7).i32(1).i32(0).i32(91);
    let mut rig = fixture("13.05", &[26, 191, 301]);
    assert!(emit(&mut rig, RepLayoutTail, false, &deletion).is_ok());
    let t = rig
        .records
        .wire
        .as_ref()
        .unwrap()
        .counts
        .get(Route::GameplayEffects);
    assert_eq!((t.elements, t.leaves), (1, 1));
}

#[test]
fn trap_loses_its_identity_on_channel_reuse_and_wrong_build_pairs_are_refused() {
    let b = body(&fields());
    for kind in [WallTrap, WallTrapTail] {
        let mut rig = fixture("13.05", &[]);
        set_channel_archetype(&mut rig.state, 9, NetworkGuid(10), NetworkGuid(411));
        assert_eq!(emit(&mut rig, kind, false, &b), Err(Error::Declaration));
    }
    for (version, kind, cp) in [
        ("12.10", AbilitiesAndBuffs, false),
        ("13.00", Named, false),
        ("13.00", RepLayoutTail, false),
        ("13.03", Chained, true),
        ("13.06", RepLayoutTail, true),
        ("13.06", WallTrap, false),
        ("13.11", WallTrapTail, false),
    ] {
        assert_eq!(
            emit(&mut fixture(version, &[]), kind, cp, &b),
            Err(Error::Unmeasured),
            "{version} {kind:?}"
        );
    }
}

#[test]
fn named_parameter_fragments_without_a_parent_interrupt_but_never_become_an_effect() {
    let mut rig = fixture("13.05", &[]);
    let mut sink = prepare(&mut rig, Named, false);
    let (raw, n) = rpc_parameter(0, &[true, false]);
    sink.on_rpc(1, n, BitReader::with_bit_len(&raw, n.into()).unwrap());
    sink.records.finish_wire_block(sink.cache);
    assert_eq!(sink.records.fields.len(), 1);
    assert_eq!(sink.records.fields[0].bit_count, 2);
    let wire = sink.records.wire.as_ref().unwrap();
    assert_eq!(wire.rows.len(), 1);
    assert_eq!(wire.rows[0].fields, 0..1);
    assert_eq!(wire.rows[0].value, Err(Error::Declaration));
    assert_eq!(wire.counts.get(Route::GameplayEffects).consumed_bits, 0);
}

#[test]
fn retained_child_must_be_the_exact_body_in_the_same_envelope() {
    let b = body(&fields());
    let (raw, n) = tail(1, &b).finish();
    let mut rig = fixture("13.05", &[]);
    assert!(emit(&mut rig, Chained, false, &b).is_ok());
    for change in 0..7 {
        let mut child = rig.records.fields.clone();
        let row = &mut child[0];
        match change {
            0 => row.bit_count -= 1,
            1 => row.raw_bits.as_mut().unwrap()[0] ^= 2,
            2 => row.raw_bits.as_mut().unwrap().push(0),
            3 => row.field_name = Some("Other".into()),
            4 => row.group_path = "Other".into(),
            5 => row.compatible_checksum = Some(1),
            _ => row.handle += 1,
        }
        let mut wire = crate::wire::Capture::new("++Ares-Core+release-13.05", Routes::ALL);
        wire.gameplay_effect(
            &rig.cache,
            &child,
            Chained,
            Some(BitReader::with_bit_len(&raw, n.into()).unwrap()),
            None,
        );
        assert_eq!(
            wire.rows[0].value,
            Err(Error::Declaration),
            "mutation {change}"
        );
    }
}

#[test]
fn permissive_legacy_bare_walk_never_bypasses_the_exact_class_header() {
    let b = body(&fields());
    let mut long = tail(1, &b);
    // Extend the last packed group with a redundant high zero group.
    long[6 + 8] = true;
    long.splice(6 + 16..6 + 16, [false; 8]);
    let mut extra = tail(1, &b);
    extra.extend(tail(1, &b));
    for (payload, expected) in [(long, 1), (extra, 2)] {
        let mut rig = fixture("13.05", &[]);
        let mut sink = prepare(&mut rig, AbilitiesAndBuffs, false);
        let (raw, n) = payload.finish();
        sink.on_unresolved_class_net_cache_payload(tests::unresolved_failure(8, n), &raw);
        assert_eq!(sink.records.fields.len(), expected + 1);
        let wire = sink.records.wire.as_ref().unwrap();
        assert_eq!(wire.rows.len(), expected);
        let t = wire.counts.get(Route::GameplayEffects);
        assert_eq!(
            (t.observed, t.wire_errors, t.consumed_bits),
            (expected as u64, expected as u64, 0)
        );
    }
}

#[test]
fn a_changed_checksum_or_outer_refuses_the_whole_delta() {
    let b = body(&fields());
    for &(handle, name, checksum) in
        MEMBERS
            .iter()
            .chain(&[(1, "ActiveGameplayEffects", 1607966964)])
    {
        let mut rig = fixture("13.05", &[]);
        rig.cache
            .set_field_on_group(
                if handle == 1 { 1 } else { 2 },
                vrf_schema::NetFieldExport {
                    handle,
                    name: name.into(),
                    compatible_checksum: checksum ^ 1,
                },
            )
            .unwrap();
        assert_eq!(emit(&mut rig, Chained, false, &b), Err(Error::Declaration));
    }
    for (name, parent) in [(SYSTEM, 8), (ABILITIES_AND_BUFFS_COMPONENT, 10)] {
        let mut rig = fixture("13.05", &[102]);
        rig.cache
            .set_net_guid_path(102, name, Some(NetworkGuid(parent)))
            .unwrap();
        assert_eq!(
            emit(&mut rig, AbilitiesAndBuffs, false, &b),
            Err(Error::Declaration)
        );
    }
}

#[test]
fn selecting_a_different_route_keeps_the_unresolved_parent_and_raw_child_only() {
    let mut rig = fixture("13.05", &[]);
    rig.records.set_wire_capture(
        Routes::only(&[Route::ActiveEffects]),
        "++Ares-Core+release-13.05",
    );
    let mut sink = prepare(&mut rig, AbilitiesAndBuffs, false);
    let b = body(&fields());
    let (raw, n) = tail(1, &b).finish();
    sink.on_unresolved_class_net_cache_payload(tests::unresolved_failure(8, n), &raw);
    sink.records.finish_wire_block(sink.cache);
    let rows = &sink.records.fields;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].raw_bits.as_deref(), Some(raw.as_slice()));
    assert_eq!(rows[1].raw_bits.as_deref(), Some(b.finish().0.as_slice()));
    let wire = sink.records.wire.as_ref().unwrap();
    assert!(wire.rows.is_empty());
    assert_eq!(wire.counts.get(Route::GameplayEffects), &Default::default());
}
