//! Scalar readers for bounded field windows.

use core::fmt::Write as _;

use vrf_bitio::{BitError, BitReader};

use super::{DecodeError, DecodedValue};
use crate::ftext::json_string;

/// Nested byte properties can use fewer than eight bits.
pub(super) fn decode_byte(r: &mut BitReader<'_>) -> Result<DecodedValue, DecodeError> {
    let width = r.bits_remaining();
    if width == 0 || width > 8 {
        // Fall back to the nominal width so the error names a concrete read.
        return Ok(DecodedValue::I64(i64::from(r.read_u8()?)));
    }
    Ok(DecodedValue::I64(r.read_bits(width as u32)? as i64))
}

pub(super) fn decode_u64(r: &mut BitReader<'_>) -> Result<DecodedValue, DecodeError> {
    let value = r.read_u64()?;
    if value > i64::MAX as u64 {
        return Err(DecodeError::UnsignedOverflow { value });
    }
    Ok(DecodedValue::I64(value as i64))
}

/// Stats-only callers discard these strings. Keep the same wire and error
/// checks and use an empty string, which has no heap storage, for their result.
pub(super) fn read_string(
    r: &mut BitReader<'_>,
    max_bytes: i64,
    retain: bool,
) -> Result<String, BitError> {
    if retain {
        r.read_fstring(max_bytes)
    } else {
        r.validate_fstring(max_bytes)?;
        Ok(String::new())
    }
}

/// Hardcoded indices render as decimal. A positive instance number N
/// appends a suffix of N - 1 to an inline name.
pub(crate) fn read_fname<E: From<BitError> + From<DecodeError>>(
    r: &mut BitReader<'_>,
    max_bytes: i64,
    retain: bool,
) -> Result<String, E> {
    if r.read_bit()? {
        let index = r.read_int_packed()?;
        let mut name = String::new();
        if retain {
            crate::format::push_u32(&mut name, index);
        }
        return Ok(name);
    }
    let mut name = read_string(r, max_bytes, retain)?;
    // Negative has no display form; `i32::MIN - 1` must not wrap into a name.
    let number = r.read_i32()?;
    if number < 0 {
        return Err(DecodeError::InvalidFNameNumber { number }.into());
    }
    if retain && number > 0 {
        name.push('_');
        crate::format::push_u32(&mut name, (number - 1) as u32);
    }
    Ok(name)
}

/// 128-bit GUID: 4 x u32 LE, formatted as a standard 36-byte hex GUID.
pub(super) fn read_guid(r: &mut BitReader<'_>, retain: bool) -> Result<String, BitError> {
    let [a, b, c, d] = [r.read_u32()?, r.read_u32()?, r.read_u32()?, r.read_u32()?];
    if !retain {
        return Ok(String::new());
    }
    let mut s = String::with_capacity(36);
    let _ = write!(
        s,
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        a,
        (b >> 16) & 0xFFFF,
        b & 0xFFFF,
        (c >> 16) & 0xFFFF,
        (u64::from(c & 0xFFFF) << 32) | u64::from(d)
    );
    Ok(s)
}

/// A one-variant enum can occupy zero bits. The caller rejects widths over 32.
pub(super) fn decode_enum_remaining_bits(
    r: &mut BitReader<'_>,
) -> Result<DecodedValue, DecodeError> {
    let width = r.bits_remaining().min(32) as u32;
    Ok(DecodedValue::I64(r.read_bits(width)? as i64))
}

/// Lowercase hex digits, indexed by nibble.
const HEX_DIGITS: [u8; 16] = *b"0123456789abcdef";

/// Report the field cap before checking whether the count fits the payload.
pub(super) fn read_byte_array_hex(
    r: &mut BitReader<'_>,
    max_bytes: u32,
    retain: bool,
) -> Result<String, DecodeError> {
    let start = r.position();
    let count = r.read_int_packed()?;
    if count > max_bytes {
        return Err(DecodeError::ByteArrayLengthCapExceeded {
            declared: count,
            max: max_bytes,
        });
    }
    if u64::from(count) * 8 > r.bits_remaining() {
        return Err(BitError::InvalidLength {
            position: start,
            length: i64::from(count),
        }
        .into());
    }
    if !retain {
        r.skip_bits(u64::from(count) * 8)?;
        return Ok(String::new());
    }
    let mut hex = String::with_capacity(count as usize * 2);
    for _ in 0..count {
        let byte = r.read_u8()?;
        hex.push(HEX_DIGITS[(byte >> 4) as usize] as char);
        hex.push(HEX_DIGITS[(byte & 0x0F) as usize] as char);
    }
    Ok(hex)
}

/// Preserve the prefix byte and both terminated strings in compact JSON.
pub(super) fn read_unique_net_id_repl(
    r: &mut BitReader<'_>,
    retain: bool,
) -> Result<String, DecodeError> {
    let prefix = r.read_u8()?;
    let kind = read_terminated_fstring(r, 64 * 1024, retain)?;
    let id = read_terminated_fstring(r, 64 * 1024, retain)?;
    if !retain {
        return Ok(String::new());
    }
    let mut json = String::new();
    json.push_str("{\"prefix\":");
    let _ = write!(&mut json, "{prefix}");
    json.push_str(",\"type\":");
    let _ = json_string(&mut json, &kind);
    json.push_str(",\"id\":");
    let _ = json_string(&mut json, &id);
    json.push('}');
    Ok(json)
}

pub(crate) fn read_terminated_fstring(
    r: &mut BitReader<'_>,
    max_bytes: i64,
    retain: bool,
) -> Result<String, BitError> {
    if retain {
        r.read_terminated_fstring(max_bytes)
    } else {
        r.validate_terminated_fstring(max_bytes)?;
        Ok(String::new())
    }
}
