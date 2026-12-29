use super::streams;
use vrf_data::aliases;
use vrf_data::reflection::*;
use vrf_data::{Catalog, Scope, property_checksum};

#[test]
fn alias_support_is_separate_from_the_live_instance() {
    assert_eq!(aliases::ALIASES.len(), 17);
    for row in aliases::ALIASES {
        let d = row.declaration;
        let field = (d.name(), d.crc());
        let primary = |path: &str, h| (path == d.group() && h == d.handle()).then_some(field);
        assert_eq!(aliases::lookup(row.instance, d.handle()), Some(row));
        assert!(aliases::lookup(row.instance, u32::MAX).is_none());
        assert_eq!(row.support(primary), Some([d.group()].as_slice()));
        assert_eq!(row.support(|_, _| None), None);
        assert_eq!(row.support(|_, _| Some((field.0, field.1 ^ 1))), None);
        for c in streams() {
            assert_eq!(
                c.alias(row.instance, d.handle()),
                c.admits(row.coverage).then_some(row)
            );
        }
    }
    let cursor = aliases::lookup("MapTargetingState", 2).unwrap();
    let field = (cursor.declaration.name(), cursor.declaration.crc());
    assert_eq!(cursor.support(|_, _| Some(field)), None);
    let support = cursor
        .support(|p, _| (!p.starts_with("/Script/")).then_some(field))
        .unwrap();
    assert_eq!(support.len(), 2);
    assert_eq!(support[0], cursor.declaration.group());
    assert!(
        cursor
            .support(|p, _| if p == support[0] {
                Some(field)
            } else if p == support[1] {
                Some(("Wrong", field.1))
            } else {
                None
            })
            .is_none()
    );
}

#[test]
fn flattened_instance_declarations_keep_their_group_and_order() {
    let mut flat = INSTANCE_BINDINGS.iter();
    for group in INSTANCE_PROPERTIES {
        for &(h, crc) in group.fields {
            let b = flat.next().unwrap();
            assert_eq!(b.group, group);
            assert_eq!(b.handle, h);
            assert_eq!(b.value.compatible_checksum, crc);
            for c in streams() {
                let name = group.instance.name;
                assert_eq!(
                    c.instance_bindings(name, h).any(|f| f == b),
                    c.admits(group.coverage)
                );
            }
        }
    }
    assert_eq!(flat.next(), None);
    assert!(
        INSTANCE_METHODS
            .iter()
            .any(|m| m.support().is_some_and(|s| s.group.slots == 15))
    );
    assert!(
        INSTANCE_METHODS
            .iter()
            .any(|m| m.support().is_some_and(|s| s.group.slots == 4))
    );
    assert_eq!(PHASE_SUPPORT.len(), 2);
    assert!(
        INSTANCE_PARAMETERS
            .iter()
            .any(|a| a.repeated_type() == Some("FVector"))
    );
}

#[test]
fn registration_observes_guid_parity_outer_and_placement() {
    let check = |source| Instance {
        name: "Leaf",
        source,
        context: "Owner",
    };
    let component = check(InstanceSource::Component);
    let actor = check(InstanceSource::Actor);
    let nested = check(InstanceSource::Nested);
    let targeting = check(InstanceSource::MapTargeting);
    let guid = |id| match id {
        2 => Some(("Leaf", Some(4))),
        6 => Some(("GroundVolume", Some(4))),
        8 => Some(("MapTargetingState", Some(4))),
        3 => Some(("Leaf", Some(6))),
        1 => Some(("Leaf", Some(5))),
        5 => Some(("PersistentLevel", Some(7))),
        7 => Some(("Owner", None)),
        _ => None,
    };
    for (spec, obj) in [
        (component, Some(2)),
        (nested, Some(3)),
        (actor, None),
        (targeting, Some(8)),
    ] {
        assert!(spec.registered("Leaf", 4, obj, Some("Owner"), guid));
        assert!(!spec.registered("Leaf", 4, obj, None, guid));
        assert!(!spec.registered("Leaf", 1, obj, Some("Owner"), guid));
        assert!(!spec.registered("Leaf", 0, obj, Some("Owner"), guid));
        assert!(!spec.registered("leaf", 4, obj, Some("Owner"), guid));
    }
    assert!(!component.registered("Leaf", 4, Some(8), Some("Owner"), guid));
    assert!(!nested.registered("Leaf", 4, Some(1), Some("Owner"), guid));
    let level = check(InstanceSource::Level);
    assert!(level.registered("Leaf", 1, None, None, guid));
    assert!(!level.registered("Leaf", 1, Some(2), None, guid));
    assert!(!level.registered("Leaf", 1, None, Some("Owner"), guid));
    assert!(!level.registered("Leaf", 1, None, None, |id| if id == 5 {
        None
    } else {
        guid(id)
    }));
    for unknown in UNBOUND_ROLES {
        assert!(
            !INSTANCE_PROPERTIES
                .iter()
                .any(|r| r.instance == unknown.instance)
        );
    }
}

#[test]
fn handle_placeholders_need_agreeing_inherited_groups() {
    let receiver =
        "/Game/GameModes/Modifiers/GhostInputModifier.GhostInputModifier_C_ClassNetCache";
    for c in streams() {
        let valid = c.build.version() == "13.01" && c.scope == Scope::Main;
        assert_eq!(c.handle_modifier(receiver).is_some(), valid);
    }
    let c = Catalog::for_branch("++Ares-Core+release-13.01", Scope::Main).unwrap();
    let ghost = c.handle_modifier(receiver).unwrap();
    let choice = HandleModifier::CharacterChange;
    let input = ghost.parameters();
    let normal = ghost.agreeing().unwrap();
    let distinct = choice.parameters();
    let paths = [input.path, normal.path, distinct.path];
    let slots = |p: &str| paths.contains(&p).then_some(3);
    let field = |p: &str, h| {
        let group = ParameterGroup {
            path: paths.iter().find(|&&g| g == p)?,
            slots: 3,
        };
        c.argument(group, h)
            .map(|a| (a.name, a.compatible_checksum))
    };
    for m in [ghost, choice] {
        assert!(m.supported(paths, slots, field));
        assert!(!m.supported(["Other:ClientNotifyValueChanged"], slots, field));
        assert!(
            !m.supported(paths, slots, |p, h| if p == normal.path && h == 1 {
                None
            } else {
                field(p, h)
            })
        );
        assert!(!m.supported(paths, slots, |p, h| if h == 2 {
            Some(("Extra", 123))
        } else {
            field(p, h)
        }));
        assert_eq!(
            m.supported(
                [input.path, normal.path],
                |p| (p != distinct.path).then_some(3),
                field
            ),
            m == ghost
        );
    }
    for (name, ty, crc) in [
        ("CallingPlayer", "AAresPlayerStateBase*", 1044773357),
        ("NewValue", "bool", 2686166430),
        ("SelectedDisplayName", "FText", 1039992496),
    ] {
        assert_eq!(property_checksum(name, ty, 0), Some(crc));
    }
}

#[test]
fn analytics_requires_same_edit_reward_evidence_before_labels() {
    for b in ANALYTICS {
        assert!(Metric::direct(b.compatible_checksum).is_some());
    }
    let reward_word_count = MEMBERS
        .iter()
        .filter(|r| Metric::member(r.parent, r.compatible_checksum) == Some(Metric::RewardWord))
        .count();
    assert_eq!(reward_word_count, 9);
    assert!(Metric::array_root(3363157907));
    assert!(Metric::descends(3363157907, 385022507));
    assert!(!Metric::descends(385022507, 3363157907));
    for c in streams() {
        for l in LABELS {
            let direct = matches!(l.compatible_checksum, 2048697847 | 2753932650 | 107481604);
            assert_eq!(
                c.direct_label(l.compatible_checksum, l.raw),
                (direct && c.admits(l.coverage)).then_some(l.observed_behavior)
            );
        }
        for row in REWARD_SHAPES {
            let [source, strategy, credits, extra, points] = row.key;
            let mut words = [0, credits, 0, 0, extra, points, 0, 0, 0];
            let allowed = c.admits(row.coverage)
                && c.label(3589631714, strategy).is_some()
                && (source == 0 || c.label(1118571008, source).is_some());
            assert_eq!(
                c.reward_supported(row.name, source, strategy, words),
                allowed
            );
            words[8] = 1;
            assert!(!c.reward_supported(row.name, source, strategy, words));
        }
    }
}
