#![forbid(unsafe_code)]

use vrf_base::{BitCount, BitSpan, ByteCount, ByteLimit, Cursor, Fault};
use vrf_testkit::{BitBuf, BitWrite, pack};

#[test]
fn failed_window_operations_leave_the_cursor_at_the_last_good_bit() {
    let data = [0xff; 10];
    assert!(BitSpan::new(&data, u64::MAX, 1).is_err());
    assert!(BitSpan::new(&data, 3, u64::MAX).is_err());
    assert_eq!(ByteCount(u64::MAX).bits(), None);
    assert_eq!(BitCount(u64::MAX).bytes().0, 1 << 61);
    assert_eq!(ByteLimit(usize::MAX).checked_add(usize::MAX, 1), None);

    for start in 0..8 {
        for bits in 0..=64 {
            let view = BitSpan::new(&data, start, bits).unwrap();
            let mut cursor = view.cursor();
            for count in [65, u32::MAX] {
                assert_eq!(
                    cursor.read_bits(count),
                    Err(Fault::InvalidReadWidth { count })
                );
                assert_eq!(
                    cursor.read_rotator(count),
                    Err(Fault::InvalidRotatorWidth { width: count })
                );
            }
            assert!(cursor.read_uint(0).is_err());
            assert!(cursor.read_bytes(usize::MAX).is_err());
            assert!(cursor.skip_bits(u64::MAX).is_err());
            assert!(cursor.take(bits + 1).is_err());
            assert!(cursor.sub_reader(u64::MAX).is_err());
            assert_eq!(cursor.bit_pos(), 0);
            assert_eq!(
                cursor.read_signed_bits(bits as u32),
                Ok(-i64::from(bits != 0))
            );
            assert!(cursor.at_end());
            assert!(matches!(cursor.read_bit(), Err(Fault::Eof { .. })));
            assert_eq!(cursor.take(0).unwrap().start_bit(), start + bits);
        }
    }
}

#[test]
fn packed_values_cannot_use_padding_or_a_sixth_byte() {
    for offset in 0..8 {
        for value in [0, 127, 128, 16_383, 16_384, 1 << 21, 1 << 28, u32::MAX] {
            let mut bits = vec![true; offset];
            bits.int_packed(value);
            let width = (bits.len() - offset) as u64;
            let bytes = pack(bits.u8(0));
            for end in 0..=width {
                let mut input = BitSpan::new(&bytes, offset as u64, end).unwrap().cursor();
                let result = input.packed();
                if end == width {
                    assert_eq!(result, Ok(value));
                } else {
                    assert!(matches!(result, Err(Fault::Eof { .. })));
                }
                assert_eq!(input.remaining(), end % 8);
            }
        }
        for fifth in 0..=u8::MAX {
            let bytes = pack(vec![false; offset].bytes(&[1; 4]).u8(fifth).u8(0xa5));
            let mut input = BitSpan::new(&bytes, offset as u64, 48).unwrap().cursor();
            let expected = match fifth {
                x if x & 1 != 0 => Err(Fault::MalformedIntPacked { position: 0 }),
                32.. => Err(Fault::IntPackedOverflow { position: 0 }),
                n => Ok(u32::from(n / 2) << 28),
            };
            assert_eq!(input.packed(), expected, "offset={offset}, fifth={fifth}");
            assert_eq!(input.read_u8(), Ok(0xa5));
        }
    }
    assert_eq!(Cursor::new(&[1, 0]).read_minimal_int_packed(), Ok(None));
}

#[test]
fn string_limits_are_checked_in_bytes_before_reading_the_body() {
    for offset in 0..8 {
        for length in [i32::MIN, i32::MAX, -9, 17, -1, 2] {
            let bytes = pack(vec![true; offset].i32(length).u8(0x42));
            let mut input = Cursor::new(&bytes);
            input.skip_bits(offset as u64).unwrap();
            let mut check = input.clone();
            let fault = Fault::InvalidLength {
                position: offset as u64,
                length: length.into(),
            };
            assert_eq!(input.read_fstring(16), Err(fault.clone()));
            assert_eq!(check.validate_fstring(16), Err(fault));
            assert_eq!(input.bit_pos(), check.bit_pos());
            assert_eq!(input.read_u8(), Ok(0x42));
        }
        let bytes = pack(vec![true; offset].i32(-8).bytes(&[0; 16]));
        let mut exact = BitSpan::new(&bytes, offset as u64, 160).unwrap().cursor();
        assert!(exact.clone().validate_fstring(15).is_err());
        assert_eq!(exact.read_terminated_fstring(16).unwrap().len(), 7);
        assert!(exact.at_end());
    }
}

#[test]
fn orphan_surrogates_consume_exactly_the_declared_utf16_body() {
    // Every high and low surrogate in isolation, on and off byte boundaries.
    for offset in [0, 5] {
        for unit in 0xd800..=0xdfff {
            let bytes = pack(vec![true; offset].i32(-2).u16(unit).u16(0).u8(0x5a));
            let mut input = BitSpan::new(&bytes, offset as u64, 72).unwrap().cursor();
            let mut check = input.clone();
            let fault = Fault::InvalidString { position: 0 };
            assert_eq!(input.read_terminated_fstring(4), Err(fault.clone()));
            assert_eq!(check.validate_terminated_fstring(4), Err(fault));
            assert_eq!(input.read_u8(), Ok(0x5a));
            assert_eq!(check.read_u8(), Ok(0x5a));
        }
        for (hi, lo, ch) in [
            (0xd800, 0xdc00, "\u{10000}"),
            (0xdbff, 0xdfff, "\u{10ffff}"),
        ] {
            let bytes = pack(vec![true; offset].i32(-3).u16(hi).u16(lo).u16(0));
            let mut input = BitSpan::new(&bytes, offset as u64, 80).unwrap().cursor();
            assert_eq!(input.read_terminated_fstring(6).unwrap(), ch);
        }
    }
}

#[test]
fn streaming_validation_carries_split_utf8_sequences() {
    for head in 253..=256 {
        for valid in [false, true] {
            let mut tail = *b"\xf0\x90\x80\x80\0";
            if !valid {
                tail[3] = 0xff;
            }
            let mut bits = BitBuf::new();
            bits.bit(true)
                .i32(head + 5)
                .bytes(&vec![b'x'; head as usize])
                .bytes(&tail);
            let bytes = pack(&bits);
            let mut input = BitSpan::new(&bytes, 1, bits.len() as u64 - 1)
                .unwrap()
                .cursor();
            let mut check = input.clone();
            let decoded = input.read_fstring(300);
            assert_eq!(decoded.is_ok(), valid);
            assert_eq!(check.validate_fstring(300), decoded.map(drop));
            assert!(input.at_end() && check.at_end());
        }
    }
}
