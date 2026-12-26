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

/// Require an ordered, minimally packed zero-based field and its width.
/// A wrong handle must be reported before attempting to read its width.
pub(crate) fn field_width<E: From<BitError> + Clone>(
    r: &mut BitReader<'_>,
    handle: u32,
    overlong: E,
    wrong: impl FnOnce(u32) -> E,
) -> Result<u32, E> {
    if let Some(width) = short_field_width(r, handle) {
        return Ok(width);
    }
    let actual = read_minimal_packed(r)?.ok_or_else(|| overlong.clone())?;
    if actual.checked_sub(1) != Some(handle) {
        return Err(wrong(actual));
    }
    read_minimal_packed(r)?.ok_or(overlong)
}

/// The full branch is required. Keep the list finite even for a layout
/// observed on every measured build.
pub(crate) fn measured_version(branch: &str) -> Option<&str> {
    let v = branch.strip_prefix("++Ares-Core+release-")?;
    match v {
        "11.06" | "11.07" | "11.08" | "11.09" | "11.10" | "11.11" | "12.00" | "12.01" | "12.02"
        | "12.03" | "12.04" | "12.05" | "12.06" | "12.07" | "12.08" | "12.09" | "12.10"
        | "12.11" | "13.00" | "13.01" | "13.02" | "13.04" | "13.05" | "13.06" | "13.08"
        | "13.09" | "13.10" | "13.11" | "china-13.11" => Some(v),
        _ => None,
    }
}

/// Open a complete, zero-padded window with the caller's framing error.
pub(crate) fn window<E: From<BitError>>(
    raw: &[u8],
    bits: u32,
    invalid: E,
) -> Result<BitReader<'_>, E> {
    if !is_zero_padded(raw, bits) {
        return Err(invalid);
    }
    Ok(BitReader::with_bit_len(raw, bits.into())?)
}

/// Exactly one canonical IntPacked, including the entire declared width.
pub(crate) fn exact_packed<E: From<BitError>>(mut r: BitReader<'_>, invalid: E) -> Result<u32, E> {
    read_minimal_packed(&mut r)?
        .filter(|_| r.at_end())
        .ok_or(invalid)
}

/// An expected one-group count, index, handle, width or terminator.
pub(crate) fn expect_small<E: From<BitError>>(
    r: &mut BitReader<'_>,
    value: u8,
    invalid: E,
) -> Result<(), E> {
    (value < 128 && r.read_u8()? == value << 1)
        .then_some(())
        .ok_or(invalid)
}

/// Complete ordered arrays with one-group indices. The callback owns the
/// element terminator so it can check it before validating member values.
pub(crate) fn small_array<T, E: From<BitError> + Clone>(
    raw: &[u8],
    bits: u32,
    counts: std::ops::RangeInclusive<u8>,
    layout: E,
    invalid: E,
    element: impl FnMut(&mut BitReader<'_>, &[T], bool) -> Result<T, E>,
) -> Result<Vec<T>, E> {
    let r = window(raw, bits, invalid.clone())?;
    small_array_reader(r, counts, layout, invalid, element)
}

/// Like [`small_array`] for a nested array with a bounded, possibly
/// unaligned window. No copy or padding of the inner payload is needed.
pub(crate) fn small_array_reader<T, E: From<BitError> + Clone>(
    mut r: BitReader<'_>,
    counts: std::ops::RangeInclusive<u8>,
    layout: E,
    invalid: E,
    mut element: impl FnMut(&mut BitReader<'_>, &[T], bool) -> Result<T, E>,
) -> Result<Vec<T>, E> {
    let byte = r.read_u8()?;
    let count = byte >> 1;
    if byte & 1 != 0 || !counts.contains(&count) {
        return Err(layout);
    }
    let mut results = Vec::with_capacity(count.into());
    for index in 1..=count {
        expect_small(&mut r, index, layout.clone())?;
        results.push(element(&mut r, &results, index == count)?);
    }
    expect_small(&mut r, 0, layout)?;
    r.at_end().then_some(results).ok_or(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrf_testkit::{BitWrite, BitWriter};

    #[test]
    fn ordered_headers_distinguish_wrong_slots_overlong_keys_and_missing_widths() {
        use crate::gameplay_effects::Error;
        for offset in 0..8 {
            for (slot, bits) in [
                (0, 0),
                (126, 127),
                (127, 128),
                (1, 297),
                (u32::MAX - 1, u32::MAX),
            ] {
                let (raw, n) = BitWriter::new()
                    .bits(0, offset)
                    .int_packed(slot + 1)
                    .int_packed(bits)
                    .finish();
                let mut r = BitReader::with_bit_len(&raw, n.into()).unwrap();
                r.skip_bits(offset.into()).unwrap();
                assert_eq!(
                    field_width(&mut r, slot, Error::Packed, |_| Error::Window),
                    Ok(bits)
                );
                assert!(r.at_end());
            }
        }
        let read = |raw: &[u8]| {
            field_width(&mut BitReader::new(raw), 0, Error::Packed, |actual| {
                Error::Layout {
                    expected: 1,
                    actual,
                }
            })
        };
        for actual in [0, 2, 127] {
            assert_eq!(
                read(&[actual << 1]),
                Err(Error::Layout {
                    expected: 1,
                    actual: actual.into()
                })
            );
        }
        assert_eq!(read(&[3, 0, 0]), Err(Error::Packed));
        assert_eq!(read(&[2, 3, 0]), Err(Error::Packed));
        assert!(matches!(read(&[2]), Err(Error::Bits(_))));
    }

    #[test]
    fn one_group_expectation_cannot_alias_an_overwide_value() {
        for byte in 0..=u8::MAX {
            for wanted in 0..=u8::MAX {
                let raw = [byte];
                let mut reader = BitReader::new(&raw);
                let error = crate::damage_assists::Error::Layout;
                let result = expect_small(&mut reader, wanted, error.clone());
                if u16::from(byte) == 2 * u16::from(wanted) {
                    assert_eq!(result, Ok(()));
                    assert!(reader.at_end());
                } else {
                    assert_eq!(result, Err(error));
                }
            }
        }
    }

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
