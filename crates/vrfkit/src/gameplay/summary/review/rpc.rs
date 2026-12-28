//! Full argument identity at the packet, including the declaring parameter
//! group. ClassNetCache handles and argument handles are different namespaces.
use crate::wire::health;
use crate::{
    FieldRecord, PacketSchema,
    gameplay::{RecordProvenance, actors::Actors},
};

pub fn route<'a>(
    actors: &'a Actors,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    name: &str,
    crc: u32,
) -> Option<&'a str> {
    let class = actors.class_at(row)?;
    (row.object_net_guid.is_none()
        && row.group_path.strip_suffix("_ClassNetCache") == Some(class)
        && schema.field(&row.group_path, row.handle) == Some((name, crc)))
    .then_some(class)
}

pub fn argument(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    path: &str,
    slot: u32,
    name: &str,
    crc: u32,
) -> bool {
    schema.declaration(row).is_some_and(|decl| {
        decl.group_path == path
            && decl.handle == slot
            && decl.name == name
            && decl.compatible_checksum == crc
    })
}

pub fn same(a: &FieldRecord, b: &FieldRecord) -> bool {
    RecordProvenance::of(a) == RecordProvenance::of(b)
        && a.group_path == b.group_path
        && a.handle == b.handle
}

pub fn reference(row: &FieldRecord) -> Option<u32> {
    row.value_i64()?;
    health::field_guid(row).ok()
}

pub fn byte(row: &FieldRecord, width: u32) -> Option<u8> {
    row.value_i64()?;
    raw_byte(row, width)
}

/// Some measured RPC parameters retain only the packed value. A present
/// scalar overlay must agree exactly, including the wire width and padding.
pub fn raw_byte(row: &FieldRecord, width: u32) -> Option<u8> {
    let &[value] = row.raw_bits.as_deref()? else {
        return None;
    };
    (row.bit_count == width
        && width <= 8
        && u16::from(value) < (1u16 << width)
        && (row.value.is_none() || row.value_i64() == Some(i64::from(value))))
    .then_some(value)
}

pub fn member(rendered: &str, base: &str) -> bool {
    let Some((id, hash)) = rendered
        .strip_prefix(base)
        .and_then(|s| s.strip_prefix('_'))
        .and_then(|s| s.split_once('_'))
    else {
        return false;
    };
    !id.is_empty()
        && id.bytes().all(|b| b.is_ascii_digit())
        && hash.len() == 32
        && hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase())
}

pub fn asset(s: PacketSchema<'_>, id: u32) -> Option<&str> {
    let (name, Some(parent)) = s.guid(id)? else {
        return None;
    };
    let (package, None) = s.guid(parent)? else {
        return None;
    };
    (id & 1 == 1
        && parent & 1 == 1
        && package.starts_with("/Game/")
        && package.rsplit('/').next()? == name.strip_suffix("_C")?)
    .then_some(package)
}

pub fn vector(f: &FieldRecord) -> Option<[f64; 3]> {
    let p = vrf_decode::FVector::from_finite_doubles(f.raw_bits.as_deref()?, f.bit_count)?;
    (f.value.is_none() || f.value_str().is_some_and(|s| s == p.to_string())).then_some(p.to_array())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_blueprint_suffix_only() {
        let hash = "A".repeat(32);
        assert!(member(&format!("Leaf_9_{hash}"), "Leaf"));
        for bad in [
            format!("LeafX_9_{hash}"),
            format!("Leaf__{hash}"),
            format!("Leaf_9_{hash}a"),
            format!("Leaf_9_{}", hash.to_lowercase()),
        ] {
            assert!(!member(&bad, "Leaf"));
        }
    }
}

#[cfg(test)]
#[test]
fn optional_tick_projection_does_not_allow_a_conflicting_value_or_padding() {
    let mut row = crate::gameplay::tests::declaration(1, 2, 4);
    row.value = crate::FieldValue::None;
    row.bit_count = 3;
    row.raw_bits = Some(vec![1].into());
    assert_eq!(raw_byte(&row, 3), Some(1));
    assert_eq!(byte(&row, 3), None);
    row.value = crate::FieldValue::I64(2);
    assert_eq!(raw_byte(&row, 3), None);
    row.value = crate::FieldValue::None;
    row.raw_bits = Some(vec![9].into());
    assert_eq!(raw_byte(&row, 3), None);
}
