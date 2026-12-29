#![forbid(unsafe_code)]

use crate::{declare, field, group, row};
use std::sync::Arc;
use vrf_records::{ExportFlags, NetGuid, PacketSchema, Registry, SchemaLimits};

#[test]
fn field_misses_and_prior_hits_expire_on_distinct_changes() {
    let mut registry = Registry::new();
    let unknown = registry.generation();
    assert_eq!(registry.packet_schema().slot_count("Type"), None);
    assert_eq!(declare(&mut registry, 42, "Type", 4), 0);
    assert_ne!(registry.generation(), unknown);

    let hole = registry.declaration_generation();
    assert_eq!(registry.packet_schema().field("Type", 3), None);
    assert!(
        registry
            .set_field_on_group(42, field(3, "Count", 0))
            .unwrap()
    );
    assert_ne!(registry.declaration_generation(), hole);
    assert_eq!(registry.schema_generation(), hole.0);
    let first = registry.generation();
    let seen = row("Type", 3, "Count", 0);
    assert_eq!(
        registry.packet_schema().declaration(&seen).unwrap().name,
        "Count"
    );

    // Repeating identical declarations by either entry point cannot flush a memo.
    declare(&mut registry, 42, "Type", 2);
    registry
        .add_export_group(group("Type", 42, 4, &[(3, "Count", 0)]))
        .unwrap();
    registry
        .set_field_on_group(42, field(3, "Count", 0))
        .unwrap();
    assert_eq!(registry.generation(), first);
    assert_eq!(registry.packet_schema().slot_count("Type"), Some(4));

    registry
        .set_field_on_group(42, field(3, "Count", 1))
        .unwrap();
    assert_ne!(registry.generation(), first);
    assert_eq!(registry.renamed_field_exports(), 0);
    let current = registry.packet_schema();
    assert!(current.declaration(&seen).is_none());
    assert_eq!(
        current
            .named_declaration(&seen, None)
            .unwrap()
            .compatible_checksum,
        1
    );

    registry
        .set_field_on_group(42, field(3, "Other", 1))
        .unwrap();
    assert_eq!(registry.renamed_field_exports(), 1);
    let before_drop = registry.generation();
    for (number, handle) in [(42, 4), (999, 0)] {
        assert!(
            !registry
                .set_field_on_group(number, field(handle, "Lost", 2))
                .unwrap()
        );
    }
    assert_eq!(registry.generation(), before_drop);
    assert_eq!(registry.dropped_field_exports(), 2);
}

#[test]
fn sparse_merge_renumber_growth_and_replacement_keep_storage_positions() {
    let mut registry = Registry::new();
    registry
        .add_export_group(group("Type", 5, 4, &[(0, "A", 9), (2, "B", 8)]))
        .unwrap();
    declare(&mut registry, 10, "Other", 2);
    let before = registry.schema_generation();
    assert_eq!(
        registry.add_export_group(group("Default__Type", 17, 6, &[(0, "C", 7), (5, "D", 6)])),
        Ok(0)
    );
    assert_eq!(registry.schema_generation(), before + 1);
    assert!(registry.get_group_by_index(5).is_none());
    let merged = registry.get_group_by_index(17).unwrap();
    assert_eq!(merged.path, "Default__Type");
    assert_eq!(merged.len(), 6);
    assert_eq!(
        merged
            .populated_fields()
            .map(|f| (&*f.name, f.handle))
            .collect::<Vec<_>>(),
        [("C", 0), ("B", 2), ("D", 5)]
    );
    assert_eq!(registry.renamed_field_exports(), 0);
    assert_eq!(registry.replaced_export_groups(), 0);
    assert_eq!(registry.field_slot_count(), 8);

    assert_eq!(declare(&mut registry, 20, "Default__Type", 1), 0);
    assert!(registry.get_group_by_index(17).is_none());
    assert_eq!(
        registry.packet_schema().field_by_key("Type", 2),
        Some(("B", 8))
    );
    assert_eq!(declare(&mut registry, 20, "Replacement", 2), 0);
    assert_eq!(registry.replaced_export_groups(), 1);
    assert_eq!(registry.field_slot_count(), 4);
    assert!(registry.groups()[0].fields.iter().all(Option::is_none));
    assert!(registry.get_group_by_path("Type").is_none());
    assert_eq!(registry.groups()[1].path, "Other");
}

#[test]
fn a_late_outer_invalidates_a_cached_miss_and_rewrites_expire_hits() {
    let mut registry = Registry::new();
    let stamps = |r: &Registry| (r.guid_insert_generation(), r.guid_mutate_generation());
    assert_eq!(stamps(&registry), (0, 0));
    registry
        .set_net_guid_path(7, "Leaf", Some(NetGuid(19)))
        .unwrap();
    let first = registry.get_path_arc_by_guid(7).unwrap();
    let miss = registry.generation();
    assert_eq!(registry.get_outer_path(7), None);
    assert_eq!(registry.packet_schema().guid(7), Some(("Leaf", Some(19))));
    assert_eq!(registry.packet_schema().guid(19), None);
    registry.set_net_guid_path(19, "Package", None).unwrap();
    assert_ne!(registry.generation(), miss);
    assert_eq!(stamps(&registry), (2, 0));
    assert_eq!(registry.get_outer_path(7), Some("Package"));
    let held = registry.get_outer_path_arc(7).unwrap();
    registry
        .set_net_guid_path(19, "Package", Some(NetGuid(0)))
        .unwrap();
    assert_eq!(stamps(&registry), (2, 0));
    registry.set_net_guid_path(19, "Other", None).unwrap();
    assert_eq!(stamps(&registry), (2, 1));
    assert_eq!(&*held, "Package");
    assert_eq!(registry.get_outer_path(7), Some("Other"));

    registry
        .set_net_guid_path(7, "Leaf", Some(NetGuid(0)))
        .unwrap();
    assert_eq!(registry.get_outer_guid(7), None);
    assert!(Arc::ptr_eq(
        &first,
        &registry.get_path_arc_by_guid(7).unwrap()
    ));
    assert_eq!(stamps(&registry), (2, 2));
    assert_eq!(registry.guid_generation(), 4);
    assert_eq!(registry.declaration_generation(), (0, 0));

    let rows = registry.net_guid_rows();
    assert_eq!(rows[0].net_guid, 7);
    assert_eq!(rows[1].net_guid, 19);
    assert!(Arc::ptr_eq(&rows[0].path, &first));
    registry.release_guid_lookup_tables();
    assert_eq!(stamps(&registry), (2, 3));
    assert!(registry.net_guid_entries().is_empty());
    assert_eq!(&*rows[1].path, "Other");
}

#[test]
fn guid_indexes_handle_gaps_extremes_and_reuse_after_clear() {
    let ids = [
        0,
        1,
        255,
        256,
        511,
        512,
        16_384,
        65_535,
        65_536,
        1 << 31,
        u32::MAX,
    ];
    let limits = SchemaLimits::default().with_max_guids(ids.len());
    let mut registry = Registry::with_limits(limits);
    for pass in 0..2 {
        for &id in ids.iter().rev() {
            assert!(registry.guid_entry(id).is_none());
            registry
                .set_net_guid_path(id, format!("Object{pass}-{id}"), Some(NetGuid(u32::MAX)))
                .unwrap();
        }
        let stamp = registry.generation();
        for id in [2, 257, 1024, 65_537, u32::MAX - 1] {
            assert!(registry.set_net_guid_path(id, "Extra", None).is_err());
            assert!(registry.guid_entry(id).is_none());
        }
        assert_eq!(registry.generation(), stamp);
        assert_eq!(registry.iter_net_guids().len(), ids.len());
        for (row, id) in registry.net_guid_rows().iter().zip(ids) {
            assert_eq!(row.net_guid, id);
            assert_eq!(&*row.path, format!("Object{pass}-{id}"));
            assert_eq!(registry.get_outer_guid(id), Some(NetGuid(u32::MAX)));
            registry
                .set_net_guid_path(id, "Updated", Some(NetGuid(0)))
                .unwrap();
            assert_eq!(registry.packet_schema().guid(id), Some(("Updated", None)));
        }
        assert_eq!(
            registry.retained_string_bytes(),
            ids.len() * "Updated".len()
        );
        registry.clear();
        assert_eq!(registry.iter_net_guids().len(), 0);
        assert_eq!(registry.retained_string_bytes(), 0);
    }
}

#[test]
fn outer_walk_stops_before_cycles_and_at_missing_links() {
    let mut registry = Registry::new();
    for id in 1..=32 {
        registry
            .set_net_guid_path(id, "N", Some(NetGuid(id + 1)))
            .unwrap();
    }
    let walk = |r: &Registry| {
        r.guid_chain(1)
            .map(|entry| entry.net_guid)
            .collect::<Vec<_>>()
    };
    assert_eq!(walk(&registry), (1..=32).collect::<Vec<_>>());
    for end in [1, 16, 17, 27, 32] {
        registry
            .set_net_guid_path(32, "N", Some(NetGuid(end)))
            .unwrap();
        assert_eq!(walk(&registry), (1..=32).collect::<Vec<_>>());
    }
    assert!(registry.guid_chain(u32::MAX).next().is_none());
}

#[test]
fn releases_and_resets_preserve_only_their_documented_state() {
    let limits = SchemaLimits::default().with_max_lookup_rebuilds(1);
    let mut registry = Registry::with_limits(limits);
    declare(&mut registry, 1, "Old", 1);
    declare(&mut registry, 1, "New", 2);
    registry.set_field_on_group(1, field(2, "Lost", 5)).unwrap();
    registry.set_net_guid_path(3, "N", None).unwrap();
    let before = registry.generation();
    let charge = registry.retained_string_bytes();
    registry.release_group_lookup_tables();
    assert_ne!(registry.generation(), before);
    assert_eq!(registry.get_path_by_guid(3), Some("N"));
    assert_eq!(registry.retained_string_bytes(), charge);
    assert_eq!(registry.packet_schema().slot_count("New"), None);
    assert_eq!(registry.groups()[0].path, "New");
    let released = registry.generation();
    assert!(registry.declare_export_group("Next".into(), 1, 1).is_err());
    assert_eq!(registry.generation(), released);
    assert!(registry.get_group_by_path("New").is_none());
    declare(&mut registry, 1, "New", 1);
    assert_ne!(registry.generation(), released);
    assert_eq!(registry.packet_schema().slot_count("New"), Some(2));
    registry.clear();
    assert_eq!(registry.retained_string_bytes(), 0);
    assert_eq!(registry.group_count(), 0);
    assert_eq!(registry.replaced_export_groups(), 1);
    assert_eq!(registry.dropped_field_exports(), 1);
    declare(&mut registry, 99, "Old", 1);
    declare(&mut registry, 99, "New", 1);
    let old_generation = registry.generation();
    registry.reset();
    assert_ne!(registry.generation(), old_generation);
    assert_eq!(registry.replaced_export_groups(), 0);
    assert_eq!(registry.dropped_field_exports(), 0);
    assert_eq!(registry.limits(), limits);
}

#[test]
fn guid_flags_and_tag_slots_preserve_wire_sentinels() {
    assert!(!NetGuid(0).is_valid());
    assert!(!NetGuid(0).is_dynamic());
    assert!(NetGuid(1).is_default());
    assert!(NetGuid(2).is_dynamic());
    assert!(!NetGuid(3).is_dynamic());
    assert!(ExportFlags(5).contains(ExportFlags::HAS_NETWORK_CHECKSUM));
    assert!(ExportFlags(5).contains(ExportFlags::HAS_PATH));
    assert!(!ExportFlags(5).contains(ExportFlags::NO_LOAD));

    let mut registry = Registry::new();
    let table = group(
        "NetworkGameplayTagNodeIndex",
        7,
        4,
        &[(2, "Action.Ready", 11)],
    );
    registry.add_export_group(table).unwrap();
    assert_eq!(
        PacketSchema::new(&registry).gameplay_tag(2),
        Some("Action.Ready")
    );
    assert_eq!(registry.packet_schema().gameplay_tag(3), None);
    assert_eq!(registry.packet_schema().gameplay_tag(4), None);
    assert_eq!(PacketSchema::empty().gameplay_tag(2), None);
}
