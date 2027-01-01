#![forbid(unsafe_code)]

//! Shared validation of tagged effect arguments used by one-shot and
//! continuous commands. Both use minimal packed lengths and nested ids.
use vrf_base::Cursor;
use vrf_decode::{EffectArrayKind, decode_effect_blob_json};
use vrf_records::{FieldRecord, PacketSchema};

pub(super) const TAGS: &str = "NetworkGameplayTagNodeIndex";
pub(super) fn bits(row: &FieldRecord) -> Option<Cursor<'_>> {
    let raw = row.raw_bits.as_deref()?;
    if !vrf_decode::is_zero_padded(raw, row.bit_count) {
        return None;
    }
    Cursor::with_bit_len(raw, row.bit_count.into()).ok()
}
pub(super) fn packed(r: &mut Cursor<'_>) -> Option<u32> {
    r.read_minimal_int_packed().ok()?
}
pub(super) fn object(r: &mut Cursor<'_>) -> Option<u32> {
    let width = packed(r)?;
    let mut inner = r.sub_reader(width.into()).ok()?;
    let n = packed(&mut inner)?;
    inner.at_end().then_some(n)
}
pub(super) fn rendered(row: &FieldRecord, kind: EffectArrayKind) -> Option<()> {
    if !row.value.is_none()
        && row.value_str()?
            != decode_effect_blob_json(kind, row.raw_bits.as_deref()?, row.bit_count).ok()?
    {
        return None;
    }
    Some(())
}
pub(super) fn float(
    row: &FieldRecord,
    schema: PacketSchema<'_>,
    params: &str,
    name: &str,
) -> Option<f32> {
    if schema.field(params, 3)? != ("58", 2_145_146_086)
        || schema.field(params, 4)? != ("Float", 3_654_548_506)
    {
        return None;
    }
    let mut r = bits(row)?;
    if [packed(&mut r)?, packed(&mut r)?, packed(&mut r)?] != [1, 1, 4]
        || schema.field(TAGS, object(&mut r)?)? != (name, 0)
        || packed(&mut r)? != 5
        || packed(&mut r)? != 32
    {
        return None;
    }
    let value = r.read_f32().ok()?;
    if !value.is_finite() || packed(&mut r)? != 0 || packed(&mut r)? != 0 || !r.at_end() {
        return None;
    }
    rendered(row, EffectArrayKind::Float)?;
    Some(value)
}
