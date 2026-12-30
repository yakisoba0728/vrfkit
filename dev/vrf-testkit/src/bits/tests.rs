#![forbid(unsafe_code)]

use super::*;
use crate::add_int_packed;

#[test]
fn custom_writer_only_needs_bit_and_as_bits() {
    struct Writer(BitBuf);
    impl BitWrite for Writer {
        fn bit(&mut self, value: bool) -> &mut Self {
            self.0.push(value);
            self
        }

        fn as_bits(&self) -> &[bool] {
            &self.0
        }
    }

    let mut writer = Writer(Vec::new());
    writer.repeat(true, 3).extend_bits(&[false, true, false]);
    assert_eq!(writer.terminated(), vec![0x57]);

    // Keep the optimized bit vector identical to the bit-at-a-time
    // defaults, including partial last bytes and discarded high bits.
    let all: Vec<_> = (0..=u8::MAX).collect();
    for offset in 0..8 {
        let mut reference = Writer(vec![true; offset]);
        let mut actual = reference.0.clone();
        reference.bytes(&all);
        actual.bytes(&all);
        for width in 0..=64 {
            let value = 0xa54f_91cc_aa13_e567_u64.rotate_left(width);
            reference.bits(value, width);
            actual.bits(value, width);
            assert_eq!(actual, reference.0);
        }
        assert_eq!(pack(&actual[offset..offset + 2048]), all);
    }
}

fn read(bits: &mut &[bool], width: u32) -> u64 {
    let (front, rest) = bits.split_at(width as usize);
    *bits = rest;
    front
        .iter()
        .enumerate()
        .map(|(i, &bit)| u64::from(bit) << i)
        .sum()
}

fn bounded(bits: &mut &[bool], max: u32) -> u32 {
    let mut value = 0u64;
    let mut weight = 1;
    while value + weight < u64::from(max) {
        value += weight * read(bits, 1);
        weight *= 2;
    }
    value as u32
}

#[test]
fn serialize_int_covers_every_legal_prefix_and_preserves_the_next_field() {
    let check = |value, max| {
        let mut out = BitBuf::new();
        out.serialized_int(value, max).u8(0xa7);
        let mut data = out.as_bits();
        assert_eq!(bounded(&mut data, max), value);
        assert_eq!(read(&mut data, 8), 0xa7);
        assert!(data.is_empty());
    };
    for max in 1..=257 {
        for n in 0..max {
            check(n, max);
        }
    }
    for max in [16_384, (1 << 31) + 1, u32::MAX] {
        for n in [0, 1, max / 2, max - 2, max - 1] {
            check(n, max);
        }
    }
}

#[test]
fn packet_sentinel_covers_empty_aligned_and_every_partial_byte() {
    for n in 0..=257 {
        let span: BitBuf = (0..n).map(|i| (i * 7 + 3) % 11 < 6).collect();
        let expected: Vec<_> = span.iter().copied().chain([true]).collect();
        let packet = span.terminated();
        assert_eq!(packet.len(), n / 8 + 1);
        assert_eq!(packet.last().unwrap().leading_zeros(), (7 - n % 8) as u32);
        for (pos, bit) in expected.into_iter().enumerate() {
            assert_eq!(packet[pos / 8] >> (pos % 8) & 1 != 0, bit);
        }
        assert_eq!(span.len(), n);
        let plain = pack(&span);
        let expanded = unpack(&plain);
        assert_eq!(&expanded[..n], &span);
        assert!(expanded[n..].iter().all(|&b| !b));
    }
}

#[test]
fn packed_integers_are_canonical_across_every_byte_offset() {
    for (number, encoded) in [
        (0, &[0][..]),
        (127, &[254]),
        (128, &[1, 2]),
        (300, &[89, 4]),
        (16384, &[1, 1, 2]),
        (1 << 21, &[1, 1, 1, 2]),
        (1 << 28, &[1, 1, 1, 1, 2]),
        (u32::MAX, &[255, 255, 255, 255, 30]),
    ] {
        let mut bytes = vec![];
        add_int_packed(&mut bytes, number);
        assert_eq!(bytes, encoded);
        for offset in 0..8 {
            let mut buf = vec![true; offset];
            buf.int_packed(number).u16(0xdfba);
            let mut raw = &buf[offset..];
            for &byte in encoded {
                assert_eq!(read(&mut raw, 8), u64::from(byte));
            }
            assert_eq!(read(&mut raw, 16), 0xdfba);
            assert!(raw.is_empty());
        }
    }
}

#[test]
fn fstrings_count_utf8_bytes_and_utf16_code_units_including_nul() {
    let text = "a\u{1f31f}";
    let mut b = vec![true, false];
    b.fstring(text).fstring_utf16(text).fstring_utf16("");
    let packed = pack(&b[2..]);
    assert_eq!(
        packed,
        [
            6, 0, 0, 0, b'a', 0xf0, 0x9f, 0x8c, 0x9f, 0, 0xfc, 255, 255, 255, b'a', 0, 0x3c, 0xd8,
            0x1f, 0xdf, 0, 0, 255, 255, 255, 255, 0, 0,
        ]
    );
}

#[test]
fn signed_components_use_the_smallest_common_width() {
    for width in 1..=63 {
        let bound = 1i64 << (width - 1);
        let components = [-bound, 0, bound - 1];
        for scaled in [false, true] {
            let mut b = BitBuf::new();
            b.quantized_vector(components, scaled);
            let mut data = b.as_slice();
            assert_eq!(read(&mut data, 6), u64::from(width));
            assert_eq!(read(&mut data, 1), u64::from(scaled));
            for expected in components {
                let shift = 64 - width;
                let actual = ((read(&mut data, width) << shift) as i64) >> shift;
                assert_eq!(actual, expected);
            }
            assert!(data.is_empty());
        }
    }
}

#[test]
fn floating_point_fallback_preserves_signed_zero_and_raw_nan_payloads() {
    let single = [1.5, -0., f32::from_bits(0x7fc0_0005)];
    let double = [-0., 1. / 3., f64::INFINITY];
    let mut b = BitBuf::new();
    b.vector_f32(single)
        .vector_f64(double)
        .rotator([Some(0), None, Some(0x1234)], 16);
    let mut bits = b.as_slice();
    assert_eq!(read(&mut bits, 7), 0);
    for n in single {
        assert_eq!(read(&mut bits, 32), u64::from(n.to_bits()));
    }
    assert_eq!(read(&mut bits, 7), 64);
    for n in double {
        assert_eq!(read(&mut bits, 64), n.to_bits());
    }
    assert_eq!(read(&mut bits, 17), 1);
    assert_eq!(read(&mut bits, 2), 2);
    assert_eq!(read(&mut bits, 16), 0x1234);
    assert!(bits.is_empty());
}

#[test]
#[should_panic(expected = "outside")]
fn serialize_int_never_aliases_the_exclusive_maximum() {
    BitBuf::new().serialized_int(15, 15);
}

#[test]
#[should_panic]
fn explicit_signed_width_rejects_truncation() {
    BitBuf::new().vector_with_width([4, 0, 0], 3, false);
}
