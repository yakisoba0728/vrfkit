#![forbid(unsafe_code)]

//! Ground-volume fragments and unnamed component properties use different
//! evidence. The former bind a ClassNetCache window. The latter also need
//! the packet walker's active actor class and a unique supporting slot.

use super::{Json, Projection, reflection};
use reflection::{Fragment, MemberValue, Value};
use std::fmt::{self, Write};
use vrf_records::{FieldRecord, FieldValue};

impl Projection<'_> {
    pub fn patch_volume(self, row: &FieldRecord, actor_class: Option<&str>) -> Option<FieldValue> {
        if row.group_path.as_ref() != "PatchVolume" {
            return None;
        }
        let decoder = self.decoder();
        let scope = self.catalog.scope;
        if row.field_name.is_some() {
            let entries = decoder.ground_volume(self.schema, row, scope)?.ok()?;
            return Json::render(|s| {
                s.list(&entries, |out, entry| {
                    write!(
                        out,
                        r#"{{"handle":0,"bit_offset":{},"bit_count":{},"delta":"#,
                        entry.bit_offset, entry.bit_count
                    )?;
                    out.delta(
                        &entry.header,
                        &entry.deleted,
                        &entry.changes,
                        Json::fragment,
                    )?;
                    out.write_char('}')
                })
            });
        }

        let property = decoder
            .component_property(self.schema, row, scope, actor_class?)?
            .ok()?;
        Some(match property.value {
            MemberValue::Scalar(Value::Flag(v)) => FieldValue::Bool(v),
            MemberValue::Scalar(Value::NetGuid(v)) => FieldValue::I64(v.into()),
            MemberValue::Scalar(Value::I32(v)) if v >= 0 => FieldValue::I64(v.into()),
            MemberValue::Scalar(Value::Vector(v)) => Json::render(|s| s.vector(v.to_array()))?,
            MemberValue::Array(delta) if row.handle == 4 && delta.capacity == 1 => {
                let [edit] = delta.edits.as_slice() else {
                    return None;
                };
                let [child] = edit.members.as_slice() else {
                    return None;
                };
                let MemberValue::Scalar(Value::NetGuid(id)) = child.value else {
                    return None;
                };
                FieldValue::Str(format!("[{id}]"))
            }
            _ => return None,
        })
    }
}

impl Json {
    fn fragment(&mut self, item: &Fragment) -> fmt::Result {
        write!(self, r#"{{"replication_id":{}"#, item.replication_id)?;
        if let Some(v) = item.id {
            write!(self, r#","id":{v}"#)?;
        }
        if let Some(v) = item.active {
            write!(self, r#","active":{v}"#)?;
        }
        if let Some(v) = item.status {
            write!(self, r#","status":{v}"#)?;
        }
        if let Some(segments) = &item.segments {
            self.write_str(r#","segments":"#)?;
            self.list(segments, |s, [a, b]| write!(s, "[{a},{b}]"))?;
        }
        if let Some(points) = &item.points {
            self.write_str(r#","points":"#)?;
            self.list(points, |s, p| s.vector(p.to_array()))?;
        }
        for (key, values) in [("ceilings", &item.ceilings), ("distances", &item.distances)] {
            if let Some(values) = values {
                write!(self, r#","{key}":"#)?;
                self.list(values, |s, &v| write!(s, "{:?}", f64::from(v)))?;
            }
        }
        if item.junctions_cleared {
            self.write_str(r#","junctions_cleared":true"#)?;
        }
        if let Some(x) = item.grid_x {
            write!(self, r#","grid_x":{x}"#)?;
        }
        if let Some(y) = item.grid_y {
            write!(self, r#","grid_y":{y}"#)?;
        }
        for (key, value) in [
            ("travel_distance", item.travel_distance),
            ("ceiling", item.ceiling),
            ("floor", item.floor),
        ] {
            if let Some(value) = value {
                write!(self, r#","{key}":{:?}"#, f64::from(value))?;
            }
        }
        self.write_char('}')
    }
}
