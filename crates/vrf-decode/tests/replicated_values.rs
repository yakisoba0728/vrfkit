use vrf_bitio::BitReader;
use vrf_decode::replicated::{
    Error,
    value::{self, Kind, Name, Value},
};
use vrf_testkit::{BitWrite, BitWriter};

fn read(w: &BitWriter, kind: Kind) -> Result<Value, Error> {
    let (bytes, bits) = w.finish();
    value::decode(&bytes, bits, kind)
}

#[test]
fn quantization_uses_both_the_live_scale_and_the_packed_flag() {
    for scale in [1, 10, 100] {
        for scaled in [false, true] {
            let mut w = BitWriter::new();
            w.bits(5, 6).bit(scaled).bits(25, 5).bits(0, 5).bits(10, 5);
            let divisor = if scaled { f64::from(scale) } else { 1. };
            let Ok(Value::Vector(v)) = read(&w, Kind::Quantized(scale)) else {
                panic!("packed vector")
            };
            assert_eq!(v.to_array(), [-7. / divisor, 0., 10. / divisor]);
            assert!(read(w.bit(false), Kind::Quantized(scale)).is_err());
        }
    }
    let mut w = BitWriter::new();
    w.bits(0, 7).f32(3.).f32(2.).f32(-1.);
    assert!(matches!(read(&w, Kind::Quantized(100)), Ok(Value::Vector(v)) if v.z == -1.));
    assert_eq!(read(&w, Kind::Quantized(2)), Err(Error::Scope));
    w.clear();
    w.bits(64, 7)
        .bits(1_f64.to_bits(), 64)
        .bits(f64::NAN.to_bits(), 64)
        .bits(0, 64);
    assert_eq!(read(&w, Kind::Quantized(1)), Err(Error::Value));
}

#[test]
fn attribute_paths_require_one_unnumbered_segment_and_static_owner() {
    let path = |count: i32, name: &str, number, owner| {
        let mut w = BitWriter::new();
        w.i32(count)
            .bit(false)
            .fstring(name)
            .i32(number)
            .int_packed(owner);
        w
    };
    let mut valid = path(1, "Health", 0, 201);
    assert_eq!(
        read(&valid, Kind::AttributePath),
        Ok(Value::AttributePath {
            name: "Health".into(),
            owner_net_guid: 201
        })
    );
    for invalid in [
        path(2, "Health", 0, 201),
        path(1, "", 0, 201),
        path(1, "Health", -1, 201),
        path(1, "Health", 1, 201),
        path(1, "Health", 0, 202),
        path(1, "Health", 0, 0),
        valid.bit(false).clone(),
    ] {
        assert!(read(&invalid, Kind::AttributePath).is_err());
    }
}

#[test]
fn wire_identity_does_not_depend_on_a_display_string() {
    let mut w = BitWriter::new();
    w.bit(true).int_packed(200);
    assert_eq!(read(&w, Kind::Name), Ok(Value::Name(Name::Index(200))));
    w.clear();
    w.bit(false).fstring("200").i32(0);
    assert_eq!(
        read(&w, Kind::Name),
        Ok(Value::Name(Name::Inline {
            text: "200".into(),
            number: 0
        }))
    );
    w.clear();
    w.bit(false).fstring("sky").i32(2);
    assert_eq!(
        read(&w, Kind::Name),
        Ok(Value::Name(Name::Inline {
            text: "sky".into(),
            number: 2
        }))
    );
    w.clear();
    w.bit(false).fstring("sky").i32(-1);
    assert_eq!(read(&w, Kind::Name), Err(Error::Value));
}

#[test]
fn names_and_strings_require_exact_bounded_terminated_bodies() {
    for w in [
        BitWriter::new().i32(2).bytes(b"ab").clone(),
        BitWriter::new().i32(4).bytes(b"a\0b\0").clone(),
        BitWriter::new().i32(-2).u16(65).u16(4).clone(),
        BitWriter::new().i32(65_537).clone(),
        BitWriter::new().i32(i32::MIN).clone(),
    ] {
        assert!(read(&w, Kind::String).is_err());
        let mut n = BitWriter::new();
        n.bit(false).extend_bits(&w).i32(0);
        assert!(read(&n, Kind::Name).is_err());
    }
    let mut wide = BitWriter::new();
    wide.i32(-2).u16(65).u16(0);
    assert_eq!(read(&wide, Kind::String), Ok(Value::String("A".into())));
    assert!(read(wide.bit(false), Kind::String).is_err());
    assert!(read(BitWriter::new().bit(true).u8(3).u8(0), Kind::Name).is_err());
}

#[test]
fn widths_and_integer_conventions_are_explicit() {
    assert_eq!(value::decode(&[1], 1, Kind::Flag), Ok(Value::Flag(true)));
    assert_eq!(value::decode(&[7], 3, Kind::Code(3)), Ok(Value::Code(7)));
    for width in [0, 2, 4, 9, 32] {
        assert!(value::decode(&[7], 3, Kind::Code(width)).is_err());
    }
    for raw in [&[0x87][..], &[7, 0], &[]] {
        assert!(value::decode(raw, 3, Kind::Code(3)).is_err());
    }
    assert_eq!(value::decode(&[255; 4], 32, Kind::I32), Ok(Value::I32(-1)));
    assert_eq!(
        value::decode(&[255; 4], 32, Kind::U32),
        Ok(Value::U32(u32::MAX))
    );
    assert_eq!(value::decode(&[255; 8], 64, Kind::I64), Ok(Value::I64(-1)));
    assert_eq!(
        value::decode(&[255; 8], 64, Kind::U64),
        Ok(Value::U64(u64::MAX))
    );
    for n in [0, 1, 128, 65537, u32::MAX] {
        let mut w = BitWriter::new();
        w.int_packed(n);
        assert_eq!(read(&w, Kind::NetGuid), Ok(Value::NetGuid(n)));
        assert_eq!(read(&w, Kind::Packed), Ok(Value::Packed(n)));
        assert!(read(w.bit(false), Kind::Packed).is_err());
    }
    assert!(value::decode(&[1, 0], 16, Kind::NetGuid).is_err());
}

#[test]
fn separate_tagged_strings_words_and_sensitive_envelopes() {
    let mut tag = BitWriter::new();
    tag.bit(true).fstring("sky");
    assert_eq!(
        read(&tag, Kind::TaggedString),
        Ok(Value::String("sky".into()))
    );
    tag[0] = false;
    assert!(read(&tag, Kind::TaggedString).is_err());
    assert_eq!(
        value::decode(&[255; 4], 32, Kind::Word),
        Ok(Value::Word([255; 4]))
    );
    assert_eq!(
        value::decode(&[0; 41], 328, Kind::Subject),
        Err(Error::Value)
    );
    assert_eq!(
        value::decode(&[0; 51], 408, Kind::UniqueSubject),
        Err(Error::Value)
    );
}

#[test]
fn scalar_windows_stay_finite_and_unaligned() {
    let mut w = BitWriter::new();
    w.bits(5, 3).f32(-1.5).bits(6, 3);
    let (bytes, bits) = w.finish();
    let mut r = BitReader::with_bit_len(&bytes, bits.into()).unwrap();
    assert_eq!(r.read_bits(3).unwrap(), 5);
    assert_eq!(
        value::read(r.sub_reader(32).unwrap(), Kind::F32),
        Ok(Value::F32(-1.5))
    );
    assert_eq!(r.read_bits(3).unwrap(), 6);
    assert!(value::decode(&f32::INFINITY.to_le_bytes(), 32, Kind::F32).is_err());
    for x in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(value::decode(&x.to_le_bytes(), 64, Kind::F64).is_err());
        let mut p = [0u8; 24];
        p[8..16].copy_from_slice(&x.to_le_bytes());
        for kind in [Kind::Vector, Kind::Triple] {
            assert_eq!(value::decode(&p, 192, kind), Err(Error::Value));
        }
    }
    let mut rot = BitWriter::new();
    rot.bit(false).bit(true).u16(16_384).bit(false);
    let Value::Rotation(r) = read(&rot, Kind::Rotation).unwrap() else {
        panic!()
    };
    assert_eq!([r.pitch, r.yaw, r.roll], [0.0, 90.0, 0.0]);
    assert!(read(rot.bit(false), Kind::Rotation).is_err());
    let Value::Normal(n) = value::decode(&[0, 128, 255, 255, 0, 128], 48, Kind::Normal).unwrap()
    else {
        panic!()
    };
    assert_eq!(n.to_array(), [0.0, 1.0, 0.0]);
}
