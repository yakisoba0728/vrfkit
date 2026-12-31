#![forbid(unsafe_code)]

use super::streams;
use vrf_data::{Catalog, GameplayEffectSource, Route, Scope, SelectionLayout};

const PISTOL: &str = "/Game/Equippables/Guns/Sidearms/BasePistol/BasePistol.BasePistol_C";
const MELEE: &str = "/Game/Equippables/Melee/Ability_Melee_Base.Ability_Melee_Base_C";

#[test]
fn four_word_receivers_are_scoped_to_exact_class_build_and_plane() {
    for catalog in streams() {
        let version = catalog.build.version();
        let slots = match version {
            "11.09" | "11.10" | "11.11" | "12.08" => 62,
            v if v < "12.09" => 61,
            _ => 60,
        };
        for route in [Route::Skin, Route::SkinLevel, Route::Chroma] {
            assert_eq!(catalog.asset_slots(PISTOL, route), Some(slots));
            assert_eq!(
                catalog.asset_slots(MELEE, route),
                Some(if version >= "13.00" { 61 } else { slots })
            );
        }
        for route in [Route::Charm, Route::CharmLevel] {
            let measured = !matches!(version, "12.10" | "12.11" | "13.00");
            assert_eq!(
                catalog.asset_slots(PISTOL, route),
                measured.then_some(slots)
            );
            assert_eq!(catalog.asset_slots(MELEE, route), None);
        }
        for path in [
            "/Game/Equippables/Guns/Sidearms/BasePistol.BasePistol_C",
            "/Game/Equippables/Guns/Sidearms/BasePistol/BasePistol.BasePistol_C_ClassNetCache",
            "/Game/Equippables/Guns/Breakable.Breakable_C",
            "/Script/ShooterGame.PlayerState",
        ] {
            assert_eq!(catalog.asset_slots(path, Route::Skin), None);
        }
        assert_eq!(
            catalog.asset_slots(PISTOL, Route::AttachmentDataAssetIds),
            None
        );
        assert_eq!(catalog.asset_slots(PISTOL, Route::SelectedV2), None);
        let dmr = "/Game/Equippables/Guns/SniperRifles/Dmr/DMR.DMR_C";
        let other = "/Game/Equippables/Guns/SniperRifles/DMR/DMR.DMR_C";
        for route in [
            Route::Skin,
            Route::SkinLevel,
            Route::Charm,
            Route::CharmLevel,
            Route::Chroma,
        ] {
            assert_eq!(
                catalog.asset_slots(dmr, route),
                (version == "13.01").then_some(60)
            );
            if version == "13.01" {
                assert_eq!(catalog.asset_slots(other, route), None);
            }
        }
    }
}

#[test]
fn equipment_word_runs_have_twenty_distinct_checksums_and_versioned_offsets() {
    let mut seen = std::collections::BTreeSet::new();
    for (route, offset) in [
        (Route::Skin, 0),
        (Route::SkinLevel, 4),
        (Route::Charm, 8),
        (Route::CharmLevel, 12),
        (Route::Chroma, 22),
    ] {
        let (relative, words) = route.asset_words().unwrap();
        assert_eq!(relative, offset);
        assert!(words.iter().all(|&crc| crc != 0 && seen.insert(crc)));
        for catalog in streams() {
            let start = match catalog.build.version() {
                "11.09" | "11.10" | "11.11" => 32,
                v if v < "12.09" => 31,
                _ => 25,
            };
            let plan = catalog.route(route);
            if !plan.enabled {
                assert_eq!(catalog.asset_slots(PISTOL, route), None);
                continue;
            }
            let mut slots = plan
                .required
                .iter()
                .filter(|d| matches!(d.group, vrf_data::routes::Group::Gun));
            for (i, (name, crc)) in ["A", "B", "C", "D"].into_iter().zip(words).enumerate() {
                let slot = slots.next().unwrap();
                assert_eq!(
                    (slot.handle, slot.name, slot.crc),
                    (start + offset + i as u32, name, crc)
                );
            }
            assert!(slots.next().is_none());
        }
    }
    assert_eq!(seen.len(), 20);
}

#[test]
fn shotgun_charms_do_not_inherit_the_skin_mask() {
    let path = "/Game/Equippables/Guns/Shotguns/AutoShotgun/AutomaticShotgun.AutomaticShotgun_C";
    for (version, scope, skin, charm) in [
        ("11.10", Scope::Checkpoint, Some(62), None),
        ("12.00", Scope::Checkpoint, Some(61), Some(61)),
        ("12.03", Scope::Main, Some(61), None),
        ("12.10", Scope::Main, None, None),
        ("13.01", Scope::Checkpoint, Some(60), Some(60)),
        ("13.11", Scope::Checkpoint, Some(60), Some(60)),
        ("china-13.11", Scope::Checkpoint, None, None),
    ] {
        let catalog = Catalog::new(vrf_data::BuildId::for_version(version).unwrap(), scope);
        for route in [Route::Skin, Route::SkinLevel, Route::Chroma] {
            assert_eq!(catalog.asset_slots(path, route), skin);
        }
        for route in [Route::Charm, Route::CharmLevel] {
            assert_eq!(catalog.asset_slots(path, route), charm);
        }
    }
}

#[test]
fn captures_selections_and_effect_bodies_require_measured_transport() {
    for c in streams() {
        let version = c.build.version();
        assert_eq!(
            c.route(Route::InputCapture).enabled,
            version >= "12.08" && c.scope == Scope::Main
        );
        let selected = c.build.selection();
        assert_eq!(selected == SelectionLayout::Standard, version >= "11.09");
        let members = c.route(Route::SelectedV2).required;
        for (offset, name, crc) in [
            (0, "EquippableAttachments", 3137596882),
            (1, "SocketAsset", 3666994016),
            (2, "AttachmentAsset", 856446005),
        ] {
            assert!(
                members
                    .iter()
                    .any(|m| m.handle == selected.attachments() + offset
                        && (m.name, m.crc) == (name, crc))
            );
        }
        assert!(c.admits(GameplayEffectSource::Chained.coverage()));
        assert_eq!(
            c.admits(GameplayEffectSource::Named.coverage()),
            c.scope == Scope::Main && !matches!(version, "12.10" | "12.11" | "13.00")
        );
        assert!(
            c.route(Route::GameplayEffects)
                .required
                .iter()
                .any(|d| (d.handle, d.name, d.crc) == (1, "ActiveGameplayEffects", 1607966964))
        );
    }
}

#[test]
fn composite_members_reject_aliases_wrong_parents_and_wrong_streams() {
    let source = "++Ares-Core+release-13.11";
    for scope in Scope::ALL {
        let c = Catalog::for_branch(source, scope).unwrap();
        for (root, parent, offset, crc, name) in [
            (3363157907, 3363157907, 1, 1435409732, "RoundNum"),
            (1349268968, 1349268968, 2, 2128726062, "bIsAfk"),
            (3301618856, 3597032544, 1, 68903861, "58"),
            (
                576266545,
                4177120669,
                1,
                157437919,
                "EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2",
            ),
        ] {
            assert!(c.member(root, parent, offset, crc, name).is_some());
            assert!(c.member(root, parent, offset + 1, crc, name).is_none());
            assert!(c.member(root, parent ^ 1, offset, crc, name).is_none());
            assert!(c.member(root, parent, offset, crc, "Other").is_none());
        }
        let active = scope == Scope::Main;
        for h in [0, u32::MAX] {
            assert_eq!(c.ground_source("PatchVolume", h).is_some(), active);
        }
        assert_eq!(c.ground(46, 23).is_some(), active);
        assert!(c.ground_source("PatchVolume", 1).is_none());
    }
}
