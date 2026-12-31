#![forbid(unsafe_code)]

use super::streams;
use vrf_data::{
    BuildMask, DeclarationKey as Key, DeclarationKind as K, Route, Scope, aliases,
    reflection::{Bindings, Body, INSTANCE_METHODS, InstanceSource},
};

#[test]
fn zoom_codes_are_specific_to_the_receiver_slot_and_stream() {
    let group = "/Script/ShooterGame.ZoomMultiplierComponent";
    for (route, name, slot, crc, mask) in [
        (
            Route::ZoomTransition,
            "TransitionState",
            10,
            3908566806,
            "BBBBBBBBBBBBBBBB---BBBBBBBBBB",
        ),
        (
            Route::ZoomCooldown,
            "CooldownOption",
            9,
            4213044345,
            "BBBBBBBBBBBBBBBB-B-BBBBBBBBBB",
        ),
    ] {
        let key = Key::new(group, name, slot, crc, K::Property).unwrap();
        let coverage = BuildMask::parse(mask).unwrap();
        for c in streams() {
            let domain = c.route_codes(route, key);
            assert_eq!(domain.is_some(), c.admits(coverage));
            if let Some(codes) = domain {
                let expected: &[u8] = match (route, c.scope) {
                    (Route::ZoomTransition, Scope::Checkpoint) => &[1, 2],
                    (Route::ZoomTransition, Scope::Main) => &[0, 1, 2],
                    _ => &[0, 1],
                };
                assert_eq!((codes.width, codes.values), (2, expected));
            }
            let other = Key::new(group, name, slot ^ 1, crc, K::Property).unwrap();
            assert!(c.route_codes(route, other).is_none());
        }
    }
}

#[test]
fn armor_melee_and_vision_bind_at_distinct_physical_declarations() {
    let main = BuildMask::parse("MMMMMMMMMMMMMMMM---MMMMMMMMMM").unwrap();
    let vision = "/Script/ShooterGame.ShooterCharacterVisionComponent";
    let name = "VisibleCharacterOverrides";
    let arrays = BuildMask::parse("BBBBBBBBBBBBBBBB---BBBBBBBBBB").unwrap();
    let writes = BuildMask::parse("BMMMMMMMMMMMMMMM---BBBBMMMMMM").unwrap();
    let key = Key::new(vision, name, 2, 2906939783, K::Property).unwrap();
    for c in streams() {
        for gear in [
            "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C_ClassNetCache",
            "/Game/Gear/LightArmorItem.LightArmorItem_C_ClassNetCache",
        ] {
            let mut methods = c.methods(gear, 0);
            if c.admits(main) {
                let m = methods.next().unwrap();
                assert_eq!(
                    (m.name, m.slots, m.compatible_checksum),
                    ("OnArmorBreak", 2, 2036006895)
                );
                assert_eq!(
                    (m.body, m.transmitted, m.parameters),
                    (Body::Omitted, 0, None)
                );
                assert!(!m.component);
            }
            assert!(methods.next().is_none());
        }
        let melee = c.route(Route::MeleeImpact);
        for (kind, h, field, crc) in [
            (K::Function, 1, "MulticastHitImpact", 1443370584),
            (K::Parameter, 0, "HitResult", 39301996),
        ] {
            let n = melee
                .required
                .iter()
                .filter(|r| (r.kind, r.handle, r.name, r.crc) == (kind, h, field, crc))
                .count();
            assert_eq!(n, usize::from(c.admits(main)));
        }
        let mut roots = c.lookup(Bindings::Arrays, key);
        if c.admits(arrays) {
            let root = roots.next().unwrap();
            assert!(root.component && root.slots == 6);
            let crc = key.crc();
            let member = c.member(crc, crc, 1, 3002942450, name);
            assert_eq!(member.is_some(), c.admits(writes));
            if let Some(m) = member {
                assert_eq!(m.repeated_type, Some("AShooterCharacter*"));
            }
            assert!(c.member(crc, crc, 2, 3002942450, name).is_none());
        }
        assert!(roots.next().is_none());
    }
    let owner = aliases::lookup("/Script/ShooterGame.AttachedDamageSectionComponent", 5).unwrap();
    assert!(!owner.declared());
    assert_eq!(
        owner.coverage,
        BuildMask::parse("-BBBBBBBBBBB--BB---BBBBBBBBBB").unwrap()
    );
    assert_eq!(owner.component, "AttachedDamageSection");
    assert_eq!(
        (owner.declaration.name(), owner.declaration.crc()),
        ("LastKnownDamageOwner", 205313645)
    );
}

#[test]
fn combat_instance_frames_have_unique_shapes_and_live_parameter_keys() {
    let mut seen = [false; 5];
    for method in INSTANCE_METHODS {
        let (index, crc, expected): (_, _, &[(&str, u32)]) = match method.name {
            "MulticastNotifySetLife" => (
                0,
                34054743,
                &[("NewLife", 483411744), ("bNewAlive", 3653658445)],
            ),
            "MulticastKillOrAssist" => (
                1,
                2951381711,
                &[("VictimCharacter", 2912315680), ("Response", 1483554659)],
            ),
            "OnWeaponFired" => (
                2,
                3429669685,
                &[
                    ("249", 3835149061),
                    ("Translation", 936101465),
                    ("Scale3D", 3465372300),
                    ("DamageResponseList", 3486549140),
                ],
            ),
            "Multicast Fire Projectiles" => (
                3,
                2592751992,
                &[
                    ("ProjectileFired", 70747543),
                    ("FiringLocation", 3359985314),
                    ("FiringDireciton", 1978525106),
                ],
            ),
            "Multicast Death Prevented" => (4, 2190833595, &[]),
            _ => continue,
        };
        seen[index] = true;
        assert_eq!(method.instance.source, InstanceSource::Component);
        assert_eq!(method.compatible_checksum, crc);
        assert_eq!(
            method.body,
            if expected.is_empty() {
                Body::ZeroBits
            } else {
                Body::Parameters
            }
        );
        for c in streams().filter(|c| c.admits(method.coverage)) {
            assert_eq!(c.scope, Scope::Main);
            let n = c
                .instance_calls(method.instance.name, method.handle)
                .filter(|m| {
                    m.instance == method.instance
                        && m.transmitted == method.transmitted
                        && m.body == method.body
                })
                .count();
            assert_eq!(n, 1);
            for h in method.handles() {
                let group = method.parameters.unwrap();
                let p = c.instance_parameter(group, None, h).unwrap();
                assert_eq!((p.name, p.compatible_checksum), expected[h as usize]);
                if p.name == "DamageResponseList" {
                    let child = c.instance_parameter(group, Some(h), h + 1).unwrap();
                    assert_eq!(
                        (child.name, child.compatible_checksum),
                        (p.name, 3206886424)
                    );
                }
            }
        }
    }
    assert_eq!(seen, [true; 5]);
}
