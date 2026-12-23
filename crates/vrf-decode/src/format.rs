//! Crate-private decimal writers for the hot `Display` and JSON paths.
//!
//! The integer fast paths for floats are exact: Rust's `Display` for floats
//! prints the shortest round-trip decimal without an exponent, and for an exact
//! integer within 2^53 (`f64`) or 2^24 (`f32`) that text is the integer's own
//! digits. Everything else goes through `Display`, so the bytes stay identical.

use core::fmt::{self, Write as _};

/// Maximum `f64` magnitude whose exact integer digits equal `Display`.
const MAX_EXACT_F64_INT: f64 = 9_007_199_254_740_992.0;
/// Maximum `f32` magnitude whose exact integer digits equal `Display`.
const MAX_EXACT_F32_INT: f32 = 16_777_216.0;

/// Fill `buf` from the end with the decimal spelling of `value`, optionally
/// prefixed by `-`, and return the used suffix.
fn fill_decimal(buf: &mut [u8; 21], value: u64, negative: bool) -> &[u8] {
    let mut pos = buf.len();
    let mut n = value;
    loop {
        pos -= 1;
        buf[pos] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if negative {
        pos -= 1;
        buf[pos] = b'-';
    }
    &buf[pos..]
}

fn exact_f64_integer(value: f64) -> Option<(u64, bool)> {
    if value.is_finite() && value.fract() == 0.0 && value.abs() <= MAX_EXACT_F64_INT {
        let negative = value.is_sign_negative();
        let magnitude = if negative { -value } else { value } as u64;
        Some((magnitude, negative))
    } else {
        None
    }
}

fn exact_f32_integer(value: f32) -> Option<(u64, bool)> {
    if value.is_finite() && value.fract() == 0.0 && value.abs() <= MAX_EXACT_F32_INT {
        let negative = value.is_sign_negative();
        let magnitude = if negative { -value } else { value } as u64;
        Some((magnitude, negative))
    } else {
        None
    }
}

fn write_decimal<W: fmt::Write + ?Sized>(w: &mut W, value: u64, negative: bool) -> fmt::Result {
    let mut buf = [0u8; 21];
    let bytes = fill_decimal(&mut buf, value, negative);
    match core::str::from_utf8(bytes) {
        Ok(s) => w.write_str(s),
        Err(_) => Err(fmt::Error),
    }
}

/// `value` as `u32`'s `Display` text, without `core::fmt`'s argument machinery.
pub(crate) fn fmt_u32(f: &mut fmt::Formatter<'_>, value: u32) -> fmt::Result {
    write_decimal(f, u64::from(value), false)
}

/// Append `value`'s decimal text to a `String`.
pub(crate) fn push_u32(out: &mut String, value: u32) {
    let mut buf = [0u8; 21];
    let bytes = fill_decimal(&mut buf, u64::from(value), false);
    if let Ok(s) = core::str::from_utf8(bytes) {
        out.push_str(s);
    }
}

/// `value` as `f64`'s `Display` text on an existing formatter.
pub(crate) fn fmt_f64(f: &mut fmt::Formatter<'_>, value: f64) -> fmt::Result {
    match exact_f64_integer(value) {
        Some((magnitude, negative)) => write_decimal(f, magnitude, negative),
        None => fmt::Display::fmt(&value, f),
    }
}

/// `value` as `f32`'s `Display` text on an existing formatter.
pub(crate) fn fmt_f32(f: &mut fmt::Formatter<'_>, value: f32) -> fmt::Result {
    match exact_f32_integer(value) {
        Some((magnitude, negative)) => write_decimal(f, magnitude, negative),
        None => fmt::Display::fmt(&value, f),
    }
}

/// Append `value` as `f64`'s `Display` text to a `String`.
pub(crate) fn push_f64(out: &mut String, value: f64) {
    match exact_f64_integer(value) {
        Some((magnitude, negative)) => {
            let mut buf = [0u8; 21];
            let bytes = fill_decimal(&mut buf, magnitude, negative);
            if let Ok(s) = core::str::from_utf8(bytes) {
                out.push_str(s);
            }
        }
        None => {
            let _ = write!(out, "{value}");
        }
    }
}

/// Append `value` as `f32`'s `Display` text to a `String`.
pub(crate) fn push_f32(out: &mut String, value: f32) {
    match exact_f32_integer(value) {
        Some((magnitude, negative)) => {
            let mut buf = [0u8; 21];
            let bytes = fill_decimal(&mut buf, magnitude, negative);
            if let Ok(s) = core::str::from_utf8(bytes) {
                out.push_str(s);
            }
        }
        None => {
            let _ = write!(out, "{value}");
        }
    }
}
