//! Synthetic sibling shapes are controls only. Declaration exports are
//! insufficient to register either body on the eight dormant receivers.

use super::*;

const AUDIO: u32 = 3_670_618_462;
const BREAK: u32 = 814_547_396;
const RANDOM: u32 = 1_312_762_680;

fn candidate(receiver: &str, method: &str, crc: u32) -> (NetGuidCache, FieldRecord, BitWriter) {
    let mut cache = NetGuidCache::new();
    group_sized(&mut cache, 1, receiver, 1, [(0, method, crc)]);
    let mut body = BitWriter::new();
    let mut row = if method == "PlayAmbientAudio" {
        assert_eq!(crc, AUDIO);
        let path = receiver.strip_suffix("_ClassNetCache").unwrap().to_owned() + ":" + method;
        group_sized(&mut cache, 2, &path, 2, [(0, "RandomInt", RANDOM)]);
        body.bit(false)
            .int_packed(1)
            .int_packed(32)
            .i32(-17)
            .int_packed(0);
        field(
            receiver,
            0,
            "PlayAmbientAudio.RandomInt",
            RANDOM,
            &(-17_i32).to_le_bytes(),
        )
    } else {
        assert_eq!((method, crc), ("Break", BREAK));
        let mut marker = field(receiver, 0, method, 0, &[]);
        marker.compatible_checksum = None;
        marker.raw_bits = None;
        marker
    };
    row.object_net_guid = None;
    (cache, row, body)
}

#[test]
fn exported_dormant_receivers_have_no_body_authority() {
    let mut receivers = BTreeSet::new();
    let mut audio = 0;
    for [path, name, crc, mask] in table::rows(include_str!("dormant.tsv")) {
        assert!(receivers.insert(path));
        let (cache, row, bits) = candidate(path, name, table::number(crc));
        let (raw, width) = bits.finish();
        audio += usize::from(name == "PlayAmbientAudio");
        assert_eq!(width, if name == "PlayAmbientAudio" { 57 } else { 0 });
        let declarations = Coverage::parse(mask);
        for version in table::VERSIONS {
            let decoder = Decoder::for_version(version).unwrap();
            for scope in [Scope::Main, Scope::Checkpoint] {
                assert!(decoder.method_bindings(path, 0, scope).next().is_none());
                if declarations.contains(decoder, scope) {
                    let source = std::slice::from_ref(&row);
                    assert_eq!(
                        decoder.method_call(PacketSchema(&cache), scope, source, &raw, width),
                        Err(Error::Declaration)
                    );
                }
            }
        }
    }
    assert_eq!((receivers.len(), audio), (8, 7));
}

#[test]
fn same_crc_siblings_require_their_exact_argument_and_boundary() {
    let d = Decoder::for_version("13.11").unwrap();
    for (name, body, crc) in [
        ("PlayAmbientAudio", Body::Parameters, AUDIO),
        ("Break", Body::ZeroBits, BREAK),
    ] {
        let path = registry::all()
            .find(|m| {
                m.name == name
                    && m.body == body
                    && m.compatible_checksum == crc
                    && m.coverage.contains(d, Scope::Main)
            })
            .unwrap()
            .receiver;
        let (mut cache, row, bits) = candidate(path, name, crc);
        let source = std::slice::from_ref(&row);
        let read = |cache: &NetGuidCache, rows: &[FieldRecord], bits: &BitWriter| {
            let (raw, width) = bits.finish();
            d.method_call(PacketSchema(cache), Scope::Main, rows, &raw, width)
        };
        let call = read(&cache, source, &bits).unwrap();
        assert!(read(&cache, &[], &bits).is_err());
        assert!(read(&cache, source, BitWriter::new().bit(false).int_packed(0)).is_err());
        let mut extra = bits.clone();
        assert!(read(&cache, source, extra.bit(false)).is_err());
        if crc == AUDIO {
            let arg = call.argument(0).unwrap();
            assert_eq!(
                (arg.name, arg.bit_offset, arg.bit_count),
                ("RandomInt", 17, 32)
            );
            assert_eq!(arg.value, ParameterValue::Scalar(Value::I32(-17)));
            for (index, width) in [(2, 32), (1, 31), (1, 33)] {
                let mut bad = BitWriter::new();
                bad.bit(false)
                    .int_packed(index)
                    .int_packed(width)
                    .bits(0, width)
                    .int_packed(0);
                assert!(read(&cache, source, &bad).is_err());
            }
            set_field(&mut cache, 2, 0, "RandomInt", RANDOM ^ 1);
        } else {
            assert!(call.arguments.is_empty());
            set_field(&mut cache, 1, 0, "Break", 750_346_809);
        }
        assert!(read(&cache, source, &bits).is_err());
    }
}
