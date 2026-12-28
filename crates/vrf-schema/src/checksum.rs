//! Reflection checksums for ASCII declaration spellings and static indices.
//! The width suffix distinguishes enum declarations. It consumes no payload bits.

const TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < table.len() {
        let mut v = i as u32;
        let mut bit = 0;
        while bit < 8 {
            v = (v >> 1) ^ if v & 1 == 0 { 0 } else { 0xedb8_8320 };
            bit += 1;
        }
        table[i] = v;
        i += 1;
    }
    table
};

const fn word(mut crc: u32, value: u32) -> u32 {
    crc ^= value;
    let mut n = 0;
    while n < 4 {
        crc = TABLE[(crc & 255) as usize] ^ (crc >> 8);
        n += 1;
    }
    crc
}

const fn spelling(mut crc: u32, text: &str) -> Option<u32> {
    if text.is_empty() {
        return None;
    }
    let mut i = 0;
    while i < text.len() {
        let byte = text.as_bytes()[i];
        if byte == 0 || !byte.is_ascii() {
            return None;
        }
        crc = word(crc, byte.to_ascii_lowercase() as u32);
        i += 1;
    }
    Some(crc)
}

/// Reproduce a non-enum compatible checksum at static index zero. Pass the
/// parent's finalized checksum or zero at the root. Both full reflection
/// spellings must be nonempty, NUL-free ASCII. Whitespace is significant.
///
/// ```
/// use vrf_schema::property_checksum;
/// assert_eq!(property_checksum("InGunRequest", "FAresGunRequest", 0), Some(858_683_953));
/// ```
#[must_use]
pub const fn property_checksum(name: &str, cpp_type: &str, parent: u32) -> Option<u32> {
    indexed_property_checksum(name, cpp_type, parent, 0)
}

/// Reproduce a property checksum for one element of a fixed-size field.
/// The index is declaration metadata. Dynamic array edits all use the
/// declaration's checksum regardless of their element indices.
///
/// ```
/// use vrf_schema::indexed_property_checksum;
/// let crc = indexed_property_checksum("GameFeatureFloatConfigValues", "float", 0, 30);
/// assert_eq!(crc, Some(413_142_538));
/// ```
#[must_use]
pub const fn indexed_property_checksum(
    name: &str,
    cpp_type: &str,
    parent: u32,
    static_index: u32,
) -> Option<u32> {
    let Some(crc) = spelling(!parent, name) else {
        return None;
    };
    let Some(crc) = spelling(crc, cpp_type) else {
        return None;
    };
    Some(!word(crc, static_index))
}

/// Checksum with the observed enum suffix, for widths from 1 to 8 bits.
/// Use the reflection name, including any generated suffix, and keep the
/// C++ wrapper when present. The live group and handle must still match.
///
/// ```
/// use vrf_schema::enum_checksum;
/// assert_eq!(enum_checksum("Role", "TEnumAsByte<ENetRole>", 0, 3), Some(1_710_918_439));
/// ```
#[must_use]
pub const fn enum_checksum(name: &str, cpp_type: &str, parent: u32, width: u8) -> Option<u32> {
    if width == 0 || width > 8 {
        return None;
    }
    let Some(property) = property_checksum(name, cpp_type, parent) else {
        return None;
    };
    Some(!word(word(!property, width as u32), 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_slot_is_neither_a_dynamic_index_nor_a_live_handle() {
        let name = "GameFeatureFloatConfigValues";
        let field = |i| indexed_property_checksum(name, "float", 0, i);
        assert_eq!(field(0), property_checksum(name, "float", 0));
        assert_eq!(field(30), Some(413_142_538));
        for index in [0, 29, 31, 38, 286] {
            assert_ne!(field(index), field(30));
        }
        assert_ne!(indexed_property_checksum(name, "float", 1, 30), field(30));
        assert_eq!(indexed_property_checksum("", "float", 0, 30), None);
    }

    #[test]
    fn enum_suffix_case_and_type_wrappers() {
        let check = |width| enum_checksum("StopEffectType", "EStopEffectType", 0, width);
        assert_eq!(
            property_checksum("StopEffectType", "EStopEffectType", 0),
            Some(3_288_459_503)
        );
        assert_eq!(check(2), Some(2_591_136_279));
        assert_eq!(check(3), Some(1_457_232_521));
        assert_eq!(
            check(2),
            enum_checksum("stopeffecttype", "ESTOPEFFECTTYPE", 0, 2)
        );
        assert_eq!(
            enum_checksum("Role", "TEnumAsByte<ENetRole>", 0, 3),
            Some(1_710_918_439)
        );
        assert_ne!(enum_checksum("Role", "ENetRole", 0, 3), Some(1_710_918_439));
        assert_ne!(
            enum_checksum("215", "TEnumAsByte<ENetRole>", 0, 3),
            Some(1_710_918_439)
        );
    }

    #[test]
    fn parent_is_finalized_and_seeded_at_each_step() {
        let parent = property_checksum("InGunRequest", "FAresGunRequest", 0).unwrap();
        assert_eq!(parent, 858_683_953);
        assert_eq!(
            enum_checksum("RequestState", "EAresGunRequestState", parent, 2),
            Some(2_305_320_373)
        );
        assert_ne!(
            enum_checksum("RequestState", "EAresGunRequestState", 0, 2),
            Some(2_305_320_373)
        );
        assert_eq!(
            property_checksum("RequestedGun", "UAresPurchasableEquippable*", parent),
            Some(2_534_735_593)
        );
        let root = property_checksum("RoundResults", "TArray", 0).unwrap();
        let nested = property_checksum("RoundResults", "FAresRoundResult", root).unwrap();
        assert_eq!((root, nested), (1_690_573_007, 2_344_899_009));
        assert_eq!(
            enum_checksum("RoundResult", "EAresRoundOutcome", nested, 4),
            Some(933_158_172)
        );
    }

    #[test]
    fn reject_unmeasured_spellings_and_widths_preserve_spaces() {
        for invalid in ["", "A\0B", "\u{e9}"] {
            assert_eq!(property_checksum(invalid, "int32", 0), None);
            assert_eq!(enum_checksum(invalid, "ENUM", 0, 1), None);
            assert_eq!(enum_checksum("Property", invalid, 0, 1), None);
        }
        for width in [0, 9, 255] {
            assert_eq!(enum_checksum("Property", "ENUM", 0, width), None);
        }
        let cpp = "TSubclassOf<UGameStateHUDConfig> ";
        assert_eq!(
            property_checksum("HUDConfig", cpp, 302_131_849),
            Some(3_988_919_085)
        );
        assert_ne!(
            property_checksum("HUDConfig", cpp.trim_end(), 302_131_849),
            Some(3_988_919_085)
        );
    }
}
