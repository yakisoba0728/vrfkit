#![forbid(unsafe_code)]

//! Bounded JSON for sparse deltas and calls. Keep duplicate display names
//! distinct by physical handle and never repeat a subject identifier.

use crate::{
    MAX_TOTAL_PATH_BYTES,
    wire::reflection::{Delta, MemberValue, Name, Value},
};
use std::fmt::{self, Write};
use vrf_base::json::verbatim;
use vrf_records::{FieldValue, NetFieldExportGroup};

pub(super) struct Text {
    data: String,
    left: usize,
}

impl Write for Text {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.left = self.left.checked_sub(s.len()).ok_or(fmt::Error)?;
        self.data.push_str(s);
        Ok(())
    }
}

impl Text {
    pub(super) fn render(
        free: usize,
        f: impl FnOnce(&mut Self) -> fmt::Result,
    ) -> Option<FieldValue> {
        let mut out = Self {
            data: String::new(),
            left: free.min(MAX_TOTAL_PATH_BYTES),
        };
        f(&mut out).ok()?;
        Some(FieldValue::Str(out.data))
    }

    pub(super) fn delta(&mut self, group: &NetFieldExportGroup, delta: &Delta) -> fmt::Result {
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
                let h = member.field.handle;
                let field = group.get_field(h).ok_or(fmt::Error)?;
                if field.compatible_checksum != member.field.compatible_checksum {
                    return Err(fmt::Error);
                }
                write!(
                    self,
                    r#"{{"handle":{h},"name":{},"value":"#,
                    verbatim(&field.name)
                )?;
                // The two VO switches encode an empty FString as a zero length.
                match (&member.value, field.compatible_checksum) {
                    (MemberValue::Scalar(Value::Word([0, 0, 0, 0])), 4015796765 | 90970890) => {
                        self.write_str("\"\"")?
                    }
                    _ => self.member(group, &member.value)?,
                }
                self.write_char('}')?;
            }
            self.write_str("]}")?;
        }
        self.write_str("]}")
    }

    pub(super) fn member(
        &mut self,
        group: &NetFieldExportGroup,
        value: &MemberValue,
    ) -> fmt::Result {
        match value {
            MemberValue::Array(delta) => self.delta(group, delta),
            MemberValue::Scalar(v) => self.atom(v),
            MemberValue::Empty => self.write_str("null"),
            MemberValue::Opaque => Err(fmt::Error),
        }
    }

    fn atom(&mut self, v: &Value) -> fmt::Result {
        match v {
            Value::Flag(n) => write!(self, "{n}"),
            Value::Code(n) => write!(self, "{n}"),
            Value::NetGuid(n) | Value::Packed(n) | Value::U32(n) => write!(self, "{n}"),
            Value::I32(n) => write!(self, "{n}"),
            Value::I64(n) => write!(self, "{n}"),
            Value::F32(n) => write!(self, "{:?}", f64::from(*n)),
            Value::F64(n) => write!(self, "{n:?}"),
            Value::Vector(v) => write!(self, "[{:?},{:?},{:?}]", v.x, v.y, v.z),
            Value::Rotation(r) => write!(self, "[{:?},{:?},{:?}]", r.pitch, r.yaw, r.roll),
            Value::Triple([a, b, c]) => write!(self, "[{a:?},{b:?},{c:?}]"),
            Value::Name(Name::Inline { text, number }) => {
                write!(self, r#"{{"text":{},"number":{number}}}"#, verbatim(text))
            }
            Value::Name(Name::Index(i)) => write!(self, r#"{{"index":{i}}}"#),
            Value::Redacted => self.write_str(r#"{"redacted":true}"#),
            Value::String(s) => write!(self, "{}", verbatim(s)),
            _ => Err(fmt::Error),
        }
    }
}

pub(super) fn scalar(value: &Value) -> Option<FieldValue> {
    Some(match value {
        Value::Flag(b) => FieldValue::Bool(*b),
        Value::Code(v) => FieldValue::I64((*v).into()),
        Value::I32(v) => FieldValue::I64((*v).into()),
        Value::U32(v) | Value::NetGuid(v) | Value::Packed(v) => FieldValue::I64((*v).into()),
        Value::F32(v) => FieldValue::F64((*v).into()),
        Value::F64(v) => FieldValue::F64(*v),
        Value::Vector(v) => FieldValue::Str(v.to_string()),
        Value::Triple(v) => FieldValue::Str(crate::FVector::from(*v).to_string()),
        Value::Rotation(v) => FieldValue::Str(v.to_string()),
        Value::Name(Name::Inline { text, number })
            if text.len() <= 96
                && !text.is_empty()
                && text
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b' ')) =>
        {
            FieldValue::Str(if *number == 0 {
                text.clone()
            } else {
                format!("{text}_{}", number - 1)
            })
        }
        _ => return None,
    })
}
