#![forbid(unsafe_code)]

use vrf_data::overlay::{self, CHECKSUMS, ENTRIES, GROUP_ALIASES, HANDLES, Origin, SCOPED};
use vrf_decode::{
    FieldType, OVERLAY_TABLE, OverlayEntry, OverlayHandleEntry, OverlayTable, group_hash_state,
    resolve_field_type_with_checksum_hashed,
};

fn compare(group: &str, name: Option<&str>, h: Option<u32>, crc: Option<u32>) {
    let wanted = overlay::resolve(group, name, h, crc);
    let state = group_hash_state(group);
    assert_eq!(
        OVERLAY_TABLE.resolve_hashed(group, state, name, h, crc),
        wanted
    );
    assert_eq!(
        resolve_field_type_with_checksum_hashed(&OVERLAY_TABLE, group, state, name, h, crc),
        wanted.field_type()
    );
}

#[test]
fn indexed_and_direct_lookups_agree_on_every_measured_descriptor() {
    assert_eq!(OVERLAY_TABLE.entries(), ENTRIES);
    for e in ENTRIES {
        assert_eq!(
            OVERLAY_TABLE.lookup(e.group_path, e.field_name),
            Some(e.field_type)
        );
        compare(e.group_path, Some(e.field_name), None, None);
        if let Some(stripped) = e.field_name.strip_prefix('b') {
            compare(e.group_path, Some(stripped), None, None);
        }
        for &(from, to) in GROUP_ALIASES {
            if to == e.group_path {
                compare(from, Some(e.field_name), None, None);
            }
        }
    }
    for d in HANDLES {
        assert_eq!(
            OVERLAY_TABLE.lookup_handle(d.group_path, d.handle),
            Some(d.field_name)
        );
        for name in [
            None,
            Some(d.field_name),
            Some("000"),
            Some(""),
            Some("Unrelated"),
        ] {
            for crc in [None, Some(CHECKSUMS[0].0)] {
                compare(d.group_path, name, Some(d.handle), crc);
            }
        }
    }
    for s in SCOPED {
        compare(
            s.group_path,
            Some(s.field_name),
            None,
            Some(s.compatible_checksum),
        );
    }
    for &(crc, _) in CHECKSUMS {
        for name in [None, Some("Field"), Some("Owner")] {
            compare("G", name, None, Some(crc));
        }
    }
}

#[test]
fn reusable_geometry_output_is_cleared_and_scalar_fields_do_not_request_it() {
    use vrf_base::BitSpan;
    use vrf_decode::{OverlayResolution, OverlayResult, OverlayStats};
    let typed = |ty| OverlayResolution {
        entry: Some((ty, Origin::Name)),
        ..Default::default()
    };
    let mut scratch = String::with_capacity(64);
    scratch.push_str("old value");
    let address = scratch.as_ptr();
    let mut stats = OverlayStats::default();
    let value = stats.apply_with_buffer(
        typed(FieldType::RotationByte),
        "G",
        Some("Rotation"),
        BitSpan::new(&[0b1100_0011], 3, 3).unwrap(),
        |_| scratch,
    );
    let Some(OverlayResult::Str(text)) = value else {
        panic!("expected rotation text");
    };
    assert_eq!(text.as_ptr(), address);
    assert_eq!(text, "rot(0,0,0)");
    let value = stats.apply_with_buffer(
        typed(FieldType::Bool),
        "G",
        Some("Flag"),
        BitSpan::new(&[8], 3, 1).unwrap(),
        |_| unreachable!(),
    );
    assert_eq!(value, Some(OverlayResult::Bool(true)));
    assert_eq!((stats.decoded_ok, stats.decoded_err), (2, 0));
}

#[test]
fn repeated_descriptors_keep_precedence_and_never_rely_on_a_hash_alone() {
    let table = OverlayTable::with_handles(
        &[
            OverlayEntry {
                group_path: "G",
                field_name: "bFlag",
                field_type: FieldType::Bool,
            },
            OverlayEntry {
                group_path: "G",
                field_name: "Flag",
                field_type: FieldType::Int32,
            },
            OverlayEntry {
                group_path: "G",
                field_name: "bFlag",
                field_type: FieldType::Skip,
            },
            OverlayEntry {
                group_path: "Z",
                field_name: "bFlag",
                field_type: FieldType::Float,
            },
        ],
        &[
            OverlayHandleEntry {
                group_path: "G",
                handle: 4,
                field_name: "bFlag",
            },
            OverlayHandleEntry {
                group_path: "G",
                handle: 4,
                field_name: "Flag",
            },
        ],
    );
    let field = |name: Option<&str>| table.resolve("G", name, Some(4), None);
    assert_eq!(
        field(Some("Flag")).entry,
        Some((FieldType::Int32, Origin::Name))
    );
    assert_eq!(
        field(Some("42")).entry,
        Some((FieldType::Bool, Origin::Handle("bFlag")))
    );
    assert_eq!(
        table.resolve("Z", Some("Flag"), None, None).entry,
        Some((FieldType::Float, Origin::BooleanPrefix))
    );
    let bad = field(Some("Conflicting"));
    assert!(bad.handle_conflict && bad.entry.is_none());
    assert_eq!(
        table
            .resolve_hashed("Z", group_hash_state("G"), Some("bFlag"), None, None)
            .entry,
        None
    );
    assert!(OverlayTable::new(&[]).is_empty());
}
