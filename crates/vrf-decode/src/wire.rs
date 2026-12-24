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
    let start = r.position();
    let value = r.read_int_packed()?;
    let groups = (32 - value.leading_zeros()).max(1).div_ceil(7);
    Ok((r.position() - start == u64::from(groups) * 8).then_some(value))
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
}
