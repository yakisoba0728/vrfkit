use super::streams;
use std::collections::BTreeSet;
use vrf_data::arrays::{self, ArrayRoute};
use vrf_data::routes::{Group, MAGE, Requirement};
use vrf_data::{
    BuildId, BuildMask, DeclarationKey as Key, DeclarationKind as K, GameplayEffectSource, Route,
    Scope,
};

#[test]
fn cellular_patch_masks_match_only_the_measured_main_stream_shapes() {
    let methods: Vec<_> = vrf_data::reflection::METHODS
        .iter()
        .filter(|m| m.name == "NetMulticastUpdateNodeGrid")
        .collect();
    assert_eq!(methods.len(), 3);
    for m in methods {
        assert_eq!(m.compatible_checksum, 29324730);
        assert_eq!(
            m.parameters.unwrap().path,
            "/Script/ShooterGame.CellularPatch:NetMulticastUpdateNodeGrid"
        );
        let nodes = m.transmitted & (1 << 7) != 0;
        let mask = match (m.handle, nodes) {
            (1, true) => arrays::PANDEMIC,
            (3, true) => arrays::THORNE,
            (3, false) => arrays::THORNE_INVALID,
            _ => panic!("unexpected cellular patch shape"),
        };
        assert_eq!(mask, m.coverage);
        for c in streams() {
            assert!(!c.admits(mask) || c.scope == Scope::Main);
            assert_eq!(c.parameter(m, 7).is_some(), c.admits(mask) && nodes);
        }
    }
}

fn expected(route: Route) -> BuildMask {
    use Route::*;
    let mask = match route {
        SlotModifiers | TeamSwitches | Skin | SkinLevel | Chroma | TrackedRewards
        | ActiveEffects | GameplayEffects | SelectedV2 | RoundResults => return BuildMask::ALL,
        MultiContents | ZoomCooldown => "BBBBBBBBBBBBBBBB-B-BBBBBBBBBB",
        AttachmentDataAssetIds
        | AllSwitches
        | Charm
        | CharmLevel
        | ZoomTransition
        | ActiveBlinds
        | ActorList => "BBBBBBBBBBBBBBBB---BBBBBBBBBB",
        SpecificAllies => "-----------BBBBB---BBBB---BBB",
        PredictedForceModules => "BBBBBBBB-B-BBBBB--BBBBBB-BBBB",
        ForceCleanup => "BBBBBBBBBBBBBBBB--BBBBBBBBBBB",
        InputCapture => "--------------MMMMMMMMMMMMMMM",
        EffectStop | VoiceEvent | VoicePriority | SectionLifeChange | ResetForRespawn
        | DeclaredRpc => "MMMMMMMMMMMMMMMMMMMMMMMMMMMMM",
        MeleeImpact
        | HaloAction
        | BombBeep
        | DamageBase
        | DamagePoint
        | Heal
        | RequestedIgnoreActors
        | ArmorClearOwner
        | ArmorSetOwner
        | ArmorSetLife
        | LocationStop
        | Resurrect => "MMMMMMMMMMMMMMMM---MMMMMMMMMM",
        AbilityTunings => "---------------B-B-BBBBBBBBBB",
        OverhealDecay => "-----MMMMMMMMMMM---MMMMMMMMMM",
        TripWire => "MM--MM--M---M-M----MMMM---MMM",
        EntranceResults | ExitResults => "MM-M-MMMMM-M-MMM---MMMM----M-",
        TemporaryDeathBase => "-------------------M-MM----M-",
        TemporaryDeathPoint => "----MMMMMMMM-MMM---MMMMMM-MMM",
        DownedBase => "--------------------M--------",
        DownedPoint => "--------------------MMMM--MM-",
        RiftReplenishTimes => "----B-----BB-B-B---BBBB---BB-",
        RiftStartTimer => "----M-----MM-M-M---MMMM---MM-",
        DebuffRevealedCharacters => "--B-B------------------------",
        DebuffRevealedActors => "--------BB-BBBBB---BBBBB--BBB",
        LastRevealSource => "--B-B---BB-BBBBB---BBBBB--BBB",
        LocationPlay => "MMMMMMMMMMMMMMMMMM-MMMMMMMMMM",
    };
    BuildMask::parse(mask).unwrap()
}

fn check_requirement(r: &Requirement) {
    let example = match r.group {
        Group::Exact(g) => g,
        Group::Gun => "/Game/Equippables/Guns/Fixture.Fixture_C",
        Group::CharacterExceptMage => {
            "/Game/Characters/Example/Example_PC.Example_PC_C_ClassNetCache"
        }
        Group::Voice => "/Game/Audio/VOComponent/Fixture.Fixture_C_ClassNetCache",
    };
    assert!(r.key_for("Unrelated").is_none());
    if r.spelling.is_some() {
        assert!(r.key_for(example).is_none());
        let fake = r.name.replace('*', &"a".repeat(32));
        assert!(!r.matches(Key::new(example, &fake, r.handle, r.crc, r.kind).unwrap()));
    } else {
        let k = r.key_for(example).unwrap();
        assert!(r.matches(k));
        for bad in [
            Key::new(example, r.name, r.handle + 1, r.crc, r.kind),
            Key::new(example, "Invalid", r.handle, r.crc, r.kind),
            Key::new(example, r.name, r.handle, r.crc ^ 1, r.kind),
            Key::new(
                example,
                r.name,
                r.handle,
                r.crc,
                if r.kind == K::Function {
                    K::Property
                } else {
                    K::Function
                },
            ),
        ] {
            assert!(!r.matches(bad.unwrap()));
        }
    }
}

#[test]
fn every_observation_has_a_distinct_name_and_exact_stream_plan() {
    let mut enabled = 0;
    let mut names = BTreeSet::new();
    for (index, route) in Route::all().enumerate() {
        assert_eq!(route as usize, index);
        assert!(names.insert(route.name()));
        assert_eq!(Route::for_name(route.name()), Some(route));
        assert_eq!(Route::for_name(&route.name().to_lowercase()), None);
        assert_eq!(route.coverage(), expected(route), "{route:?}");
        for c in streams() {
            let plan = c.route(route);
            assert_eq!(plan.enabled, c.admits(expected(route)));
            if !plan.enabled {
                assert_eq!(plan.profile, "disabled");
                assert!(
                    plan.required.is_empty() && plan.watch.is_empty() && plan.groups.is_empty()
                );
                continue;
            }
            enabled += 1;
            assert!(!plan.profile.is_empty());
            assert_eq!(plan.required.is_empty(), route == Route::DeclaredRpc);
            for r in plan.required.iter().chain(plan.watch) {
                check_requirement(r);
            }
            for rule in plan.groups {
                assert!(!rule.matches(None, |_| false));
                let slots = rule.slots.unwrap_or(100);
                assert!(rule.matches(Some(slots), |_| false));
                if rule.slots.is_some() {
                    assert!(!rule.matches(Some(slots + 1), |_| false));
                }
                for &h in rule.holes {
                    assert!(!rule.matches(Some(slots), |i| i == h));
                }
            }
        }
    }
    assert_eq!((names.len(), enabled), (56, 1932));
}

#[test]
fn trigger_selection_preserves_case_and_receiver_families() {
    let actor_list = "/Script/ShooterGame.ActorListTransitionContext";
    assert_eq!(
        Route::property(actor_list, "Actors"),
        Some(Route::ActorList)
    );
    assert_eq!(Route::property("Other", "Actors"), None);
    assert_eq!(Route::parameter("TriggerVOLineToAll.AKSwitchArray"), None);
    assert_eq!(
        Route::parameter("TriggerVOLineToAll.AkSwitchArray"),
        Some(Route::AllSwitches)
    );
    assert_eq!(
        Route::parameter("TriggerVOLineToTeam.AKSwitchArray"),
        Some(Route::TeamSwitches)
    );
    assert_eq!(
        Route::parameter("TriggerVOLineToAll.Priority"),
        Some(Route::VoicePriority)
    );
    let gun = Group::Gun;
    assert!(gun.matches("/Game/Equippables/Guns/A.A_C"));
    assert!(!gun.matches("/Game/Equippables/Guns/A.A_C:B_C"));
    assert!(!Group::CharacterExceptMage.matches(MAGE));
    assert!(!Group::CharacterExceptMage.matches("/Game/Characters/A/A_PC.B_PC_C_ClassNetCache"));
    assert!(!Group::Voice.matches("/Game/Audio/VOComponent/Fixture"));
    for route in Route::all() {
        if let Some((_, words)) = route.asset_words() {
            for (i, crc) in words.into_iter().enumerate() {
                let hit = Route::asset_word(["A", "B", "C", "D"][i], crc);
                assert_eq!(
                    hit,
                    (route != Route::AttachmentDataAssetIds).then_some((route, i))
                );
                assert_eq!(Route::asset_word("Other", crc), None);
            }
        }
    }
}

#[test]
fn layouts_agree_with_the_rolling_declaration_slots() {
    let rounds = [
        88, 89, 89, 89, 89, 89, 89, 89, 89, 89, 89, 89, 92, 92, 92, 95, 95, 95, 92, 92, 80, 81, 81,
        81, 81, 81, 81, 81, 81,
    ];
    for c in streams() {
        let b = c.build;
        let i = b.index();
        assert_eq!(b.rounds().parent, rounds[i]);
        assert_eq!(b.rounds().expanded, i >= 25);
        assert_eq!(b.rounds().lists, !(16..=18).contains(&i));
        assert_eq!(b.connection_parent(), b.reward_slot() + 29);
        assert_eq!(b.effects().source_first, i <= 10);
        assert_eq!(b.effects().sparse_first, i == 21);
        assert_eq!(b.effects().fourth_blind, i == 27);
        assert_eq!(b.effects().empty_checkpoint_vectors, (19..=22).contains(&i));
        for (r, field, handle) in [
            (Route::RoundResults, "RoundResults", rounds[i]),
            (Route::TrackedRewards, "TrackedRewards", b.reward_slot()),
            (
                Route::SlotModifiers,
                "SlotModifiers",
                b.modifiers().parent(),
            ),
            (Route::ActiveEffects, "ServerActiveEffects", 2),
        ] {
            let a = c.route(r);
            assert!(
                a.required
                    .iter()
                    .any(|x| x.name == field && x.handle == handle && x.kind == K::Property)
            );
        }
        if c.scope != Scope::Main {
            continue;
        }
        if let Some(layout) = b.damage_assists() {
            assert_eq!(layout.point, 33 + u32::from(i >= 19) + u32::from(i >= 26));
            for (route, parent) in [
                (Route::DamagePoint, layout.point),
                (Route::DamageBase, layout.base),
            ] {
                let a = c.route(route);
                assert_eq!(a.groups[1].slots, Some(parent + layout.member_count() + 9));
                assert_eq!(
                    a.watch
                        .iter()
                        .any(|d| d.handle == parent && d.name == "AssistsList"),
                    route == Route::DamagePoint || layout.base_measured
                );
            }
        }
        let beep = c.route(Route::BombBeep);
        assert_eq!(beep.profile == "empty_only", b.version() == "13.09");
        for name in c
            .route(Route::VoicePriority)
            .required
            .iter()
            .filter(|f| f.kind == K::Parameter)
        {
            assert_eq!(name.crc, b.voice_priority_crc());
        }
    }
}

#[test]
fn gameplay_effect_sources_have_different_retention_and_checkpoint_rules() {
    use GameplayEffectSource::*;
    for c in streams() {
        let i = c.build.index();
        let main = c.scope == Scope::Main;
        let expected = [
            main && !matches!(i, 16 | 17),
            true,
            if main {
                c.build.characters()
            } else {
                matches!(i,11|19..=22|26..=28)
            },
            main && c.build.characters(),
            main && matches!(i, 1 | 3 | 7 | 10 | 14 | 19..=22 | 26 | 27),
            main && i == 22,
        ];
        for (s, enabled) in GameplayEffectSource::ALL.into_iter().zip(expected) {
            assert_eq!(c.admits(s.coverage()), enabled, "{s:?} {c:?}");
            assert_eq!(
                s.trap_class().is_some(),
                matches!(s, WallTrap | WallTrapTail)
            );
        }
        assert_eq!(
            c.route(Route::GameplayEffects).profile,
            GameplayEffectSource::profile(c.build, c.scope)
        );
    }
    let raw = "__vrfkit_unresolved_class_net_cache_payload__";
    assert!(GameplayEffectSource::retained(
        "AbilitiesAndBuffsComponent",
        raw,
        u32::MAX
    ));
    assert_eq!(
        GameplayEffectSource::identify("AbilitiesAndBuffsComponent", raw),
        None
    );
    assert_eq!(
        GameplayEffectSource::identify("AbilitiesAndBuffsComponent", "_cnc_h1"),
        Some(AbilitiesAndBuffs)
    );
    assert_eq!(
        GameplayEffectSource::identify("AbilitySystemComp", raw),
        Some(WallTrap)
    );
    assert_eq!(WallTrap.identity(), (u32::MAX, "AbilitySystemComp"));
}

#[test]
fn array_children_are_a_separate_admission_decision() {
    assert_eq!(ArrayRoute::ALL.len(), 18);
    for &r in ArrayRoute::ALL {
        let spec = r.expansion();
        let group = spec.group.unwrap_or("Example");
        let key = Key::new(group, spec.name, 0, spec.crc, spec.kind).unwrap();
        assert_eq!(ArrayRoute::identify(key), Some(r));
        assert_eq!(
            ArrayRoute::identify(Key::new(group, "Mismatch", 0, spec.crc, spec.kind).unwrap()),
            None
        );
        for c in streams() {
            assert_eq!(c.expansion(key), c.admits(spec.coverage).then_some(r));
        }
    }
    for b in BuildId::ALL {
        let late = b.index() >= 26;
        let schema = b.combat_rounds().nested(4).unwrap().nested(10).unwrap();
        let received = if late { 62 } else { 61 };
        assert_eq!(schema.name(received), Some("ReceivedInteractions"));
        assert!(schema.nested(123 - received).is_none());
        let sub = schema.nested(received).unwrap();
        assert_eq!(
            sub.name(if late { 81 } else { 79 }),
            Some(if late {
                "RegionalDamageInteractions"
            } else {
                "Regions"
            })
        );
    }
    assert_eq!(
        arrays::ABILITY_CASTS
            .nested(13)
            .unwrap()
            .nested(18)
            .unwrap()
            .name(19),
        Some("AffectedPlayer")
    );
    for parent in 0..=14 {
        let schema = arrays::life_changes(parent);
        assert_eq!(schema.is_some(), matches!(parent, 0 | 1 | 9..=12));
        if let Some(s) = schema {
            assert_eq!(s.name(parent + 1), Some("ChangedComponent"));
            assert_eq!(s.name(parent + 4), Some("bAliveAfterChange"));
            assert!(s.name(parent).is_none());
        }
    }
}
