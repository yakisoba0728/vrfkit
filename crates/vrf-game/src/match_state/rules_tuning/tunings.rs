#![forbid(unsafe_code)]

use super::{AbilityTuning, Array, Packet, Refusal, Value};
use vrf_base::Cursor;
use vrf_decode::{
    Capture, Error, Route, Routes, Value as Wire,
    wire::{ArrayError, reflection::Edit},
};
use vrf_records::FieldRecord;

pub(super) fn read(packet: &Packet<'_>, index: usize) -> Result<Value, Refusal> {
    let row = &packet.rows.fields[index];
    if row.group_path.as_ref() != "/Script/ShooterGame.AbilityTuningComponent"
        || packet.actors.class_at(row).is_none()
    {
        return Err(Refusal::Receiver);
    }
    packet.component(row, "AbilityTuning")?;
    let obs = packet
        .rows
        .wire_at(index)
        .filter(|o| o.route == Route::AbilityTunings && o.fields == (index..index + 1))
        .ok_or(Refusal::Wire)?;
    let delta = packet.array(row)?.delta;
    let capacity = delta.capacity;
    let mut edits = Vec::with_capacity(delta.edits.len());
    match &obs.value {
        Ok(Wire::AbilityTunings(values))
            if values.len() == delta.edits.len() && values.len() == capacity as usize =>
        {
            for (edit, value) in delta.edits.iter().zip(values) {
                if packet.rows.schema.gameplay_tag(value.values.tag_index) != Some(&value.tag_name)
                {
                    return Err(Refusal::Declaration);
                }
                edits.push((edit.index, value.clone()));
            }
        }
        // The strict route consumes dense arrays. Only a genuinely sparse
        // outer shape may use per-edit validation. Never retry a rejected
        // declaration, tag, value, or malformed dense tuple.
        Err(Error::Array(ArrayError::Layout))
            if capacity <= 19
                && !delta.edits.is_empty()
                && delta.edits.len() < capacity as usize =>
        {
            for edit in &delta.edits {
                let value = sparse_edit(packet, row, edit)?;
                if edits
                    .iter()
                    .any(|(_, prior)| prior.tag_name == value.tag_name)
                {
                    return Err(Refusal::Payload);
                }
                edits.push((edit.index, value));
            }
        }
        _ => return Err(Refusal::Wire),
    }
    Ok(Value::AbilityTunings(Array { capacity, edits }))
}

// The reflection reader has already checked indices, member declarations,
// order and exact closure. Give the wire reader the original six member
// windows in a singleton envelope so it checks cross-value constraints,
// gameplay tag and class package exactly as for a dense write.
fn sparse_edit(
    packet: &Packet<'_>,
    row: &FieldRecord,
    edit: &Edit,
) -> Result<AbilityTuning, Refusal> {
    let [tag, _, _, _, _, class] = edit.members.as_slice() else {
        return Err(Refusal::Payload);
    };
    if tag.field.handle != 3 || !matches!(tag.bit_count, 8 | 16) || class.field.handle != 8 {
        return Err(Refusal::Payload);
    }
    // The tag handle and packed bit length each occupy one octet.
    let start = tag.bit_offset.checked_sub(16).ok_or(Refusal::Payload)?;
    let length = class
        .bit_offset
        .checked_add(class.bit_count)
        .and_then(|end| end.checked_sub(start))
        .ok_or(Refusal::Payload)?;
    let bit_count = length.checked_add(32).ok_or(Refusal::Payload)?;
    let mut raw = vec![0; bit_count.div_ceil(8) as usize];
    raw[..2].copy_from_slice(&[2, 2]); // packed capacity 1, index 0
    let mut source = Cursor::with_bit_len(
        row.raw_bits.as_deref().ok_or(Refusal::Payload)?,
        row.bit_count.into(),
    )
    .map_err(|_| Refusal::Payload)?;
    source
        .skip_bits(start.into())
        .map_err(|_| Refusal::Payload)?;
    source
        .copy_bits_to(&mut raw[2..], length.into())
        .map_err(|_| Refusal::Payload)?;
    let mut single = row.clone();
    single.raw_bits = Some(raw.into());
    single.bit_count = bit_count;
    let mut check = Capture::new(
        packet.decoder.build(),
        packet.scope,
        Routes::only(&[Route::AbilityTunings]),
    );
    check.block(packet.rows.schema, &[single]);
    let Some(Ok(Wire::AbilityTunings(values))) = check.values().first().map(|o| &o.value) else {
        return Err(Refusal::Wire);
    };
    values.first().cloned().ok_or(Refusal::Wire)
}
