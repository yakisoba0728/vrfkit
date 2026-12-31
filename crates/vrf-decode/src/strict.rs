#![forbid(unsafe_code)]

//! Canonical packet fragments shared by strict profiles. Each caller owns
//! its error vocabulary, including the distinction between an unmeasured
//! shape and a damaged bit window.

use std::ops::RangeInclusive;
use vrf_base::{Cursor, Fault};

pub(crate) fn window<E: From<Fault>>(raw: &[u8], bits: u32, bad: E) -> Result<Cursor<'_>, E> {
    if !crate::is_zero_padded(raw, bits) {
        return Err(bad);
    }
    Ok(Cursor::with_bit_len(raw, bits.into())?)
}

pub(crate) fn small<E: From<Fault>>(r: &mut Cursor<'_>, number: u32, bad: E) -> Result<(), E> {
    if number >= 128 || u32::from(r.read_u8()?) != 2 * number {
        return Err(bad);
    }
    Ok(())
}

pub(crate) fn packed<E: From<Fault>>(r: &mut Cursor<'_>, bad: E) -> Result<u32, E> {
    r.read_minimal_int_packed()?.ok_or(bad)
}

pub(crate) fn exact<E: From<Fault>>(mut r: Cursor<'_>, bad: E) -> Result<u32, E> {
    r.read_minimal_int_packed()?
        .filter(|_| r.at_end())
        .ok_or(bad)
}

/// Optional two-octet header. Neither a wrong key nor the start of a
/// multi-octet width advances the input.
#[inline]
pub(crate) fn short(r: &mut Cursor<'_>, handle: u32) -> Option<u32> {
    if handle >= 127 {
        return None;
    }
    let mut look = r.clone();
    let [key, size] = look.read_u16().ok()?.to_le_bytes();
    if key != 2 * (handle as u8 + 1) || size & 1 != 0 {
        return None;
    }
    *r = look;
    Some(u32::from(size >> 1))
}

#[inline]
pub(crate) fn header<E: From<Fault> + Clone>(
    r: &mut Cursor<'_>,
    handle: u32,
    overlong: E,
    wrong: impl FnOnce(u32) -> E,
) -> Result<u32, E> {
    if let Some(width) = short(r, handle) {
        return Ok(width);
    }
    let key = packed(r, overlong.clone())?;
    if key.checked_sub(1) != Some(handle) {
        return Err(wrong(key));
    }
    packed(r, overlong)
}

pub(crate) fn field<'a, E: From<Fault> + Clone>(
    r: &mut Cursor<'a>,
    handle: u32,
    bad: E,
) -> Result<Cursor<'a>, E> {
    let size = header(r, handle, bad.clone(), |_| bad)?;
    Ok(r.sub_reader(size.into())?)
}

/// Small dense arrays carry their count and ordinal keys in single
/// octets. The caller closes each record, including profile-specific tails.
pub(crate) fn array<T, E: From<Fault> + Clone>(
    mut r: Cursor<'_>,
    counts: RangeInclusive<u8>,
    shape: E,
    tail: E,
    mut read: impl FnMut(&mut Cursor<'_>, &[T], bool) -> Result<T, E>,
) -> Result<Vec<T>, E> {
    let byte = r.read_u8()?;
    let count = byte >> 1;
    if byte & 1 != 0 || !counts.contains(&count) {
        return Err(shape);
    }
    let mut rows = Vec::with_capacity(usize::from(count));
    for ordinal in 1..=count {
        small(&mut r, u32::from(ordinal), shape.clone())?;
        let item = read(&mut r, &rows, ordinal == count)?;
        rows.push(item);
    }
    small(&mut r, 0, shape)?;
    if !r.at_end() {
        return Err(tail);
    }
    Ok(rows)
}
