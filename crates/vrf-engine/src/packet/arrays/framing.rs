#![forbid(unsafe_code)]

//! Some routes require a stronger grammar than the generic array walker.
//! A preflight failure skips that walker, so it cannot charge any leaves.

use vrf_base::Cursor;
use vrf_decode::{MAX_ELEMENTS, MAX_FIELDS_PER_ELEMENT};

fn number(cursor: &mut Cursor<'_>) -> Option<u32> {
    cursor.read_minimal_int_packed().ok()?
}

fn header(raw: &[u8], bits: u32) -> Option<(Cursor<'_>, u32)> {
    let mut cursor = Cursor::with_bit_len(raw, bits.into()).ok()?;
    let size = number(&mut cursor)?;
    (size <= MAX_ELEMENTS).then_some((cursor, size))
}

/// Validate lengths, explicit terminators and known nonempty member slots.
/// The subsequent walk checks uniqueness of both indices and handles.
pub(in crate::packet) fn preflight(raw: &[u8], bits: u32, allowed: &[u32]) -> bool {
    fn check(raw: &[u8], bits: u32, allowed: &[u32]) -> Option<()> {
        let (mut r, size) = header(raw, bits)?;
        for position in 0..=MAX_ELEMENTS {
            let index = number(&mut r)?;
            if index == 0 {
                return r.at_end().then_some(());
            }
            if index > size || position == MAX_ELEMENTS {
                return None;
            }
            for member in 0..=MAX_FIELDS_PER_ELEMENT {
                let encoded = number(&mut r)?;
                if encoded == 0 {
                    break;
                }
                if member == MAX_FIELDS_PER_ELEMENT || !allowed.contains(&(encoded - 1)) {
                    return None;
                }
                let width = number(&mut r)?;
                if width == 0 {
                    return None;
                }
                r.skip_bits(width.into()).ok()?;
            }
        }
        None
    }
    check(raw, bits, allowed).is_some()
}

pub(super) fn empty_trailer(raw: &[u8], bits: u32) -> bool {
    header(raw, bits).is_some_and(|(mut r, _)| r.remaining() == 16 && r.read_u16() == Ok(0))
}

/// Exactly one packed GUID per distinct element. Permit one extra zero byte
/// after the end marker only if this update wrote no elements.
pub(super) fn object_bits(raw: &[u8], bits: u32, member: u32) -> Option<u32> {
    if raw.len() != bits.div_ceil(8) as usize {
        return None;
    }
    let (mut r, size) = header(raw, bits)?;
    let mut seen = [0u64; MAX_ELEMENTS.div_ceil(64) as usize];
    let mut empty = true;
    loop {
        let index = number(&mut r)?;
        if index == 0 {
            if empty && r.remaining() == 8 {
                return (r.read_u8().ok()? == 0).then_some(bits - 8);
            }
            return r.at_end().then_some(bits);
        }
        if index > size || number(&mut r)? != member + 1 {
            return None;
        }
        let pos = (index - 1) as usize;
        let bit = 1 << (pos % 64);
        let word = &mut seen[pos / 64];
        if *word & bit != 0 {
            return None;
        }
        *word |= bit;
        empty = false;
        let width = number(&mut r)?;
        let mut guid = r.sub_reader(width.into()).ok()?;
        number(&mut guid)?;
        if !guid.at_end() || r.read_u8().ok()? != 0 {
            return None;
        }
    }
}
