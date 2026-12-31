#![forbid(unsafe_code)]

use super::fixtures::{CLASS, schema};
use vrf_base::Cursor;
use vrf_records::{
    NetGuid, Registry, SchemaError, SchemaLimits, read_checkpoint_tables, read_export_guids,
    read_net_field_exports,
};
use vrf_testkit::{
    add_int_packed,
    frame::Frame,
    schema::{Guid, Snapshot, declare_export_group, export_field_with_checksum},
};

fn commands(registry: &mut Registry, fields: &[Vec<u8>]) -> Result<u32, SchemaError> {
    let mut wire = Vec::new();
    add_int_packed(&mut wire, fields.len().try_into().unwrap());
    wire.extend(fields.concat());
    read_net_field_exports(&mut Cursor::new(&wire), registry)
}

#[test]
fn replacing_fields_and_rejecting_capacity_preserve_holes_and_accounting() {
    let limits = SchemaLimits::default()
        .with_max_field_slots(4)
        .with_max_groups(1);
    let mut registry = Registry::with_limits(limits);
    let declare = |n| declare_export_group(7, CLASS, n);
    let field = |slot, name, checksum| export_field_with_checksum(7, slot, name, checksum);
    assert_eq!(commands(&mut registry, &[declare(4)]), Ok(1));
    let path_bytes = registry.retained_string_bytes();
    assert_eq!(registry.packet_schema().field(CLASS, 2), None);
    commands(&mut registry, &[field(2, "First", 8)]).unwrap();
    let stamp = registry.declaration_generation();
    commands(&mut registry, &[field(2, "First", 8)]).unwrap();
    assert_eq!(registry.declaration_generation(), stamp);
    let changes = [
        field(2, "Next", 9),
        field(4, "Outside", 1),
        field(u32::MAX, "Outside", 2),
    ];
    assert_eq!(commands(&mut registry, &changes), Ok(3));
    assert_ne!(registry.declaration_generation(), stamp);
    assert_eq!(registry.renamed_field_exports(), 1);
    assert_eq!(registry.dropped_field_exports(), 2);

    let before = registry.generation();
    for bad in [
        declare(5),
        declare_export_group(8, "Other", 0),
        declare(u32::MAX),
    ] {
        assert!(matches!(
            commands(&mut registry, &[bad]),
            Err(SchemaError::ResourceLimit { .. } | SchemaError::FieldCountOverflow { .. })
        ));
        assert_eq!(registry.generation(), before);
        assert_eq!(registry.field_slot_count(), 4);
        assert_eq!(registry.group_count(), 1);
        assert_eq!(registry.retained_string_bytes(), path_bytes + "Next".len());
        let view = registry.packet_schema();
        assert_eq!(view.slot_count(CLASS), Some(4));
        assert_eq!(view.field(CLASS, 1), None);
        assert_eq!(view.field_by_key(CLASS, 2), Some(("Next", 9)));
        assert_eq!(view.field(CLASS, u32::MAX), None);
    }
}

#[test]
fn cyclic_outers_stop_before_repeating_a_guid_in_both_namespaces() {
    // The walk crosses the short-chain boundary at 16. A missing outer
    // and a back edge must both terminate without hiding a valid prefix.
    for length in [1, 2, 15, 16, 17, 32, 257] {
        let mut snapshot = Snapshot {
            guids: (1..=length).map(|id| Guid::new(id, id + 1, "G")).collect(),
            groups: vec![],
        };
        let mut frame = Frame::new(0.);
        frame.schema(&snapshot);
        for link in 1..=length + 1 {
            // Only the closing edge varies. Both readers still rebuild their
            // registries from the complete wire form on every iteration.
            let last = snapshot.guids.last_mut().unwrap();
            last.outer = link;
            *frame.guids.last_mut().unwrap() = last.export(None);
            let mut main = Registry::new();
            let bytes = frame.encode();
            assert_eq!(
                main.apply(&mut Cursor::new(&bytes[8..]))
                    .unwrap()
                    .guid_exports,
                length
            );
            let mut saved = Registry::new();
            read_checkpoint_tables(&snapshot.encode(&[]), &mut saved).unwrap();
            for registry in [main, saved] {
                let mut chain = registry.guid_chain(1).map(|entry| entry.net_guid);
                for expected in 1..=length {
                    assert_eq!(chain.next(), Some(expected));
                }
                assert_eq!(chain.next(), None, "length={length}, link={link}");
                assert_eq!(registry.get_outer_guid(length), Some(NetGuid(link)));
                assert_eq!(registry.retained_string_bytes(), length as usize);
            }
        }
    }
}

#[test]
fn failed_guid_admission_keeps_the_path_and_outer_together() {
    let limits = SchemaLimits::default()
        .with_max_guids(2)
        .with_max_retained_string_bytes(5);
    let mut registry = Registry::with_limits(limits);
    registry.set_net_guid_path(3, "abc", None).unwrap();
    registry
        .set_net_guid_path(7, "de", Some(NetGuid(3)))
        .unwrap();
    let generation = registry.guid_generation();
    for (id, path) in [(7, "def"), (u32::MAX, "")] {
        let result = registry.set_net_guid_path(id, path, Some(NetGuid(7)));
        assert!(matches!(result, Err(SchemaError::ResourceLimit { .. })));
        assert_eq!(registry.guid_generation(), generation);
        assert_eq!(registry.packet_schema().guid(7), Some(("de", Some(3))));
        assert_eq!(registry.retained_string_bytes(), 5);
        assert_eq!(registry.iter_net_guids().len(), 2);
    }
    registry.set_net_guid_path(3, "a", None).unwrap();
    registry.set_net_guid_path(7, "defg", None).unwrap();
    assert_eq!(registry.retained_string_bytes(), 5);
    assert_eq!(registry.get_outer_guid(7), None);
}

#[test]
fn inline_outer_depth_includes_the_terminal_reference() {
    let mut chain = vec![0];
    for depth in 1..=64 {
        chain = Guid::new(depth, 0, "G").export_nested(Some(depth), Some(&chain));
        let mut input = Cursor::new(&chain);
        let mut registry = Registry::new();
        let result = registry.load_object(&mut input, true, 8, 0);
        if depth < 16 {
            assert_eq!(result, Ok(NetGuid(depth)));
            assert_eq!(registry.guid_chain(depth).count(), depth as usize);
            assert!(input.at_end());
        } else {
            assert_eq!(
                result,
                Err(SchemaError::RecursionLimitExceeded { limit: 16 })
            );
            assert_eq!(registry.iter_net_guids().len(), 0);
        }
    }
}

#[test]
fn truncated_or_oversized_guid_bodies_cannot_borrow_the_next_entry() {
    let guid = Guid::new(3, 0, "Test").export(Some(1));
    for len in [i32::MIN, -1, 0, (guid.len() - 1) as i32, i32::MAX] {
        let mut bytes = vec![2]; // one packed export
        bytes.extend(len.to_le_bytes());
        bytes.extend(&guid);
        let mut registry = Registry::new();
        let mut input = Cursor::new(&bytes);
        assert!(read_export_guids(&mut input, &mut registry).is_err());
        assert!(input.remaining() >= 8);
        assert_eq!(registry.iter_net_guids().len(), 0);
    }
}

#[test]
fn checkpoint_prologue_counts_and_missing_literals_are_rejected() {
    let bytes = schema().encode(&[]);
    for end in 0..bytes.len() {
        let result = read_checkpoint_tables(&bytes[..end], &mut Registry::new());
        assert!(result.is_err(), "end={end}");
    }
    for word in [0, 4, 8, 12, 16] {
        let mut bad = bytes.clone();
        bad[word..word + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(read_checkpoint_tables(&bad, &mut Registry::new()).is_err());
    }
    for index in [0, 1, u32::MAX] {
        let malformed = Snapshot {
            guids: vec![Guid::indexed(3, 0, index)],
            groups: vec![],
        };
        let mut registry = Registry::new();
        assert!(matches!(
            read_checkpoint_tables(&malformed.encode(&[]), &mut registry),
            Err(SchemaError::CheckpointPathIndexOutOfBounds { .. })
        ));
        assert_eq!(registry.iter_net_guids().len(), 0);
    }
}
