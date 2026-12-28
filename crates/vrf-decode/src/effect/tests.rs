//! Independent effect vectors shared with the Python decoder tests.

use super::*;
use crate::test_bits::{array, field, hex as decode_hex};
use EffectArrayKind::{Float, Object, Vector};
use EffectBlobError as E;
use vrf_bitio::BitReader;
use vrf_testkit::{BitWrite, BitWriter};

fn fixture<T>(hex: &str, bits: u64, read: impl FnOnce(&mut BitReader<'_>) -> Result<T>) -> T {
    let bytes = decode_hex(hex);
    assert_eq!(bytes.len() as u64 * 8, bits);
    let mut r = BitReader::new(&bytes);
    let result = read(&mut r).unwrap();
    assert!(r.at_end());
    result
}

fn reject(raw: &[u8], bits: u32, expected: E) {
    assert_eq!(decode_effect_blob_json(Float, raw, bits), Err(expected));
}

const FLOATS_4368: &str = "08021020390412400000803f000410200f0412400000a040\
                           000610203d0412400000803f000810203b04124015f9b3ce0000";
const OBJECTS_4368: &str = "08022020370422201d300004202035042220190400\
                            062030ffff062220572a000820206504222075160000";
const VECTORS_4368: &str = "0202182013041a81026b7b179c16f0e8bf11e6b45fc0eee33f\
                            9417c1fc5684b1bf0000";

// Projectiles, remaining ammunition, tracer option and random seed.
const FLOATS_4368_JSON: &str = "[{\"tag\":284,\"value\":1},\
                                 {\"tag\":263,\"value\":5},\
                                 {\"tag\":286,\"value\":1},\
                                 {\"tag\":285,\"value\":-1509722752}]";

#[test]
fn decode_float_values_with_yaw_switch() {
    let hex = "0a021020390412400000803f000410200f0412400000e040\
               000610203d0412400000803f000810203b04124032cb82cc\
               000a10203f041240000080410000";
    let result = fixture(hex, 496, decode_effect_floats);

    assert_eq!(result.len(), 5);
    assert_eq!(result[4].tag_index, Some(287));
    assert_eq!(result[4].value, Some(16.0));
    assert_eq!(result[1].tag_index, Some(263));
    assert_eq!(result[1].value, Some(7.0));
}

#[test]
fn decode_float_values_shotgun() {
    let hex = "060210203904124000004041000410200f04124000008040\
               000610203b041240ebffe44d0000";
    let result = fixture(hex, 304, decode_effect_floats);

    assert_eq!(result.len(), 3);
    assert_eq!(result[0].tag_index, Some(284));
    assert_eq!(result[0].value, Some(12.0));
    assert_eq!(result[1].tag_index, Some(263));
    assert_eq!(result[1].value, Some(4.0));
    assert_eq!(result[2].tag_index, Some(285));
    assert_eq!(result[2].value, Some(480247136.0));
}

#[test]
fn decode_object_values_basic() {
    let result = fixture(OBJECTS_4368, 344, decode_effect_objects);

    assert_eq!(result.len(), 4);
    assert_eq!(result[0].tag_index, Some(283));
    assert_eq!(result[0].value, Some(3086));
    assert_eq!(result[1].tag_index, Some(282));
    assert_eq!(result[1].value, Some(268));
    assert_eq!(result[2].tag_index, Some(65535));
    assert_eq!(result[2].value, Some(2731));
    assert_eq!(result[3].tag_index, Some(306));
    assert_eq!(result[3].value, Some(1466));
}

#[test]
fn decode_vector_values_shotgun_12_pellets() {
    let hex = "1802182013041a8102dbc17bd5d196e5bfe0a5c85f789ee73f\
               2c6acea060d67cbf0004182023041a8102d928d6ec3252e4bf\
               db684947f09ae83f8ff46bf204feb23f0006182025041a8102\
               cab091674d89e3bfca826e887d57e93f329135a84dc986bf00\
               08182027041a81021feb5fbfc5c9e4bfbe2eacda9150e83fd4\
               e0ab8708b8993f000a182029041a8102eb1e013403a6e5bf70\
               586cb99487e73f211db57f12dda43f000c18202b041a8102cf\
               8ff307062fe5bfbc8f8d8712eae73f9ea909fb1d4fadbf000e\
               18202d041a8102b2d91d6d819be4bf868429ea797ae83f82a1\
               7b5833f487bf001018202f041a81024c18cf0e9622e6bfebed\
               6acd4518e73f1643e10a3d219a3f0012182031041a81021e4a\
               512e352ee5bf896bbcfad9fae73fa65e98e42cf892bf001418\
               2015041a81023f37da4a7fa9e3bff6ce548e533ae93f0ec90b\
               be86529f3f0016182017041a8102246b3d964f35e3bf7de713\
               59cc90e93f0801a7f26937a33f0018182019041a81028e462c\
               93744fe3bf46adf442357ae93f7f3bcd1e38b3a6bf0000";
    let result = fixture(hex, 3184, decode_effect_vectors);

    assert_eq!(result.len(), 12);
    let v0 = result[0].value.unwrap();
    assert!((v0.x - (-0.6746606034849337)).abs() < 1e-12);
    assert!((v0.y - 0.7380945082451795).abs() < 1e-12);
    assert!((v0.z - (-0.0070403837716193456)).abs() < 1e-12);

    let v11 = result[11].value.unwrap();
    assert!((v11.x - (-0.6034491419288359)).abs() < 1e-12);
    assert!((v11.y - 0.796167975209223).abs() < 1e-12);
    assert!((v11.z - (-0.04433608413693601)).abs() < 1e-12);
}

#[test]
fn decode_empty_arrays() {
    let reader = || BitReader::with_bit_len(&[0u8], 8).unwrap();
    assert!(decode_effect_floats(&mut reader()).unwrap().is_empty());
    assert!(decode_effect_objects(&mut reader()).unwrap().is_empty());
    assert!(decode_effect_vectors(&mut reader()).unwrap().is_empty());
}

#[test]
fn param_names_select_the_element_type() {
    for (name, kind) in [
        ("FloatValues", Float),
        ("ObjectValues", Object),
        ("VectorValues", Vector),
    ] {
        assert_eq!(EffectArrayKind::from_param_name(name), Some(kind));
    }
    for name in ["EffectID", "SourceID", "Translation", "248", "floatvalues"] {
        assert_eq!(EffectArrayKind::from_param_name(name), None);
    }
}

#[test]
fn float_blob_renders_as_json() {
    let raw = decode_hex(FLOATS_4368);
    let json = decode_effect_blob_json(Float, &raw, 400).unwrap();
    assert_eq!(json, FLOATS_4368_JSON);
}

#[test]
fn object_blob_renders_as_json() {
    let raw = decode_hex(OBJECTS_4368);
    let json = decode_effect_blob_json(Object, &raw, 344).unwrap();
    assert_eq!(
        json,
        "[{\"tag\":283,\"value\":3086},\
          {\"tag\":282,\"value\":268},\
          {\"tag\":65535,\"value\":2731},\
          {\"tag\":306,\"value\":1466}]"
    );
}

#[test]
fn vector_blob_renders_as_json() {
    let raw = decode_hex(VECTORS_4368);
    let json = decode_effect_blob_json(Vector, &raw, 280).unwrap();
    assert_eq!(
        json,
        "[{\"tag\":265,\"value\":{\"x\":-0.7793076561609785,\
          \"y\":0.6228944653768754,\"z\":-0.06842559500463913}}]"
    );
}

#[test]
fn an_empty_blob_renders_as_an_empty_array() {
    let json = decode_effect_blob_json(Float, &[0u8], 8).unwrap();
    assert_eq!(json, "[]");
}

#[test]
fn a_tail_after_the_terminator_is_an_error() {
    let raw = decode_hex("0202102039041240000080 3f0000 00000000000000");
    let bits = (raw.len() as u32) * 8;
    reject(&raw, bits, E::ResidualBits { remaining: 56 });
}

#[test]
fn a_bit_length_past_the_buffer_is_an_error_not_a_panic() {
    reject(
        &[0u8],
        4096,
        E::BitLengthExceedsBuffer {
            bits: 4096,
            available: 8,
        },
    );
}

#[test]
fn validation_matches_json_at_every_bit_cut_in_unaligned_windows() {
    for (kind, hex) in [
        (Float, FLOATS_4368),
        (Object, OBJECTS_4368),
        (Vector, VECTORS_4368),
        (Float, "000000"),
    ] {
        let raw = decode_hex(hex);
        for offset in 0..8 {
            let mut bits = BitWriter::new();
            bits.repeat(true, offset).bytes(&raw).u8(255);
            let (bytes, _) = bits.finish();
            let mut reader = BitReader::new(&bytes);
            reader.skip_bits(offset as u64).unwrap();
            for cut in 0..=raw.len() as u32 * 8 {
                let window = reader.clone().sub_reader(u64::from(cut)).unwrap();
                let actual = validate_effect_blob_reader(kind, window);
                let expected = decode_effect_blob_json(kind, &raw, cut).map(drop);
                assert_eq!(actual, expected, "{kind:?}/{offset}/{cut}");
            }
        }
    }
}

#[test]
fn sparse_json_uses_wire_indices_and_checks_structure_before_numbers() {
    let mut raw = decode_hex("0604102039041240 0000803f 000000");
    let kind = Float;
    assert_eq!(
        decode_effect_blob_json(kind, &raw, 112).unwrap(),
        r#"[{"tag":null,"value":null},{"tag":284,"value":1},{"tag":null,"value":null}]"#
    );
    raw[8..12].copy_from_slice(&f32::NAN.to_le_bytes());
    let check = |n| validate_effect_blob_reader(kind, BitReader::with_bit_len(&raw, n).unwrap());
    assert_eq!(
        check(104),
        Err(E::MissingTerminator {
            context: "EffectDataFloat"
        })
    );
    assert_eq!(check(115), Err(E::NonFiniteFloat { index: 1 }));
}

#[test]
fn a_non_finite_float_is_rejected_rather_than_rendered() {
    let raw = decode_hex("020210203904124000 00c07f 0000");
    reject(&raw, 112, E::NonFiniteFloat { index: 0 });
}

#[test]
fn a_non_finite_vector_component_is_rejected_rather_than_rendered() {
    let raw =
        decode_hex("0202182013041a8102 000000000000f87f 11e6b45fc0eee33f 9417c1fc5684b1bf 0000");
    assert_eq!(
        decode_effect_blob_json(Vector, &raw, 280),
        Err(E::NonFiniteFloat { index: 0 })
    );
}

#[test]
fn scanning_recovers_the_declared_handles() {
    for (blob, bits, handles) in [
        (FLOATS_4368, 400, FLOAT_HANDLES),
        (OBJECTS_4368, 344, OBJECT_HANDLES),
        (VECTORS_4368, 280, VECTOR_HANDLES),
    ] {
        let raw = decode_hex(blob);
        assert_eq!(scan_element_handles(&raw, bits).unwrap(), Some(handles));
    }
}

#[test]
fn an_empty_array_has_no_handles_to_derive() {
    assert_eq!(scan_element_handles(&[0u8], 8).unwrap(), None);
}

// The same values are rebased from 7/8 to 3/4 for one-shot effects.
#[test]
fn a_rebased_blob_decodes_through_derivation_and_not_through_the_constants() {
    let hex = "0802082039040a400000803f000408200f040a400000a040\
               000608203d040a400000803f000808203b040a4015f9b3ce0000";
    let raw = decode_hex(hex);
    assert_eq!(
        scan_element_handles(&raw, 400).unwrap(),
        Some(EffectHandles::from_base(3))
    );

    let mut reader = BitReader::with_bit_len(&raw, 400).unwrap();
    let blind = decode_effect_floats(&mut reader).unwrap();
    assert_eq!(blind.len(), 4);
    assert!(
        blind
            .iter()
            .all(|e| e.tag_index.is_none() && e.value.is_none())
    );

    let json = decode_effect_blob_json(Float, &raw, 400).unwrap();
    assert_eq!(json, FLOATS_4368_JSON);
}

#[test]
fn a_value_field_of_the_wrong_width_is_rejected() {
    let hex = "0202082039040a2000000000";
    let raw = decode_hex(hex);
    reject(
        &raw,
        96,
        E::UnexpectedPayloadWidth {
            context: "EffectDataFloat value",
            expected: 32,
            found: 16,
        },
    );
}

#[test]
fn a_sub_byte_tail_inside_the_declared_window_is_an_error() {
    let raw = [0u8, 0u8, 0x0Fu8];
    reject(&raw, 20, E::ResidualBits { remaining: 4 });
}

#[test]
fn an_int_packed_member_that_underfills_its_window_is_rejected() {
    // A two-byte tag in a 24-bit window.
    let raw = [
        0x02, 0x02, 0x10, 0x30, 0x39, 0x04, 0x00, 0x12, 0x40, 0x00, 0x00, 0x80, 0x3f, 0x00, 0x00,
    ];
    reject(
        &raw,
        120,
        E::PayloadUnderread {
            declared: 24,
            consumed: 16,
        },
    );
}

#[test]
fn an_array_that_ends_without_its_terminator_is_rejected() {
    let raw = [
        0x04, 0x02, 0x10, 0x20, 0x39, 0x04, 0x12, 0x40, 0x00, 0x00, 0x80, 0x3f, 0x00,
    ];
    reject(
        &raw,
        104,
        E::MissingTerminator {
            context: "EffectDataFloat",
        },
    );
}

#[test]
fn a_non_zero_trailing_terminator_is_rejected() {
    let raw = [
        0x02, 0x02, 0x10, 0x20, 0x39, 0x04, 0x12, 0x40, 0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0xAA,
    ];
    reject(&raw, 120, E::NonZeroTerminator { value: 85 });
}

#[test]
fn an_element_index_that_does_not_ascend_is_rejected() {
    for (first, second, previous) in [("02", "02", 0), ("04", "02", 1)] {
        let hex = format!("04 {first}102039041240 0000803f 00 {second}102039041240 0000a040 00 00");
        reject(
            &decode_hex(&hex),
            208,
            E::NonAscendingIndex { index: 0, previous },
        );
    }
}

#[test]
fn framing_failures_reach_the_caller_as_their_own_variant() {
    for (packed, expected) in [
        (
            &[257][..],
            E::ArrayCountTooLarge {
                count: 257,
                max: 256,
            },
        ),
        (&[1, 4], E::IndexOutOfBounds { index: 3, count: 1 }),
        (
            &[1, 1, 41, 32],
            E::PayloadTooLarge {
                bits: 32,
                remaining: 0,
            },
        ),
    ] {
        let mut bits = BitWriter::new();
        for &v in packed {
            bits.int_packed(v);
        }
        let (data, bit_len) = bits.finish();
        reject(&data, bit_len, expected);
    }
}

#[test]
fn a_standalone_handle_scan_checks_the_whole_array_window() {
    let mut w = BitWriter::new();
    w.int_packed(2);
    for index in [2, 1] {
        w.int_packed(index);
        field(&mut w, 7, BitWriter::new().int_packed(42));
        field(&mut w, 8, BitWriter::new().f32(1.));
        w.int_packed(0);
        let (raw, n) = w.finish();
        let err = scan_element_handles(&raw, n).unwrap_err();
        if index == 2 {
            assert_eq!(
                err,
                E::MissingTerminator {
                    context: "effect array"
                }
            );
            let (raw, n) = w.clone().int_packed(0).bit(false).finish();
            assert!(matches!(
                scan_element_handles(&raw, n),
                Err(EffectBlobError::ResidualBits { remaining: 1 })
            ));
        } else {
            assert_eq!(
                err,
                E::NonAscendingIndex {
                    index: 0,
                    previous: 1
                }
            );
        }
    }
}

#[test]
fn direct_readers_refuse_overwritten_tag_and_value_members() {
    for handle in [7, 8] {
        let mut row = BitWriter::new();
        for v in [4, 7] {
            field(&mut row, handle, BitWriter::new().int_packed(v));
        }
        let (raw, _) = array(1, [(0, row)]).finish();
        let mut r = BitReader::new(&raw);
        assert_eq!(
            decode_effect_objects_at(&mut r, EffectHandles::from_base(7)),
            Err(E::NonAdjacentHandles {
                first: handle,
                second: handle
            })
        );
        assert_eq!(r.bits_remaining(), 24);
    }
}
