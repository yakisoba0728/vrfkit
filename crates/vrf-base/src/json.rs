#![forbid(unsafe_code)]

//! Deterministic JSON atoms for both fmt and I/O writers. Inspect and
//! diagnostics use [ascii]. Manifests and text fields use [verbatim].
//! Neither policy adds whitespace or a final newline.

use std::fmt::{self, Display, Write};
use std::io;

const HEX: &[u8; 16] = b"0123456789abcdef";

#[derive(Clone, Copy, Debug)]
pub struct Quoted<'a> {
    value: &'a str,
    ascii: bool,
}

pub const fn ascii(value: &str) -> Quoted<'_> {
    Quoted { value, ascii: true }
}

pub const fn verbatim(value: &str) -> Quoted<'_> {
    Quoted {
        value,
        ascii: false,
    }
}

impl Display for Quoted<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_char('"')?;
        let mut start = 0;
        for (at, byte) in self.value.bytes().enumerate() {
            if byte >= 32 && byte != b'"' && byte != b'\\' && (!self.ascii || byte < 127) {
                continue;
            }
            // In ASCII mode the leading byte deals with the entire scalar.
            if at < start {
                continue;
            }
            if start != at {
                out.write_str(&self.value[start..at])?;
            }
            start = at + 1;
            match byte {
                b'"' => out.write_str("\\\"")?,
                b'\\' => out.write_str("\\\\")?,
                b'\t' => out.write_str("\\t")?,
                b'\n' => out.write_str("\\n")?,
                b'\r' => out.write_str("\\r")?,
                0..=127 => escaped_unit(out, u16::from(byte))?,
                _ => {
                    let ch = self.value[at..].chars().next().unwrap();
                    start = at + ch.len_utf8();
                    for unit in ch.encode_utf16(&mut [0; 2]) {
                        escaped_unit(out, *unit)?;
                    }
                }
            }
        }
        out.write_str(&self.value[start..])?;
        out.write_char('"')
    }
}

fn escaped_unit(out: &mut fmt::Formatter<'_>, unit: u16) -> fmt::Result {
    let digit = |n: u16| HEX[usize::from((unit >> n) & 15)];
    let bytes = [b'\\', b'u', digit(12), digit(8), digit(4), digit(0)];
    out.write_str(std::str::from_utf8(&bytes).unwrap())
}

/// Lowercase hexadecimal without separators or quotes.
pub fn hex_digits(bytes: &[u8]) -> impl Iterator<Item = char> {
    bytes.iter().flat_map(|&byte| {
        [
            char::from(HEX[usize::from(byte >> 4)]),
            char::from(HEX[usize::from(byte & 15)]),
        ]
    })
}

/// A quoted hex string.
#[derive(Clone, Copy, Debug)]
pub struct Hex<'a>(pub &'a [u8]);

impl Display for Hex<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_char('"')?;
        for digit in hex_digits(self.0) {
            out.write_char(digit)?;
        }
        out.write_char('"')
    }
}

/// Wrap an already formatted JSON value. Missing values become null.
#[derive(Clone, Copy, Debug)]
pub struct Optional<T>(pub Option<T>);

impl<T: Display> Display for Optional<T> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(value) = &self.0 {
            value.fmt(out)
        } else {
            out.write_str("null")
        }
    }
}

pub fn finite(value: f32) -> Optional<f32> {
    Optional(value.is_finite().then_some(value))
}

pub fn finite64(value: f64) -> Optional<f64> {
    Optional(value.is_finite().then_some(value))
}

pub fn write_string(out: &mut (impl io::Write + ?Sized), value: &str) -> io::Result<()> {
    write!(out, "{}", verbatim(value))
}

pub fn write_ascii(out: &mut (impl io::Write + ?Sized), value: &str) -> io::Result<()> {
    write!(out, "{}", ascii(value))
}

pub fn write_f32(out: &mut (impl io::Write + ?Sized), value: f32) -> io::Result<()> {
    write!(out, "{}", finite(value))
}

pub fn write_f64(out: &mut (impl io::Write + ?Sized), value: f64) -> io::Result<()> {
    write!(out, "{}", finite64(value))
}
