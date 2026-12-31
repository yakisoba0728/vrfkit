#![forbid(unsafe_code)]

//! Complete, declaration-selected child values. Unlike the diagnostic
//! flattener, these readers reject a malformed suffix as a unit.

mod inventory;
mod lists;
pub use inventory::*;
pub use lists::*;
use std::ops::RangeInclusive;
use vrf_base::{Cursor, Fault};
pub use vrf_data::{ModifierLayout, RevealLayout, SelectionLayout};

#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] Fault),
    #[error(transparent)]
    Text(#[from] crate::FTextTreeError),
    #[error("unmeasured array layout or parent handle")]
    Scope,
    #[error("unexpected array count, index, member, width or terminator")]
    Layout,
    #[error("invalid padding, packed value or residual bits")]
    Window,
    #[error("unmeasured array value or reference")]
    Value,
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn window(raw: &[u8], bits: u32) -> Result<Cursor<'_>> {
    crate::strict::window(raw, bits, Error::Window)
}

pub(crate) fn end(r: &Cursor<'_>) -> Result<()> {
    r.at_end().then_some(()).ok_or(Error::Window)
}

#[inline]
pub(crate) fn packed(r: &mut Cursor<'_>) -> Result<u32> {
    r.read_minimal_int_packed()?.ok_or(Error::Window)
}

pub(crate) fn exact(mut r: Cursor<'_>) -> Result<u32> {
    let value = packed(&mut r)?;
    end(&r)?;
    Ok(value)
}

pub fn net_guid(raw: &[u8], bits: u32) -> Result<u32> {
    exact(window(raw, bits)?)
}

#[inline]
pub(crate) fn small(r: &mut Cursor<'_>, key: u32) -> Result<()> {
    crate::strict::small(r, key, Error::Layout)
}

pub(crate) fn field<'a>(r: &mut Cursor<'a>, h: u32) -> Result<Cursor<'a>> {
    small(r, h.checked_add(1).ok_or(Error::Layout)?)?;
    let bits = packed(r)?;
    Ok(r.sub_reader(bits.into())?)
}

#[inline]
pub(crate) fn fixed(r: &mut Cursor<'_>, h: u32, width: u32) -> Result<()> {
    small(r, h.checked_add(1).ok_or(Error::Layout)?)?;
    small(r, width)
}

pub(crate) fn guid(r: &mut Cursor<'_>, h: u32, widths: &[u64]) -> Result<u32> {
    let v = field(r, h)?;
    if !widths.contains(&v.remaining()) {
        return Err(Error::Layout);
    }
    exact(v)
}

pub(crate) fn dynamic(r: &mut Cursor<'_>, h: u32) -> Result<u32> {
    let id = guid(r, h, &[16, 24])?;
    (id & 1 == 0).then_some(id).ok_or(Error::Value)
}

/// Dense updates use single-octet count, indices and terminators. The
/// member reader owns only the contents of an element.
pub(crate) fn dense<T>(
    r: Cursor<'_>,
    range: RangeInclusive<u8>,
    mut row: impl FnMut(&mut Cursor<'_>, &[T]) -> Result<T>,
) -> Result<Vec<T>> {
    crate::strict::array(r, range, Error::Layout, Error::Window, |r, seen, _| {
        let entry = row(r, seen)?;
        small(r, 0)?;
        Ok(entry)
    })
}

/// Sparse updates carry physical indices. The element reader closes each
/// member list. A profile can inspect an optional trailer after this loop.
pub(crate) fn sparse<T>(
    r: &mut Cursor<'_>,
    max: u8,
    mut row: impl FnMut(&mut Cursor<'_>, u8) -> Result<T>,
) -> Result<(u8, Vec<T>)> {
    let capacity = packed(r)?;
    if capacity > u32::from(max) {
        return Err(Error::Layout);
    }
    let mut writes = Vec::new();
    let mut min = 0;
    while let Some(i) = packed(r)?.checked_sub(1) {
        if i < min || i >= capacity {
            return Err(Error::Layout);
        }
        writes.push(row(r, i as u8)?);
        min = i + 1;
    }
    Ok((capacity as u8, writes))
}
pub mod delta;
pub mod fragments;
pub mod value;
