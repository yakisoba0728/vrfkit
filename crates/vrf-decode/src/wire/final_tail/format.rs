#![forbid(unsafe_code)]

//! Render only the wire atoms admitted by this projection. Pending text
//! is bounded while formatting and charged only on success.

use super::super::reflection::{Delta, Member, MemberValue, Value};
use crate::{MAX_TOTAL_PATH_BYTES, replicated};
use std::fmt::{self, Write};
use vrf_base::json::verbatim;
use vrf_records::{FieldRecord, FieldValue, PacketSchema};

#[derive(Clone, Copy)]
pub(super) struct Budget(usize);

struct Text {
    value: String,
    limit: usize,
}

impl Write for Text {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if s.len() > self.limit - self.value.len() {
            return Err(fmt::Error);
        }
        self.value.push_str(s);
        Ok(())
    }
}

impl Budget {
    pub(super) fn new(fields: &[FieldRecord]) -> Self {
        Self(crate::wire::remaining_field_bytes(fields))
    }

    pub(super) fn text(
        &mut self,
        render: impl FnOnce(&mut dyn Write) -> fmt::Result,
    ) -> Option<FieldValue> {
        let mut out = Text {
            value: String::new(),
            limit: self.0.min(MAX_TOTAL_PATH_BYTES),
        };
        render(&mut out).ok()?;
        self.0 -= out.value.len();
        Some(FieldValue::Str(out.value))
    }

    pub(super) fn delta(
        &mut self,
        schema: PacketSchema<'_>,
        group: &str,
        row: &FieldRecord,
        delta: &Delta,
    ) -> Option<FieldValue> {
        self.text(|out| {
            write!(out, r#"{{"capacity":{},"edits":["#, delta.capacity)?;
            for (i, edit) in delta.edits.iter().enumerate() {
                if i != 0 {
                    out.write_char(',')?;
                }
                write!(out, r#"{{"index":{},"members":["#, edit.index)?;
                for (j, m) in edit.members.iter().enumerate() {
                    if j != 0 {
                        out.write_char(',')?;
                    }
                    let handle = m.field.handle;
                    let (name, crc) = schema.field(group, handle).ok_or(fmt::Error)?;
                    if m.field.compatible_checksum != crc {
                        return Err(fmt::Error);
                    }
                    write!(
                        out,
                        r#"{{"handle":{handle},"name":{},"value":"#,
                        verbatim(name)
                    )?;
                    match m.value {
                        MemberValue::Scalar(Value::NetGuid(n) | Value::Packed(n)) => {
                            write!(out, "{n}")?
                        }
                        MemberValue::Scalar(Value::Code(n)) => write!(out, "{n}")?,
                        MemberValue::Scalar(Value::F32(n)) => write!(out, "{:?}", f64::from(n))?,
                        MemberValue::Scalar(Value::Vector(v)) => {
                            write!(out, "[{:?},{:?},{:?}]", v.x, v.y, v.z)?
                        }
                        MemberValue::Opaque if crc == 813012124 => patch_point(out, row, m)?,
                        _ => return Err(fmt::Error),
                    }
                    out.write_char('}')?;
                }
                out.write_str("]}")?;
            }
            out.write_str("]}")
        })
    }
}

// Only the declared FalliblePoint may retain a non-finite vector. Read
// integer words from its exact subwindow so NaN payloads cannot be lost
// through arithmetic, float normalization or JSON number formatting.
fn patch_point(out: &mut dyn Write, row: &FieldRecord, m: &Member) -> fmt::Result {
    if m.bit_count != 192 {
        return Err(fmt::Error);
    }
    let raw = row.raw_bits.as_deref().ok_or(fmt::Error)?;
    let mut bits = replicated::window(raw, row.bit_count).map_err(|_| fmt::Error)?;
    bits.skip_bits(m.bit_offset.into())
        .map_err(|_| fmt::Error)?;
    let mut point = bits.sub_reader(192).map_err(|_| fmt::Error)?;
    out.write_char('[')?;
    for i in 0..3 {
        if i != 0 {
            out.write_char(',')?;
        }
        let word = point.read_u64().map_err(|_| fmt::Error)?;
        let axis = f64::from_bits(word);
        if axis.is_finite() {
            write!(out, "{axis:?}")?;
        } else {
            write!(out, r#"{{"nonfinite_bits":"0x{word:016x}"}}"#)?;
        }
    }
    out.write_char(']')
}
