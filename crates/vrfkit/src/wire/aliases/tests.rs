use super::*;
use crate::{
    FieldValue,
    gameplay::tests::set_field,
    wire::tests::{declare, field},
};
use catalog::{GUN, LEGACY_GUN, SECTION};
use vrf_schema::{NetGuidCache, NetworkGuid, property_checksum};
use vrf_testkit::{BitWrite, BitWriter};

const LATE: &str = "++Ares-Core+release-13.10";
const OLD: &str = "++Ares-Core+release-13.02";
const HUD: &str = "/Script/ShooterGame.BlueprintResourceVisualizationComponent";
const ARMOR: &str = "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C";

fn fixture(
    name: &str,
    slot: u32,
    path: &str,
    sig: (&str, u32),
    raw: &[u8],
) -> (NetGuidCache, FieldRecord) {
    let mut cache = NetGuidCache::new();
    declare(&mut cache, 1, path, slot, &[sig]);
    let mut row = field(name, slot, sig.0, sig.1, raw);
    if name != path {
        row.field_name = None;
        row.compatible_checksum = None;
    }
    let component = match name {
        SECTION => "AttachedDamageSection",
        GUN => "AbilitySubequippable",
        _ => name,
    };
    if name == "UseableComponent" {
        row.actor_net_guid = 5;
        row.object_net_guid = Some(7);
    }
    cache
        .set_net_guid_path(
            row.object_net_guid.unwrap(),
            component,
            Some(NetworkGuid(row.actor_net_guid)),
        )
        .unwrap();
    (cache, row)
}

fn value(cache: &NetGuidCache, row: &FieldRecord, scope: Scope) -> Result<Value, Error> {
    Decoder::for_branch(LATE)
        .unwrap()
        .decode(PacketSchema(cache), row, scope)
        .unwrap()
        .map(|o| o.value)
}

#[test]
fn alive_keeps_raw_zero_and_requires_local_component_and_declaration() {
    let path = "/Script/ShooterGame.DamageableComponent";
    let sig = ("bAlive", 622178691);
    let (mut cache, mut r) = fixture("DamageHandlerComponent", 2, path, sig, &[0]);
    let decoder = Decoder::for_branch(LATE).unwrap();
    let check = |c: &NetGuidCache, r: &FieldRecord| decoder.decode(PacketSchema(c), r, Scope::Main);
    assert_eq!(check(&cache, &r), Some(Err(Error::Value)));
    r.bit_count = 1;
    let obs = check(&cache, &r).unwrap().unwrap();
    assert!(!obs.declared);
    assert_eq!(obs.value, Value::Alive(false));
    assert_eq!((r.field_name.clone(), r.compatible_checksum), (None, None));
    assert_eq!(obs.paths, &[path]);
    assert_eq!(check(&NetGuidCache::new(), &r), Some(Err(Error::Component)));
    r.group_path = "DamageHandlerComponent2".into();
    assert_eq!(check(&cache, &r), None);
    r.group_path = "DamageHandlerComponent".into();
    r.actor_net_guid = 12;
    assert_eq!(check(&cache, &r), Some(Err(Error::Component)));
    r.actor_net_guid = 4;
    r.compatible_checksum = Some(sig.1);
    assert_eq!(check(&cache, &r), Some(Err(Error::Declaration)));
    r.compatible_checksum = None;
    r.value = FieldValue::Bool(false);
    assert_eq!(check(&cache, &r), Some(Err(Error::Value)));
    r.value = FieldValue::None;
    declare(&mut cache, 2, &r.group_path, 2, &[("Other", 1)]);
    assert_eq!(check(&cache, &r), Some(Err(Error::Declaration)));
    assert!(Decoder::for_branch("13.10").is_none());
}

#[test]
fn global_1311_requires_the_exact_boolean_and_instance() {
    let d = Decoder::for_branch("++Ares-Core+release-13.11").unwrap();
    for (name, path, signature, expected) in [
        (
            "InternalBool_NeedsToConsumePoints",
            "/Game/Characters/States/InternalBool_StateComponent.InternalBool_StateComponent_C",
            ("InternalBool", 3345644790),
            Value::InternalBool(false),
        ),
        (
            "DamageHandlerComponent",
            "/Script/ShooterGame.DamageableComponent",
            ("bAlive", 622178691),
            Value::Alive(false),
        ),
    ] {
        let (mut cache, mut row) = fixture(name, 2, path, signature, &[0]);
        row.bit_count = 1;
        let read = |c: &NetGuidCache, r: &FieldRecord, s| {
            d.decode(PacketSchema(c), r, s).unwrap().map(|c| c.value)
        };
        assert_eq!(read(&cache, &row, Scope::Main), Ok(expected));
        assert_eq!(read(&cache, &row, Scope::Checkpoint), Ok(expected));
        row.object_net_guid = Some(8);
        assert_eq!(read(&cache, &row, Scope::Main), Err(Error::Component));
        row.object_net_guid = Some(6);
        set_field(&mut cache, 1, 2, signature.0, signature.1 + 1);
        assert_eq!(read(&cache, &row, Scope::Main), Err(Error::Declaration));
    }
}

#[test]
fn registered_activation_mode_counts_and_internal_flags_have_distinct_scopes() {
    for name in ["BurstMode", "SecondaryMode"] {
        let (cache, mut row) = fixture(
            name,
            3,
            "/Script/ShooterGame.ModeComponent",
            ("NumModes", 2831944953),
            &2i32.to_le_bytes(),
        );
        assert_eq!(value(&cache, &row, Scope::Main), Ok(Value::NumModes(2)));
        row.raw_bits.as_mut().unwrap().fill(255);
        assert_eq!(value(&cache, &row, Scope::Main), Err(Error::Unobserved));
    }
    for name in ["UseableComponent", "Usable_FakeRift"] {
        let (cache, mut row) = fixture(
            name,
            1,
            "/Script/ShooterGame.UsableComponent",
            ("bIsActive", 2967469237),
            &[1],
        );
        row.bit_count = 1;
        assert_eq!(value(&cache, &row, Scope::Main), Ok(Value::Active(true)));
        assert_eq!(
            value(&cache, &row, Scope::Checkpoint).is_ok(),
            name == "UseableComponent"
        );
        row.raw_bits.as_mut().unwrap()[0] = 2;
        assert_eq!(value(&cache, &row, Scope::Main), Err(Error::Value));
    }
    for name in [
        "InternalBool_NeedsToConsumePoints",
        "InternalBool_ShouldForceFullEquip",
        "InternalBool_SteroidActive",
    ] {
        let path =
            "/Game/Characters/States/InternalBool_StateComponent.InternalBool_StateComponent_C";
        let (cache, mut row) = fixture(name, 2, path, ("InternalBool", 3345644790), &[0]);
        row.bit_count = 1;
        assert_eq!(
            value(&cache, &row, Scope::Checkpoint),
            Ok(Value::InternalBool(false))
        );
    }
}

#[test]
fn trap_domain_is_narrower_than_the_unsigned_window() {
    for (n, expected) in [
        (0, Err(Error::Unobserved)),
        (3, Ok(3)),
        (5, Ok(5)),
        (6, Err(Error::Unobserved)),
        (8, Err(Error::Value)),
    ] {
        let (cache, mut r) = fixture(
            "TrapComp",
            2,
            "/Script/ShooterGame.TrapComponent",
            ("AuthCurrentState", 419838340),
            &[n],
        );
        r.bit_count = 3;
        assert_eq!(
            value(&cache, &r, Scope::Main).map(|v| {
                let Value::TrapState(code) = v else { panic!() };
                assert!(code.observed());
                code.value
            }),
            expected
        );
        assert_eq!(value(&cache, &r, Scope::Checkpoint), Err(Error::Scope));
    }
}

#[test]
fn cursor_retains_both_supporting_paths_and_refuses_conflicts() {
    let first = "/Game/Characters/States/StateComponent_RangeLimited_MultiMapTargeting.StateComponent_RangeLimited_MultiMapTargeting_C";
    let second = "/Game/Characters/States/ChooseMapLocationOnNavMesh_StateComponent.ChooseMapLocationOnNavMesh_StateComponent_C";
    let sig = ("CursorWorldLocation", 3280594315);
    let read = |c: &NetGuidCache, r: &FieldRecord| {
        Decoder::for_branch(LATE)
            .unwrap()
            .decode(PacketSchema(c), r, Scope::Checkpoint)
            .unwrap()
    };
    let (mut cache, mut row) = fixture("MapTargetingState", 2, first, sig, &[0; 24]);
    assert_eq!(read(&cache, &row), Err(Error::Unobserved));
    row.raw_bits.as_mut().unwrap()[..8].copy_from_slice(&(-31.5f64).to_le_bytes());
    let obs = read(&cache, &row).unwrap();
    assert_eq!(obs.paths, [first]);
    assert_eq!(
        obs.value,
        Value::CursorWorldLocation(FVector {
            x: -31.5,
            y: 0.,
            z: 0.
        })
    );
    declare(&mut cache, 2, second, 2, &[sig]);
    assert_eq!(read(&cache, &row).unwrap().paths, [first, second]);
    declare(
        &mut cache,
        3,
        "/Script/ShooterGame.MapTargetingStateComponent",
        2,
        &[(sig.0, 0)],
    );
    assert_eq!(read(&cache, &row), Err(Error::Declaration));
}

fn packed(n: u32) -> Vec<u8> {
    BitWriter::new().int_packed(n).finish().0
}

#[test]
fn laser_counts_and_registered_texture_need_their_own_evidence() {
    for (slot, sig, expected) in [
        (2, ("Ammo", 3606817426), Value::Ammo(3)),
        (3, ("MaxAmmo", 1608411625), Value::MaxAmmo(3)),
    ] {
        let (c, r) = fixture(
            "LaserChargeHUDComponent",
            slot,
            HUD,
            sig,
            &3i32.to_le_bytes(),
        );
        assert_eq!(value(&c, &r, Scope::Main), Ok(expected));
    }
    let (mut c, r) = fixture(
        "LaserChargeHUDComponent",
        6,
        HUD,
        ("Icon", 1854721878),
        &packed(155),
    );
    c.set_net_guid_path(155, "Icon", Some(NetworkGuid(151)))
        .unwrap();
    assert_eq!(value(&c, &r, Scope::Main), Err(Error::Component));
    c.set_net_guid_path(151, "/Game/Hud/Icon", None).unwrap();
    assert_eq!(value(&c, &r, Scope::Main), Ok(Value::Icon(155)));
}

#[test]
fn both_gun_versions_keep_the_reference_separate_from_later_opens() {
    let sig = ("Subequippable", 3069725431);
    assert_eq!(property_checksum(sig.0, "AAresEquippable*", 0), Some(sig.1));
    let alias =
        "/Game/Characters/Components/Comp_Ability_Subequippable.Comp_Ability_Subequippable_C";
    for (name, decl, branch) in [(LEGACY_GUN, alias, OLD), (GUN, GUN, LATE)] {
        let d = Decoder::for_branch(branch).unwrap();
        for n in [0, 142, 16386] {
            let (c, r) = fixture(name, 2, decl, sig, &packed(n));
            let read = |scope| d.decode(PacketSchema(&c), &r, scope).unwrap();
            let candidate = read(Scope::Main).unwrap();
            assert_eq!(candidate.value, Value::Subequippable(n));
            assert_eq!(candidate.declared, name == GUN);
            assert_eq!(read(Scope::Checkpoint).is_ok(), n == 0);
        }
    }
}

#[test]
fn armor_requires_the_blueprint_and_a_bound_non_null_handler() {
    for life in [-1f32, 0., 12.5, f32::NAN] {
        let (c, r) = fixture(SECTION, 3, ARMOR, ("Life", 962760191), &life.to_le_bytes());
        assert_eq!(value(&c, &r, Scope::Main), Err(Error::Scope));
        assert_eq!(
            value(&c, &r, Scope::Checkpoint).ok(),
            (life >= 0.).then_some(Value::Life(life))
        );
    }
    let (mut c, r) = fixture(
        SECTION,
        5,
        ARMOR,
        ("LastKnownDamageOwner", 205313645),
        &packed(158),
    );
    assert_eq!(value(&c, &r, Scope::Main), Err(Error::Component));
    c.set_net_guid_path(158, "DamageHandlerComponent", Some(NetworkGuid(102)))
        .unwrap();
    assert_eq!(
        value(&c, &r, Scope::Main),
        Ok(Value::LastKnownDamageOwner {
            damage_handler_net_guid: 158,
            actor_net_guid: Some(102)
        })
    );
    assert_eq!(value(&c, &r, Scope::Checkpoint), Err(Error::Unobserved));
}
