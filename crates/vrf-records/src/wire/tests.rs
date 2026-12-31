#![forbid(unsafe_code)]

use super::*;
use vrf_base::BitSpan;
use vrf_testkit::{BitBuf, BitWrite, add_fstring, add_fstring_utf16, add_int_packed, pack};

#[test]
fn packed_pairs_preserve_both_values_faults_and_cursor_positions() {
    let mut words = vec![
        vec![1, 0],           // Nonminimal zero
        vec![3, 0],           // Nonminimal one
        vec![1; 5],           // Unterminated
        vec![1, 1, 1, 1, 32], // Overflow
    ];
    for value in [0, 1, 127, 128, 16_383, 16_384, u32::MAX] {
        let mut bytes = Vec::new();
        add_int_packed(&mut bytes, value);
        words.push(bytes);
    }
    for left in &words {
        for right in &words {
            for shift in 0..8 {
                let mut bits = BitBuf::new();
                bits.repeat(true, shift)
                    .bytes(left)
                    .bytes(right)
                    .repeat(true, 16);
                let data = pack(&bits);
                for available in 0..=(left.len() + right.len()) * 8 {
                    let span = BitSpan::new(&data, shift as u64, available as u64).unwrap();
                    let mut actual = span.cursor();
                    let mut expected = span.cursor();
                    let result = packed_pair(&mut actual);
                    let control = expected
                        .packed()
                        .and_then(|a| expected.packed().map(|b| (a, b)));
                    assert_eq!(result, control);
                    assert_eq!(actual.bit_pos(), expected.bit_pos());
                }
            }
        }
    }
}

#[test]
fn borrowed_and_fallback_text_match_base_errors_offsets_and_decoding() {
    let mut utf8 = Vec::new();
    let mut wide = Vec::new();
    add_fstring(&mut utf8, "A\0\u{1f41d}");
    add_fstring_utf16(&mut wide, "A\0\u{1f41d}");
    for body in [
        utf8,
        wide,
        vec![0; 4],
        vec![1, 0, 0, 0, 0xff],
        vec![1, 0, 0, 0, b'X'],
        vec![2, 0, 0, 0, 0, 0],
        vec![0xff, 0xff, 0xff, 0xff, 0, 0xd8],
        i32::MIN.to_le_bytes().to_vec(),
        i32::MAX.to_le_bytes().to_vec(),
    ] {
        for shift in [0, 1, 5, 7] {
            let mut bits = BitBuf::new();
            bits.repeat(true, shift).bytes(&body).repeat(true, 8);
            let data = pack(&bits);
            for available in 0..=body.len() * 8 {
                let span = BitSpan::new(&data, shift as u64, available as u64).unwrap();
                for cap in [-1, 0, 1, 4, 128] {
                    let mut actual = span.cursor();
                    let mut expected = span.cursor();
                    let result = text(&mut actual, cap, &mut [0; SHORT_TEXT]).map(Cow::into_owned);
                    let control = expected.read_fstring(cap).map_err(SchemaError::from);
                    assert_eq!(
                        result, control,
                        "shift {shift}, bits {available}, cap {cap}"
                    );
                    assert_eq!(actual.bit_pos(), expected.bit_pos());
                }
            }
        }
    }
}

#[test]
fn unnumbered_utf8_names_borrow_the_original_input() {
    let mut bytes = vec![0];
    add_fstring(&mut bytes, "Alpha");
    bytes.extend_from_slice(&0i32.to_le_bytes());
    let mut scratch = [0; SHORT_TEXT];
    let name = archive_name(&mut Cursor::new(&bytes), &mut scratch).unwrap();
    let Cow::Borrowed(raw) = name.rendered else {
        panic!("allocated a literal")
    };
    assert_eq!(raw.as_ptr(), bytes[5..].as_ptr());
    assert_eq!(name.parts(), (0, Some("Alpha"), None, Some(0)));
}

#[test]
fn aligned_wide_text_borrows_only_complete_ascii_units_that_fit() {
    let mut scratch = [0; SHORT_TEXT];
    for length in [
        0,
        1,
        7,
        16,
        31,
        32,
        127,
        SHORT_TEXT - 1,
        SHORT_TEXT,
        SHORT_TEXT + 1,
    ] {
        for suffix in ["", "\0", "\u{7f}", "\u{80}", "\u{100}", "\u{1f41d}"] {
            let expected = format!("{}{suffix}", "A".repeat(length));
            let mut bytes = Vec::new();
            add_fstring_utf16(&mut bytes, &expected);
            let limit = (bytes.len() - 4) as i64;
            bytes.push(0xab);
            let mut reader = Cursor::new(&bytes);
            let decoded = text(&mut reader, limit, &mut scratch).unwrap();
            assert_eq!(decoded, expected);
            assert_eq!(
                matches!(decoded, Cow::Borrowed(_)),
                expected.is_ascii() && expected.len() <= SHORT_TEXT
            );
            assert_eq!(reader.read_u8().unwrap(), 0xab);

            let mut short = Cursor::new(&bytes);
            assert!(matches!(
                text(&mut short, limit - 1, &mut scratch),
                Err(SchemaError::Bitio(Fault::InvalidLength { position: 0, .. }))
            ));
            assert_eq!(short.bit_pos(), 32);
        }
    }
}
