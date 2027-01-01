#![forbid(unsafe_code)]

//! Checks shared by independent RPC evidence consumers.
use crate::{RecordProvenance, actors::Actors};
use vrf_decode::{FVector, wire::health};
use vrf_records::{CLASS_NET_CACHE_SUFFIX, FieldRecord, PacketSchema};

pub fn route<'a>(
    actors: &'a Actors,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    name: &str,
    crc: u32,
) -> Option<&'a str> {
    let class = actors.class_at(row)?;
    if row.object_net_guid.is_some()
        || row.group_path.strip_suffix(CLASS_NET_CACHE_SUFFIX)? != class
        || schema.field(&row.group_path, row.handle)? != (name, crc)
    {
        return None;
    }
    Some(class)
}
pub fn argument(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    path: &str,
    slot: u32,
    name: &str,
    crc: u32,
) -> bool {
    schema.declaration(row).is_some_and(|d| {
        (d.group_path, d.handle, d.name, d.compatible_checksum) == (path, slot, name, crc)
    })
}
pub fn same(left: &FieldRecord, right: &FieldRecord) -> bool {
    left.handle == right.handle
        && left.group_path == right.group_path
        && RecordProvenance::of(left) == RecordProvenance::of(right)
}
pub fn reference(row: &FieldRecord) -> Option<u32> {
    row.value_i64()?;
    health::field_guid(row).ok()
}
pub fn byte(row: &FieldRecord, width: u32) -> Option<u8> {
    row.value_i64()?;
    raw_byte(row, width)
}
pub fn raw_byte(row: &FieldRecord, width: u32) -> Option<u8> {
    let &[value] = row.raw_bits.as_deref()? else {
        return None;
    };
    if width > 8
        || row.bit_count != width
        || u16::from(value) >= (1u16 << width)
        || (!row.value.is_none() && row.value_i64() != Some(value.into()))
    {
        return None;
    }
    Some(value)
}
pub fn member(path: &str, base: &str) -> bool {
    let Some((index, token)) = path
        .strip_prefix(base)
        .and_then(|s| s.strip_prefix('_'))
        .and_then(|s| s.split_once('_'))
    else {
        return false;
    };
    !index.is_empty()
        && index.bytes().all(|v| v.is_ascii_digit())
        && token.len() == 32
        && token
            .bytes()
            .all(|v| matches!(v, b'0'..=b'9' | b'A'..=b'F'))
}
pub fn asset(schema: PacketSchema<'_>, id: u32) -> Option<&str> {
    let (name, outer) = schema.guid(id)?;
    let outer = outer?;
    let (package, parent) = schema.guid(outer)?;
    if (id & outer & 1) == 0
        || parent.is_some()
        || !package.starts_with("/Game/")
        || package.rsplit('/').next()? != name.strip_suffix("_C")?
    {
        return None;
    }
    Some(package)
}
pub fn vector(row: &FieldRecord) -> Option<[f64; 3]> {
    let point = FVector::from_finite_doubles(row.raw_bits.as_deref()?, row.bit_count)?;
    if !row.value.is_none() && row.value_str()? != point.to_string() {
        return None;
    }
    Some(point.to_array())
}

pub fn double(row: &FieldRecord) -> Option<f64> {
    let raw = row.raw_bits.as_deref()?;
    let n = f64::from_le_bytes(raw.try_into().ok()?);
    if row.bit_count != 64
        || !n.is_finite()
        || (!row.value.is_none() && row.value_f64()?.to_bits() != n.to_bits())
    {
        return None;
    }
    Some(n)
}
