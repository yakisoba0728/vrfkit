//! The primitive decoders' tests, scalar and vector, and the overlay's. The
//! array, struct-blob and effect decoders keep their tests next to their own
//! modules.

#[cfg(feature = "overlay")]
mod blueprint_fields;
mod format;
#[cfg(feature = "overlay")]
mod overlay;
mod scalar;
mod vector;

fn str_value(s: &str) -> crate::DecodedValue {
    crate::DecodedValue::Str(s.to_owned())
}

/// Compare the exact decode errors too, including positions relative to
/// the start of an unaligned window. Set bits outside the window catch
/// accidental reads into the following field.
pub(crate) fn assert_validation_parity(ft: crate::FieldType, raw: &[u8], bits: u32) {
    use vrf_testkit::{BitWrite, BitWriter};

    for offset in 0..8 {
        let (bytes, _) = BitWriter::new()
            .repeat(true, offset)
            .bytes(raw)
            .u8(0xFF)
            .finish();
        for cut in 0..=bits {
            let mut reader =
                vrf_bitio::BitReader::with_bit_len(&bytes, offset as u64 + u64::from(cut)).unwrap();
            reader.skip_bits(offset as u64).unwrap();
            let actual = crate::validate_field_reader(ft, reader);
            let expected = crate::decode_field(ft, raw, cut).map(drop);
            assert_eq!(
                format!("{actual:?}"),
                format!("{expected:?}"),
                "{ft:?}/{offset}/{cut}"
            );
        }
    }
}
