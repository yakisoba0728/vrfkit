use super::{compiler::digest, streams};
use std::fmt::Write;
use vrf_data::enums::*;
use vrf_data::overlay::*;
use vrf_data::reflection::{LiveBinding, PROPERTIES};
use vrf_data::{
    BuildId, Catalog, DeclarationKey as Key, DeclarationKind as K, FIELD_TYPES, FieldType, Scope,
    enum_checksum, indexed_property_checksum, property_checksum,
};

#[test]
fn checksums_keep_parent_index_width_and_rendered_name_distinct() {
    assert_eq!(
        property_checksum("InGunRequest", "FAresGunRequest", 0),
        Some(858683953)
    );
    assert_eq!(
        property_checksum("INGUNREQUEST", "faresgunrequest", 0),
        Some(858683953)
    );
    assert_eq!(
        indexed_property_checksum("GameFeatureFloatConfigValues", "float", 0, 30),
        Some(413142538)
    );
    assert_eq!(
        enum_checksum("StopEffectType", "EStopEffectType", 0, 2),
        Some(2591136279)
    );
    assert_eq!(
        enum_checksum("StopEffectType", "EStopEffectType", 0, 3),
        Some(1457232521)
    );
    assert_eq!(
        enum_checksum("RequestState", "EAresGunRequestState", 858683953, 2),
        Some(2305320373)
    );
    for bad in ["", "bad\0name", "\u{120}"] {
        assert_eq!(property_checksum(bad, "bool", 0), None);
        assert_eq!(property_checksum("Alive", bad, 0), None);
        assert!(Key::new("A", bad, 0, 8, K::Property).is_none());
        assert!(Key::new(bad, "A", 0, 8, K::Property).is_none());
    }
    assert!(Key::new("A", "B", u32::MAX, 1, K::Property).is_none());
    assert!(Key::new("A", "B", 0, 0, K::Property).is_none());
    assert!(Key::new("A", "  ", 0, 1, K::Property).is_none());
    assert!(Key::new(" ", "B", 0, 1, K::Property).is_none());
    assert_eq!(Key::new("A", " B", 0, 1, K::Function).unwrap().name(), " B");
    assert_eq!(enum_checksum("N", "Type", 0, 0), None);
    assert_eq!(enum_checksum("N", "Type", 0, 9), None);
    let role = signature(4109980037).unwrap();
    assert_eq!(role.property, "RemoteRole");
    assert!(role.verifies("RemoteRole") && role.accepts("216"));
    assert!(!role.accepts("RemoteRole"));
}

#[test]
fn all_overlay_facts_resolve_in_catalog_order() {
    let mut rows = String::new();
    // Checked projections can replace a direct raw descriptor. Restore it
    // in its original order when checking the frozen diagnostic digest.
    let mut direct = std::collections::BTreeMap::new();
    for e in ENTRIES {
        assert_eq!(lookup(e.group_path, e.field_name), Some(e.field_type));
        assert!(FIELD_TYPES.contains(&e.field_type));
        assert_eq!(
            resolve(e.group_path, Some(e.field_name), None, None).entry,
            Some((e.field_type, Origin::Name))
        );
        writeln!(
            rows,
            "e\t{}\t{}\t{:?}",
            e.group_path, e.field_name, e.field_type
        )
        .unwrap();
        assert!(
            direct
                .insert((e.group_path, e.field_name), e.field_type)
                .is_none()
        );
    }
    for e in SCOPED {
        if e.projection_base == Some(ProjectionBase::Raw) {
            assert!(
                direct
                    .insert((e.group_path, e.field_name), FieldType::Raw)
                    .is_none()
            );
        }
    }
    let mut diagnostic = String::new();
    for ((group, name), ty) in direct {
        writeln!(diagnostic, "e\t{group}\t{name}\t{ty:?}").unwrap();
    }
    for e in HANDLES {
        let group = e.group_path;
        let name = e.field_name;
        assert_eq!(lookup_handle(group, e.handle), Some(name));
        let ty = lookup(group, name).unwrap();
        for unresolved in [None, Some("0"), Some("01234")] {
            let hit = resolve(group, unresolved, Some(e.handle), None);
            assert_eq!(hit.entry, Some((ty, Origin::Handle(name))));
            assert!(!hit.handle_conflict);
        }
        writeln!(rows, "h\t{group}\t{name}\t{}", e.handle).unwrap();
        writeln!(diagnostic, "h\t{group}\t{name}\t{}", e.handle).unwrap();
    }
    for e in SCOPED {
        assert_eq!(
            lookup_scoped(e.group_path, e.field_name, e.compatible_checksum),
            Some(e.field_type)
        );
        assert!(FIELD_TYPES.contains(&e.field_type));
        let line = format!(
            "s\t{}\t{}\t{}\t{:?}\n",
            e.group_path, e.field_name, e.compatible_checksum, e.field_type
        );
        rows.push_str(&line);
        if !e.records_only && e.projection_base.is_none() {
            diagnostic.push_str(&line);
        }
    }
    for &(crc, ty) in CHECKSUMS {
        assert_eq!(lookup_checksum(crc), Some(ty));
        assert!(FIELD_TYPES.contains(&ty));
        let hit = resolve("Unlisted", Some("Unknown"), None, Some(crc));
        assert_eq!(hit.entry, Some((ty, Origin::Checksum)));
        assert_eq!(hit.is_typed(), ty.is_typed());
        writeln!(rows, "c\t{crc}\t{ty:?}").unwrap();
        writeln!(diagnostic, "c\t{crc}\t{ty:?}").unwrap();
    }
    assert_eq!(
        [ENTRIES.len(), HANDLES.len(), SCOPED.len(), CHECKSUMS.len()],
        [1218, 96, 264, 720]
    );
    // The v4 validation profile retains the frozen catalog in full.
    assert_eq!(
        digest::hex(diagnostic.as_bytes()),
        "f96a94d6cf32289983392a08ff8dd2ba3ba592d250c11758fc6a8a991b05e6a9"
    );
    assert_eq!(
        digest::hex(rows.as_bytes()),
        "d1ab38a8ea63e11d2330fb1c807cc5d3370c308c5e4c44dc37a1e9c43f4f17b1"
    );
}

#[test]
fn prepared_groups_keep_handle_ranges_and_scoped_only_paths_distinct() {
    let mut path = String::new();
    for e in HANDLES {
        path.clear();
        path.push_str(e.group_path);
        let group = Group::new(&path);
        path.clear();
        assert_eq!(group.lookup_handle(e.handle), Some(e.field_name));
        assert_eq!(group.lookup_handle(u32::MAX), None);
        assert_eq!(
            group.resolve(None, Some(e.handle), None).entry,
            Some((
                lookup(e.group_path, e.field_name).unwrap(),
                Origin::Handle(e.field_name)
            ))
        );
    }
    let mut scoped_only = 0;
    for e in SCOPED {
        if ENTRIES.iter().any(|d| d.group_path == e.group_path) {
            continue;
        }
        let group = Group::new(e.group_path);
        let hit = group.resolve(Some(e.field_name), e.slot, Some(e.compatible_checksum));
        let origin = if e.records_only {
            Origin::RecordProjection
        } else {
            Origin::Scoped
        };
        assert_eq!(hit.entry, Some((e.field_type, origin)));
        assert_eq!(hit.projection_base, e.projection_base);
        assert_eq!(
            scoped_entry(e.group_path, e.field_name, e.compatible_checksum),
            hit.entry
        );
        assert_eq!(hit.for_diagnostics().entry.is_none(), e.records_only);
        assert_eq!(group.lookup_handle(0), None);
        scoped_only += 1;
    }
    assert_ne!(scoped_only, 0);
}

#[test]
fn overlay_precedence_conflicts_and_exact_alias_boundaries() {
    use FieldType::*;
    use Origin::*;
    let damage = "/Script/ShooterGame.DamageableComponent:MulticastNotifyDamage_Base";
    let hit = |name| resolve(damage, name, Some(2), Some(5646457));
    assert_eq!(hit(Some("DamageTaken")).entry, Some((Float, Name)));
    assert_eq!(
        hit(Some("DamageKilledTarget")).entry,
        Some((Bool, BooleanPrefix))
    );
    assert_eq!(
        hit(Some("248")).entry,
        Some((Bool, Handle("bDamageKilledTarget")))
    );
    for name in ["", "bad", "\u{660}"] {
        assert!(hit(Some(name)).handle_conflict);
        assert_eq!(hit(Some(name)).entry, Some((Float, Checksum)));
    }
    for name in ENGINE_OBJECT_REFS {
        assert_eq!(
            hit(Some(name)).entry,
            Some((ObjectNetGuid, EngineReference))
        );
    }
    assert_eq!(resolve("Unknown", None, None, Some(5646457)).entry, None);
    let (swift, bomb) = GROUP_ALIASES[0];
    assert_eq!(canonical_group(swift), bomb);
    let cnc = format!("{swift}_ClassNetCache");
    assert_eq!(canonical_group(&cnc), cnc);
    let inherited = resolve(swift, Some("ReplicatedHasBegunPlay"), None, None);
    assert_eq!(inherited.entry, Some((Bool, BooleanPrefix)));
    assert!(inherited.aliased);
    assert_eq!(resolve(&cnc, Some("BombState"), None, None).entry, None);
    let scoped = SCOPED
        .iter()
        .find(|r| r.field_name == "CloserPlayer")
        .unwrap();
    assert_eq!(
        resolve(
            scoped.group_path,
            Some(scoped.field_name),
            None,
            Some(scoped.compatible_checksum)
        )
        .entry,
        Some((ObjectNetGuid, Scoped))
    );
}

#[test]
fn enum_descriptors_and_unsigned_code_sets_match_in_catalog_order() {
    let mut rows = String::new();
    for e in SIGNATURES {
        assert_eq!(signature(e.compatible_checksum), Some(e));
        let codes: Vec<_> = (0..=255).filter(|&n| e.observed(n)).collect();
        assert_eq!(codes, e.codes);
        if !e.nested {
            assert!(candidates(e.rendered()).any(|crc| crc == e.compatible_checksum));
        }
        if !e.generated {
            assert!(e.verifies(e.rendered()));
        }
        writeln!(
            rows,
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{codes:?}",
            e.compatible_checksum, e.property, e.cpp_type, e.parent, e.width, e.generated, e.nested
        )
        .unwrap();
    }
    assert_eq!(SIGNATURES.len(), 102);
    assert_eq!(
        digest::hex(rows.as_bytes()),
        "437de5472607aa01352eb6ba2c78d9f1b644bc4bce6362ae739170e8eeaccbc1"
    );
    assert_eq!(candidates("Unlisted").len(), 0);
    assert!(candidates("Priority").eq([2146801015, 3577416193]));
    for &(id, name) in ROOTS {
        assert_eq!(root(id), Some(name));
        assert!(candidates(name).any(|crc| crc == id));
    }
    for &(crc, name) in CONTAINERS {
        assert_eq!(container(crc), Some(name));
        assert_eq!(container_matches(crc, name), !name.ends_with('_'));
    }
    assert!(!container_matches(
        4212215710,
        "Effects_16_22222222222222222222222222222222"
    ));
    for &(parent, seed, variant, time) in PARTICLES {
        let v = particle_variant(parent).unwrap();
        let t = particle_time_dilation(parent).unwrap();
        assert_eq!((v.parent, t.parent), (seed, seed));
        assert_eq!(
            (v.compatible_checksum, t.compatible_checksum),
            (variant, time)
        );
    }
}

#[test]
fn enum_array_branches_follow_exact_parent_edges() {
    let statistic = ENTRIES
        .iter()
        .find(|row| row.field_name.starts_with("Statistic_2_"))
        .unwrap()
        .field_name;
    for (i, b) in BuildId::ALL.into_iter().enumerate() {
        let sig = b.ability_statistic();
        assert!(sig.accepts(statistic));
        assert_eq!(sig.observed(73), i >= 9);
        assert_eq!(
            b.enum_member(4212215710, 13, 14),
            Some(sig.compatible_checksum)
        );
        assert_eq!(b.enum_member(4212215710, 13, 15), None);
        let change = u32::from(i >= 26);
        assert_eq!(b.enum_member(1722537436, 10, 61 + change), Some(3232674248));
        assert_eq!(
            b.enum_member(3232674248, 61 + change, 79 + 2 * change),
            Some(2511148387)
        );
        let parent = b.rounds().parent;
        assert_eq!(
            b.enum_member(1690573007, parent, parent + 1),
            (i >= 25).then_some(3386225255)
        );
        assert_eq!(
            b.enum_member(1690573007, parent, parent + if i >= 25 { 10 } else { 3 }),
            Some(933158172)
        );
        assert_eq!(b.enum_member(1690573007, u32::MAX, 0), None);
        assert_eq!(b.enum_root(94312920).is_some(), i >= 10);
    }
    for c in streams() {
        assert_eq!(c.enum_resize(976048801), c.scope == Scope::Main);
        assert!(!c.enum_resize(0));
    }
}

fn property(group: &str, name: &str, crc: u32, h: u32, slots: u32) -> Option<Projection> {
    let c = Catalog::for_branch("++Ares-Core+release-13.11", Scope::Main).unwrap();
    let live = LiveBinding {
        receiver: Key::new(group, name, h, crc, K::Property).unwrap(),
        parameter: None,
        row_name: name,
        slots,
        actor: 1,
        object: None,
    };
    c.enum_projection(live, None)
}

#[test]
fn enum_property_evidence_never_guesses_counter_or_alias() {
    let (swift, bomb) = GROUP_ALIASES[0];
    for group in [swift, bomb] {
        assert!(property(group, "Phase", 959494593, 103, 128).is_some());
        assert!(property(group, "Phase", 959494593, 115, 128).is_none());
        assert!(property(group, "Phase", 959494593, 103, 103).is_none());
        assert!(property(group, "MatchTimeoutState", 1899373293, 74, 128).is_none());
    }
    assert!(property("Actor", "RemoteRole", 4109980037, 3, 13).is_none());
    assert!(property("Actor", "216", 4109980037, 3, 13).is_some());
    assert!(property("Actor", "216", 4109980037, 12, 13).is_none());
    for b in PROPERTIES.iter().filter(|b| b.counter().is_some()) {
        let live = LiveBinding {
            receiver: Key::new(
                b.receiver,
                b.name,
                b.handle,
                b.compatible_checksum,
                K::Property,
            )
            .unwrap(),
            parameter: None,
            row_name: b.name,
            slots: b.slots,
            actor: 1,
            object: b.component.then_some(2),
        };
        for c in streams() {
            assert!(c.enum_projection(live, None).is_none());
            assert_eq!(
                c.enum_projection(live, b.counter()).is_some(),
                c.admits(b.coverage)
            );
        }
    }
}

#[test]
fn inherited_methods_need_the_right_receiver_slot_and_parameter() {
    let voice = "/Game/Audio/VOComponent/Example.Example_C_ClassNetCache";
    let params = "/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToTeam";
    let receiver = Key::new(voice, "TriggerVOLineToTeam", 2, 2373596187, K::Function).unwrap();
    for c in streams() {
        for crc in [2146801015, 3577416193] {
            let arg = Key::new(params, "Priority", 1, crc, K::Parameter).unwrap();
            let live = LiveBinding {
                receiver,
                parameter: Some((arg, 4)),
                row_name: "TriggerVOLineToTeam.Priority",
                slots: 3,
                actor: 1,
                object: Some(2),
            };
            assert_eq!(
                c.enum_projection(live, None).is_some(),
                c.scope == Scope::Main && crc == c.build.voice_priority_crc()
            );
            for other in [
                Key::new(voice, receiver.name(), 1, receiver.crc(), K::Function),
                Key::new(voice, receiver.name(), 2, receiver.crc() ^ 1, K::Function),
                Key::new(
                    "Invalid_ClassNetCache",
                    receiver.name(),
                    2,
                    receiver.crc(),
                    K::Function,
                ),
            ] {
                assert!(
                    c.enum_projection(
                        LiveBinding {
                            receiver: other.unwrap(),
                            ..live
                        },
                        None
                    )
                    .is_none()
                );
            }
        }
    }
}
