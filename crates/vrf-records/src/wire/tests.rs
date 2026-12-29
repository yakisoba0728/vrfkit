#![forbid(unsafe_code)]

use super::*;
use vrf_base::BitSpan;
use vrf_testkit::{BitBuf, BitWrite, add_fstring, add_fstring_utf16, pack};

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
                    let result = text(&mut actual, cap).map(Cow::into_owned);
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
    let name = archive_name(&mut Cursor::new(&bytes)).unwrap();
    let Cow::Borrowed(raw) = name.rendered else {
        panic!("allocated a literal")
    };
    assert_eq!(raw.as_ptr(), bytes[5..].as_ptr());
    assert_eq!(name.parts(), (0, Some("Alpha"), None, Some(0)));
}
