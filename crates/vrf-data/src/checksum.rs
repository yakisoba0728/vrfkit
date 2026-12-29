//! Compatible checksums for ASCII reflection names. The algorithm folds each
//! byte to lower case and processes it as a little-endian 32-bit code unit.

const CRC32: [u32; 256] = {
    let mut bytes = [0; 256];
    let mut i = 0;
    while i < bytes.len() {
        let mut x = i as u32;
        let mut bits = 8;
        while bits > 0 {
            let feedback = 0u32.wrapping_sub(x & 1) & 0xedb8_8320;
            x = (x >> 1) ^ feedback;
            bits -= 1;
        }
        bytes[i] = x;
        i += 1;
    }
    bytes
};

const fn extend(mut state: u32, unit: u32) -> u32 {
    let bytes = unit.to_le_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        let index = state as u8 ^ bytes[pos];
        state = (state >> 8) ^ CRC32[index as usize];
        pos += 1;
    }
    state
}

/// A property at static index zero. The parent is the finalized checksum, or zero.
pub const fn property_checksum(name: &str, cpp_type: &str, parent: u32) -> Option<u32> {
    indexed_property_checksum(name, cpp_type, parent, 0)
}

/// Use the declaration's fixed array index, independent of dynamic edit indices.
pub const fn indexed_property_checksum(
    name: &str,
    cpp_type: &str,
    parent: u32,
    static_index: u32,
) -> Option<u32> {
    let spellings = [name.as_bytes(), cpp_type.as_bytes()];
    let mut state = !parent;
    let mut part = 0;
    while part < spellings.len() {
        let bytes = spellings[part];
        if bytes.is_empty() {
            return None;
        }
        let mut i = 0;
        while i < bytes.len() {
            let ch = bytes[i];
            if ch == 0 || !ch.is_ascii() {
                return None;
            }
            state = extend(state, ch.to_ascii_lowercase() as u32);
            i += 1;
        }
        part += 1;
    }
    Some(!extend(state, static_index))
}

/// The enum width and its zero suffix are part of the declaration.
pub const fn enum_checksum(name: &str, cpp_type: &str, parent: u32, width: u8) -> Option<u32> {
    match property_checksum(name, cpp_type, parent) {
        Some(base) if width > 0 && width <= 8 => Some(!extend(extend(!base, width as u32), 0)),
        _ => None,
    }
}

/// Generated fields keep their exact prefix and a 32-digit hexadecimal suffix.
pub fn generated_name(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|id| id.len() == 32 && id.as_bytes().iter().all(u8::is_ascii_hexdigit))
}
