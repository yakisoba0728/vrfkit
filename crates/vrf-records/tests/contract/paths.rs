#![forbid(unsafe_code)]

use crate::{declare, field, group, row};
use vrf_records::{
    Registry, combined_candidate, find_class_net_cache_key, find_replay_path_key,
    for_each_replay_path_key, has_path_separator,
};

#[test]
fn alias_enumeration_is_ordered_asymmetric_and_short_circuits() {
    let mut seen = Vec::new();
    let original = "Default__/Game/Characters/_Core/Part.A";
    for_each_replay_path_key(original, |key| seen.push(key.to_owned()));
    assert_eq!(
        seen,
        [
            original,
            "/Game/Characters/_Core/Part.A",
            "Default__/Game/Characters/Part.A",
        ]
    );
    let mut calls = 0;
    let answer = find_replay_path_key(original, |key| {
        calls += 1;
        (key != original).then_some(key.len())
    });
    assert_eq!(answer, Some(seen[1].len()));
    assert_eq!(calls, 2);

    for (path, expected) in [
        (
            "Type",
            vec![
                "Type",
                "Type_ClassNetCache",
                "Default__Type",
                "Default__Type_ClassNetCache",
            ],
        ),
        (
            "_ClassNetCache",
            vec!["_ClassNetCache", "Default___ClassNetCache", "Default__"],
        ),
        ("S.Type", vec!["S.Type", "S.Type_ClassNetCache"]),
        (
            "/X/_Core/A/_Core/B",
            vec![
                "/X/_Core/A/_Core/B",
                "/X/_Core/A/_Core/B_ClassNetCache",
                "/X/A/_Core/B",
                "/X/A/_Core/B_ClassNetCache",
            ],
        ),
    ] {
        seen.clear();
        find_class_net_cache_key(path, |key| {
            seen.push(key.to_owned());
            None::<()>
        });
        assert_eq!(seen, expected);
    }
    assert!(!has_path_separator("Default__Type_C"));
    for name in ["C:T", "C/T", "C.T"] {
        assert!(has_path_separator(name));
    }
}

#[test]
fn combined_archetype_uses_its_leaf_and_keeps_qualified_packages_intact() {
    for (outer, class, expected) in [
        ("/X/Thing", "Default__Thing_C", ["/X/Thing", ".", "Thing_C"]),
        ("X", "/Dir/A:Default__B", ["X", ".", "B"]),
        ("X.C", "C", ["X.C", "", ""]),
        ("X:C", "Default__C", ["X:C", "", ""]),
        ("X/C", "Default__C", ["X/C", ".", "C"]),
        ("ABC", "C", ["ABC", ".", "C"]),
    ] {
        assert_eq!(combined_candidate(Some(outer), Some(class)), Some(expected));
    }
    for (pkg, class) in [
        (None, Some("A")),
        (Some("X"), None),
        (Some(""), Some("A")),
        (Some("P"), Some("Default__")),
        (Some("P"), Some("A:")),
    ] {
        assert_eq!(combined_candidate(pkg, class), None);
    }
}

#[test]
fn canonical_paths_outlive_alias_collisions_in_storage_order() {
    let mut registry = Registry::new();
    let path = "/X/A/B.C";
    for (id, name, winner) in [
        (7, path, 0),
        (8, "/_Core/X/A/B.C", 0),
        (9, "/X/_Core/A/B.C", 0),
        (10, "/X/A/_Core/B.C", 0),
        (7, "Q.LongLeaf", 3),
        (7, "Default__/X/A/B.C", 3),
        (10, "R.D", 2),
        (9, "Q.E", 1),
        (8, "Q.G", 0),
    ] {
        declare(&mut registry, id, name, 1);
        assert_eq!(registry.group_index_by_path(path), Some(winner));
    }
    assert_eq!(registry.unique_leaf_match("C").unwrap().path_name_index, 7);
    assert!(registry.unique_leaf_match("LongLeaf").is_none());
    assert!(registry.packet_schema().group(path).is_none());
}

#[test]
fn exact_packet_schema_rejects_aliases_holes_and_stale_checksums() {
    let mut registry = Registry::new();
    for (canonical, alias) in [
        ("Item", "Default__Item"),
        ("/Game/Characters/Pal.A", "/Game/Characters/_Core/Pal.A"),
    ] {
        registry
            .add_export_group(group(canonical, 3, 8, &[(1, "Size", 17)]))
            .unwrap();
        let packet = registry.packet_schema();
        assert_eq!(packet.slot_count(canonical), Some(8));
        assert_eq!(packet.slot_count(alias), None);
        assert_eq!(packet.field(canonical, 1), Some(("Size", 17)));
        assert_eq!(packet.field(alias, 1), None);
        assert_eq!(packet.field_by_key(alias, 1), Some(("Size", 17)));
        assert_eq!(packet.field_by_key(alias, 7), None);
        assert_eq!(packet.field_by_key(alias, 8), None);
        assert_eq!(packet.field_by_key(&alias.to_lowercase(), 1), None);
        assert_eq!(packet.declaration(&row(alias, 1, "Size", 17)), None);
        assert_eq!(packet.declaration(&row(canonical, 1, "Size", 18)), None);
        let mut synthesized = row(canonical, 1, "Size", 17);
        synthesized.compatible_checksum = None;
        assert_eq!(packet.declaration(&synthesized), None);
        synthesized.compatible_checksum = Some(17);
        synthesized.field_name = None;
        assert_eq!(packet.declaration(&synthesized), None);
    }
}

#[test]
fn property_and_function_tables_keep_independent_bounds_in_either_order() {
    let prop = group("Scope.Unit", 1, 21, &[(17, "State", 5)]);
    let rpc = group("Scope.Unit_ClassNetCache", 2, 2, &[(0, "Open", 7)]);
    for order in [[&prop, &rpc], [&rpc, &prop]] {
        let mut registry = Registry::new();
        for entry in order {
            registry.add_export_group(entry.clone()).unwrap();
        }
        assert_eq!(registry.packet_schema().slot_count("Scope.Unit"), Some(21));
        assert_eq!(
            registry
                .packet_schema()
                .slot_count("Scope.Unit_ClassNetCache"),
            Some(2)
        );
        assert_eq!(
            registry.resolve_cnc_for_instance_name("Unit_01"),
            Some(&rpc)
        );
        assert_eq!(registry.unique_leaf_match("Unit"), Some(&prop));
    }
}

#[test]
fn leaf_ambiguity_stops_fallback_at_the_first_claimed_candidate() {
    let mut registry = Registry::new();
    for (i, spelling) in [
        "One.Node_C",
        "Two.NodeComponent",
        "Three.NodeComponent",
        "One.Node",
        "Two.Node",
        "Three.Node_ClassNetCache",
        "Three.Node_Red_C_ClassNetCache",
        "Four.Node_Red_C_ClassNetCache",
        "Three.NodeA_ClassNetCache",
        "Four.NodeA_ClassNetCache",
    ]
    .into_iter()
    .enumerate()
    {
        declare(&mut registry, i as u32, spelling, 1);
        if i == 1 {
            assert_eq!(
                registry.unique_leaf_match("Node").unwrap().path,
                "Two.NodeComponent"
            );
        }
        if i == 2 {
            assert!(registry.unique_leaf_match("Node").is_none());
        }
    }
    assert!(registry.unique_leaf_match("Node").is_none());
    assert!(
        registry
            .resolve_cnc_for_instance_name("Node_Red_03")
            .is_none()
    );
    assert!(registry.resolve_cnc_for_instance_name("NodeA1").is_none());
    for name in ["Node_Blue", "Node1", "NodeB1"] {
        assert_eq!(
            registry.resolve_cnc_for_instance_name(name).unwrap().path,
            "Three.Node_ClassNetCache"
        );
    }
    for bad in ["", "Node:X", "Node_/.A"] {
        assert!(registry.resolve_cnc_for_instance_name(bad).is_none());
        assert!(registry.unique_leaf_match(bad).is_none());
    }
    let boundary = format!("Node{}", "_".repeat(4092));
    assert!(registry.resolve_cnc_for_instance_name(&boundary).is_some());
    assert!(
        registry
            .resolve_cnc_for_instance_name(&(boundary + "_"))
            .is_none()
    );
}

#[test]
fn rpc_arguments_need_a_unique_live_declaration_and_their_own_handle() {
    let mut registry = Registry::new();
    let class = "Unit_ClassNetCache";
    let retained = row(class, 7, "Fire.Mode", 8);
    registry
        .add_export_group(group(class, 1, 10, &[(7, "Fire", 9)]))
        .unwrap();
    registry
        .add_export_group(group("Base:Fire", 2, 3, &[(1, "Mode", 8)]))
        .unwrap();
    let inherited = registry.packet_schema().declaration(&retained).unwrap();
    assert_eq!((inherited.group_path, inherited.handle), ("Base:Fire", 1));
    registry
        .add_export_group(group("Rival:Fire", 3, 0, &[]))
        .unwrap();
    assert_eq!(registry.packet_schema().declaration(&retained), None);
    registry
        .add_export_group(group("Unit:Fire", 4, 8, &[(4, "Mode", 8)]))
        .unwrap();
    let direct = registry.packet_schema().declaration(&retained).unwrap();
    assert_eq!((direct.group_path, direct.handle), ("Unit:Fire", 4));
    for (name, crc) in [
        ("Fired.Mode", 8),
        ("Fire.Mode", 7),
        ("Fire.Mode[0]", 8),
        ("Mode", 8),
    ] {
        assert!(
            registry
                .packet_schema()
                .declaration(&row(class, 7, name, crc))
                .is_none()
        );
    }
    registry.set_field_on_group(4, field(5, "Mode", 9)).unwrap();
    assert!(registry.packet_schema().declaration(&retained).is_some());
    registry.set_field_on_group(4, field(5, "Mode", 8)).unwrap();
    assert!(registry.packet_schema().declaration(&retained).is_none());
}

#[test]
fn inherited_function_candidates_follow_edits_and_check_the_full_suffix() {
    fn resolve(registry: &Registry, name: &str) -> Option<u32> {
        registry.rpc_parameter_group("Child_ClassNetCache", name, |_, group| {
            group.path_name_index
        })
    }

    let mut registry = Registry::new();
    assert_eq!(resolve(&registry, "Scope:Fire"), None);
    declare(&mut registry, 1, "Base:Scope:Fire", 0);
    declare(&mut registry, 2, "Other:Fire", 0);
    assert_eq!(resolve(&registry, "Fire"), None);
    assert_eq!(resolve(&registry, "Scope:Fire"), Some(1));
    assert_eq!(resolve(&registry, "cope:Fire"), None);
    declare(&mut registry, 2, "Other:Scope:Fire", 0);
    assert_eq!(resolve(&registry, "Scope:Fire"), None);
    declare(&mut registry, 3, "Child:Scope:Fire", 0);
    assert_eq!(resolve(&registry, "Scope:Fire"), Some(3));
    declare(&mut registry, 3, "Child:Stop", 0);
    declare(&mut registry, 1, "Base:Stop", 0);
    assert_eq!(resolve(&registry, "Scope:Fire"), Some(2));
    assert_eq!(resolve(&registry, "Stop"), Some(3));

    registry.release_group_lookup_tables();
    // Suffix fallback still sees the retained declarations. Direct keys
    // remain absent until a successful write rebuilds the released index.
    assert_eq!(resolve(&registry, "Scope:Fire"), Some(2));
    assert_eq!(resolve(&registry, "Stop"), None);
    declare(&mut registry, 1, "Base:Stop", 0);
    assert_eq!(resolve(&registry, "Stop"), Some(3));
    registry.reset();
    assert_eq!(resolve(&registry, "Fire"), None);
    declare(&mut registry, 7, "New:Fire", 0);
    assert_eq!(resolve(&registry, "Fire"), Some(7));
}

#[test]
fn unicode_aliases_and_function_names_cross_the_inline_key_buffer() {
    for n in [120, 127, 128, 129, 223, 255, 256, 257, 512] {
        let mut registry = Registry::new();
        let name = format!("{}\u{03bb}", "x".repeat(n));
        let base = format!("/Game/Characters/{name}");
        let alias = format!("/Game/Characters/_Core/{name}");
        let rpc = format!("{alias}_ClassNetCache");
        let func = "F\u{f6}:Bar";
        let direct = format!("{base}:{func}");
        declare(&mut registry, 1, &direct, 4);
        declare(&mut registry, 2, &format!("Rival:{func}"), 0);
        let pair = registry
            .rpc_parameter_group(&rpc, func, |query, actual| (query.to_owned(), &actual.path));
        assert_eq!(pair, Some((format!("{alias}:{func}"), &direct)));
        declare(
            &mut registry,
            3,
            &format!("P.{name}Component_ClassNetCache"),
            5,
        );
        assert_eq!(
            registry.resolve_cnc_for_instance_name(&name).unwrap().len(),
            5
        );
        declare(&mut registry, 4, &format!("P.{name}Component"), 6);
        assert_eq!(registry.unique_leaf_match(&name).unwrap().len(), 6);
    }
}
