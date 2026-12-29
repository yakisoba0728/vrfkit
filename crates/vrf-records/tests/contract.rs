#![forbid(unsafe_code)]

//! Public contracts for registry clients and packet consumers.

use vrf_records::{FieldRecord, FieldValue, NetFieldExport, NetFieldExportGroup, Registry};

mod contract {
    mod checkpoint;
    mod checksums;
    mod limits;
    mod paths;
    mod registry;
    mod rows;
    mod sequences;
    mod snapshot_limits;
    mod wire;
}

fn field(handle: u32, name: &str, checksum: u32) -> NetFieldExport {
    NetFieldExport {
        handle,
        name: name.to_owned(),
        compatible_checksum: checksum,
    }
}

fn group(path: &str, number: u32, slots: u32, fields: &[(u32, &str, u32)]) -> NetFieldExportGroup {
    let mut group = NetFieldExportGroup::new(path.into(), number, slots);
    for &(handle, name, checksum) in fields {
        assert!(group.set_field(field(handle, name, checksum)));
    }
    group
}

fn declare(registry: &mut Registry, number: u32, path: &str, slots: u32) -> usize {
    registry
        .declare_export_group(path.into(), number, slots)
        .unwrap()
}

fn row(path: &str, handle: u32, name: &str, checksum: u32) -> FieldRecord {
    FieldRecord {
        time_ms: 12_345,
        packet_id: 17,
        channel_index: 4,
        actor_net_guid: 37,
        object_net_guid: None,
        group_path: path.into(),
        handle,
        field_name: Some(name.into()),
        compatible_checksum: Some(checksum),
        bit_count: 0,
        raw_bits: None,
        value: FieldValue::None,
    }
}
