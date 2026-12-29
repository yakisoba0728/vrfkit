use super::*;
use crate::gameplay::tests::{group_sized, set_field};
use crate::wire::tests::field;
use vrf_schema::{NetGuidCache, NetworkGuid, enum_checksum, property_checksum};
use vrf_testkit::{BitWrite, BitWriter};

fn decoder(v: &str) -> Decoder {
    Decoder::for_branch(&format!("++Ares-Core+release-{v}")).unwrap()
}

fn source(slots: u32, h: u32, class: bool, tail: bool) -> (NetGuidCache, FieldRecord) {
    let mut cache = NetGuidCache::new();
    let instance = if class { "GroundVolume" } else { INSTANCE };
    cache
        .set_net_guid_path(6, instance, Some(NetworkGuid(4)))
        .unwrap();
    group_sized(&mut cache, 1, CACHE, 2, [(0, ROOT.0, ROOT.1)]);
    group_sized(&mut cache, 2, CLASS, slots, [(h, "Status", 2_380_676_387)]);
    let mut body = BitWriter::new();
    body.bit(true)
        .bits(3, 32)
        .bits(1, 32)
        .bits(0, 32)
        .bits(1, 32)
        .bits(14, 32)
        .int_packed(h + 1)
        .int_packed(3)
        .bits(2, 3)
        .int_packed(0);
    let (raw, n) = BitWriter::new()
        .bit(false)
        .int_packed(body.len() as u32)
        .extend_bits(&body)
        .finish();
    let (handle, name) = if tail {
        (0, TAIL)
    } else {
        (u32::MAX, UNRESOLVED)
    };
    let mut row = field(if class { CLASS } else { INSTANCE }, handle, name, 0, &raw);
    row.bit_count = n;
    row.compatible_checksum = None;
    (cache, row)
}

#[test]
fn five_layouts_two_receivers_and_only_measured_streams() {
    for (v, slots, h) in [
        ("11.06", 40, 25),
        ("11.10", 48, 23),
        ("12.03", 44, 23),
        ("12.05", 45, 24),
        ("12.08", 46, 25),
        ("13.11", 46, 25),
        ("china-13.11", 46, 25),
    ] {
        for tail in [false, true] {
            let (cache, row) = source(slots, h, false, tail);
            let read = |version, scope| {
                decoder(version)
                    .ground_volume(PacketSchema(&cache), &row, scope)
                    .unwrap()
            };
            let entry = read(v, Scope::Main).unwrap().pop().unwrap();
            assert_eq!(entry.changes[0].status, Some(2));
            let code = fragment_status(&entry.changes[0]).unwrap();
            assert_eq!(code.value, 2);
            assert_eq!(code.signature.cpp_type, "EGroundVolumeFragmentStatus");
            assert!(code.observed());
            assert_eq!(entry.changes[0].points, None);
            assert_eq!(read(v, Scope::Checkpoint), Err(Error::Scope));
            assert_eq!(read("13.09", Scope::Main), Err(Error::Scope));
        }
    }
    let (cache, row) = source(46, 25, true, true);
    for v in ["12.09", "13.11", "china-13.11"] {
        assert!(
            decoder(v)
                .ground_volume(PacketSchema(&cache), &row, Scope::Main)
                .unwrap()
                .is_ok()
        );
    }
    assert_eq!(
        decoder("12.08").ground_volume(PacketSchema(&cache), &row, Scope::Main),
        Some(Err(Error::Scope))
    );
}

#[test]
fn instance_parent_declaration_and_source_shape_are_mandatory() {
    let (mut cache, mut row) = source(46, 25, false, false);
    let read = |c: &NetGuidCache, r: &FieldRecord| {
        decoder("13.11").ground_volume(PacketSchema(c), r, Scope::Main)
    };
    let invalid = Some(Err(Error::Declaration));
    row.actor_net_guid += 2;
    assert_eq!(read(&cache, &row), invalid);
    row.actor_net_guid = 4;
    row.handle = 0;
    assert_eq!(read(&cache, &row), invalid);
    row.handle = u32::MAX;
    set_field(&mut cache, 2, 25, "Status", 2_380_676_388);
    assert_eq!(read(&cache, &row), invalid);
    set_field(&mut cache, 2, 25, "State", 2_380_676_387);
    assert_eq!(read(&cache, &row), invalid);
    set_field(&mut cache, 2, 25, "Status", 2_380_676_387);
    set_field(&mut cache, 1, 0, "FragmentInfo", ROOT.1 + 1);
    assert_eq!(read(&cache, &row), invalid);
    row.field_name = None;
    assert_eq!(read(&cache, &row), None);
}

#[test]
fn status_and_exterior_endpoints_require_their_checksum_width_suffix() {
    let array = property_checksum("FragmentInfo", "FGroundVolumeFragmentArray", 0).unwrap();
    let items = property_checksum("Items", "TArray", array).unwrap();
    let item = property_checksum("Items", "FGroundVolumeFragment", items).unwrap();
    let segments = property_checksum("ExteriorSegments", "TArray", item).unwrap();
    let segment = property_checksum(
        "ExteriorSegments",
        "FGroundVolumeExteriorLineSegment",
        segments,
    )
    .unwrap();
    for (label, cpp, seed, width, expected) in [
        (
            "Status",
            "EGroundVolumeFragmentStatus",
            item,
            3,
            2_380_676_387,
        ),
        ("Begin", "uint8", segment, 8, 3_658_211_664),
        ("End", "uint8", segment, 8, 1_988_330_146),
    ] {
        assert_eq!(enum_checksum(label, cpp, seed, width), Some(expected));
        assert_ne!(property_checksum(label, cpp, seed), Some(expected));
        assert_ne!(enum_checksum(label, cpp, seed, width - 1), Some(expected));
        assert!(
            MEMBERS
                .values()
                .any(|f| f.name == label && f.checksum == expected)
        );
    }
}
