use vrf_bitio::BitReader;
use vrf_decode::{
    ArrayDecodeStats, ArrayFieldSchema, MAX_ELEMENTS, MAX_RECURSION_DEPTH, StructArrayDecoder,
};
use vrf_movement::{MovementError, RpcDecodeReport};
use vrf_schema::{NetGuidCache, SchemaError, SchemaLimits, read_net_field_exports};
use vrf_testkit::{
    BitWrite, BitWriter, add_int_packed,
    replay::{declare_export_group, export_field_with_checksum},
};
use vrfkit::{
    ReadError,
    gameplay::{MatchError, RosterError},
};

use super::fixtures::{match_summary, viewer_replay};

fn apply(cache: &mut NetGuidCache, commands: &[Vec<u8>]) -> Result<u32, SchemaError> {
    let mut data = Vec::new();
    add_int_packed(&mut data, commands.len() as u32);
    data.extend(commands.concat());
    read_net_field_exports(&mut BitReader::new(&data), cache)
}

#[test]
fn duplicate_exports_replace_in_place_and_out_of_range_handles_do_not_grow_the_group() {
    let mut cache = NetGuidCache::new();
    assert_eq!(
        apply(&mut cache, &[declare_export_group(1, "Test", 1)]),
        Ok(1)
    );
    let path_charge = cache.retained_string_bytes();
    assert_eq!(
        apply(
            &mut cache,
            &[
                export_field_with_checksum(1, 0, "Alpha", 1),
                export_field_with_checksum(1, 0, "Alpha", 1),
                export_field_with_checksum(1, 0, "Beta", 2),
                export_field_with_checksum(1, u32::MAX, "Ignored", 3),
            ]
        ),
        Ok(4)
    );
    let group = cache.get_group_by_index(1).unwrap();
    let field = group.get_field(0).unwrap();
    assert_eq!(
        (field.name.as_str(), field.compatible_checksum),
        ("Beta", 2)
    );
    assert_eq!(cache.renamed_field_exports(), 1);
    assert_eq!(cache.dropped_field_exports(), 1);
    assert_eq!(cache.field_slot_count(), 1);
    assert_eq!(cache.retained_string_bytes(), path_charge + "Beta".len());
}

#[test]
fn checksum_mismatch_refuses_verified_identity() {
    let mut data = viewer_replay();
    let expected = 739_601_100u32.to_le_bytes();
    let offset = data.windows(4).position(|w| w == expected).unwrap();
    data[offset] ^= 1;
    assert!(matches!(
        match_summary(&data),
        Err(ReadError::Consumer(MatchError::Roster(
            RosterError::Subject
        )))
    ));
}

#[test]
fn capacity_refusals_preserve_existing_schema_and_slot_budget() {
    let limits = SchemaLimits::default().with_max_field_slots(4);
    let mut cache = NetGuidCache::with_limits(limits);
    let declare = |slots| declare_export_group(7, "Synthetic", slots);
    assert_eq!(apply(&mut cache, &[declare(4)]), Ok(1));
    let generation = cache.schema_generation();
    assert!(matches!(
        apply(&mut cache, &[declare(5)]),
        Err(SchemaError::ResourceLimit {
            requested: 5,
            limit: 4,
            ..
        })
    ));
    assert!(matches!(
        apply(&mut cache, &[declare(u32::MAX)]),
        Err(SchemaError::FieldCountOverflow {
            count: u32::MAX,
            ..
        })
    ));
    assert_eq!(cache.schema_generation(), generation);
    assert_eq!(cache.field_slot_count(), 4);
    assert_eq!(cache.get_group_by_index(7).unwrap().len(), 4);
}

#[test]
fn checked_arrays_withhold_duplicate_fields_and_excess_capacity() {
    let mut decoder = StructArrayDecoder::default();
    for (count, copies, expected) in [
        (1, 1, true),
        (1, 2, false),
        (MAX_ELEMENTS, 1, true),
        (MAX_ELEMENTS + 1, 1, false),
        (u32::MAX, 1, false),
    ] {
        let mut wire = BitWriter::new();
        wire.int_packed(count).int_packed(1);
        for _ in 0..copies {
            wire.int_packed(1).int_packed(1).bit(true);
        }
        let (data, bits) = wire.int_packed(0).int_packed(0).finish();
        let mut stats = ArrayDecodeStats::default();
        let fields = decoder.decode_checked(&data, bits, None, &[], &mut stats, |_| true);
        assert_eq!(fields.is_some(), expected);
        assert_eq!(stats.truncations, u64::from(count > MAX_ELEMENTS));
        assert!(stats.elements_decoded <= 1);
    }
}

#[test]
fn recursive_array_is_bounded_by_schema_walk_depth() {
    static TREE: ArrayFieldSchema = ArrayFieldSchema {
        sub_arrays: &[(0, &TREE)],
        field_names: &[(0, "Children")],
    };
    let mut child = BitWriter::new();
    child.int_packed(0).int_packed(0);
    for depth in 1..=MAX_RECURSION_DEPTH * 4 {
        let mut parent = BitWriter::new();
        parent
            .int_packed(1)
            .int_packed(1)
            .int_packed(1)
            .int_packed(child.bit_len())
            .extend_bits(&child)
            .int_packed(0)
            .int_packed(0);
        child = parent;
        let (data, bits) = child.finish();
        let mut stats = ArrayDecodeStats::default();
        let mut decoder = StructArrayDecoder::default();
        let fields = decoder.decode_checked(&data, bits, Some(&TREE), &[], &mut stats, |_| true);
        assert_eq!(
            fields.is_some(),
            depth < MAX_RECURSION_DEPTH,
            "depth {depth}"
        );
        assert_eq!(stats.truncations, u64::from(depth >= MAX_RECURSION_DEPTH));
        assert_eq!(
            stats.elements_decoded,
            u64::from(depth.min(MAX_RECURSION_DEPTH))
        );
        assert!(stats.fields_emitted <= 1);
    }
}

#[test]
fn sparse_movement_capacity_is_checked_before_emitting_updates() {
    for capacity in [0, 256, 257, u32::MAX] {
        let mut array = BitWriter::new();
        array.int_packed(capacity).int_packed(0);
        let (data, bits) = BitWriter::new()
            .bit(false)
            .int_packed(2)
            .int_packed(array.bit_len())
            .extend_bits(&array)
            .int_packed(0)
            .finish();
        let mut reader = BitReader::with_bit_len(&data, bits.into()).unwrap();
        let report =
            RpcDecodeReport::decode(&mut reader, |_, _| panic!("sparse array emitted a move"));
        assert_eq!(report.requires_raw(), capacity > 256);
        assert_eq!(
            report.failure,
            (capacity > 256).then_some(MovementError::TooManyUpdates(capacity))
        );
    }
}
