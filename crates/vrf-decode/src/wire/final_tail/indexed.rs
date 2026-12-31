#![forbid(unsafe_code)]

//! A flattened effect child carries no checksum. Verify its position and
//! bytes against the parent and the live effect declarations first.

use super::{
    super::{Route, properties, reflection::Decoder, same_source},
    Budget, eligible,
};
use crate::{Catalog, EffectArrayKind, decode_effect_blob_json, replicated};
use vrf_records::{FieldRecord, FieldValue, PacketSchema};

pub(super) const MANAGER: &str = "/Script/ShooterGame.EffectManagerComponent";

pub(super) fn vectors(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    prior: &mut [FieldRecord],
    parent: &FieldRecord,
    budget: &mut Budget,
) -> Option<()> {
    let mut children = prior
        .iter_mut()
        .rev()
        .take_while(|child| {
            child.compatible_checksum.is_none()
                && same_source(child, parent)
                && child
                    .field_name
                    .as_deref()
                    .is_some_and(|s| s.starts_with("ServerActiveEffects["))
        })
        .filter(|child| child.handle == 13)
        .peekable();
    children.peek()?;
    // Another table projector may already have emitted the parent. The
    // reflection reader expects an unprojected record for this array.
    let mut evidence;
    let source = if parent.value.is_none() {
        parent
    } else {
        parent.value_str()?;
        evidence = parent.clone();
        evidence.value = FieldValue::None;
        &evidence
    };
    properties::property(catalog, schema, Route::ActiveEffects, source).ok()?;
    let update = Decoder::from(catalog.build)
        .array(schema, source, catalog.scope)?
        .ok()?;
    let root = replicated::window(source.raw_bits.as_deref()?, source.bit_count).ok()?;
    let mut pending = Vec::new();
    let mut remaining = *budget;
    for edit in update.delta.edits.iter().rev() {
        let Some(m) = edit.members.iter().find(|m| m.field.handle == 13) else {
            continue;
        };
        let child = children.next()?;
        let raw = child.raw_bits.as_deref()?;
        let width = u64::from(m.bit_count);
        let mut bits = root.clone();
        bits.skip_bits(m.bit_offset.into()).ok()?;
        if m.field.compatible_checksum != 3133045507
            || child.field_name.as_deref()?
                != format!("ServerActiveEffects[{}].VectorValues", edit.index)
            || child.bit_count != m.bit_count
            || !bits.sub_reader(width).ok()?.matches_remaining(raw, width)
        {
            return None;
        }
        if eligible(child) {
            // Match the existing dense effect-pair JSON, including [] for
            // the explicit empty checkpoint update.
            let text = decode_effect_blob_json(EffectArrayKind::Vector, raw, m.bit_count).ok()?;
            let value = remaining.text(|out| out.write_str(&text))?;
            pending.push((child, value));
        }
    }
    if children.next().is_some() {
        return None;
    }
    for (child, value) in pending {
        child.value = value;
    }
    *budget = remaining;
    Some(())
}
