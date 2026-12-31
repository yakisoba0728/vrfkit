#![forbid(unsafe_code)]

use vrf_base::{BitSpan, Fault, json};

fn check(raw: i32, body: &[u8], cap: i64, strict: bool, expected: Result<&str, Fault>) {
    let mut data = raw.to_le_bytes().to_vec();
    data.extend_from_slice(body);
    for start in 0..8 {
        let shifted = super::offset(&data, start);
        let span = BitSpan::new(&shifted, start as u64, data.len() as u64 * 8).unwrap();
        let mut read = span.cursor();
        let mut validate = span.cursor();
        let (text, valid) = if strict {
            (
                read.read_terminated_fstring(cap),
                validate.validate_terminated_fstring(cap),
            )
        } else {
            (read.read_fstring(cap), validate.validate_fstring(cap))
        };
        assert_eq!(text.as_deref(), expected.as_deref());
        if !strict {
            let mut cursor = span.cursor();
            let value = cursor.read_fstring_cow(cap);
            assert_eq!(value.as_deref(), expected.as_deref());
            assert_eq!(read.bit_pos(), cursor.bit_pos());
            if let Ok(s) = value {
                assert_eq!(
                    matches!(s, std::borrow::Cow::Borrowed(_)),
                    start == 0 && raw >= 0
                );
            }
        }
        assert_eq!(valid, expected.clone().map(|_| ()));
        assert_eq!(read.bit_pos(), validate.bit_pos());
        if matches!(expected, Err(Fault::InvalidLength { .. })) {
            assert_eq!(read.bit_pos(), 32);
        } else {
            assert!(read.at_end());
        }
    }
}

#[test]
fn narrow_wide_empty_embedded_and_terminal_nuls() {
    let invalid = Err(Fault::InvalidString { position: 0 });
    for strict in [false, true] {
        check(0, &[], 0, strict, Ok(""));
        check(2, &[0, 0], 2, strict, Ok("\0"));
        check(3, b"x\0\0", 3, strict, Ok("x\0"));
        check(
            -4,
            &[0x3d, 0xd8, 0, 0xde, 65, 0, 0, 0],
            8,
            strict,
            Ok("\u{1f600}A"),
        );
        check(-2, &[0x20, 0xd8, 0, 0], 4, strict, invalid.clone());
        check(-2, &[0, 0xdc, 0, 0], 4, strict, invalid.clone());
        check(3, &[0xc0, 0xa0, 0], 3, strict, invalid.clone());
        let result = if strict { invalid.clone() } else { Ok("A") };
        check(1, b"A", 1, strict, result.clone());
        check(-1, b"A\0", 2, strict, result);
        for (n, cap) in [
            (0, -1),
            (1, 0),
            (2, 1),
            (-2, 3),
            (6, 100),
            (i32::MIN, i64::MAX),
        ] {
            check(
                n,
                b"abcd",
                cap,
                strict,
                Err(Fault::InvalidLength {
                    position: 0,
                    length: n as i64,
                }),
            );
        }
    }
}

#[test]
fn unaligned_unicode_spans_validation_chunks() {
    for offset in 250..=257 {
        let s = "q".repeat(offset) + &"\u{1f339}".repeat(130);
        let mut body = s.as_bytes().to_owned();
        body.push(0);
        check(body.len() as i32, &body, 1000, true, Ok(&s));
        check(body.len() as i32, &body, 1000, false, Ok(&s));
        body[offset + 3] = 17;
        check(
            body.len() as i32,
            &body,
            1000,
            true,
            Err(Fault::InvalidString { position: 0 }),
        );
    }
}

#[test]
fn json_policies_preserve_the_precise_bytes() {
    let s = "x\0\u{8}\u{c}\u{1f}\n\r\t\\\"\u{7f}\u{2318}\u{1f600}y";
    let shared = "\"x\\u0000\\u0008\\u000c\\u001f\\n\\r\\t\\\\\\\"";
    let mut bytes = Vec::new();
    json::write_ascii(&mut bytes, s).unwrap();
    assert_eq!(
        bytes,
        format!("{shared}\\u007f\\u2318\\ud83d\\ude00y\"").as_bytes()
    );
    assert_eq!(bytes, json::ascii(s).to_string().as_bytes());
    bytes.clear();
    json::write_string(&mut bytes, s).unwrap();
    assert_eq!(
        bytes,
        format!("{shared}\u{7f}\u{2318}\u{1f600}y\"").as_bytes()
    );
    assert_eq!(json::Hex(&[0, 0xb, 0xaf, 0xff]).to_string(), "\"000bafff\"");
    assert_eq!(json::Optional::<u32>(None).to_string(), "null");
    bytes.clear();
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.0, -0.0] {
        json::write_f32(&mut bytes, value).unwrap();
    }
    json::write_f64(&mut bytes, 1.25).unwrap();
    assert_eq!(bytes, b"nullnullnull1-01.25");
    let mut short = [0; 3];
    assert!(json::write_ascii(&mut &mut short[..], "long").is_err());
}
