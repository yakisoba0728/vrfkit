#![forbid(unsafe_code)]

use vrf_base::{BitSpan, Cursor, Fault};

fn source() -> Vec<u8> {
    (1u8..=83)
        .map(|x| x.wrapping_mul(193).rotate_left(3))
        .collect()
}

fn bit(data: &[u8], pos: usize) -> bool {
    data[pos / 8] & (1 << (pos % 8)) != 0
}

#[test]
fn every_offset_width_and_truncation_matches_individual_bits() {
    let data = source();
    for end in 0..=20 {
        let bytes = &data[..end];
        for start in 0..=end * 8 {
            let len = end * 8 - start;
            let mut expected = 0;
            for width in 0..=64u32 {
                let span = BitSpan::new(bytes, start as u64, len as u64).unwrap();
                let mut r = Cursor::new(span);
                if width as usize <= len {
                    if width != 0 && bit(bytes, start + width as usize - 1) {
                        expected |= 1u64 << (width - 1);
                    }
                    let sign = if width == 0 { 0 } else { 1u64 << (width - 1) };
                    let signed = (expected ^ sign).wrapping_sub(sign) as i64;
                    assert_eq!(span.cursor().read_signed_bits(width), Ok(signed));
                    assert_eq!(r.read_bits(width), Ok(expected));
                    assert_eq!(r.bit_pos(), u64::from(width));
                } else {
                    assert_eq!(
                        r.read_bits(width),
                        Err(Fault::Eof {
                            position: 0,
                            length: len as u64,
                            requested: u64::from(width)
                        })
                    );
                    assert_eq!(r.bit_pos(), 0);
                }
            }
        }
    }
}

#[test]
fn copy_and_compare_cover_every_tail_and_preserve_guards() {
    let data = source();
    for start in 0..16 {
        for length in 0..=data.len() * 8 - start {
            let expected = super::pack((start..start + length).map(|pos| bit(&data, pos)));
            let span = BitSpan::new(&data, start as u64, length as u64).unwrap();
            let mut cursor = span.cursor();
            assert_eq!(span.to_vec(), expected);
            assert!(cursor.matches_remaining(&expected, length as u64));
            let mut buf = vec![0xab; expected.len() + 1];
            cursor.copy_bits_to(&mut buf, length as u64).unwrap();
            assert_eq!(buf.pop(), Some(0xab));
            assert_eq!(buf, expected);
            assert!(cursor.at_end());
            if let Some(last) = buf.last_mut() {
                *last ^= 128;
                assert!(!span.matches(&buf));
            }
            buf.push(0);
            assert!(!span.matches(&buf));
        }
    }
}

#[test]
fn nested_windows_keep_local_positions_and_absolute_bounds() {
    let data = source();
    let mut cursor = Cursor::new(&data);
    cursor.skip_bits(5).unwrap();
    let slice = cursor.take(133).unwrap();
    assert_eq!(cursor.bit_pos(), 138);
    assert_eq!(slice.start_bit(), 5);
    let mut child = slice.slice(7, 60).unwrap().cursor();
    child.align_byte().unwrap();
    assert_eq!(child.bit_pos(), 4);
    assert_eq!(child.take(0).unwrap().start_bit(), 16);
    assert_eq!(child.take(8).unwrap().as_bytes(), Some(&data[2..3]));
    assert!(matches!(
        child.take(49),
        Err(Fault::Eof {
            position: 12,
            length: 60,
            requested: 49
        })
    ));
    assert_eq!(child.remaining(), 48);
    child.skip_remaining();
    assert!(child.at_end());
    assert_eq!(slice.as_bytes(), None);
    let mut short = slice.slice(0, 2).unwrap().cursor();
    assert!(short.align_byte().is_err());
    assert_eq!(short.position(), 0);
    for (offset, size) in [(u64::MAX, 1), (1, u64::MAX), (134, 0), (133, 1)] {
        assert!(slice.slice(offset, size).is_err());
    }
    assert!(BitSpan::new(&[], u64::MAX, 1).is_err());
    assert!(slice.slice(133, 0).unwrap().is_empty());
}

#[test]
fn parameter_errors_precede_eof_and_leave_state_intact() {
    let mut r = Cursor::new(&[]);
    for count in [65, 128, u32::MAX] {
        assert_eq!(r.read_bits(count), Err(Fault::InvalidReadWidth { count }));
    }
    assert_eq!(
        r.read_uint(0),
        Err(Fault::InvalidSerializedIntMax { max: 0 })
    );
    assert_eq!(
        r.read_rotator(32),
        Err(Fault::InvalidRotatorWidth { width: 32 })
    );
    assert_eq!(
        r.read_packed_vector(0),
        Err(Fault::InvalidVectorScale { scale: 0 })
    );
    assert_eq!(
        r.copy_bits_to(&mut [1], 9),
        Err(Fault::InvalidBitLength {
            requested: 9,
            available: 8
        })
    );
    assert!(r.read_bytes(usize::MAX).is_err());
    assert_eq!(r.read_uint(1), Ok(0));
    assert_eq!(r.bit_pos(), 0);
}

#[test]
fn byte_and_word_reads_respect_logical_and_physical_tails() {
    let sample = [0x87, 0x65, 0x43, 0x21, 0xab];
    for offset in 0usize..8 {
        for len in 0..=32 {
            for bytes in [&sample[..(offset + len).div_ceil(8)], sample.as_slice()] {
                let span = BitSpan::new(bytes, offset as u64, len as u64).unwrap();
                for width in [8, 32] {
                    let mut reader = span.cursor();
                    let result = if width == 8 {
                        reader.read_u8().map(u64::from)
                    } else {
                        reader.read_u32().map(u64::from)
                    };
                    let mut scalar = span.cursor();
                    assert_eq!(result, scalar.read_bits(width));
                    assert_eq!(reader.bit_pos(), scalar.bit_pos());
                }
            }
        }
    }
}

#[test]
fn fixed_reads_follow_little_endian_even_when_unaligned() {
    let mut raw = Vec::from([255]);
    raw.extend(32901u16.to_le_bytes());
    raw.extend(u32::MAX.to_le_bytes());
    raw.extend(i32::MIN.to_le_bytes());
    raw.extend((-3i64).to_le_bytes());
    raw.extend(u64::MAX.to_le_bytes());
    raw.extend(0.125f32.to_le_bytes());
    raw.extend((-7.75f64).to_le_bytes());
    raw.extend(b"tail");
    for shift in 0..8 {
        let bytes = super::offset(&raw, shift);
        let mut reader = BitSpan::new(&bytes, shift as u64, raw.len() as u64 * 8)
            .unwrap()
            .cursor();
        assert_eq!(reader.read_u8(), Ok(255));
        assert_eq!(reader.read_u16(), Ok(32901));
        assert_eq!(reader.read_u32(), Ok(u32::MAX));
        assert_eq!(reader.read_i32(), Ok(i32::MIN));
        assert_eq!(reader.read_i64(), Ok(-3));
        assert_eq!(reader.read_u64(), Ok(u64::MAX));
        assert_eq!(reader.read_f32(), Ok(0.125));
        assert_eq!(reader.read_f64(), Ok(-7.75));
        assert_eq!(reader.read_bytes(4).unwrap(), b"tail");
        assert!(reader.at_end());
    }
}
