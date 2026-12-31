#![forbid(unsafe_code)]

use crate::declare;
use std::sync::Arc;
use vrf_base::{BitSpan, Cursor, Fault};
use vrf_records::{
    ExportCounts, NetGuid, Registry, SchemaError, SchemaLimits, load_object, read_export_guids,
    read_net_field_exports_with,
};
use vrf_testkit::frame::{Frame, Level};
use vrf_testkit::schema::{
    ExportField, Group, Guid, Name, Snapshot, declare_export_group, export_command, export_field,
};
use vrf_testkit::{BitBuf, BitWrite, add_i32, add_int_packed, pack};

#[test]
fn frame_sections_apply_in_order_and_repeated_data_keeps_paths_and_stamps() {
    let main = Snapshot {
        groups: vec![Group::new(23, "Schema.Thing", 7).field(2, "State", 8)],
        guids: vec![
            Guid::new(11, 0, "Package"),
            Guid::new(13, 11, "Default__Thing"),
        ],
    };
    let mut frame = Frame::new(3.5);
    frame.schema(&main);
    frame.levels.push(Level::new("Next"));
    let wire = frame.encode();
    let mut registry = Registry::new();
    let mut previous = None;
    for _ in 0..3 {
        let mut reader = Cursor::new(&wire);
        assert_eq!(reader.read_i32().unwrap(), 0);
        assert_eq!(reader.read_f32().unwrap(), 3.5);
        assert_eq!(
            registry.apply(&mut reader),
            Ok(ExportCounts {
                field_exports: 2,
                guid_exports: 2
            })
        );
        assert_eq!(reader.packed().unwrap(), 1);
        assert_eq!(reader.read_fstring(100).unwrap(), "Next");
        assert_eq!(
            registry.packet_schema().field("Schema.Thing", 2),
            Some(("State", 8))
        );
        assert_eq!(registry.get_outer_path(13), Some("Package"));
        let shared = registry.get_path_arc_by_guid(13).unwrap();
        let name = registry.groups()[0].get_field(2).unwrap().name.as_ptr();
        if let Some((last_path, last_name, stamp)) = previous {
            assert!(Arc::ptr_eq(&last_path, &shared));
            assert_eq!(last_name, name);
            assert_eq!(registry.generation(), stamp);
        }
        previous = Some((shared, name, registry.generation()));
    }
}

#[test]
fn observer_sees_the_old_slot_and_every_complete_command_including_drops() {
    let indexed = ExportField {
        handle: 2,
        checksum: 5,
        name: Name::Index(u32::MAX),
    };
    let mut frame = Frame::new(0.0);
    frame.commands = vec![
        declare_export_group(1, "A", 3),
        export_field(1, 2, "Old"),
        export_field(1, 2, "Old"),
        export_command(1, Some(("A", 1)), Some(&indexed)),
        export_field(1, 4, "Outside"),
    ];
    let bytes = frame.encode();
    let mut registry = Registry::new();
    let mut observations = Vec::new();
    let counts = registry
        .apply_with(&mut Cursor::new(&bytes[8..]), |cmd| {
            assert_eq!(cmd.command_index as usize, observations.len());
            assert_eq!(cmd.group.len(), 3);
            let old = cmd.field.and_then(|f| cmd.group.get_field(f.handle));
            observations.push((
                cmd.declared_slots,
                old.map(|f| f.name.clone()),
                cmd.field.map(|f| f.name.clone()),
            ));
        })
        .unwrap();
    assert_eq!(counts.field_exports, 5);
    assert_eq!(
        observations,
        [
            (Some(3), None, None),
            (None, None, Some("Old".to_owned())),
            (None, Some("Old".to_owned()), Some("Old".to_owned())),
            (Some(1), Some("Old".to_owned()), Some(u32::MAX.to_string())),
            (None, None, Some("Outside".to_owned())),
        ]
    );
    assert_eq!(registry.declaration_generation(), (1, 2));
    assert_eq!(registry.dropped_field_exports(), 1);
    assert_eq!(registry.renamed_field_exports(), 1);
    assert_eq!(
        registry.packet_schema().field("A", 2),
        Some(("4294967295", 5))
    );
}

#[test]
fn incomplete_commands_leave_only_the_valid_prefix_visible() {
    let mut wire = vec![4]; // Two packed commands.
    wire.extend(export_command(
        19,
        Some(("Group", 2)),
        Some(&ExportField::new(0, "Ready", 9)),
    ));
    let first_end = wire.len();
    wire.extend(export_field(19, 1, "Pending"));
    for end in first_end..wire.len() {
        let mut registry = Registry::new();
        let mut seen = 0;
        let result =
            read_net_field_exports_with(&mut Cursor::new(&wire[..end]), &mut registry, |_| {
                seen += 1
            });
        assert!(matches!(result, Err(SchemaError::Bitio(_))));
        assert_eq!(seen, 1);
        assert_eq!(
            registry.packet_schema().field("Group", 0),
            Some(("Ready", 9))
        );
        assert_eq!(registry.packet_schema().field("Group", 1), None);
    }
    let mut registry = Registry::new();
    assert_eq!(
        registry.apply(&mut Cursor::new(&[2, 22, 0])),
        Err(SchemaError::UnknownPathIndex { index: 11 })
    );
    assert_eq!(
        registry.apply(&mut Cursor::new(&[2, 22, 4])),
        Err(SchemaError::BadExportedFlag {
            path_name_index: 11,
            value: 2
        })
    );
    assert_eq!(
        registry.apply(&mut Cursor::new(&[0, 0])),
        Ok(ExportCounts::default())
    );
}

#[test]
fn shifted_utf16_group_and_signed_fname_numbers_are_exact() {
    let mut raw = BitBuf::new();
    raw.int_packed(4);
    for (handle, number) in [0, 3, -5, i32::MIN].into_iter().enumerate() {
        raw.int_packed(11).int_packed(u32::from(handle == 0));
        if handle == 0 {
            raw.fstring_utf16("T.\u{2603}").int_packed(4);
        }
        raw.u8(255)
            .int_packed(handle as u32)
            .u32(12)
            .u8(0)
            .fstring_utf16("P\u{3bb}")
            .i32(number);
    }
    raw.int_packed(0);
    for shift in 0..8 {
        let mut bits = vec![true; shift];
        bits.extend_bits(&raw).repeat(true, 5);
        let bytes = pack(&bits);
        let mut input = BitSpan::new(&bytes, shift as u64, raw.len() as u64)
            .unwrap()
            .cursor();
        let mut registry = Registry::new();
        registry.apply(&mut input).unwrap();
        assert!(input.at_end());
        let group = registry.get_group_by_path("T.\u{2603}").unwrap();
        let names: Vec<_> = group.populated_fields().map(|field| &*field.name).collect();
        assert_eq!(
            names,
            [
                "P\u{3bb}",
                "P\u{3bb}_2",
                "P\u{3bb}_-5",
                "P\u{3bb}_-2147483648"
            ]
        );
    }
}

#[test]
fn nested_object_paths_arrive_outer_first_without_consuming_the_next_object() {
    let outer = Guid::new(21, 0, "Package").export(Some(0x1234));
    let child = Guid::new(135, 21, "Child").export_nested(Some(0), Some(&outer));
    let mut bytes = child;
    add_int_packed(&mut bytes, 55);
    let mut input = Cursor::new(&bytes);
    let mut paths = Vec::new();
    let mut remember = |guid, path, outer| paths.push((guid, path, outer));
    assert_eq!(
        load_object(&mut input, true, 4096, 0, &mut remember),
        Ok(NetGuid(135))
    );
    assert_eq!(
        load_object(&mut input, false, 4096, 0, &mut remember),
        Ok(NetGuid(55))
    );
    assert!(input.at_end());
    assert_eq!(
        paths,
        [
            (21, "Package".into(), NetGuid(0)),
            (135, "Child".into(), NetGuid(21))
        ]
    );

    let mut registry = Registry::new();
    let default = Guid::new(1, 0, "CDO").export(None);
    assert_eq!(
        registry.load_object(&mut Cursor::new(&default), false, 4, 0),
        Ok(NetGuid(1))
    );
    assert_eq!(registry.get_path_by_guid(1), Some("CDO"));
    assert!(matches!(
        registry.load_object(&mut Cursor::new(&default), false, 3, 0),
        Err(SchemaError::Bitio(Fault::InvalidLength { length: 4, .. }))
    ));
}

fn payload(bytes: &[u8]) -> Vec<u8> {
    let mut wire = vec![2];
    add_i32(&mut wire, bytes.len() as i32);
    wire.extend_from_slice(bytes);
    wire
}

#[test]
fn depth_limit_counts_the_terminal_reference_and_is_checked_before_any_read() {
    let mut object = vec![0];
    for id in 2..=17 {
        object = Guid::new(id, 0, "X").export_nested(None, Some(&object));
        let mut registry = Registry::new();
        let archive = payload(&object);
        let result = read_export_guids(&mut Cursor::new(&archive), &mut registry);
        if id == 17 {
            assert_eq!(
                result,
                Err(SchemaError::RecursionLimitExceeded { limit: 16 })
            );
            assert_eq!(registry.iter_net_guids().len(), 0);
        } else {
            assert_eq!(result, Ok(1));
            assert_eq!(registry.guid_chain(id).count(), (id - 1) as usize);
        }
    }
    let mut reader = Cursor::new(&[0]);
    let mut registry = Registry::new();
    assert_eq!(
        registry.load_object(&mut reader, true, 128, u32::MAX),
        Err(SchemaError::RecursionLimitExceeded { limit: 16 })
    );
    assert_eq!(reader.bit_pos(), 0);
}

#[test]
fn malformed_guid_bodies_are_bounded_and_error_precedence_is_stable() {
    let mut registry = Registry::new();
    assert_eq!(
        read_export_guids(&mut Cursor::new(&[2, 255, 255, 255, 255]), &mut registry),
        Err(SchemaError::NegativePayloadSize { size: -1 })
    );
    assert!(matches!(
        read_export_guids(&mut Cursor::new(&[2, 3, 0, 0, 0, 1]), &mut registry),
        Err(SchemaError::Bitio(Fault::Eof { requested: 24, .. }))
    ));
    let mut object = Guid::new(11, 0, "A").export(None);
    object.push(99);
    let trailing = payload(&object);
    assert_eq!(
        read_export_guids(&mut Cursor::new(&trailing), &mut registry),
        Err(SchemaError::TrailingPayloadData { remaining: 1 })
    );
    assert_eq!(registry.get_path_by_guid(11), Some("A"));

    let mut blocked = Registry::with_limits(SchemaLimits::default().with_max_guids(0));
    assert!(matches!(
        read_export_guids(&mut Cursor::new(&trailing), &mut blocked),
        Err(SchemaError::ResourceLimit {
            resource: "NetGUID entries",
            ..
        })
    ));
    let outer = Guid::new(2, 0, "O").export(None);
    let mut child = Guid::new(3, 2, "C").export_nested(Some(0), Some(&outer));
    child.pop();
    let nested = payload(&child);
    assert!(matches!(
        read_export_guids(&mut Cursor::new(&nested), &mut blocked),
        Err(SchemaError::Bitio(Fault::Eof { requested: 32, .. }))
    ));
    assert!(blocked.net_guid_entries().is_empty());
}

#[test]
fn a_complete_field_is_observed_before_a_string_refusal() {
    let mut registry =
        Registry::with_limits(SchemaLimits::default().with_max_retained_string_bytes(12));
    declare(&mut registry, 1, "G", 1);
    let mut bytes = vec![2];
    bytes.extend(export_field(1, 0, "X"));
    let mut observed = 0;
    let result = registry.apply_with(&mut Cursor::new(&bytes), |export| {
        assert_eq!(export.field.unwrap().name, "X");
        assert!(export.group.get_field(0).is_none());
        observed += 1;
    });
    assert_eq!(observed, 1);
    assert!(matches!(
        result,
        Err(SchemaError::ResourceLimit {
            requested: 13,
            limit: 12,
            ..
        })
    ));
    assert_eq!(registry.packet_schema().field("G", 0), None);
}
