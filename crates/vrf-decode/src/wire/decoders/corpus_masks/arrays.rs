#![forbid(unsafe_code)]

//! Retain the wire edit order. The reflection decoder checks each live
//! member and discards a validated subject before returning its value.

use super::{POINT_LIFE, VIEWERS};
use crate::{
    Catalog,
    wire::{
        parameters,
        reflection::{Decoder, Member, MemberValue, Value},
        same_source,
    },
};
use std::fmt::{self, Write};
use vrf_base::Cursor;
use vrf_records::{FieldRecord, FieldValue, PacketSchema};

const LIFE: [&str; 4] = [
    "ChangedComponent",
    "LifeResult",
    "DeltaLife",
    "bAliveAfterChange",
];
const CONNECTION: [&str; 3] = ["SubjectUniqueId", "bIsAfk", "ConnectionStatus"];
// A capacity and terminator, then at most eleven index/terminator pairs
// and three length-prefixed members per connection. Only the 408-bit
// subject needs a two-byte packed length.
const MAX_BITS: u32 = 16 + 11 * (16 + 24 + 408 + 16 + 1 + 16 + 3);

pub(super) fn project(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    before: &[FieldRecord],
    row: &FieldRecord,
    remaining: usize,
) -> Option<FieldValue> {
    if row.actor_net_guid & 1 != 0 || row.bit_count > MAX_BITS {
        return None;
    }
    let update = Decoder::from(catalog.build)
        .array(schema, row, catalog.scope)?
        .ok()?;
    let group = update.binding.field_group();
    let root = update.binding.field_handle();
    let delta = update.delta;
    let observer = row.compatible_checksum == Some(VIEWERS);
    let names: &[&str] = if observer {
        // The observed checkpoint edits only ConnectionStatus. Neither
        // preceding slot has to be present in this sparse declaration.
        if delta.capacity != 11 || delta.edits.is_empty() {
            return None;
        }
        &CONNECTION
    } else {
        // This also validates the damage section references, their distinct
        // roles, the allowed changes and the final life result.
        parameters::decode(
            catalog,
            schema,
            parameters::identify(row)?,
            row,
            group,
            root,
        )
        .ok()?;
        &LIFE
    };
    // Only the newer Point calls have separately exported children.
    let expanded =
        row.compatible_checksum == Some(POINT_LIFE) && catalog.build.version() >= "13.10";
    let n = if expanded {
        delta.edits.len() * LIFE.len()
    } else {
        0
    };
    let (prior, children) = before.split_at_checked(before.len().checked_sub(n)?)?;
    let prefix = row.field_name.as_deref()?;
    if prior.last().is_some_and(|extra| {
        same_source(extra, row)
            && extra
                .field_name
                .as_deref()
                .and_then(|s| s.strip_prefix(prefix))
                .is_some_and(|s| s.starts_with('['))
    }) {
        return None;
    }
    let mut children = children.iter();
    let mut out = Text {
        remaining,
        text: String::new(),
    };
    write!(out, r#"{{"capacity":{},"edits":["#, delta.capacity).ok()?;
    for (i, edit) in delta.edits.iter().enumerate() {
        if edit.members.is_empty() || (!observer && edit.members.len() != names.len()) {
            return None;
        }
        if i > 0 {
            out.write_char(',').ok()?;
        }
        write!(out, r#"{{"index":{},"members":["#, edit.index).ok()?;
        for (j, member) in edit.members.iter().enumerate() {
            let h = member.field.handle;
            let name = *names.get(h.checked_sub(root + 1)? as usize)?;
            if schema.field(group, h) != Some((name, member.field.compatible_checksum)) {
                return None;
            }
            let MemberValue::Scalar(value) = &member.value else {
                return None;
            };
            if expanded {
                let child = children.next()?;
                let label = format!("{prefix}[{}].{name}", edit.index);
                if child.field_name.as_deref() != Some(&label) || !agrees(row, child, member, value)
                {
                    return None;
                }
            }
            if j > 0 {
                out.write_char(',').ok()?;
            }
            write!(out, r#"{{"handle":{h},"name":"{name}","value":"#).ok()?;
            match (name, value) {
                ("SubjectUniqueId", Value::Redacted) if member.bit_count == 408 => {
                    out.write_str(r#"{"redacted":true}"#)
                }
                ("ConnectionStatus", Value::Code(n @ 1..=4)) => write!(out, "{n}"),
                ("bIsAfk" | "bAliveAfterChange", Value::Flag(b)) => write!(out, "{b}"),
                ("ChangedComponent", Value::NetGuid(id)) => write!(out, "{id}"),
                ("LifeResult" | "DeltaLife", Value::F32(f)) => write!(out, "{:?}", f64::from(*f)),
                _ => return None,
            }
            .ok()?;
            out.write_char('}').ok()?;
        }
        out.write_str("]}").ok()?;
    }
    out.write_str("]}").ok()?;
    Some(FieldValue::Str(out.text))
}

fn agrees(parent: &FieldRecord, child: &FieldRecord, member: &Member, value: &Value) -> bool {
    let (Some(raw), Some(payload)) = (child.raw_bits.as_deref(), parent.raw_bits.as_deref()) else {
        return false;
    };
    if !same_source(parent, child)
        || child.handle != parent.handle
        || child.compatible_checksum.is_some()
        || child.bit_count != member.bit_count
        || !crate::is_zero_padded(raw, child.bit_count)
        || !Cursor::with_bit_len(payload, parent.bit_count.into())
            .and_then(|mut r| {
                r.skip_bits(member.bit_offset.into())?;
                r.sub_reader(member.bit_count.into())
            })
            .is_ok_and(|r| r.matches_remaining(raw, child.bit_count.into()))
    {
        return false;
    }
    match value {
        Value::NetGuid(id) => child.value_i64() == Some(i64::from(*id)),
        Value::Flag(b) => child.value_bool() == Some(*b),
        Value::F32(v) => child.value_f64().map(f64::to_bits) == Some(f64::from(*v).to_bits()),
        _ => false,
    }
}

struct Text {
    remaining: usize,
    text: String,
}

impl Write for Text {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.remaining = self.remaining.checked_sub(s.len()).ok_or(fmt::Error)?;
        self.text.push_str(s);
        Ok(())
    }
}
