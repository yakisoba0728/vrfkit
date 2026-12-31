#![forbid(unsafe_code)]

use vrf_base::{BitSpan, Cursor};
use vrf_decode::{
    self as d, DecodeError, DecodeErrorKind, DecodedValue as V, FTextTreeError, FieldType as T,
    OverlayStats, VectorQuantization as Units, decode_field,
};
use vrf_records::FieldValue;
use vrf_testkit::{BitBuf, BitWrite};

fn decoded(ty: T, bits: &BitBuf) -> Result<V, DecodeError> {
    let (data, n) = bits.finish();
    let result = decode_field(ty, &data, n);
    let mut unaligned = vec![true; 3];
    unaligned.extend(bits);
    unaligned.extend([true; 6]);
    let (bytes, _) = unaligned.finish();
    let span = BitSpan::new(&bytes, 3, n.into()).unwrap();
    assert_eq!(d::decode_span(ty, span), result);
    assert_eq!(
        d::validate_field_reader(ty, span.cursor()),
        result.clone().map(drop)
    );
    result
}

#[test]
fn validation_agrees_with_decoding_at_fixed_width_boundaries() {
    for &(ty, width) in &[
        (T::Bool, 1),
        (T::Byte, 8),
        (T::EnumByte, 8),
        (T::EnumRemainingBits, 32),
        (T::Int32, 32),
        (T::UInt32, 32),
        (T::Float, 32),
        (T::Int64, 64),
        (T::UInt64, 64),
        (T::Double, 64),
        (T::Guid, 128),
        (T::VectorFloat, 96),
        (T::VectorDouble, 192),
        (T::VectorNetQuantizeNormal, 48),
        (T::Transform, 320),
    ] {
        for n in [0, 1, width - 1, width, width + 1] {
            for byte in [0, 0xff, 0x55] {
                let data = [byte; 42];
                let mut reader = Cursor::with_bit_len(&data, n + 5).unwrap();
                reader.skip_bits(5).unwrap();
                let decoded = d::decode_span(ty, reader.remaining_span()).map(drop);
                assert_eq!(d::validate_field_reader(ty, reader), decoded, "{ty:?} {n}");
            }
        }
    }
}

#[test]
fn enums_words_strings_and_objects_consume_their_whole_window() {
    for n in 0..=40 {
        let data = vec![true; n];
        assert_eq!(decoded(T::Byte, &data).is_ok(), (1..=8).contains(&n));
        assert_eq!(decoded(T::EnumRemainingBits, &data).is_ok(), n <= 32);
    }
    assert_eq!(
        decoded(T::UInt32, &vec![true; 32]),
        Ok(V::I64(u32::MAX.into()))
    );
    assert_eq!(decoded(T::Int64, &vec![true; 64]), Ok(V::I64(-1)));
    assert!(matches!(
        decoded(T::UInt64, &vec![true; 64]),
        Err(DecodeError::UnsignedOverflow { .. })
    ));
    let mut raw = BitBuf::new();
    raw.bit(false).fstring("prefix").i32(1);
    assert_eq!(decoded(T::FName, &raw), Ok(V::Str("prefix_0".into())));
    assert_eq!(
        decoded(T::FName, BitBuf::new().bit(true).int_packed(234)),
        Ok(V::Str("234".into()))
    );
    assert_eq!(
        decoded(T::FName, BitBuf::new().bit(false).fstring("a").i32(-1)),
        Err(DecodeError::InvalidFNameNumber { number: -1 })
    );
    for ty in [T::ObjectNetGuid, T::GameplayTag] {
        assert_eq!(
            decoded(ty, BitBuf::new().int_packed(u32::MAX)),
            Ok(V::I64(u32::MAX.into()))
        );
    }
    let mut byte_array = BitBuf::new();
    byte_array.int_packed(3).bytes(&[1, 0xab, 0xcf]);
    assert_eq!(
        decoded(T::ByteArray { max_bytes: 3 }, &byte_array),
        Ok(V::Str("01abcf".into()))
    );
    assert_eq!(
        decoded(T::ByteArray { max_bytes: 2 }, &byte_array),
        Err(DecodeError::ByteArrayLengthCapExceeded {
            declared: 3,
            max: 2
        })
    );
    assert_eq!(
        decoded(
            T::UniqueNetIdRepl,
            BitBuf::new().u8(5).fstring("a").fstring_utf16("b\t\"")
        ),
        Ok(V::Str(r#"{"prefix":5,"type":"a","id":"b\t\""}"#.into()))
    );
}

#[test]
fn text_tree_retains_duplicates_unsigned_bits_and_exact_json() {
    let mut table = BitBuf::new();
    table
        .u32(21)
        .u8(11)
        .bit(false)
        .fstring_utf16("Test")
        .i32(1)
        .fstring("k\n");
    assert_eq!(decoded(T::FText, &table), Ok(V::Str("k\n".into())));
    let mut format = BitBuf::new();
    format
        .u32(0)
        .u8(3)
        .extend_bits(&table)
        .i32(2)
        .fstring("x")
        .u8(0)
        .u64(u64::MAX)
        .fstring("x")
        .u8(4)
        .u32(0)
        .u8(255)
        .i32(0);
    assert_eq!(
        decoded(T::FText, &format),
        Err(DecodeError::UnsupportedTextHistory { history_type: 3 })
    );
    let expected = r#"{"flags":0,"history":3,"kind":"format","source":{"flags":21,"history":11,"kind":"string_table","table":{"name":"Test","number":1},"key":"k\n"},"arguments":[{"name":"x","tag":0,"value":{"bits_u64":"18446744073709551615"}},{"name":"x","tag":4,"value":{"flags":0,"history":255,"kind":"empty"}}]}"#;
    assert_eq!(decoded(T::FTextTree, &format), Ok(V::Str(expected.into())));
    for n in 0..format.len() {
        assert!(decoded(T::FTextTree, &format[..n].to_vec()).is_err());
    }
    let mut number = BitBuf::new();
    number
        .u32(3)
        .u8(4)
        .u8(3)
        .f64(-0.)
        .u32(1)
        .u32(1)
        .u32(0)
        .u8(255)
        .i32(0)
        .i32(2)
        .i32(1)
        .i32(5)
        .fstring("en");
    let V::Str(s) = decoded(T::FTextTree, &number).unwrap() else {
        panic!()
    };
    assert!(s.contains(r#""double":-0"#));
    assert!(s.contains(r#""rounding_mode":-1"#));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&s).unwrap()["culture"],
        "en"
    );
}

#[test]
fn text_limits_are_applied_during_validation_and_key_only_reads() {
    let mut nested = BitBuf::new();
    for _ in 0..16 {
        nested.u32(0).u8(3);
    }
    let mut nodes = BitBuf::new();
    nodes.u32(0).u8(3).u32(0).u8(255).u32(0).i32(128);
    for _ in 0..128 {
        nodes.i32(0).u8(4).u32(0).u8(255).u32(0);
    }
    for ty in [T::FText, T::FTextTree] {
        let error = |v: &BitBuf| match decoded(ty, v).unwrap_err() {
            DecodeError::FTextTree(e) => e,
            _ => panic!(),
        };
        assert_eq!(error(&nested), FTextTreeError::DepthLimit { limit: 16 });
        assert_eq!(error(&nodes), FTextTreeError::NodeLimit { limit: 256 });
        assert_eq!(
            error(BitBuf::new().u32(0).u8(4).u8(3).f64(f64::INFINITY)),
            FTextTreeError::NonFiniteNumber
        );
        assert_eq!(
            error(BitBuf::new().u32(0).u8(11).bit(false).i32(1).u8(2)),
            FTextTreeError::MissingStringTerminator
        );
        assert_eq!(
            error(BitBuf::new().u32(0).u8(11).bit(false).i32(-40000)),
            FTextTreeError::StringTooLong {
                bytes: 80000,
                max_bytes: 65536
            }
        );
    }
}

#[test]
fn stationary_movement_requires_absent_axes_and_exact_velocity_header() {
    let ty = T::StationaryRepMovement {
        location: Units::RoundWholeNumber,
    };
    let mut bits = BitBuf::new();
    bits.bits(0, 4)
        .quantized_vector([1, -2, 3], true)
        .rotator([None; 3], 16)
        .vector_with_width([0; 3], 1, true);
    let expected = r#"{"linear_velocity":{"x":0,"y":0,"z":0},"angular_velocity":null,"location":{"x":1,"y":-2,"z":3},"rotation":{"pitch":0,"yaw":0,"roll":0},"simulated_physics_sleep":false,"rep_physics":false,"server_frame":null,"server_physics_handle":null}"#;
    assert_eq!(decoded(ty, &bits), Ok(V::Str(expected.into())));
    for position in (0..4).chain(bits.len() - 13..bits.len()) {
        let mut invalid = bits.clone();
        invalid[position] = !invalid[position];
        assert!(decoded(ty, &invalid).is_err());
    }
    let mut moving = BitBuf::new();
    moving
        .bits(15, 4)
        .quantized_vector([101, 200, -500], true)
        .rotator([Some(128), None, None], 8)
        .quantized_vector([1, 2, -1], false)
        .quantized_vector([-1, 0, 1], true)
        .int_packed(42)
        .int_packed(0);
    let motion = moving;
    let moving = T::RepMovement {
        location: Units::RoundTwoDecimals,
        rotation: d::RotatorQuantization::ByteComponents,
    };
    let V::Str(raw) = decoded(moving, &motion).unwrap() else {
        panic!()
    };
    let json: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(json["location"]["x"], 1.01);
    assert_eq!(json["rotation"]["pitch"], 180);
    assert_eq!(json["server_frame"], 42);
    assert_eq!(json["server_physics_handle"], 0);
    let s = d::FVector {
        x: -0.,
        y: 1.25,
        z: 1.,
    };
    assert_eq!(format!("{s:+.3}"), "(-0,+1.250,1)");
    assert_eq!(
        decoded(T::VectorNetQuantize { scale: 0 }, &vec![]),
        Err(DecodeError::InvalidQuantizationScale { scale: 0 })
    );
    assert!(matches!(
        decoded(moving, &vec![]),
        Err(DecodeError::BitIo(_))
    ));
}

#[test]
fn overlay_tallies_omissions_failures_and_zero_bit_enum_separately() {
    use vrf_data::overlay::{Origin, Resolution};
    let mut stats = OverlayStats::default();
    let mut apply = |ty, bits| {
        d::apply_overlay_resolved(
            Resolution {
                entry: Some((ty, Origin::Name)),
                ..Resolution::default()
            },
            "G",
            Some("Flag"),
            Some(&[1]),
            bits,
            &mut stats,
        )
    };
    assert_eq!(apply(T::Raw, 8), None);
    assert_eq!(apply(T::EnumRemainingBits, 0), Some(FieldValue::I64(0)));
    assert_eq!(apply(T::Bool, 1), Some(FieldValue::Bool(true)));
    assert_eq!(apply(T::Bool, 2), Some(FieldValue::None));
    assert_eq!(apply(T::Float, 0), Some(FieldValue::None));
    assert_eq!(apply(T::Int32, 8), Some(FieldValue::None));
    assert_eq!(
        (stats.decoded_ok, stats.decoded_err, stats.raw_or_skip),
        (2, 3, 1)
    );
    let kinds: Vec<_> = stats
        .error_report
        .top_n(3)
        .into_iter()
        .map(|r| r.error_kind)
        .collect();
    assert_eq!(
        kinds,
        [
            DecodeErrorKind::Residual,
            DecodeErrorKind::ZeroBits,
            DecodeErrorKind::Eof
        ]
    );
    let mut more = d::OverlayErrorReport::default();
    for i in 1..=d::MAX_OVERLAY_ERROR_BUCKETS {
        more.record("Z", "z", T::Bool, i as u32, DecodeErrorKind::Residual);
    }
    more.record("Z", "z", T::Bool, 4096, DecodeErrorKind::Residual);
    stats.error_report.merge_from(&more);
    assert_eq!(stats.error_report.overflow_errors(), 3);
    assert_eq!(stats.error_report.top_n(1)[0].bit_count, 4096);
    assert_eq!(stats.error_report.total_errors(), 4100);
}

#[test]
fn cnc_widths_and_exact_single_calls() {
    for slots in [1, 2, 12, 37, u32::MAX] {
        let mut bits = BitBuf::new();
        bits.bits(7, 3)
            .serialized_int(slots - 1, slots.max(2))
            .int_packed(4)
            .bits(15, 4);
        let (bytes, n) = bits.finish();
        let mut input = Cursor::with_bit_len(&bytes, n.into()).unwrap();
        input.skip_bits(3).unwrap();
        let calls = d::cnc::decode_cnc_reader(input.clone(), slots).unwrap();
        assert_eq!(calls[0].payload_offset, n as u64 - 7);
        let (h, mut body) = d::cnc::decode_single(input, slots).unwrap();
        assert_eq!(h, slots - 1);
        assert_eq!(body.read_bits(4), Ok(15));
    }
}
