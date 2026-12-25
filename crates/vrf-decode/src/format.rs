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

// Round-tripping the magnitude through a signed integer also rejects
// fractions. The bound excludes NaNs, infinities and saturated casts.
// Keep the sign separately so a zero magnitude can still print as -0.
fn exact_f64_integer(value: f64) -> Option<(u64, bool)> {
    let abs = value.abs();
    let magnitude = abs as i64;
    if abs <= MAX_EXACT_F64_INT && magnitude as f64 == abs {
        Some((magnitude as u64, value.is_sign_negative()))
    } else {
        None
    }
}

fn exact_f32_integer(value: f32) -> Option<(u64, bool)> {
    let abs = value.abs();
    let magnitude = abs as i32;
    if abs <= MAX_EXACT_F32_INT && magnitude as f32 == abs {
        Some((magnitude as u64, value.is_sign_negative()))
    } else {
        None
    }
}

fn write_decimal<W: fmt::Write + ?Sized>(w: &mut W, value: u64, negative: bool) -> fmt::Result {
    if value < 10 {
        if negative {
            w.write_str("-")?;
        }
        return w.write_char(char::from(b'0' + value as u8));
    }
    let mut buf = [0u8; 21];
    let bytes = fill_decimal(&mut buf, value, negative);
    match core::str::from_utf8(bytes) {
        Ok(s) => w.write_str(s),
        Err(_) => Err(fmt::Error),
    }
}

/// Keep the exact-integer path shared. For other floats the public
/// Display implementations forward the original formatter flags, while
/// direct string output uses the default spelling.
pub(crate) trait WriteNumbers: fmt::Write {
    fn display_float(&mut self, value: impl fmt::Display) -> fmt::Result;

    fn write_u32(&mut self, value: u32) -> fmt::Result {
        write_decimal(self, u64::from(value), false)
    }

    fn write_f64(&mut self, value: f64) -> fmt::Result {
        match exact_f64_integer(value) {
            Some((magnitude, negative)) => write_decimal(self, magnitude, negative),
            None => self.display_float(value),
        }
    }

    fn write_f32(&mut self, value: f32) -> fmt::Result {
        match exact_f32_integer(value) {
            Some((magnitude, negative)) => write_decimal(self, magnitude, negative),
            None => self.display_float(value),
        }
    }
}

impl WriteNumbers for String {
    fn display_float(&mut self, value: impl fmt::Display) -> fmt::Result {
        write!(self, "{value}")
    }
}

impl WriteNumbers for fmt::Formatter<'_> {
    fn display_float(&mut self, value: impl fmt::Display) -> fmt::Result {
        value.fmt(self)
    }
}

/// Append a decimal handle to a path or field name.
pub(crate) fn push_u32(out: &mut String, value: u32) {
    let _ = out.write_u32(value);
}
