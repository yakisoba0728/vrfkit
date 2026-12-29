#![forbid(unsafe_code)]

//! Unreal reflection uses a reflected CRC over little-endian words. The
//! input consists of lowercased, widened declaration bytes and their index.

// Each table advances its input byte through a different number of zero
// bytes. XORing the four results processes an entire word in one step.
const CRC: [[u32; 256]; 4] = {
    let mut tables = [[0; 256]; 4];
    let mut byte = 0;
    while byte < 256 {
        let mut state = byte as u32;
        let mut stage = 0;
        while stage < 4 {
            let mut bits = 8;
            while bits > 0 {
                let feedback = (state & 1).wrapping_neg() & 0xedb8_8320;
                state = (state >> 1) ^ feedback;
                bits -= 1;
            }
            tables[stage][byte] = state;
            stage += 1;
        }
        byte += 1;
    }
    tables
};

const fn extend(state: u32, word: u32) -> u32 {
    let [a, b, c, d] = (state ^ word).to_le_bytes();
    CRC[3][a as usize] ^ CRC[2][b as usize] ^ CRC[1][c as usize] ^ CRC[0][d as usize]
}

/// Compatible checksum for a property at static index zero.
#[must_use]
pub const fn property_checksum(name: &str, cpp_type: &str, parent: u32) -> Option<u32> {
    indexed_property_checksum(name, cpp_type, parent, 0)
}

/// Both spellings must be nonempty ASCII without NUL. Whitespace counts.
/// Pass the enclosing property's finalized checksum, or zero at the root.
#[must_use]
pub const fn indexed_property_checksum(
    name: &str,
    cpp_type: &str,
    parent: u32,
    static_index: u32,
) -> Option<u32> {
    let spelling = [name.as_bytes(), cpp_type.as_bytes()];
    let mut state = !parent;
    let mut part = 0;
    while part < spelling.len() {
        let bytes = spelling[part];
        if bytes.is_empty() {
            return None;
        }
        let mut offset = 0;
        while offset < bytes.len() {
            let ch = bytes[offset];
            if ch == 0 || ch > 127 {
                return None;
            }
            state = extend(state, ch.to_ascii_lowercase() as u32);
            offset += 1;
        }
        part += 1;
    }
    Some(!extend(state, static_index))
}

/// An enum adds the width as a little-endian 64-bit value after the index.
#[must_use]
pub const fn enum_checksum(name: &str, cpp_type: &str, parent: u32, width: u8) -> Option<u32> {
    match (width, property_checksum(name, cpp_type, parent)) {
        (1..=8, Some(value)) => Some(!extend(extend(!value, width as u32), 0)),
        _ => None,
    }
}
