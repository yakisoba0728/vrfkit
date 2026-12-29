#![forbid(unsafe_code)]

use vrf_base::Cursor;
use vrf_records::{FieldRecord, FieldValue, Registry};
use vrf_testkit::{BitBuf, BitWrite, frame::Frame, schema::Snapshot};

pub const RELEASE: &str = "++Ares-Core+release-13.11";

pub fn registry(schema: Snapshot) -> Registry {
    let frame = Frame::new(1.).schema(&schema).encode();
    let mut r = Cursor::new(&frame);
    r.take(64).unwrap();
    let mut registry = Registry::new();
    registry.apply(&mut r).unwrap();
    registry
}

pub fn row(path: &str, h: u32, label: &str, crc: u32, b: &BitBuf) -> FieldRecord {
    let (raw, bit_count) = b.finish();
    FieldRecord {
        time_ms: 4500,
        packet_id: 7,
        channel_index: 4,
        actor_net_guid: 66,
        object_net_guid: None,
        group_path: path.into(),
        handle: h,
        field_name: Some(label.into()),
        compatible_checksum: Some(crc),
        bit_count,
        raw_bits: Some(raw.into()),
        value: FieldValue::None,
    }
}
