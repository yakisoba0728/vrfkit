//! Reflection checksums built from individual CRC-32 bit steps.
#![forbid(unsafe_code)]

/// The standard reflected CRC-32 used by gzip, with an initial checksum of zero.
pub fn crc32(bytes: &[u8]) -> u32 {
    extend(0, bytes.iter().copied())
}

fn extend(previous: u32, bytes: impl IntoIterator<Item = u8>) -> u32 {
    let mut value = !previous;
    for byte in bytes {
        value ^= u32::from(byte);
        for _ in 0..8 {
            let polynomial = if value & 1 == 1 { 0xedb8_8320 } else { 0 };
            value = (value >> 1) ^ polynomial;
        }
    }
    !value
}

/// Reflection spellings are lowercase ASCII widened to little-endian u32.
/// A nested field takes its parent's finalized checksum.
pub fn indexed_property_checksum(
    name: &str,
    cpp_type: &str,
    parent: u32,
    index: u32,
) -> Option<u32> {
    if [name, cpp_type]
        .iter()
        .any(|s| s.is_empty() || !s.is_ascii() || s.contains('\0'))
    {
        return None;
    }
    let chars = name
        .bytes()
        .chain(cpp_type.bytes())
        .map(|b| u32::from(b.to_ascii_lowercase()));
    Some(extend(
        parent,
        chars.chain([index]).flat_map(u32::to_le_bytes),
    ))
}

pub fn property_checksum(name: &str, cpp_type: &str, parent: u32) -> Option<u32> {
    indexed_property_checksum(name, cpp_type, parent, 0)
}

/// The enum suffix contributes two words after the property checksum.
pub fn enum_checksum(name: &str, cpp_type: &str, parent: u32, width: u8) -> Option<u32> {
    if !(1..=8).contains(&width) {
        return None;
    }
    let crc = property_checksum(name, cpp_type, parent)?;
    Some(extend(crc, u64::from(width).to_le_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_and_nested_checksums() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        let parent = property_checksum("InGunRequest", "FAresGunRequest", 0).unwrap();
        assert_eq!(parent, 858_683_953);
        assert_eq!(
            enum_checksum("RequestState", "EAresGunRequestState", parent, 2),
            Some(2_305_320_373)
        );
        assert_eq!(
            indexed_property_checksum("GameFeatureFloatConfigValues", "float", 0, 30),
            Some(413_142_538)
        );
        assert_eq!(
            enum_checksum("rOLE", "TEnumAsByte<ENetRole>", 0, 3),
            Some(1_710_918_439)
        );
        assert_eq!(property_checksum("X", "T\0", 0), None);
        assert_eq!(enum_checksum("Y", "T", 0, 0), None);
    }
}
