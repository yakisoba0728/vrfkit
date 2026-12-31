#![forbid(unsafe_code)]

//! Scalar rows use the existing sparse columns. Structured rows retain
//! edit order, explicit capacity changes and omitted arguments in JSON.
//! Formatting stops at the packet budget even inside a nested text tree.

use super::reflection::{Body, Delta, InstanceCall, MemberValue, Name, Value};
use crate::{FVector, MAX_TOTAL_PATH_BYTES};
use std::fmt::{self, Write};
use vrf_base::json::verbatim;
use vrf_records::{FieldRecord, FieldValue, PacketSchema};

mod traces;

pub(super) struct Output<'a> {
    schema: PacketSchema<'a>,
    remaining: usize,
}

struct Text<'a> {
    schema: PacketSchema<'a>,
    limit: usize,
    text: String,
}

impl Write for Text<'_> {
    fn write_str(&mut self, part: &str) -> fmt::Result {
        if part.len() > self.limit - self.text.len() {
            return Err(fmt::Error);
        }
        self.text.push_str(part);
        Ok(())
    }
}

impl<'a> Output<'a> {
    pub(super) fn new(schema: PacketSchema<'a>, fields: &[FieldRecord]) -> Self {
        Self {
            schema,
            remaining: crate::wire::remaining_field_bytes(fields).min(MAX_TOTAL_PATH_BYTES),
        }
    }

    fn text(&mut self, render: impl FnOnce(&mut Text<'_>) -> fmt::Result) -> Option<FieldValue> {
        let mut out = Text {
            schema: self.schema,
            limit: self.remaining,
            text: String::new(),
        };
        render(&mut out).ok()?;
        self.string(out.text)
    }

    fn string(&mut self, text: String) -> Option<FieldValue> {
        self.remaining = self.remaining.checked_sub(text.len())?;
        Some(FieldValue::Str(text))
    }

    pub(super) fn scalar(&mut self, value: Value) -> Option<FieldValue> {
        Some(match value {
            Value::Flag(v) => FieldValue::Bool(v),
            Value::Code(v) => FieldValue::I64(v.into()),
            Value::I32(v) => FieldValue::I64(v.into()),
            Value::U32(v) | Value::Packed(v) => FieldValue::I64(v.into()),
            Value::NetGuid(id) if reference(self.schema, id) => FieldValue::I64(id.into()),
            Value::I64(v) => FieldValue::I64(v),
            Value::U64(v) => FieldValue::I64(v.try_into().ok()?),
            Value::F32(v) => FieldValue::F64(v.into()),
            Value::F64(v) => FieldValue::F64(v),
            Value::String(s) | Value::Name(Name::Inline { text: s, number: 0 }) => {
                return self.string(s);
            }
            Value::Name(Name::Inline { text, number }) => {
                return self.text(|out| write!(out, "{text}_{}", number - 1));
            }
            Value::Name(Name::Index(i)) => return self.text(|out| write!(out, "{i}")),
            Value::Vector(v) | Value::Normal(v) if bounded(v) => {
                return self.text(|out| write!(out, "{v}"));
            }
            Value::Rotation(v) => return self.text(|out| write!(out, "{v}")),
            // Standalone transform components share the vector text
            // convention used by wall paths. Nested components are JSON.
            Value::Triple(xyz) if bounded(xyz.into()) => {
                return self.text(|out| write!(out, "{}", FVector::from(xyz)));
            }
            Value::AttributePath { .. } | Value::Text(_) => {
                return self.text(|out| out.atom(&value));
            }
            _ => return None,
        })
    }

    pub(super) fn array(&mut self, group: &str, delta: &Delta) -> Option<FieldValue> {
        self.text(|out| out.delta(group, delta))
    }

    pub(super) fn omitted(&mut self, method: &str) -> Option<FieldValue> {
        self.text(|out| {
            write!(
                out,
                r#"{{"method":{},"body":"omitted","arguments":[]}}"#,
                verbatim(method)
            )
        })
    }

    pub(super) fn call(&mut self, call: &InstanceCall) -> Option<FieldValue> {
        let method = call.method;
        let body = match method.body {
            Body::ZeroBits => "empty",
            Body::Omitted => return self.omitted(method.name),
            Body::Parameters => "parameters",
        };
        self.text(|out| {
            write!(
                out,
                r#"{{"method":{},"body":"{body}","arguments":"#,
                verbatim(method.name)
            )?;
            out.list(&call.arguments, |out, arg| {
                let group = method.parameters.ok_or(fmt::Error)?.path;
                out.member(group, arg.handle, arg.compatible_checksum, &arg.value)
            })?;
            out.write_char('}')
        })
    }
}

// Static objects must already have a package-map entry. Dynamic actors
// may open later in the stream, notably in a checkpoint's actor list.
fn reference(schema: PacketSchema<'_>, id: u32) -> bool {
    id < (1 << 21) && (id & 1 == 0 || schema.guid(id).is_some())
}

fn bounded(v: FVector) -> bool {
    v.to_array().iter().all(|x| x.abs() < 1_000_000.)
}

impl Text<'_> {
    fn list<T>(
        &mut self,
        items: &[T],
        mut render: impl FnMut(&mut Self, &T) -> fmt::Result,
    ) -> fmt::Result {
        self.write_char('[')?;
        for (i, item) in items.iter().enumerate() {
            if i != 0 {
                self.write_char(',')?;
            }
            render(self, item)?;
        }
        self.write_char(']')
    }

    fn delta(&mut self, group: &str, delta: &Delta) -> fmt::Result {
        write!(self, r#"{{"capacity":{},"edits":"#, delta.capacity)?;
        self.list(&delta.edits, |out, edit| {
            write!(out, r#"{{"index":{},"members":"#, edit.index)?;
            out.list(&edit.members, |out, m| {
                out.member(group, m.field.handle, m.field.compatible_checksum, &m.value)
            })?;
            out.write_char('}')
        })?;
        self.write_char('}')
    }

    fn member(&mut self, group: &str, handle: u32, crc: u32, value: &MemberValue) -> fmt::Result {
        let (name, checksum) = self.schema.field(group, handle).ok_or(fmt::Error)?;
        if crc != checksum {
            return Err(fmt::Error);
        }
        if let MemberValue::Scalar(Value::Code(code)) = value {
            if super::enums::signature(crc).is_some_and(|s| !s.verifies(name) || !s.observed(*code))
            {
                return Err(fmt::Error);
            }
        }
        write!(
            self,
            r#"{{"handle":{handle},"name":{},"value":"#,
            verbatim(name)
        )?;
        match value {
            MemberValue::Array(delta) => self.delta(group, delta)?,
            MemberValue::Empty => self.write_str("null")?,
            MemberValue::Opaque => return Err(fmt::Error),
            // The two announcer switch fields are exactly the empty
            // FString form of the corresponding declared VO arguments.
            MemberValue::Scalar(Value::Word([0, 0, 0, 0]))
                if matches!(crc, 4015796765 | 90970890) =>
            {
                self.write_str("\"\"")?;
            }
            // Preserve the validated subject's presence in a connection
            // update without copying its identifier into a text column.
            MemberValue::Scalar(Value::Redacted) if crc == 436080552 => {
                self.write_str(r#"{"redacted":true}"#)?;
            }
            MemberValue::Scalar(v) => self.atom(v)?,
        }
        self.write_char('}')
    }

    fn vector(&mut self, v: FVector) -> fmt::Result {
        if !bounded(v) {
            return Err(fmt::Error);
        }
        write!(self, "[{},{},{}]", v.x, v.y, v.z)
    }

    fn atom(&mut self, value: &Value) -> fmt::Result {
        match value {
            Value::Flag(x) => write!(self, "{x}"),
            Value::Code(n) => write!(self, "{n}"),
            Value::I32(n) => write!(self, "{n}"),
            Value::U32(n) | Value::Packed(n) => write!(self, "{n}"),
            Value::NetGuid(id) if reference(self.schema, *id) => write!(self, "{id}"),
            Value::I64(n) => write!(self, "{n}"),
            Value::U64(n) => write!(self, "{n}"),
            Value::F32(x) => write!(self, "{x}"),
            Value::F64(x) => write!(self, "{x}"),
            Value::String(s) => write!(self, "{}", verbatim(s)),
            Value::Name(Name::Index(i)) => write!(self, r#"{{"index":{i}}}"#),
            Value::Name(Name::Inline { text, number }) => {
                write!(self, r#"{{"name":{},"number":{number}}}"#, verbatim(text))
            }
            Value::AttributePath {
                name,
                owner_net_guid: id,
            } if reference(self.schema, *id) => {
                write!(
                    self,
                    r#"{{"name":{},"owner_net_guid":{id}}}"#,
                    verbatim(name)
                )
            }
            Value::Text(text) => write!(self, "{text}"),
            Value::Vector(v) | Value::Normal(v) => self.vector(*v),
            Value::Triple(v) => self.vector((*v).into()),
            Value::Rotation(r) => write!(self, "[{},{},{}]", r.pitch, r.yaw, r.roll),
            _ => Err(fmt::Error),
        }
    }
}
