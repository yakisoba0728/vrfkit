use super::streams;
use vrf_data::routes::Group;
use vrf_data::{
    DeclarationKey, DeclarationKind, RevealLayout, Route, Scope, SelectionLayout, enums,
};

#[test]
fn input_selection_and_recon_use_the_same_layouts_as_the_plan() {
    for catalog in streams() {
        let build = catalog.build;
        let i = build.index();
        let input = build.input();
        assert_eq!(input.is_some(), i >= 14);
        assert_eq!(
            catalog.route(Route::InputCapture).enabled,
            input.is_some() && catalog.scope == Scope::Main
        );
        if let Some(layout) = input {
            assert_eq!(
                layout.index_bits,
                match i {
                    14 | 15 | 19..=23 => 3,
                    26 | 27 => 2,
                    _ => 0,
                }
            );
            assert_eq!(layout.relinquish, !(16..=18).contains(&i));
            assert_eq!(layout.fourth_in_slot_14, i == 27);
        }
        assert_eq!(build.selection() == SelectionLayout::WithMappings, i < 3);
        let attachments = catalog
            .route(Route::SelectedV2)
            .required
            .iter()
            .find(|r| r.name == "EquippableAttachments")
            .unwrap();
        assert_eq!(attachments.handle, build.selection().attachments());
        let layout = build.reveal();
        let source = catalog.route(Route::LastRevealSource);
        assert_eq!(layout.is_some(), source.enabled);
        if let Some(layout) = layout {
            assert_eq!(layout == RevealLayout::Characters, i == 2 || i == 4);
            assert_eq!(layout == RevealLayout::ActorsWithTeam, i >= 26);
            assert!(
                source
                    .required
                    .iter()
                    .any(|r| r.name == "LastRevealSource" && r.handle == layout.source_slot())
            );
        }
    }
}

#[test]
fn scoped_codes_are_no_broader_than_their_observed_enum() {
    for c in streams() {
        for route in [
            Route::ZoomTransition,
            Route::ZoomCooldown,
            Route::VoicePriority,
            Route::BombBeep,
            Route::HaloAction,
            Route::EffectStop,
        ] {
            let plan = c.route(route);
            let mut checked = 0;
            for r in plan.required.iter().chain(plan.watch) {
                let Group::Exact(group) = r.group else {
                    continue;
                };
                let key = r.key_for(group).unwrap();
                let Some(codes) = c.route_codes(route, key) else {
                    continue;
                };
                assert_eq!(c.route_codes(Route::Skin, key), None);
                assert!(codes.values.windows(2).all(|w| w[0] < w[1]));
                for &v in codes.values {
                    assert!(codes.contains(v) && u16::from(v) < (1 << codes.width));
                    if route != Route::ZoomTransition {
                        let sig = enums::signature(r.crc).unwrap();
                        assert_eq!(codes.width, sig.width);
                        assert!(sig.observed(v));
                    }
                }
                match route {
                    Route::ZoomTransition => {
                        assert_eq!(codes.width, 2);
                        assert_eq!(codes.contains(0), c.scope == Scope::Main);
                        assert!(codes.contains(1) && codes.contains(2) && !codes.contains(3));
                    }
                    Route::ZoomCooldown => {
                        assert_eq!(
                            codes.contains(0),
                            group.ends_with("ZoomMultiplierComponent")
                        );
                        assert!(codes.contains(1) && !codes.contains(2));
                    }
                    Route::VoicePriority => {
                        let team = group.ends_with("ToTeam");
                        assert_eq!(codes.contains(2), team);
                        assert_eq!(codes.contains(5), !team);
                        assert_eq!(codes.contains(4), c.build.index() >= 14);
                    }
                    Route::BombBeep => assert_eq!(codes.values.is_empty(), c.build.index() == 25),
                    Route::HaloAction => assert_eq!(codes.values.len(), 32),
                    Route::EffectStop => assert_eq!(codes.values, [1]),
                    _ => unreachable!(),
                }
                checked += 1;
            }
            assert_eq!(
                checked > 0,
                plan.enabled && (route != Route::EffectStop || c.build.effects().stop_type),
                "{route:?} {c:?}"
            );
        }
    }
}

#[test]
fn voice_event_package_exception_only_applies_to_the_measured_request() {
    let group = "/Game/Audio/VOComponent/AudBountyHunterVOComponent.AudBountyHunterVOComponent_C_ClassNetCache";
    let team = DeclarationKey::new(
        group,
        "TriggerVOLineToTeam",
        2,
        2373596187,
        DeclarationKind::Function,
    )
    .unwrap();
    let all = DeclarationKey::new(
        group,
        "TriggerVOLineToAll",
        1,
        1677810941,
        DeclarationKind::Function,
    )
    .unwrap();
    let chat = "Play_VO_BountyHunter_MatchS_Chat_BountyHunterSmonk";
    let special = format!("/Game/WwiseAudio/Events/Default_Work_Unit/{chat}");
    let normal = "/Game/WwiseAudio/Events/VO/Example/Play_Test";
    for c in streams() {
        let main = c.scope == Scope::Main;
        assert_eq!(c.voice_event(team, "Play_Test", normal), main);
        assert_eq!(
            c.voice_event(all, "Play_Test", normal),
            main && c.build.characters()
        );
        assert!(!c.voice_event(team, "Play_Other", normal));
        assert!(!c.voice_event(all, chat, &special));
        assert_eq!(
            c.voice_event(team, chat, &special),
            main && matches!(c.build.index(), 19..=22 | 26 | 27)
        );
    }
}
