#![forbid(unsafe_code)]

use super::support::{Plan, RELEASE, registry, row};
use serde_json::{Value, json};
use vrf_data::{BuildId, Catalog, Route, Scope, reflection::INSTANCE_METHODS};
use vrf_decode::wire::combat::project;
use vrf_records::{
    FieldRecord, FieldValue as F, UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as WHOLE,
};
use vrf_testkit::{
    BitBuf, BitWrite,
    effects::melee_hit,
    replication::{array, calls, dense, float, guid, layout, uint},
    schema::{Group, Guid, Snapshot},
};

fn catalog(scope: Scope) -> Catalog {
    Catalog::for_branch(RELEASE, scope).unwrap()
}

fn json_value(value: Option<F>) -> Value {
    let Some(F::Str(text)) = value else {
        panic!("expected structured projection")
    };
    serde_json::from_str(&text).unwrap()
}

fn component(mut field: FieldRecord) -> FieldRecord {
    field.object_net_guid = Some(68);
    field
}

// Change one aspect of each valid value at a time. Corrupting high bits
// must also fail when a cursor could otherwise read the original payload.
fn refuse_mutations(field: &FieldRecord, read: impl Fn(&FieldRecord) -> Option<F>) {
    let mut bad = field.clone();
    bad.bit_count -= 1;
    assert_eq!(read(&bad), None);
    bad.bit_count += 2;
    assert_eq!(read(&bad), None);
    let mut bad = field.clone();
    bad.handle ^= 1;
    assert_eq!(read(&bad), None);
    let mut bad = field.clone();
    bad.compatible_checksum = Some(field.compatible_checksum.unwrap_or_default() ^ 1);
    assert_eq!(read(&bad), None);
    let mut bad = field.clone();
    bad.value = F::Bool(false);
    assert_eq!(read(&bad), None);
    if field.bit_count % 8 != 0 {
        let mut bad = field.clone();
        let mut bytes = field.raw_bits.as_deref().unwrap().to_vec();
        *bytes.last_mut().unwrap() |= 0x80;
        bad.raw_bits = Some(bytes.into());
        assert_eq!(read(&bad), None);
    }
}

#[test]
fn both_break_markers_require_the_matching_actor_and_nine_zero_bits() {
    for class in [
        "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C",
        "/Game/Gear/LightArmorItem.LightArmorItem_C",
    ] {
        let group = Group::cache(1, class, 2).field(0, "OnArmorBreak", 2036006895);
        let mut field = row(&group.path, 0, "OnArmorBreak", 0, &layout(&[]));
        field.compatible_checksum = None;
        let live = registry(Snapshot {
            groups: vec![group],
            ..Default::default()
        });
        let read =
            |r: &FieldRecord| project(catalog(Scope::Main), live.packet_schema(), r, Some(class));
        assert_eq!(read(&field), Some(F::Bool(true)));
        refuse_mutations(&field, read);
        for other in [None, Some("Other")] {
            assert_eq!(
                project(catalog(Scope::Main), live.packet_schema(), &field, other),
                None
            );
        }
        assert_eq!(
            project(
                catalog(Scope::Checkpoint),
                live.packet_schema(),
                &field,
                Some(class)
            ),
            None
        );
        field.raw_bits = Some(vec![1, 0].into());
        assert_eq!(read(&field), None);
        field.raw_bits = None;
        field.bit_count = 0;
        assert_eq!(read(&field), None);
    }
}

#[test]
fn hidden_owner_needs_an_empty_native_slot_and_the_damage_handler() {
    let native = "/Script/ShooterGame.AttachedDamageSectionComponent";
    let basic = "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C";
    let mut snapshot = Snapshot {
        groups: vec![
            Group::new(1, native, 7).field(2, "bAlive", 622178691),
            Group::new(2, basic, 7).field(5, "LastKnownDamageOwner", 205313645),
        ],
        guids: vec![
            Guid::new(68, 66, "AttachedDamageSection"),
            Guid::new(500, 70, "DamageHandlerComponent"),
        ],
    };
    let live = registry(snapshot.clone());
    let make = |id| {
        let mut field = component(row(native, 5, "", 0, &guid(id)));
        field.field_name = None;
        field.compatible_checksum = None;
        field
    };
    let read = |r: &FieldRecord| project(catalog(Scope::Main), live.packet_schema(), r, None);
    assert_eq!(read(&make(500)), Some(F::I64(500)));
    assert_eq!(read(&make(502)), None);
    let mut overlong = make(0);
    overlong.bit_count = 16;
    overlong.raw_bits = Some(vec![1, 0].into());
    assert_eq!(read(&overlong), None);
    refuse_mutations(&make(500), read);
    let check = |id| {
        project(
            catalog(Scope::Checkpoint),
            live.packet_schema(),
            &make(id),
            None,
        )
    };
    assert_eq!(check(0), Some(F::I64(0)));
    assert_eq!(check(500), None);
    snapshot.groups[0] = snapshot.groups[0].clone().field(5, "Other", 1);
    assert_eq!(
        project(
            catalog(Scope::Main),
            registry(snapshot).packet_schema(),
            &make(500),
            None
        ),
        None
    );
}

#[test]
fn zoom_numeric_codes_do_not_cross_component_or_stream_boundaries() {
    let path = "/Script/ShooterGame.ZoomMultiplierComponent";
    let animated = "/Script/ShooterGame.AnimatedZoomComponent";
    let name = "TransitionState";
    let cooldown = "CooldownOption";
    let live = registry(Snapshot {
        groups: vec![
            Group::new(1, path, 12)
                .field(9, cooldown, 4213044345)
                .field(10, name, 3908566806),
            Group::new(2, animated, 12).field(9, cooldown, 4213044345),
        ],
        guids: vec![
            Guid::new(68, 66, "ZoomMultiplier"),
            Guid::new(70, 66, "AnimatedZoom"),
        ],
    });
    for (h, label, crc, max) in [(10, name, 3908566806, 2), (9, cooldown, 4213044345, 1)] {
        let make = |n| component(row(path, h, label, crc, &uint(n, 2)));
        let read = |r: &FieldRecord| project(catalog(Scope::Main), live.packet_schema(), r, None);
        for code in 0..=max {
            assert_eq!(read(&make(code)), Some(F::I64(code as i64)));
        }
        assert_eq!(read(&make(max + 1)), None);
        refuse_mutations(&make(1), read);
        let mut other = make(1);
        other.object_net_guid = Some(70);
        assert_eq!(read(&other), None);
        other.group_path = animated.into();
        assert_eq!(read(&other), None);
        let zero = project(
            catalog(Scope::Checkpoint),
            live.packet_schema(),
            &make(0),
            None,
        );
        assert_eq!(zero, (h == 9).then_some(F::I64(0)));
    }
}

#[test]
fn vision_preserves_clears_resize_only_and_sparse_character_writes() {
    let group = "/Script/ShooterGame.ShooterCharacterVisionComponent";
    let name = "VisibleCharacterOverrides";
    let mut snapshot = Snapshot {
        groups: vec![
            Group::new(1, group, 6)
                .field(2, name, 2906939783)
                .field(3, name, 3002942450),
        ],
        guids: vec![Guid::new(68, 66, "VisionComponent")],
    };
    let live = registry(snapshot.clone());
    let make = |bits: &BitBuf| component(row(group, 2, name, 2906939783, bits));
    let read = |r: &FieldRecord| project(catalog(Scope::Main), live.packet_schema(), r, None);
    let clear = make(&array(0, &[]));
    assert_eq!(json_value(read(&clear)), json!({"capacity":0,"edits":[]}));
    assert_eq!(
        project(
            catalog(Scope::Checkpoint),
            live.packet_schema(),
            &clear,
            None
        ),
        read(&clear)
    );
    let mut resize = array(3, &[]);
    assert_eq!(read(&make(&resize)), None);
    resize.int_packed(0);
    assert_eq!(
        json_value(read(&make(&resize))),
        json!({"capacity":3,"edits":[]})
    );
    let sparse = make(&array(
        4,
        &[(1, vec![(3, guid(514))]), (3, vec![(3, guid(16500))])],
    ));
    assert_eq!(
        json_value(read(&sparse)),
        json!({"capacity":4,"edits":[[1,514],[3,16500]]})
    );
    refuse_mutations(&sparse, read);
    for bits in [
        array(1, &[(0, vec![(3, guid(513))])]),
        array(1, &[(0, vec![(2, guid(514))])]),
    ] {
        assert_eq!(read(&make(&bits)), None);
    }
    let changed = |s: Snapshot, r: &FieldRecord| {
        project(catalog(Scope::Main), registry(s).packet_schema(), r, None)
    };
    snapshot.groups[0].fields.get_mut(&3).unwrap().checksum ^= 1;
    for field in [&clear, &sparse] {
        assert_eq!(changed(snapshot.clone(), field), None);
    }
    snapshot.groups[0].fields.remove(&3);
    assert_eq!(changed(snapshot.clone(), &clear), read(&clear));
    assert_eq!(changed(snapshot, &sparse), None);
}

#[test]
fn melee_projection_keeps_quantized_values_and_absent_overrides() {
    let mut plan = Plan::new(Route::MeleeImpact);
    for group in &mut plan.snapshot.groups {
        group.slots = if group.path == plan.source { 2 } else { 3 };
    }
    plan.bound(68, 66, "MeleeAttackState_Alt");
    plan.bound(301, 303, "M_Test");
    plan.bound(303, 0, "/Game/Environment/PhysicalMaterials/M_Test");
    plan.bound(502, 500, "Box");
    let live = plan.live();
    let read = |r: &FieldRecord| project(catalog(Scope::Main), live.packet_schema(), r, None);
    for flags in [0x2b, 0x3b, 0x61, 0x69, 0x6f, 0x71, 0x79, 0x7f] {
        let field = component(plan.arg(0, &melee_hit(flags, Some("upper_arm"))));
        let hit = json_value(read(&field));
        assert_eq!(hit["flags"], flags);
        assert_eq!(hit["normal"], json!([-32767, 0, 0]));
        assert_eq!(hit["impact_point"].is_null(), flags & 4 != 0);
        assert_eq!(hit["impact_normal"].is_null(), flags & 8 != 0);
        assert_eq!(hit["item"].is_null(), flags & 16 != 0);
        assert_eq!(hit["penetration_depth"].is_null(), flags & 64 != 0);
        assert_eq!(hit["bone_name"], "upper_arm");
        assert_eq!(hit["component_net_guid"], 502);
        refuse_mutations(&field, read);
    }
    let field = component(plan.arg(0, &melee_hit(0x79, None)));
    assert!(json_value(read(&field))["bone_name"].is_null());
    plan.snapshot.guids.last_mut().unwrap().outer = 66;
    assert_eq!(
        project(
            catalog(Scope::Main),
            plan.live().packet_schema(),
            &field,
            None
        ),
        None
    );
}

// Build one live instance from its receiver and argument declarations.
// Each mask is selected independently of the encoded arguments.
fn instance(name: &str, mask: u64, args: &[(u32, BitBuf)], width: u32, expected: Value) {
    let method = INSTANCE_METHODS
        .iter()
        .find(|m| {
            m.instance.name == name
                && m.transmitted == mask
                && expected["method"].as_str() == Some(m.name)
        })
        .unwrap();
    let build = BuildId::ALL
        .into_iter()
        .find(|&build| method.coverage.contains(build, Scope::Main))
        .unwrap();
    let c = Catalog::new(build, Scope::Main);
    let class = Some(method.instance.context);
    let mut snapshot = Snapshot {
        groups: vec![Group::new(1, method.receiver, method.slots).field(
            method.handle,
            method.name,
            method.compatible_checksum,
        )],
        guids: vec![Guid::new(68, 66, name)],
    };
    if let Some(parameters) = method.parameters {
        let mut group = Group::new(2, parameters.path, parameters.slots);
        for h in method.handles() {
            let p = c.instance_parameter(parameters, None, h).unwrap();
            group = group.field(h, p.name, p.compatible_checksum);
            if let Some(member) = c.instance_parameter(parameters, Some(h), h + 1) {
                group = group.field(h + 1, member.name, member.compatible_checksum);
            }
        }
        snapshot.groups.push(group);
    }
    if method.name == "Multicast Fire Projectiles" {
        let projectile = if name == "BurstProjectileFireState" {
            "Projectile_Wushu_X_Dagger3_BurstFalloff_C"
        } else {
            "Projectile_Wushu_X_Dagger3_C"
        };
        snapshot.guids.push(Guid::new(513, 501, projectile));
    }
    let payload = if args.is_empty() {
        vec![]
    } else {
        layout(args)
    };
    let bits = calls(method.slots, &[(method.handle, payload)]);
    let mut field = component(row(name, u32::MAX, WHOLE, 0, &bits));
    field.compatible_checksum = None;
    assert_eq!(field.bit_count, width);
    let live = registry(snapshot.clone());
    let read = |r: &FieldRecord| project(c, live.packet_schema(), r, class);
    assert_eq!(json_value(read(&field)), expected);
    refuse_mutations(&field, read);

    // A valid frame is insufficient when an argument contradicts the
    // measured domain. The empty marker must have no body at all.
    let mut wrong = args.to_vec();
    match method.name {
        "MulticastNotifySetLife" => wrong.last_mut().unwrap().1 = vec![false],
        "MulticastKillOrAssist" => wrong[0].1 = guid(513),
        "OnWeaponFired" => wrong[2].1 = vector([1., 0., 1.]),
        "Multicast Fire Projectiles" => wrong[2].1 = vector([2., 0., 0.]),
        "Multicast Death Prevented" => {}
        _ => unreachable!(),
    }
    let bits = calls(method.slots, &[(method.handle, layout(&wrong))]);
    let mut bad = component(row(name, u32::MAX, WHOLE, 0, &bits));
    bad.compatible_checksum = None;
    assert_eq!(read(&bad), None);
    assert_eq!(project(c, live.packet_schema(), &field, None), None);
    assert_eq!(
        project(c, live.packet_schema(), &field, Some("OtherClass")),
        None
    );
    assert_eq!(
        project(
            Catalog::new(build, Scope::Checkpoint),
            live.packet_schema(),
            &field,
            class
        ),
        None
    );
    snapshot.guids[0].outer = 64;
    assert_eq!(
        project(c, registry(snapshot.clone()).packet_schema(), &field, class),
        None
    );
    snapshot.guids[0].outer = 66;
    snapshot.groups[0]
        .fields
        .get_mut(&method.handle)
        .unwrap()
        .checksum ^= 1;
    assert_eq!(
        project(c, registry(snapshot).packet_schema(), &field, class),
        None
    );
}

#[test]
fn life_omission_and_the_empty_death_prevention_call_are_distinct() {
    for (name, width) in [
        ("DamageSection_Vampire_Q_BloodArmor", 36),
        ("PreventDeathDamageSection", 36),
        ("HealthDamageSection", 35),
    ] {
        instance(
            name,
            2,
            &[(1, vec![true])],
            width,
            json!({"method":"MulticastNotifySetLife","arguments":{"bNewAlive":true}}),
        );
    }
    instance(
        "HealthDamageSection",
        3,
        &[(0, float(480.5)), (1, vec![true])],
        83,
        json!({"method":"MulticastNotifySetLife","arguments":{"NewLife":480.5,"bNewAlive":true}}),
    );
    instance(
        "PreventDeathState",
        0,
        &[],
        10,
        json!({"method":"Multicast Death Prevented","arguments":{}}),
    );
}

#[test]
fn kill_or_assist_retains_victim_width_and_explicit_zero_response() {
    for name in [
        "TimedWaitForKillOrAssistState",
        "WaitForInitialKillOrAssistState",
        "FightingState_WaitForKillOrAssist",
    ] {
        for (victim, width) in [(502, 51), (17000, 59)] {
            instance(
                name,
                1,
                &[(0, guid(victim))],
                width,
                json!({"method":"MulticastKillOrAssist","arguments":{"VictimCharacter":victim}}),
            );
            instance(
                name,
                3,
                &[(0, guid(victim)), (1, guid(0))],
                width + 24,
                json!({"method":"MulticastKillOrAssist","arguments":{"VictimCharacter":victim,"Response":0}}),
            );
        }
    }
}

fn vector(v: [f64; 3]) -> BitBuf {
    let mut bits = vec![];
    for axis in v {
        bits.f64(axis);
    }
    bits
}

#[test]
fn weapon_fired_preserves_all_doubles_and_dense_response_lists() {
    let tilt = [0.5, 0.0, -0.5];
    let location = [1.125, 123.75, -50.25];
    let scale = [1.; 3];
    for name in [
        "SlowRound_WaitUntilHitscanEquippableFiredState",
        "Suppression_WaitUntilHitscanEquippableFiredState",
    ] {
        let mut fields = vec![(0, vector(tilt)), (1, vector(location)), (2, vector(scale))];
        let mut expected = json!({"method":"OnWeaponFired","arguments":{"249":tilt,"Translation":location,"Scale3D":scale}});
        instance(name, 7, &fields, 674, expected.clone());
        // Three references cross the single-byte array length boundary.
        for (count, width) in [(1, 746), (2, 786), (3, 834)] {
            let refs = vec![vec![(4, guid(0))]; count];
            fields.truncate(3);
            fields.push((3, dense(&refs)));
            expected["arguments"]["DamageResponseList"] = json!(vec![0; count]);
            instance(name, 15, &fields, width, expected.clone());
        }
    }
}

#[test]
fn projectiles_preserve_the_declared_direction_spelling_for_both_classes() {
    let location = [-500.125, 400.0, 101.625];
    let direction = [0.0, -1.0, 0.0];
    for name in ["ProjectileFireState", "BurstProjectileFireState"] {
        instance(
            name,
            7,
            &[
                (0, guid(513)),
                (1, vector(location)),
                (2, vector(direction)),
            ],
            490,
            json!({"method":"Multicast Fire Projectiles","arguments":{"ProjectileFired":513,"FiringLocation":location,"FiringDireciton":direction}}),
        );
    }
}
