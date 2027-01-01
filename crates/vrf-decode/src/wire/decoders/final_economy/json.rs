#![forbid(unsafe_code)]

//! Ordered handle/name/value triples preserve repeated names, sparse edits
//! and explicit zero writes. A failed render never publishes a partial tree.

use crate::{
    MAX_TOTAL_PATH_BYTES,
    reflection::{Body, Delta, InstanceCall, MemberValue, Name, Value},
};
use std::fmt::{self, Write};
use vrf_base::json::verbatim;
use vrf_records::{FieldRecord, FieldValue, PacketSchema};

pub(super) struct Budget(usize);

impl Budget {
    pub(super) fn new(fields: &[FieldRecord]) -> Self {
        Self(crate::wire::remaining_field_bytes(fields))
    }

    fn render(&mut self, encode: impl FnOnce(&mut Json) -> fmt::Result) -> Option<FieldValue> {
        let mut out = Json {
            text: String::new(),
            limit: self.0.min(MAX_TOTAL_PATH_BYTES),
        };
        encode(&mut out).ok()?;
        self.0 -= out.text.len();
        Some(FieldValue::Str(out.text))
    }

    pub(super) fn delta(
        &mut self,
        schema: PacketSchema<'_>,
        group: &str,
        delta: &Delta,
    ) -> Option<FieldValue> {
        self.render(|out| {
            write!(out, r#"{{"capacity":{},"edits":["#, delta.capacity)?;
            for (i, edit) in delta.edits.iter().enumerate() {
                out.separator(i)?;
                write!(out, r#"{{"index":{},"members":["#, edit.index)?;
                for (j, m) in edit.members.iter().enumerate() {
                    let handle = m.field.handle;
                    let (name, crc) = schema.field(group, handle).ok_or(fmt::Error)?;
                    if crc != m.field.compatible_checksum {
                        return Err(fmt::Error);
                    }
                    out.separator(j)?;
                    out.member(handle, name, &m.value)?;
                }
                out.write_str("]}")?;
            }
            out.write_str("]}")
        })
    }

    pub(super) fn omitted(&mut self, name: &str) -> Option<FieldValue> {
        self.render(|out| {
            write!(
                out,
                r#"{{"method":{},"omitted":true,"arguments":{{}}}}"#,
                verbatim(name)
            )
        })
    }

    pub(super) fn instance(&mut self, call: &InstanceCall) -> Option<FieldValue> {
        let body = match call.method.body {
            Body::ZeroBits => "empty",
            Body::Omitted => "omitted",
            Body::Parameters => "parameters",
        };
        self.render(|out| {
            write!(
                out,
                r#"{{"method":{},"body":"{body}","arguments":["#,
                verbatim(call.method.name)
            )?;
            for (i, arg) in call.arguments.iter().enumerate() {
                out.separator(i)?;
                out.member(arg.handle, arg.name, &arg.value)?;
            }
            out.write_str("]}")
        })
    }
}

struct Json {
    text: String,
    limit: usize,
}

impl Write for Json {
    fn write_str(&mut self, part: &str) -> fmt::Result {
        if part.len() > self.limit - self.text.len() {
            return Err(fmt::Error);
        }
        self.text.push_str(part);
        Ok(())
    }
}

impl Json {
    fn separator(&mut self, index: usize) -> fmt::Result {
        if index != 0 {
            self.write_char(',')?;
        }
        Ok(())
    }

    fn member(&mut self, handle: u32, name: &str, value: &MemberValue) -> fmt::Result {
        let MemberValue::Scalar(value) = value else {
            return Err(fmt::Error);
        };
        write!(
            self,
            r#"{{"handle":{handle},"name":{},"value":"#,
            verbatim(name)
        )?;
        match value {
            Value::Word(bytes) => write!(self, "{}", u32::from_le_bytes(*bytes))?,
            Value::Code(n) => write!(self, "{n}")?,
            Value::I32(n) => write!(self, "{n}")?,
            // This is the transmitted integer, even for an unresolved
            // DamageCauser. No actor identity is inferred from the number.
            Value::NetGuid(id) => write!(self, "{id}")?,
            Value::Name(Name::Inline { text, number }) => {
                write!(self, r#"{{"name":{},"number":{number}}}"#, verbatim(text))?;
            }
            Value::Text(tree) => write!(self, "{tree}")?,
            _ => return Err(fmt::Error),
        }
        self.write_char('}')
    }
}
