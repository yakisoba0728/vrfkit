#![forbid(unsafe_code)]

//! Delta indices and physical handles matter. For example, one combat
//! report can carry three different clocks under the same member name.

use super::{Json, Projection, Route, Value, properties, reflection};
use crate::{
    replicated::{self, SelectionLayout},
    wire::{checks::component, same_source},
};
use reflection::{Delta, MemberValue, Name, Value as Scalar};
use std::fmt::{self, Write};
use vrf_base::{Cursor, json::verbatim};
use vrf_records::{FieldRecord, FieldValue, NetFieldExportGroup};

const CASTS: u32 = 576266545;
const LOCATIONS: u32 = 4177120669;
const ROUNDS: u32 = 3363157907;
const VIEWERS: u32 = 1349268968;
const ACTIVE: u32 = 3301618856;
const SELECTED: u32 = 4218721055;

impl Projection<'_> {
    /// The packet walker emits the parent after all of its children. Return
    /// replacements by slice index only after checking the entire window.
    pub fn array(self, rows: &[FieldRecord]) -> Option<Vec<(usize, FieldValue)>> {
        let (parent, children) = rows.split_last()?;
        if !parent.value.is_none() {
            return None;
        }
        let crc = parent.compatible_checksum?;
        match crc {
            SELECTED => return self.attachments(parent, children),
            ACTIVE => {
                // Also prove the declared effect classes and tag references.
                properties::property(self.catalog, self.schema, Route::ActiveEffects, parent)
                    .ok()?;
            }
            CASTS if component(self.schema, parent) == Some("Comp_AbilityStatisticsReplicator") => {
            }
            VIEWERS
                if parent.group_path.as_ref() == "/Script/ShooterGame.OwnerExclusivePlayerInfo" => {
            }
            ROUNDS => {}
            _ => return None,
        }
        let update = self
            .decoder()
            .array(self.schema, parent, self.catalog.scope)?
            .ok()?;
        let group = self.schema.group(&parent.group_path)?;
        let mut values = Vec::new();
        if crc == CASTS {
            locations(group, parent, children, &update.delta, &mut values)?;
        }
        let value = Json::render(|s| s.edits(group, &update.delta))?;
        values.push((children.len(), value));
        Some(values)
    }

    fn attachments(
        self,
        parent: &FieldRecord,
        children: &[FieldRecord],
    ) -> Option<Vec<(usize, FieldValue)>> {
        let layout = self.catalog.build.selection();
        if layout != SelectionLayout::Standard
            || self.schema.slot_count(&parent.group_path) != Some(26)
        {
            return None;
        }
        let Value::SelectedV2(items) =
            properties::property(self.catalog, self.schema, Route::SelectedV2, parent).ok()?
        else {
            return None;
        };
        let h = layout.attachments();
        let mut rows = children.iter().enumerate().filter(|(_, r)| r.handle == h);
        let mut values = Vec::new();
        for (index, item) in items
            .iter()
            .enumerate()
            .filter(|(_, x)| !x.attachments.is_empty())
        {
            let (at, row) = rows.next()?;
            let raw = child(parent, row, index, "EquippableAttachments")?;
            let pairs = replicated::selection_attachments(raw, row.bit_count, layout).ok()?;
            if pairs != item.attachments {
                return None;
            }
            let value = Json::render(|out| {
                out.list(&pairs, |s, p| {
                    write!(
                        s,
                        r#"{{"socket_net_guid":{},"attachment_net_guid":{}}}"#,
                        p.socket, p.attachment
                    )
                })
            })?;
            values.push((at, value));
        }
        rows.next().is_none().then_some(values)
    }
}

fn child<'a>(
    parent: &FieldRecord,
    row: &'a FieldRecord,
    index: usize,
    member: &str,
) -> Option<&'a [u8]> {
    let name = format!("{}[{index}].{member}", parent.field_name.as_deref()?);
    (same_source(parent, row)
        && row.compatible_checksum.is_none()
        && row.value.is_none()
        && row.field_name.as_deref() == Some(&name)
        && crate::is_zero_padded(row.raw_bits.as_deref()?, row.bit_count))
    .then_some(row.raw_bits.as_deref()?)
}

fn locations(
    group: &NetFieldExportGroup,
    parent: &FieldRecord,
    children: &[FieldRecord],
    delta: &Delta,
    values: &mut Vec<(usize, FieldValue)>,
) -> Option<()> {
    let mut rows = children.iter().enumerate().filter(|(_, r)| r.handle == 9);
    let root = Cursor::with_bit_len(parent.raw_bits.as_deref()?, parent.bit_count.into()).ok()?;
    for edit in &delta.edits {
        for m in &edit.members {
            if m.field.compatible_checksum != LOCATIONS {
                continue;
            }
            let MemberValue::Array(nested) = &m.value else {
                return None;
            };
            let (at, row) = rows.next()?;
            let name = &group.get_field(m.field.handle)?.name;
            let raw = child(parent, row, edit.index as usize, name)?;
            let mut window = root.clone();
            window.skip_bits(m.bit_offset.into()).ok()?;
            if !window
                .sub_reader(m.bit_count.into())
                .ok()?
                .matches_remaining(raw, row.bit_count.into())
            {
                return None;
            }
            values.push((at, Json::render(|s| s.edits(group, nested))?));
        }
    }
    rows.next().is_none().then_some(())
}

impl Json {
    fn edits(&mut self, group: &NetFieldExportGroup, delta: &Delta) -> fmt::Result {
        write!(self, r#"{{"capacity":{},"edits":"#, delta.capacity)?;
        self.list(&delta.edits, |out, edit| {
            write!(out, r#"{{"index":{},"members":"#, edit.index)?;
            out.list(&edit.members, |s, m| {
                let h = m.field.handle;
                let name = &group.get_field(h).ok_or(fmt::Error)?.name;
                write!(s, r#"{{"handle":{h},"name":{},"value":"#, verbatim(name))?;
                match &m.value {
                    MemberValue::Array(nested) => s.edits(group, nested)?,
                    MemberValue::Scalar(value) => s.scalar(value)?,
                    MemberValue::Opaque | MemberValue::Empty => return Err(fmt::Error),
                }
                s.write_char('}')
            })?;
            out.write_char('}')
        })?;
        self.write_char('}')
    }

    fn scalar(&mut self, value: &Scalar) -> fmt::Result {
        use Scalar::*;
        match value {
            Flag(v) => write!(self, "{v}"),
            Code(v) => write!(self, "{v}"),
            I32(v) => write!(self, "{v}"),
            I64(v) => write!(self, "{v}"),
            F32(v) => write!(self, "{:?}", f64::from(*v)),
            NetGuid(v) | Packed(v) => write!(self, "{v}"),
            Vector(v) => self.vector(v.to_array()),
            Triple(v) => self.vector(*v),
            Name(v) => self.name(v),
            Text(v) => write!(self, "{v}"),
            // Subject readers have checked the original value. Never
            // duplicate an identifier into a composite's text column.
            Redacted => self.write_str(r#"{"redacted":true}"#),
            _ => Err(fmt::Error),
        }
    }

    fn name(&mut self, name: &Name) -> fmt::Result {
        match name {
            Name::Index(index) => write!(self, r#"{{"index":{index}}}"#),
            Name::Inline { text, number } => {
                write!(self, r#"{{"text":{},"number":{number}}}"#, verbatim(text))
            }
        }
    }
}
