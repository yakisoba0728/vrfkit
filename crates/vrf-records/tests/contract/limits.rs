#![forbid(unsafe_code)]

use crate::{declare, field, group};
use std::error::Error;
use vrf_base::{Cursor, Fault};
use vrf_records::{NetGuid, Registry, SchemaError, SchemaLimits, read_net_field_exports};
use vrf_testkit::{add_int_packed, schema::declare_export_group};

fn limit(resource: &'static str, requested: usize, limit: usize) -> SchemaError {
    SchemaError::ResourceLimit {
        resource,
        requested,
        limit,
    }
}

#[test]
fn all_logical_text_shares_one_budget_with_refunds_before_additions() {
    let mut registry =
        Registry::with_limits(SchemaLimits::default().with_max_retained_string_bytes(16));
    // Two copies of "X.Y" plus its single-byte leaf.
    declare(&mut registry, 4, "X.Y", 2);
    assert_eq!(registry.retained_string_bytes(), 7);
    registry.set_net_guid_path(1, "\u{2603}", None).unwrap();
    registry.set_field_on_group(4, field(0, "X", 99)).unwrap();
    registry
        .set_field_on_group(4, field(1, "Right", 88))
        .unwrap();
    assert_eq!(registry.retained_string_bytes(), 16);
    let full = registry.generation();
    let too_much = limit("retained schema string bytes", 17, 16);
    assert_eq!(
        registry.set_field_on_group(4, field(0, "XY", 100)),
        Err(too_much.clone())
    );
    assert_eq!(
        registry.set_net_guid_path(1, "four", Some(NetGuid(2))),
        Err(too_much.clone())
    );
    assert_eq!(
        registry.add_export_group(group("X.Y", 4, 2, &[(0, "XY", 9)])),
        Err(too_much)
    );
    assert_eq!(registry.generation(), full);
    assert_eq!(registry.packet_schema().guid(1), Some(("\u{2603}", None)));
    assert_eq!(registry.packet_schema().field("X.Y", 0), Some(("X", 99)));
    assert_eq!(registry.renamed_field_exports(), 0);

    // The first overwrite grows by four and the second shrinks by four.
    registry
        .add_export_group(group("X.Y", 4, 2, &[(0, "Right", 33), (1, "X", 44)]))
        .unwrap();
    assert_eq!(registry.retained_string_bytes(), 16);
    registry.release_guid_lookup_tables();
    assert_eq!(registry.retained_string_bytes(), 13);
    declare(&mut registry, 4, "G", 0);
    // Literal and key cost one byte each. Default__G costs ten.
    assert_eq!(registry.retained_string_bytes(), 12);
    assert_eq!(registry.field_slot_count(), 0);
}

#[test]
fn empty_groups_and_empty_guid_paths_consume_entries() {
    let limits = SchemaLimits::default()
        .with_max_groups(1)
        .with_max_field_slots(0)
        .with_max_guids(1);
    let mut registry = Registry::with_limits(limits);
    registry.set_net_guid_path(1, "", None).unwrap();
    registry.set_net_guid_path(1, "New", None).unwrap();
    assert_eq!(
        registry.set_net_guid_path(2, "", None),
        Err(limit("NetGUID entries", 2, 1))
    );
    declare(&mut registry, 1, "G", 0);
    assert_eq!(registry.packet_schema().slot_count("G"), Some(0));
    assert_eq!(
        registry.declare_export_group("G".into(), 1, 1),
        Err(limit("field slots", 1, 0))
    );
    assert_eq!(
        registry.declare_export_group("H".into(), 2, 0),
        Err(limit("export groups", 2, 1))
    );
    let mut none = Registry::with_limits(limits.with_max_groups(0));
    assert_eq!(
        none.declare_export_group("G".into(), 1, 0),
        Err(limit("export groups", 1, 0))
    );
}

#[test]
fn crossed_identity_precedes_limits_even_after_releasing_indexes() {
    let mut registry = Registry::with_limits(SchemaLimits::default().with_max_field_slots(4));
    declare(&mut registry, 1, "One", 3);
    declare(&mut registry, 2, "Two", 1);
    for released in [false, true] {
        if released {
            registry.release_lookup_tables();
        }
        let before = registry.generation();
        assert_eq!(
            registry.declare_export_group("Default__One".into(), 2, 100),
            Err(SchemaError::CrossedExportGroupIdentity {
                path: "Default__One".into(),
                path_name_index: 2,
                path_group: "One".into(),
                index_group: "Two".into(),
            })
        );
        assert_eq!(
            registry.add_export_group(group("Three", 1, 4, &[])),
            Err(limit("field slots", 5, 4))
        );
        assert_eq!(registry.generation(), before);
        assert_eq!(registry.get_group_by_path("One").is_none(), released);
        assert_eq!(registry.get_group_by_index(2).is_none(), released);
        assert_eq!(registry.field_slot_count(), 4);
        assert_eq!(registry.replaced_export_groups(), 0);
    }
    declare(&mut registry, 3, "Default__One", 1);
    assert_eq!(registry.get_group_by_index(2).unwrap().path, "Two");
    assert_eq!(registry.get_group_by_index(3).unwrap().len(), 3);
    assert!(registry.get_group_by_index(1).is_none());
}

#[test]
fn budget_counts_only_retired_keys_and_charges_every_hole() {
    let limits = SchemaLimits::default()
        .with_max_field_slots(7)
        .with_max_lookup_rebuilds(2);
    let mut registry = Registry::with_limits(limits);
    declare(&mut registry, 7, "One", 5);
    declare(&mut registry, 8, "Other", 2);
    declare(&mut registry, 9, "One", 2);
    declare(&mut registry, 10, "Default__One", 4);
    assert_eq!(registry.field_slot_count(), 7);
    assert_eq!(
        registry.declare_export_group("One".into(), 10, 6),
        Err(limit("field slots", 8, 7))
    );
    declare(&mut registry, 10, "New", 3);
    assert_eq!(registry.replaced_export_groups(), 1);
    assert_eq!(registry.field_slot_count(), 5);
    declare(&mut registry, 10, "New", 5);
    assert_eq!(
        registry.declare_export_group("Again".into(), 10, 0),
        Err(limit("group lookup rebuilds", 3, 2))
    );
    assert_eq!(registry.packet_schema().slot_count("New"), Some(5));
}

#[test]
fn default_group_cap_stops_many_tiny_declarations() {
    let mut bytes = Vec::new();
    add_int_packed(&mut bytes, 4097);
    for i in 0..4097 {
        bytes.extend(declare_export_group(i, &format!("D{i}"), 0));
    }
    let mut registry = Registry::new();
    let mut input = Cursor::new(&bytes);
    let error = read_net_field_exports(&mut input, &mut registry).unwrap_err();
    assert_eq!(error, limit("export groups", 4097, 4096));
    assert_eq!(input.remaining(), 8);
    assert_eq!(registry.group_count(), 4096);
    assert_eq!(registry.field_slot_count(), 0);
    let fault: Fault = error.clone().into();
    let mut live: &dyn Error = &fault;
    while let Some(cause) = live.source() {
        live = cause;
    }
    assert_eq!(live.downcast_ref::<SchemaError>(), Some(&error));
}

#[test]
fn wire_slot_cap_precedes_policy_and_policy_precedes_missing_field_flag() {
    let mut registry = Registry::with_limits(SchemaLimits::default().with_max_field_slots(5));
    declare(&mut registry, 1, "First", 4);
    for (slots, error) in [
        (2, limit("field slots", 6, 5)),
        (65_536, limit("field slots", 65_540, 5)),
        (
            65_537,
            SchemaError::FieldCountOverflow {
                count: 65_537,
                max: 65_536,
            },
        ),
        (
            u32::MAX,
            SchemaError::FieldCountOverflow {
                count: u32::MAX,
                max: 65_536,
            },
        ),
    ] {
        let mut wire = vec![2]; // One packed command.
        wire.extend(declare_export_group(2, "Second", slots));
        wire.pop();
        let mut input = Cursor::new(&wire);
        assert_eq!(registry.apply(&mut input), Err(error));
        assert!(input.at_end());
        assert_eq!(registry.group_count(), 1);
        assert_eq!(registry.schema_generation(), 1);
    }
}
