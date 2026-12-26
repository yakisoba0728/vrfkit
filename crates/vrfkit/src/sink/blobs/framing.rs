//! Exact-framing checks a routed array must pass before the walker sees it.

use vrf_bitio::BitReader;

pub(in crate::sink) fn strict_nested_array_preflight(
    raw: &[u8],
    bit_count: u32,
    allowed: &[u32],
) -> bool {
    // These routes require explicit terminators, known handles and nonempty
    // windows. Reject framing errors before the walker counts any leaves.
    if bit_count == 0 {
        return false;
    }
    let Ok(mut reader) = BitReader::with_bit_len(raw, u64::from(bit_count)) else {
        return false;
    };
    let Ok(capacity) = reader.read_int_packed() else {
        return false;
    };
    if capacity > vrf_decode::MAX_ELEMENTS {
        return false;
    }
    let mut elements = 0;
    loop {
        if reader.at_end() {
            return false;
        }
        let Ok(encoded_index) = reader.read_int_packed() else {
            return false;
        };
        if encoded_index == 0 {
            return reader.at_end();
        }
        if encoded_index > capacity || elements == vrf_decode::MAX_ELEMENTS {
            return false;
        }
        elements += 1;
        let mut fields = 0;
        loop {
            if reader.at_end() {
                return false;
            }
            let Ok(encoded_handle) = reader.read_int_packed() else {
                return false;
            };
            if encoded_handle == 0 {
                break;
            }
            if fields == vrf_decode::MAX_FIELDS_PER_ELEMENT {
                return false;
            }
            fields += 1;
            let handle = encoded_handle - 1;
            if !allowed.contains(&handle) {
                return false;
            }
            let Ok(payload_bits) = reader.read_int_packed() else {
                return false;
            };
            if payload_bits == 0 || reader.skip_bits(u64::from(payload_bits)).is_err() {
                return false;
            }
        }
    }
}

/// The array bits minus the one extra zero IntPacked an empty ActiveBlinds delta
/// may carry after its index terminator (observed in the main pass only). The
/// parent keeps its bits and each spared byte is counted (`ExportStats::active_blinds_empty_trailers`); every other shape
/// keeps the exact-window checks.
pub(super) fn active_blind_array_bits(raw: &[u8], bit_count: u32) -> u32 {
    let without_empty_trailer = (|| {
        let mut reader = BitReader::with_bit_len(raw, u64::from(bit_count)).ok()?;
        let capacity = reader.read_int_packed().ok()?;
        if capacity > vrf_decode::MAX_ELEMENTS || reader.read_int_packed().ok()? != 0 {
            return None;
        }
        if reader.bits_remaining() != 8 || reader.read_int_packed().ok()? != 0 {
            return None;
        }
        Some(bit_count - 8)
    })();
    without_empty_trailer.unwrap_or(bit_count)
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
    let capacity = reader.read_int_packed().ok()?;
    if capacity > vrf_decode::MAX_ELEMENTS {
        return None;
    }
    // Indices are 1..=capacity <= MAX_ELEMENTS, so a 4096-bit stack set
    // replaces a heap hash table for every routed parent.
    let mut seen = [0u64; (vrf_decode::MAX_ELEMENTS as usize).div_ceil(64)];
    let mut elements = 0u32;
    loop {
        let encoded_index = reader.read_int_packed().ok()?;
        if encoded_index == 0 {
            if elements == 0 && reader.bits_remaining() == 8 {
                return (reader.read_int_packed().ok()? == 0).then_some(bit_count - 8);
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
        if reader.read_int_packed().ok()? != member_encoded {
            return None;
        }
        let width = reader.read_int_packed().ok()?;
        if ![8, 16, 24, 32, 40].contains(&width) {
            return None;
        }
        let mut member = reader.sub_reader(u64::from(width)).ok()?;
        member.read_int_packed().ok()?;
        if !member.at_end() || reader.read_int_packed().ok()? != 0 {
            return None;
        }
    }
}
