#![forbid(unsafe_code)]

use vrf_base::Fault;
use vrf_records::{
    CheckpointReadError, CheckpointTableSink, Registry, SchemaError, SchemaLimits,
    read_checkpoint_tables, read_checkpoint_tables_with_sink,
};
use vrf_testkit::schema::{Group, Guid, Snapshot};
use vrf_testkit::{add_fstring, add_int_packed};

fn read(bytes: &[u8]) -> SchemaError {
    read_checkpoint_tables(bytes, &mut Registry::new()).unwrap_err()
}

#[test]
fn every_truncated_prefix_fails_and_valid_tables_leave_the_frame_unread() {
    let snapshot = Snapshot {
        guids: vec![Guid::new(1, 0, "A"), Guid::indexed(300, 1, 0)],
        groups: vec![Group::new(289, "S.Field", 4).field(1, "Item", 12)],
    };
    let raw = snapshot.encode(&[5, 6, 7]);
    let full = raw.len() - 3;
    for end in 0..full {
        assert!(
            matches!(read(&raw[..end]), SchemaError::Bitio(_)),
            "prefix {end}"
        );
    }
    for end in full..=raw.len() {
        assert_eq!(
            read_checkpoint_tables(&raw[..end], &mut Registry::new())
                .unwrap()
                .frame_offset,
            full
        );
    }
    for expected in [full - 1, full + 1] {
        let mut changed = raw.clone();
        changed[..4].copy_from_slice(&((expected - 8) as u32).to_le_bytes());
        assert_eq!(
            read(&changed),
            SchemaError::CheckpointFrameOffsetMismatch {
                map_end: full,
                expected
            }
        );
    }
    let mut high = raw;
    high[..4].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(
        read(&high),
        SchemaError::CheckpointFrameOffsetMismatch {
            map_end: full,
            expected: (u32::MAX as usize).saturating_add(8),
        }
    );
}

#[test]
fn prologue_counts_and_path_discriminators_fail_at_their_source() {
    for offset in [4, 8, 12] {
        let mut raw = Snapshot::default().encode(&[]);
        raw[offset] = 55;
        assert_eq!(
            read(&raw[..offset + 4]),
            SchemaError::CheckpointReservedWordSet { offset, value: 55 }
        );
    }
    for (offset, max, field) in [
        (16, 1_000_000u32, "guid entries"),
        (20, 100_000, "export groups"),
    ] {
        for count in [max, max + 1, u32::MAX] {
            let mut raw = vec![0; offset];
            raw.extend_from_slice(&count.to_le_bytes());
            if count == max {
                assert!(matches!(read(&raw), SchemaError::Bitio(Fault::Eof { .. })));
            } else {
                assert_eq!(
                    read(&raw),
                    SchemaError::CheckpointCountOverflow { field, count, max }
                );
            }
        }
    }
    let mut wrong = Snapshot {
        guids: vec![Guid::new(9, 0, "")],
        groups: vec![],
    }
    .encode(&[]);
    wrong[22] = 2;
    assert_eq!(
        read(&wrong[..23]),
        SchemaError::CheckpointBadPathKind { entry: 0, byte: 2 }
    );
}

#[derive(Default)]
struct Counts {
    guids: u32,
    groups: u32,
}

impl CheckpointTableSink for Counts {
    type Error = ();

    fn on_guid_entry(
        &mut self,
        _: u32,
        _: u32,
        _: u32,
        _: bool,
        _: Option<&str>,
        _: Option<u32>,
        _: u8,
    ) -> Result<(), ()> {
        self.guids += 1;
        Ok(())
    }

    fn on_export_group(&mut self, _: u32, _: u32, _: &str, _: u32) -> Result<(), ()> {
        self.groups += 1;
        Ok(())
    }
}

#[test]
fn protocol_counts_are_checked_before_callbacks_and_quotas_after_callbacks() {
    for slots in [2, 65_536, 65_537, u32::MAX] {
        let mut bytes = vec![0; 20];
        bytes.extend_from_slice(&1u32.to_le_bytes());
        add_fstring(&mut bytes, "Empty");
        add_int_packed(&mut bytes, 4);
        add_int_packed(&mut bytes, slots);
        // No slot bytes. The declaration must be refused before reading one.
        let mut registry = Registry::with_limits(SchemaLimits::default().with_max_field_slots(1));
        let mut counts = Counts::default();
        let result = read_checkpoint_tables_with_sink(&bytes, &mut registry, &mut counts);
        let error = if slots <= 65_536 {
            assert_eq!(counts.groups, 1);
            SchemaError::ResourceLimit {
                resource: "field slots",
                requested: slots as usize,
                limit: 1,
            }
        } else {
            assert_eq!(counts.groups, 0);
            SchemaError::CheckpointCountOverflow {
                field: "fields in a group",
                count: slots,
                max: 65_536,
            }
        };
        assert_eq!(result, Err(CheckpointReadError::Schema(error)));
        assert_eq!(registry.field_slot_count(), 0);
    }

    let raw = Snapshot {
        guids: vec![Guid::new(2, 0, "ABC"), Guid::indexed(3, 0, 0)],
        groups: vec![],
    }
    .encode(&[]);
    let mut registry =
        Registry::with_limits(SchemaLimits::default().with_max_retained_string_bytes(5));
    let mut counts = Counts::default();
    let result = read_checkpoint_tables_with_sink(&raw, &mut registry, &mut counts);
    assert_eq!(
        result,
        Err(CheckpointReadError::Schema(SchemaError::ResourceLimit {
            resource: "retained schema string bytes",
            requested: 6,
            limit: 5,
        }))
    );
    assert_eq!((counts.guids, counts.groups), (2, 0));
    assert_eq!(registry.iter_net_guids().len(), 1);
}

#[test]
fn repeated_index_expansion_is_bounded_even_on_a_single_overwritten_guid() {
    // Just under 1 MiB on the wire. References share the allocation but
    // each consumes logical bytes, even if the GUID registration is a no-op.
    let n = (1 << 20) - 1;
    let mut snapshot = Snapshot::default();
    snapshot.guids.push(Guid::new(7, 0, "x".repeat(n)));
    snapshot
        .guids
        .extend((0..256).map(|_| Guid::indexed(7, 0, 0)));
    let mut counts = Counts::default();
    let mut registry = Registry::new();
    let result =
        read_checkpoint_tables_with_sink(&snapshot.encode(&[]), &mut registry, &mut counts);
    assert_eq!(
        result,
        Err(CheckpointReadError::Schema(SchemaError::ResourceLimit {
            resource: "checkpoint resolved GUID path bytes",
            requested: 257 * n,
            limit: 256 << 20,
        }))
    );
    assert_eq!(counts.guids, 256);
    assert_eq!(registry.retained_string_bytes(), n);
    assert_eq!(registry.guid_insert_generation(), 1);
    assert_eq!(registry.guid_mutate_generation(), 0);
}
