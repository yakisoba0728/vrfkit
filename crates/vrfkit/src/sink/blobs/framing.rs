//! Exact-framing checks a routed array must pass before the walker sees it.

use vrf_bitio::BitReader;

fn packed(reader: &mut BitReader<'_>) -> Option<u32> {
    reader.read_minimal_int_packed().ok().flatten()
}

pub(in crate::sink) fn strict_nested_array_preflight(
    raw: &[u8],
    bit_count: u32,
    allowed: &[u32],
) -> bool {
    // Check framing before the walker counts any leaves. It separately
    // checks for repeated handles and indices within the admitted window.
    let Ok(mut reader) = BitReader::with_bit_len(raw, u64::from(bit_count)) else {
        return false;
    };
    let Some(capacity) = packed(&mut reader).filter(|&n| n <= vrf_decode::MAX_ELEMENTS) else {
        return false;
    };
    let mut elements = 0;
    loop {
        let Some(index) = packed(&mut reader) else {
            return false;
        };
        if index == 0 {
            return reader.at_end();
        }
        if index > capacity || elements == vrf_decode::MAX_ELEMENTS {
            return false;
        }
        elements += 1;
        let mut fields = 0;
        loop {
            let Some(handle) = packed(&mut reader) else {
                return false;
            };
            if handle == 0 {
                break;
            }
            if fields == vrf_decode::MAX_FIELDS_PER_ELEMENT || !allowed.contains(&(handle - 1)) {
                return false;
            }
            fields += 1;
            let Some(bits) = packed(&mut reader) else {
                return false;
            };
            if bits == 0 || reader.skip_bits(u64::from(bits)).is_err() {
                return false;
            }
        }
    }
}

/// Strip a single zero trailer only on an empty delta. Both its index
/// terminator and the trailer must be exactly one byte each. The caller
/// counts this exception per route and keeps the original parent bytes.
pub(super) fn strip_empty_trailer(raw: &[u8], bit_count: u32) -> u32 {
    let Ok(mut reader) = BitReader::with_bit_len(raw, u64::from(bit_count)) else {
        return bit_count;
    };
    if packed(&mut reader).is_some_and(|n| n <= vrf_decode::MAX_ELEMENTS)
        && reader.bits_remaining() == 16
        && reader.read_u16() == Ok(0)
    {
        bit_count - 8
    } else {
        bit_count
    }
}

/// The exact single-object-member array grammar: one packed NetGUID member per
/// changed index, explicit element/root terminators, and one final zero byte
/// only on an empty delta. `member_encoded` is the member declaration handle
/// plus one. The ordinary array walker remains unchanged.
pub(super) fn single_object_array_bits(
    raw: &[u8],
    bit_count: u32,
    member_encoded: u32,
) -> Option<u32> {
    if raw.len() != (bit_count as usize).div_ceil(8) {
        return None;
    }
    let mut reader = BitReader::with_bit_len(raw, u64::from(bit_count)).ok()?;
    let capacity = packed(&mut reader)?;
    if capacity > vrf_decode::MAX_ELEMENTS {
        return None;
    }
    // Indices are 1..=capacity <= MAX_ELEMENTS, so a 4096-bit stack set
    // replaces a heap hash table for every routed parent.
    let mut seen = [0u64; (vrf_decode::MAX_ELEMENTS as usize).div_ceil(64)];
    let mut elements = 0u32;
    loop {
        let encoded_index = packed(&mut reader)?;
        if encoded_index == 0 {
            if elements == 0 && reader.bits_remaining() == 8 {
                return (reader.read_u8().ok()? == 0).then_some(bit_count - 8);
            }
            return reader.at_end().then_some(bit_count);
        }
        if encoded_index > capacity {
            return None;
        }
        let bit = encoded_index - 1;
        let word = &mut seen[(bit / 64) as usize];
        let mask = 1u64 << (bit % 64);
        if *word & mask != 0 {
            return None;
        }
        *word |= mask;
        elements += 1;
        if packed(&mut reader)? != member_encoded {
            return None;
        }
        let width = packed(&mut reader)?;
        let mut member = reader.sub_reader(u64::from(width)).ok()?;
        packed(&mut member)?;
        if !member.at_end() || reader.read_u8().ok()? != 0 {
            return None;
        }
    }
}
