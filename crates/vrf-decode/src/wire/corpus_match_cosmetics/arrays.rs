#![forbid(unsafe_code)]

//! Preserve delta capacity and ordered writes, including sparse snapshots.
//! Rendering checks the remaining packet allowance on every write.

use super::{CAMERAS, GACHA, GAME, WATER, calls::character_path};
use crate::{
    Catalog, MAX_TOTAL_PATH_BYTES, enums,
    reflection::{ArrayUpdate, MemberValue, Name, Value},
};
use std::fmt::{self, Write};
use vrf_base::json::verbatim;
use vrf_records::{FieldValue, PacketSchema};

struct Json {
    text: String,
    limit: usize,
}

impl Write for Json {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if s.len() > self.limit - self.text.len() {
            return Err(fmt::Error);
        }
        self.text.push_str(s);
        Ok(())
    }
}

pub(super) fn render(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    update: &ArrayUpdate,
    remaining: usize,
) -> Option<FieldValue> {
    let mut out = Json {
        text: String::new(),
        limit: remaining.min(MAX_TOTAL_PATH_BYTES),
    };
    out.delta(catalog, schema, update).ok()?;
    Some(FieldValue::Str(out.text))
}

impl Json {
    fn delta(
        &mut self,
        catalog: Catalog,
        schema: PacketSchema<'_>,
        update: &ArrayUpdate,
    ) -> fmt::Result {
        let group = update.binding.field_group();
        let root = update.binding.compatible_checksum;
        let delta = &update.delta;
        write!(self, r#"{{"capacity":{},"edits":["#, delta.capacity)?;
        for (i, edit) in delta.edits.iter().enumerate() {
            if i != 0 {
                self.write_char(',')?;
            }
            write!(self, r#"{{"index":{},"members":["#, edit.index)?;
            for (j, member) in edit.members.iter().enumerate() {
                if j != 0 {
                    self.write_char(',')?;
                }
                let handle = member.field.handle;
                let (name, crc) = schema.field(group, handle).ok_or(fmt::Error)?;
                let MemberValue::Scalar(value) = &member.value else {
                    return Err(fmt::Error);
                };
                if crc != member.field.compatible_checksum {
                    return Err(fmt::Error);
                }
                // Use the catalog spelling for generated Blueprint members.
                // Its spelling CRC checks the full live name, including the
                // format GUID, without copying that suffix into a new cell.
                let relative = handle
                    .checked_sub(update.binding.field_handle())
                    .ok_or(fmt::Error)?;
                let spec = catalog
                    .member(root, root, relative, crc, name)
                    .ok_or(fmt::Error)?;
                write!(
                    self,
                    r#"{{"handle":{handle},"name":{},"value":"#,
                    verbatim(spec.name)
                )?;
                self.atom(group, name, crc, value)?;
                self.write_char('}')?;
            }
            self.write_str("]}")?;
        }
        self.write_str("]}")
    }

    fn atom(&mut self, group: &str, name: &str, crc: u32, value: &Value) -> fmt::Result {
        match value {
            Value::I32(n) => write!(self, "{n}"),
            Value::NetGuid(id) => write!(self, "{id}"),
            Value::Flag(v) => write!(self, "{v}"),
            Value::Code(n) => {
                // The mirroring field has a measured three-bit wire shape
                // but no recovered enum signature. Retain its numeric code.
                let valid = match enums::signature(crc) {
                    Some(s) => s.verifies(name) && s.observed(*n),
                    None => matches!(crc, 497852274 | 1219695607) && *n == 0,
                };
                if !valid {
                    return Err(fmt::Error);
                }
                write!(self, "{n}")
            }
            Value::F32(n) => write!(self, "{:?}", f64::from(*n)),
            Value::Vector(v) => write!(self, "[{:?},{:?},{:?}]", v.x, v.y, v.z),
            Value::Rotation(r) => {
                let [pitch, yaw, roll] = [r.pitch, r.yaw, r.roll].map(f64::from);
                write!(self, "[{pitch:?},{yaw:?},{roll:?}]")
            }
            Value::Name(Name::Index(index)) if group != GAME => {
                write!(self, r#"{{"index":{index}}}"#)
            }
            Value::Name(Name::Inline { text, number: 0 }) => {
                let valid = match (group, name) {
                    (GAME, "PackageName") => character_path(text),
                    (GAME, "AssetName") => text.ends_with("_C") && label(text),
                    (WATER | GACHA, _) => label(text),
                    _ => false,
                };
                if !valid {
                    return Err(fmt::Error);
                }
                write!(self, r#"{{"name":{},"number":0}}"#, verbatim(text))
            }
            Value::String(s) if valid_string(group, name, s) => {
                write!(self, "{}", verbatim(s))
            }
            _ => Err(fmt::Error),
        }
    }
}

fn valid_string(group: &str, name: &str, s: &str) -> bool {
    let folder = match group {
        GAME => return name == "SubPathString" && s.is_empty(),
        CAMERAS => return label(s),
        WATER => "/Game/Equippables/Finishers/WaterBlaster/",
        GACHA => "/Game/Equippables/Finishers/Gachapon/",
        _ => return false,
    };
    if name.starts_with("AresEquippableAttachmentComponentSlot_") {
        return s.is_empty();
    }
    let Some((path, asset)) = s.strip_prefix(folder).and_then(|v| v.split_once('.')) else {
        return false;
    };
    path.split('/').all(label) && path.rsplit('/').next() == Some(asset)
}

fn label(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
