#![forbid(unsafe_code)]

use crate::declare;
use std::sync::Arc;
use vrf_records::{
    CheckpointDeclaration as Decl, CheckpointIdentity, CheckpointPathMode, CheckpointReadError,
    CheckpointTableSink, NetGuid, Registry, SchemaError, SchemaLimits,
    read_checkpoint_declarations, read_checkpoint_tables, read_checkpoint_tables_with_sink,
    read_checkpoint_tables_with_sink_mode,
};
use vrf_testkit::schema::{ExportField, Group, Guid, Name, Snapshot};
use vrf_testkit::{add_fstring_utf16, add_int_packed, add_u32};

fn sample() -> Snapshot {
    let mut first = Guid::new(5, 0, "First");
    first.flags = 0xe1;
    let mut named = Group::new(42, "Schema.Entry", 5);
    named.fields.insert(
        1,
        ExportField {
            handle: 1,
            checksum: 17,
            name: Name::Text("Part_\u{3bb}".into(), 2),
        },
    );
    named.fields.insert(
        3,
        ExportField {
            handle: 3,
            checksum: 0,
            name: Name::Index(900),
        },
    );
    Snapshot {
        guids: vec![
            first,
            Guid::new(5, 0, "Second"),
            Guid::indexed(7, 5, 0),
            Guid::indexed(8, 7, 0),
            Guid::indexed(9, 0, 1),
        ],
        groups: vec![Group::new(7, "Empty", 0), named],
    }
}

#[test]
fn snapshot_preserves_wire_forms_order_and_independent_registry() {
    let mut live = Registry::new();
    declare(&mut live, 42, "Live", 1);
    live.set_net_guid_path(5, "Live", None).unwrap();
    let stamp = live.generation();
    let id = CheckpointIdentity::new(9, "same");
    let archive = sample().encode(&[0xf0, 0x0d]);
    let mut rows = Vec::new();
    let (saved, tables) = read_checkpoint_declarations(&archive, live.limits(), &id, |row| {
        rows.push(row);
        Ok::<_, ()>(())
    })
    .unwrap();

    assert_eq!(&archive[tables.frame_offset..], [0xf0, 0x0d]);
    assert_eq!(
        (
            tables.guid_count,
            tables.literal_paths,
            tables.indexed_paths,
            tables.resolved_path_indices
        ),
        (5, 2, 3, 3)
    );
    assert_eq!((tables.group_count, tables.exported_fields), (2, 2));
    assert_eq!(saved.iter_net_guids().len(), 4);
    assert_eq!(saved.get_path_by_guid(5), Some("Second"));
    assert_eq!(saved.get_outer_guid(7), Some(NetGuid(5)));
    assert_eq!(saved.get_path_by_guid(7), Some("First"));
    assert!(Arc::ptr_eq(
        &saved.get_path_arc_by_guid(7).unwrap(),
        &saved.get_path_arc_by_guid(8).unwrap()
    ));
    assert_eq!(saved.get_path_by_guid(9), Some("Second"));
    assert_eq!(saved.packet_schema().slot_count("Empty"), Some(0));
    assert_eq!(saved.packet_schema().slot_count("Schema.Entry"), Some(5));
    for hole in [0, 2, 4] {
        assert_eq!(saved.packet_schema().field("Schema.Entry", hole), None);
    }
    assert_eq!(
        saved.packet_schema().field("Schema.Entry", 1),
        Some(("Part_\u{3bb}_1", 17))
    );
    assert_eq!(
        saved.packet_schema().field("Schema.Entry", 3),
        Some(("900", 0))
    );
    assert_eq!(live.generation(), stamp);
    assert_eq!(live.get_path_by_guid(5), Some("Live"));
    assert_eq!(live.get_group_by_index(42).unwrap().path, "Live");

    assert_eq!(rows.len(), 9);
    for (index, row) in rows[..5].iter().enumerate() {
        let Decl::GuidEntry(g) = row else {
            panic!("entry must precede groups")
        };
        assert_eq!(g.checkpoint, id);
        assert_eq!(g.ordinal, index as u32);
        assert_eq!(g.path_is_string, index < 2);
        assert_eq!(g.literal_path.is_some(), g.path_is_string);
        assert_ne!(g.name_index.is_some(), g.path_is_string);
    }
    let Decl::GuidEntry(first) = &rows[0] else {
        unreachable!()
    };
    assert_eq!(first.literal_path.as_deref(), Some("First"));
    assert_eq!((first.flags, first.outer_net_guid), (0xe1, 0));
    let Decl::GuidEntry(reference) = &rows[2] else {
        unreachable!()
    };
    assert_eq!((reference.net_guid, reference.name_index), (7, Some(0)));
    let [
        Decl::ExportGroup(empty),
        Decl::ExportGroup(group),
        Decl::ExportField(named),
        Decl::ExportField(indexed),
    ] = &rows[5..]
    else {
        panic!("group and slot order changed")
    };
    assert_eq!((empty.ordinal, empty.declared_slots), (0, 0));
    assert_eq!(
        (group.ordinal, group.path_name_index, group.declared_slots),
        (1, 42, 5)
    );
    assert_eq!((named.group_ordinal, named.slot, named.handle), (1, 1, 1));
    assert_eq!(named.checkpoint, id);
    assert_eq!(
        (
            named.fname_base.as_deref(),
            named.fname_number,
            named.fname_index
        ),
        (Some("Part_\u{3bb}"), Some(2), None)
    );
    assert_eq!(named.rendered_name, "Part_\u{3bb}_1");
    assert_eq!(indexed.slot, 3);
    assert_eq!(
        (
            indexed.fname_base.as_deref(),
            indexed.fname_number,
            indexed.fname_index
        ),
        (None, None, Some(900))
    );
}

#[test]
fn arbitrary_nonzero_flags_and_utf16_group_names_survive() {
    let mut bytes = Snapshot::default().encode(&[]);
    bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
    add_fstring_utf16(&mut bytes, "Wide.\u{1f41d}");
    add_int_packed(&mut bytes, 17);
    add_int_packed(&mut bytes, 1);
    bytes.extend([9, 0]); // Nonzero exported byte, then packed handle zero.
    add_u32(&mut bytes, u32::MAX);
    bytes.push(0xff);
    add_int_packed(&mut bytes, 333);
    let size = (bytes.len() - 8) as u32;
    bytes[..4].copy_from_slice(&size.to_le_bytes());
    let mut fields = Vec::new();
    let (registry, _) = read_checkpoint_declarations(
        &bytes,
        SchemaLimits::default(),
        &CheckpointIdentity::new(0, "saved"),
        |event| {
            if let Decl::ExportField(f) = event {
                fields.push(f);
            }
            Ok::<_, ()>(())
        },
    )
    .unwrap();
    let f = &fields[0];
    assert_eq!(
        (f.exported_flag, f.fname_kind, f.fname_index),
        (9, 255, Some(333))
    );
    assert_eq!(
        registry.packet_schema().field("Wide.\u{1f41d}", 0),
        Some(("333", u32::MAX))
    );
}

#[test]
fn resolved_indices_count_only_preceding_literals_and_reset_each_read() {
    let mut registry = Registry::new();
    let snapshot = Snapshot {
        guids: vec![
            Guid::new(1, 0, "D"),
            Guid::indexed(2, 0, 0),
            Guid::new(3, 0, "D"),
            Guid::new(4, 0, "E"),
            Guid::indexed(5, 0, 2),
        ],
        groups: vec![],
    };
    let tables = read_checkpoint_tables(&snapshot.encode(&[]), &mut registry).unwrap();
    assert_eq!(registry.get_path_by_guid(5), Some("E"));
    assert_eq!(tables.literal_paths, 3);
    let mut fresh = Snapshot::default();
    fresh.guids.push(Guid::indexed(6, 0, 0));
    assert_eq!(
        read_checkpoint_tables(&fresh.encode(&[]), &mut registry),
        Err(SchemaError::CheckpointPathIndexOutOfBounds {
            entry: 0,
            index: 0,
            literals: 0
        })
    );
    assert_eq!(registry.get_path_by_guid(6), None);
    for index in [1, u32::MAX] {
        let invalid = Snapshot {
            guids: vec![
                Guid::new(11, 0, "D"),
                Guid::indexed(12, 0, 0),
                Guid::indexed(13, 0, index),
            ],
            groups: vec![],
        };
        let mut registry = Registry::new();
        assert_eq!(
            read_checkpoint_tables(&invalid.encode(&[]), &mut registry),
            Err(SchemaError::CheckpointPathIndexOutOfBounds {
                entry: 2,
                index,
                literals: 1
            })
        );
        assert_eq!(registry.iter_net_guids().len(), 2);
    }
}

#[test]
fn indexed_overwrite_keeps_old_and_later_literals_in_wire_order() {
    let wire = Snapshot {
        guids: vec![
            Guid::new(1, 0, "A"),
            Guid::new(2, 0, "B"),
            Guid::indexed(1, 2, 1),
            Guid::indexed(3, 0, 0),
            Guid::new(4, 0, "C"),
            Guid::indexed(2, 0, 2),
            Guid::indexed(5, 0, 1),
            Guid::indexed(6, 0, 0),
        ],
        groups: Vec::new(),
    }
    .encode(&[]);
    let mut registry = Registry::new();
    let tables = read_checkpoint_tables(&wire, &mut registry).unwrap();
    assert_eq!((tables.literal_paths, tables.indexed_paths), (3, 5));
    for (a, b, text) in [(1, 5, "B"), (2, 4, "C"), (3, 6, "A")] {
        let first = registry.get_path_arc_by_guid(a).unwrap();
        let second = registry.get_path_arc_by_guid(b).unwrap();
        assert_eq!(&*first, text);
        assert!(Arc::ptr_eq(&first, &second));
    }
    assert_eq!(registry.get_outer_guid(1), Some(NetGuid(2)));
    assert_eq!(registry.retained_string_bytes(), 6);
    assert_eq!(registry.guid_insert_generation(), 6);
    assert_eq!(registry.guid_mutate_generation(), 2);
}

#[test]
fn a_checkpoint_after_lookup_release_restores_and_merges_retained_groups() {
    let mut registry = Registry::new();
    declare(&mut registry, 5, "Test.Entry", 3);
    registry
        .set_field_on_group(5, crate::field(0, "Prior", 1))
        .unwrap();
    registry.release_group_lookup_tables();
    let data = Snapshot {
        groups: vec![Group::new(5, "Test.Entry", 2).field(1, "Added", 9)],
        ..Snapshot::default()
    }
    .encode(&[]);
    let table = read_checkpoint_tables(&data, &mut registry).unwrap();
    assert_eq!((table.group_count, table.exported_fields), (1, 1));
    assert_eq!(
        (registry.group_count(), registry.field_slot_count()),
        (1, 3)
    );
    let packet = registry.packet_schema();
    assert_eq!(packet.field("Test.Entry", 0), Some(("Prior", 1)));
    assert_eq!(packet.field("Test.Entry", 1), Some(("Added", 9)));
    assert!(matches!(
        read_checkpoint_tables(&data, &mut registry),
        Err(SchemaError::CheckpointGroupCollision {
            path_name_index: 5,
            ..
        })
    ));
}

#[derive(Default)]
struct Observer {
    seen: Vec<(&'static str, u32)>,
    stop: Option<usize>,
}

impl Observer {
    fn observe(&mut self, what: &'static str, index: u32) -> Result<(), usize> {
        self.seen.push((what, index));
        if self.stop == Some(self.seen.len()) {
            Err(self.seen.len())
        } else {
            Ok(())
        }
    }
}

impl CheckpointTableSink for Observer {
    type Error = usize;

    fn on_guid_entry(
        &mut self,
        ordinal: u32,
        _: u32,
        _: u32,
        literal: bool,
        text: Option<&str>,
        index: Option<u32>,
        _: u8,
    ) -> Result<(), usize> {
        assert_eq!(literal, text.is_some());
        assert_ne!(literal, index.is_some());
        self.observe("guid", ordinal)
    }

    fn on_export_group(&mut self, ordinal: u32, _: u32, _: &str, _: u32) -> Result<(), usize> {
        self.observe("group", ordinal)
    }

    fn on_export_field(
        &mut self,
        _: u32,
        _: u32,
        slot: u32,
        _: u32,
        _: u32,
        _: &str,
        _: u8,
        _: u8,
        _: Option<&str>,
        _: Option<u32>,
        _: Option<i32>,
    ) -> Result<(), usize> {
        self.observe("field", slot)
    }
}

#[test]
fn legacy_decimal_changes_resolution_only() {
    let wire = sample().encode(&[]);
    let mut raw = Observer::default();
    let mut default = Observer::default();
    let mut registry = Registry::new();
    let legacy = read_checkpoint_tables_with_sink_mode(
        &wire,
        &mut registry,
        &mut raw,
        CheckpointPathMode::LegacyDecimal,
    )
    .unwrap();
    let resolved =
        read_checkpoint_tables_with_sink(&wire, &mut Registry::new(), &mut default).unwrap();
    assert_eq!(raw.seen, default.seen);
    assert_eq!(legacy.indexed_paths, 3);
    assert_eq!(legacy.resolved_path_indices, 0);
    assert_eq!(resolved.resolved_path_indices, 3);
    assert_eq!(registry.get_path_by_guid(7), Some("0"));
    assert_eq!(registry.get_path_by_guid(9), Some("1"));
}

#[test]
fn rejection_stops_before_storage_and_outranks_a_later_structural_error() {
    let mut bytes = sample().encode(&[]);
    bytes.pop(); // Missing final slot flag.
    for (stop, guids, groups, fields) in [
        (1, 0, 0, 0),
        (2, 1, 0, 0),
        (6, 4, 0, 0),
        (7, 4, 1, 0),
        (8, 4, 2, 0),
        (9, 4, 2, 1),
    ] {
        let mut sink = Observer {
            stop: Some(stop),
            ..Observer::default()
        };
        let mut registry = Registry::new();
        let result = read_checkpoint_tables_with_sink(&bytes, &mut registry, &mut sink);
        assert_eq!(result, Err(CheckpointReadError::Sink(stop)));
        assert_eq!(sink.seen.len(), stop);
        assert_eq!(registry.iter_net_guids().len(), guids);
        assert_eq!(registry.group_count(), groups);
        assert_eq!(
            registry
                .groups()
                .iter()
                .map(|g| g.populated_fields().count())
                .sum::<usize>(),
            fields
        );
        if stop == 2 {
            assert_eq!(registry.get_path_by_guid(5), Some("First"));
        }
    }
}

#[test]
fn collisions_and_bad_handles_fail_before_observation() {
    for (a, b, number) in [
        ("Same", "Same", 2),
        ("One", "Other", 1),
        ("One", "Default__One", 2),
        ("/Game/F/F.C", "/Game/_Core/F/F.C", 2),
        ("/Game/_Core/F/F.C", "/Game/F/F.C", 2),
    ] {
        let snapshot = Snapshot {
            groups: vec![Group::new(1, a, 0), Group::new(number, b, 0)],
            ..Snapshot::default()
        };
        let mut sink = Observer::default();
        let mut registry = Registry::new();
        let result =
            read_checkpoint_tables_with_sink(&snapshot.encode(&[]), &mut registry, &mut sink);
        assert_eq!(
            result,
            Err(CheckpointReadError::Schema(
                SchemaError::CheckpointGroupCollision {
                    path: b.into(),
                    path_name_index: number,
                }
            ))
        );
        assert_eq!(sink.seen, [("group", 0)]);
        assert_eq!(registry.groups()[0].path, a);
    }
    let mut invalid = Group::new(99, "Bad", 2);
    invalid.fields.insert(1, ExportField::new(0, "Wrong", 1));
    let snapshot = Snapshot {
        groups: vec![invalid],
        guids: vec![],
    };
    let mut registry = Registry::new();
    let mut sink = Observer::default();
    assert_eq!(
        read_checkpoint_tables_with_sink(&snapshot.encode(&[]), &mut registry, &mut sink),
        Err(CheckpointReadError::Schema(
            SchemaError::CheckpointHandleNotSlot {
                group: "Bad".into(),
                slot: 1,
                handle: 0,
            }
        ))
    );
    assert_eq!(sink.seen, [("group", 0)]);
    assert_eq!(registry.groups()[0].populated_fields().count(), 0);
}
