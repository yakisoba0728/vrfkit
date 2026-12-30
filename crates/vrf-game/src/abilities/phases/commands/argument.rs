#![forbid(unsafe_code)]

//! Strict checks for continuous-effect identifiers, names and tagged pairs.
use crate::abilities::tagged::{self, TAGS, bits, object, packed};
use crate::projection::one;
use vrf_decode::{
    EffectArrayKind,
    continuous_effects::{EffectSource, Tagged},
};
use vrf_records::{FieldRecord, PacketSchema};

pub(super) fn tagged<T: Copy>(
    schema: PacketSchema<'_>,
    values: Option<&[Tagged<T>]>,
    name: &str,
) -> Option<T> {
    one(values?
        .iter()
        .filter(|v| schema.field(TAGS, v.tag_index) == Some((name, 0)))
        .map(|v| v.value))
}
pub(super) fn source(row: &FieldRecord, expected: EffectSource) -> Option<()> {
    let text = expected.as_str();
    if row.bit_count != expected.bit_count() || (!row.value.is_none() && row.value_str()? != text) {
        return None;
    }
    let mut reader = bits(row)?;
    match expected {
        EffectSource::IndexedZero => (reader.read_bits(9).ok()? == 1).then_some(()),
        EffectSource::DedicatedServerWorld => {
            if reader.read_bit().ok()? || reader.read_i32().ok()? != text.len() as i32 + 1 {
                return None;
            }
            for byte in text.bytes().chain([0]) {
                if reader.read_u8().ok()? != byte {
                    return None;
                }
            }
            (reader.read_i32().ok()? == 0 && reader.at_end()).then_some(())
        }
    }
}
pub(super) fn raw_id(row: &FieldRecord) -> Option<i64> {
    Some(i64::from_le_bytes(
        row.raw_bits.as_deref()?.try_into().ok()?,
    ))
}
pub(super) fn id(row: &FieldRecord) -> Option<i64> {
    let n = raw_id(row)?;
    (row.bit_count == 64 && n > 0 && (row.value.is_none() || row.value_i64() == Some(n)))
        .then_some(n)
}
pub(super) enum Pair {
    Context(u32),
    Location([f64; 3]),
    Duration(f32),
}
pub(super) fn pair(row: &FieldRecord, schema: PacketSchema<'_>, slot: u32) -> Option<Pair> {
    use EffectArrayKind::*;
    let (kind, tag, key, value) = match slot {
        2 => return tagged::float(row, schema, super::PARAMS, "FXC.Duration").map(Pair::Duration),
        6 => (
            Vector,
            "FXC.FinalLocation",
            ("58", 359_220_249),
            ("59", 364_538_706),
        ),
        10 => (
            Object,
            "FXC.EffectContext",
            ("58", 1_012_937_640),
            ("100", 2_873_024_973),
        ),
        _ => return None,
    };
    if schema.field(super::PARAMS, slot + 1)? != key
        || schema.field(super::PARAMS, slot + 2)? != value
    {
        return None;
    }
    let mut reader = bits(row)?;
    for want in [1, 1, slot + 2] {
        if packed(&mut reader)? != want {
            return None;
        }
    }
    if schema.field(TAGS, object(&mut reader)?)? != (tag, 0) || packed(&mut reader)? != slot + 3 {
        return None;
    }
    let pair = match kind {
        Object => Pair::Context(object(&mut reader)?),
        Vector if packed(&mut reader)? == 192 => {
            let mut coords = [0.; 3];
            for v in &mut coords {
                *v = reader.read_f64().ok().filter(|n| n.is_finite())?;
            }
            Pair::Location(coords)
        }
        _ => return None,
    };
    if packed(&mut reader)? != 0 || packed(&mut reader)? != 0 || !reader.at_end() {
        return None;
    }
    tagged::rendered(row, kind)?;
    Some(pair)
}
