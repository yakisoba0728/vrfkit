#![forbid(unsafe_code)]

//! Lossless field-table companions. These readers run while the original
//! block, declarations and source rows are available. A refusal leaves the
//! value columns empty. The original evidence is never rewritten.

mod arrays;
mod effects;
mod ground;

use crate::Catalog;
use crate::wire::{
    AssetId, InputEvent, Route, Scope, Value, calls, checks::Proof, properties, reflection,
};
use std::fmt::{self, Write};
use vrf_base::{
    Cursor,
    json::{Optional, verbatim},
};
use vrf_records::{FieldRecord, FieldValue, PacketSchema};

/// A projection is valid only for the current packet's live declarations.
#[derive(Clone, Copy)]
pub struct Projection<'a> {
    catalog: Catalog,
    schema: PacketSchema<'a>,
}

impl<'a> Projection<'a> {
    pub fn new(catalog: Catalog, schema: PacketSchema<'a>) -> Self {
        Self { catalog, schema }
    }

    fn decoder(self) -> reflection::Decoder {
        self.catalog.build.into()
    }

    /// Require all four consecutive rows from the same physical block.
    /// Words retain the signed i32 view of the existing AssetId decoder.
    pub fn asset(self, rows: &[FieldRecord]) -> Option<AssetId> {
        let [first, _, _, _] = rows else { return None };
        if first.actor_net_guid == 0
            || first.actor_net_guid & 1 != 0
            || first.object_net_guid.is_some()
            || rows.iter().any(|r| !r.value.is_none())
        {
            return None;
        }
        let (route, 4) = properties::asset_run(rows)? else {
            return None;
        };
        let slots = self.catalog.asset_slots(&first.group_path, route)?;
        if self.schema.slot_count(&first.group_path) != Some(slots) {
            return None;
        }
        let Value::Asset(id) = properties::asset(self.catalog, self.schema, route, rows).ok()?
        else {
            return None;
        };
        Some(id)
    }

    /// Verify both projected arguments against the complete controller RPC.
    /// Return the JSON value of the InputEventData argument alone.
    pub fn input(
        self,
        rows: &[FieldRecord],
        parameters: Option<&str>,
        payload: Cursor<'_>,
    ) -> Option<FieldValue> {
        let [player, data] = rows else { return None };
        let proof = Proof::function(self.catalog, self.schema, Route::InputCapture, player).ok()?;
        if self.catalog.scope != Scope::Main || parameters != proof.param_group() {
            return None;
        }
        let Value::InputCapture(capture) = calls::input(proof, rows, payload).ok()? else {
            return None;
        };
        let n = data.raw_bits.as_deref()?.first()? >> 1;
        Some(FieldValue::Str(input_json(capture.event, n)))
    }
}

fn input_json(event: InputEvent, n: u8) -> String {
    use InputEvent::*;
    match event {
        TimedButton {
            pressed,
            code,
            movement_time_seconds,
        } => {
            let hint = match code {
                0 => Some("primary"),
                1 => Some("secondary"),
                2 => Some("reload"),
                6 => Some("drop"),
                14 => Some("crouch"),
                _ => None,
            };
            format!(
                r#"{{"tag":0,"bit_length":{n},"kind":"timed_button","pressed":{pressed},"code":{code},"button_hint":{},"movement_time_seconds":{:?}}}"#,
                Optional(hint.map(verbatim)),
                f64::from(movement_time_seconds)
            )
        }
        SlotButton {
            pressed,
            slot,
            item_index,
        } => format!(
            r#"{{"tag":1,"bit_length":{n},"kind":"slot_button","pressed":{pressed},"slot":{slot},"item_index":{item_index}}}"#
        ),
        Jump { pressed } => {
            format!(r#"{{"tag":3,"bit_length":{n},"kind":"jump","pressed":{pressed}}}"#)
        }
        Equip {
            item_net_guid,
            trailer,
        } => format!(
            r#"{{"tag":4,"bit_length":{n},"kind":"equip","item_net_guid":{item_net_guid},"trailer":{trailer}}}"#
        ),
        Relinquish { item_net_guid } => format!(
            r#"{{"tag":8,"bit_length":{n},"kind":"relinquish","item_net_guid":{item_net_guid}}}"#
        ),
        Interaction { code, pressed } => format!(
            r#"{{"tag":10,"bit_length":{n},"kind":"interaction","code":{code},"pressed":{pressed}}}"#
        ),
    }
}

// Bound aggregate formatting as well as the binary readers. The packet
// walker separately accounts for the final text in its field byte limit.
struct Json(String);

impl Write for Json {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if self.0.len().saturating_add(text.len()) > crate::MAX_TOTAL_PATH_BYTES {
            return Err(fmt::Error);
        }
        self.0.push_str(text);
        Ok(())
    }
}

impl Json {
    fn render(encode: impl FnOnce(&mut Self) -> fmt::Result) -> Option<FieldValue> {
        let mut out = Self(String::new());
        encode(&mut out).ok()?;
        Some(FieldValue::Str(out.0))
    }

    fn list<T>(
        &mut self,
        items: &[T],
        mut encode: impl FnMut(&mut Self, &T) -> fmt::Result,
    ) -> fmt::Result {
        self.write_char('[')?;
        for (i, item) in items.iter().enumerate() {
            if i != 0 {
                self.write_char(',')?;
            }
            encode(self, item)?;
        }
        self.write_char(']')
    }

    fn vector(&mut self, [x, y, z]: [f64; 3]) -> fmt::Result {
        write!(self, "[{x:?},{y:?},{z:?}]")
    }
}
