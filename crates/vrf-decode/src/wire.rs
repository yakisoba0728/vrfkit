//! Wire checks shared by opt-in decoders. Other readers may accept padding
//! or a non-minimal packed integer, so these checks stay local to the routes
//! whose framing requires them.

use vrf_bitio::{BitError, BitReader};

/// Check both the exact storage length and unused high bits in the last byte.
pub(crate) fn is_zero_padded(raw: &[u8], bits: u32) -> bool {
    raw.len() == (bits as usize).div_ceil(8)
        && (bits % 8 == 0 || raw[raw.len() - 1] >> (bits % 8) == 0)
}

/// Return `None` after consuming a complete but non-minimal encoding. Preserve
/// the bit reader's cursor and typed error on truncation and overflow.
#[inline]
pub(crate) fn read_minimal_packed(r: &mut BitReader<'_>) -> Result<Option<u32>, BitError> {
    // Most handles, widths and terminators use one group. On continuation
    // let the ordinary reader handle the full value at the original offset.
    let mut probe = r.clone();
    let first = probe.read_u8()?;
    if first & 1 == 0 {
        *r = probe;
        return Ok(Some(u32::from(first >> 1)));
    }
    let start = r.position();
    let value = r.read_int_packed()?;
    // The top group of a minimal multi-byte value must be nonzero. A
    // successful read consumes at most five groups, so the shift is <= 28.
    let groups = (r.position() - start) / 8;
    Ok((value >= 1 << (7 * (groups - 1))).then_some(value))
}

/// Read a known handle and its width together if each fits in one byte.
/// On a miss leave the reader untouched for the caller's usual error path.
#[inline]
pub(crate) fn short_field_width(r: &mut BitReader<'_>, handle: u32) -> Option<u32> {
    let mut probe = r.clone();
    let word = u32::from(probe.read_u16().ok()?);
    // Bits 1..=7 hold the one-based handle. Both continuation flags
    // (bits 0 and 8) must be clear.
    if handle >= 127 || word & 0x1ff != (handle + 1) << 1 {
        return None;
    }
    *r = probe;
    Some(word >> 9)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrf_testkit::{BitWrite, BitWriter};

    #[test]
    fn exact_padding_includes_empty_and_partial_bytes() {
        assert!(is_zero_padded(&[], 0));
        assert!(!is_zero_padded(&[], 1));
        assert!(!is_zero_padded(&[0], 0));
        assert!(is_zero_padded(&[0xff], 8));
        for n in 1..8 {
            assert!(is_zero_padded(&[0xff, (1 << n) - 1], 8 + n));
            assert!(!is_zero_padded(&[0xff, 1 << n], 8 + n));
        }
    }

    #[test]
    fn only_minimal_encodings_are_accepted_on_both_sides_of_each_boundary() {
        for value in [
            0,
            127,
            128,
            16383,
            16384,
            (1 << 21) - 1,
            1 << 21,
            (1 << 28) - 1,
            1 << 28,
            u32::MAX,
        ] {
            let mut w = BitWriter::new();
            w.bits(5, 3).int_packed(value);
            let (raw, bits) = w.finish();
            let mut r = BitReader::new(&raw);
            r.skip_bits(3).unwrap();
            assert_eq!(read_minimal_packed(&mut r), Ok(Some(value)));
            assert_eq!(r.position(), u64::from(bits));
            if bits < 43 {
                w[bits as usize - 8] = true;
                w.u8(0);
                let (raw, bits) = w.finish();
                let mut r = BitReader::new(&raw);
                r.skip_bits(3).unwrap();
                assert_eq!(read_minimal_packed(&mut r), Ok(None));
                assert_eq!(r.position(), u64::from(bits));
            }
        }
    }

    #[test]
    fn malformed_packed_errors_and_positions_match_int_packed() {
        let malformed: [&[u8]; 3] = [&[1], &[1; 5], &[1, 1, 1, 1, 0x20]];
        for offset in 0..8 {
            for bytes in malformed {
                let (raw, bits) = BitWriter::new().bits(5, offset).bytes(bytes).finish();
                for end in offset..=bits {
                    let mut plain = BitReader::with_bit_len(&raw, end.into()).unwrap();
                    plain.skip_bits(offset.into()).unwrap();
                    let mut checked = plain.clone();
                    let expected = plain.read_int_packed();
                    assert!(expected.is_err());
                    assert_eq!(read_minimal_packed(&mut checked), expected.map(Some));
                    assert_eq!(plain.position(), checked.position());
                }
            }
        }
    }

    #[test]
    fn short_header_commits_only_a_matching_one_byte_pair() {
        for offset in 0..8 {
            for (handle, width) in [(0, 0), (51, 32), (126, 127), (127, 1), (2, 128)] {
                let (raw, _) = BitWriter::new()
                    .bits(5, offset)
                    .int_packed(handle + 1)
                    .int_packed(width)
                    .finish();
                for available in 0..=16 {
                    let mut r = BitReader::with_bit_len(&raw, (offset + available).into()).unwrap();
                    r.skip_bits(offset.into()).unwrap();
                    assert_eq!(short_field_width(&mut r, handle + 1), None);
                    assert_eq!(r.position(), u64::from(offset));
                    let hit = available == 16 && handle < 127 && width < 128;
                    assert_eq!(short_field_width(&mut r, handle), hit.then_some(width));
                    assert_eq!(r.position(), u64::from(offset) + 16 * u64::from(hit));
                }
            }
        }
    }
}
