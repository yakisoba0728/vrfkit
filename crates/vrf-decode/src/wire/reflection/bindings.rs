#![forbid(unsafe_code)]

//! Verify the enclosing declaration, the actual field and its owning actor
//! before interpreting the transmitted bytes. Nested array members resolve
//! relative to their immediate parent, while retaining the root checksum.

use super::{Binding, Decoder, Delta, Error, Field, Name, Result, Scope, Value, particles};
use crate::{
    EffectArrayKind, decode_effect_blob_json,
    replicated::{self, delta, value},
    wire::Packet,
};
use vrf_data::{
    Catalog, DeclarationKey as Key, DeclarationKind as K, enums,
    reflection::{Bindings, Layout, LiveBinding},
};
use vrf_records::{FieldDeclaration, FieldRecord, FieldValue, NetFieldExportGroup, PacketSchema};

#[derive(Clone, Debug, PartialEq)]
pub struct ScalarUpdate {
    pub binding: &'static Binding,
    pub value: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArrayUpdate {
    pub binding: &'static Binding,
    pub delta: Delta,
}

pub(super) fn consistent(field: &FieldValue, value: &Value) -> bool {
    use FieldValue as F;
    match (field, value) {
        (F::None, _) => true,
        (F::Bool(x), Value::Flag(v)) => x == v,
        (F::I64(x), Value::Code(v)) => *x == i64::from(*v),
        (F::I64(x), Value::I32(v)) => *x == i64::from(*v),
        (F::I64(x), Value::I64(v)) => x == v,
        (F::I64(x), Value::NetGuid(v) | Value::U32(v) | Value::Packed(v)) => *x == i64::from(*v),
        (F::F64(x), Value::F64(v)) => x.to_bits() == v.to_bits(),
        (F::F64(x), Value::F32(v)) => x.to_bits() == f64::from(*v).to_bits(),
        (F::Str(x), Value::String(v)) => x == v,
        (F::Str(x), Value::Vector(v)) => x == &v.to_string(),
        (F::Str(x), Value::Rotation(v)) => x == &v.to_string(),
        (F::Str(x), Value::Text(v)) => x == &v.to_json(),
        (F::Str(x), Value::Name(name)) => match name {
            Name::Index(i) => x == &i.to_string(),
            Name::Inline { text, number: 0 } => x == text,
            Name::Inline { text, number } => x == &format!("{text}_{}", number - 1),
        },
        _ => false,
    }
}

pub(in crate::wire) fn live<'a>(
    schema: PacketSchema<'a>,
    row: &'a FieldRecord,
    field: FieldDeclaration<'a>,
    checksum: u32,
) -> Option<LiveBinding<'a>> {
    let path = row.group_path.as_ref();
    let slots = schema.slot_count(path)?;
    let parameter = field.group_path != path;
    let kind = if parameter { K::Parameter } else { K::Property };
    let physical = Key::new(field.group_path, field.name, field.handle, checksum, kind)?;
    let (receiver, parameter) = if parameter {
        let (function, crc) = schema.field(path, row.handle)?;
        let outer = Key::new(path, function, row.handle, crc, K::Function)?;
        (
            outer,
            Some((physical, schema.slot_count(field.group_path)?)),
        )
    } else {
        (physical, None)
    };
    Some(LiveBinding {
        receiver,
        slots,
        parameter,
        row_name: row.field_name.as_deref()?,
        actor: row.actor_net_guid,
        object: row.object_net_guid,
    })
}

fn counter(schema: PacketSchema<'_>, b: &Binding) -> bool {
    b.counter()
        .is_none_or(|key| schema.field(key.group(), key.handle()) == Some((key.name(), key.crc())))
}

impl Decoder {
    pub fn scalar_bindings(self, crc: u32, scope: Scope) -> impl Iterator<Item = &'static Binding> {
        self.catalog(scope).bindings(Bindings::Properties, crc)
    }
    pub fn array_bindings(self, crc: u32, scope: Scope) -> impl Iterator<Item = &'static Binding> {
        self.catalog(scope).bindings(Bindings::Arrays, crc)
    }

    pub(super) fn resolve(
        self,
        table: Bindings,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Option<Result<&'static Binding>> {
        let crc = row.compatible_checksum?;
        if table.by_checksum(crc).len() == 0 {
            return None;
        }
        if table.by_receiver(crc, &row.group_path).len() == 0 {
            return Some(Err(Error::Scope));
        }
        let Some(field) = schema.declaration(row) else {
            return Some(Err(Error::Declaration));
        };
        let binding = live(schema, row, field, crc)
            .and_then(|context| self.catalog(scope).resolve(table, context));
        Some(binding.ok_or(Error::Scope))
    }

    pub fn scalar(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Option<Result<ScalarUpdate>> {
        Some(
            self.resolve(Bindings::Properties, schema, row, scope)?
                .and_then(|binding| {
                    if !counter(schema, binding) {
                        return Err(Error::Declaration);
                    }
                    let raw = row.raw_bits.as_deref().ok_or(Error::Projection)?;
                    let value =
                        value::decode(raw, row.bit_count, binding.kind().ok_or(Error::Scope)?)?;
                    if !consistent(&row.value, &value) {
                        return Err(Error::Projection);
                    }
                    Ok(ScalarUpdate { binding, value })
                }),
        )
    }

    pub fn scalars(
        self,
        packet: Packet<'_>,
        scope: Scope,
    ) -> impl Iterator<Item = (usize, Result<ScalarUpdate>)> {
        packet
            .fields
            .iter()
            .enumerate()
            .filter_map(move |(i, r)| self.scalar(packet.schema, r, scope).map(|v| (i, v)))
    }

    pub fn array(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Option<Result<ArrayUpdate>> {
        Some(
            self.resolve(Bindings::Arrays, schema, row, scope)?
                .and_then(|binding| {
                    let raw = row.raw_bits.as_deref().ok_or(Error::Projection)?;
                    let group = schema
                        .group(binding.field_group())
                        .ok_or(Error::Declaration)?;
                    let root = Field {
                        handle: binding.field_handle(),
                        compatible_checksum: binding.compatible_checksum,
                    };
                    let catalog = self.catalog(scope);
                    let crc = root.compatible_checksum;
                    let delta = delta::decode(
                        raw,
                        row.bit_count,
                        root,
                        catalog.resize(crc),
                        |parent, h| member(catalog, group, crc, parent, h),
                    )
                    .map_err(|e| match e {
                        replicated::Error::Scope => Error::Declaration,
                        _ => Error::Wire(e),
                    })?;
                    if !row.value.is_none() {
                        let label = &group.get_field(root.handle).ok_or(Error::Declaration)?.name;
                        let kind =
                            EffectArrayKind::from_param_name(label).ok_or(Error::Projection)?;
                        let expected = decode_effect_blob_json(kind, raw, row.bit_count)
                            .map_err(|_| Error::Projection)?;
                        if row.value_str() != Some(&expected) {
                            return Err(Error::Projection);
                        }
                    }
                    Ok(ArrayUpdate { binding, delta })
                }),
        )
    }

    pub fn arrays(
        self,
        packet: Packet<'_>,
        scope: Scope,
    ) -> impl Iterator<Item = (usize, Result<ArrayUpdate>)> {
        packet
            .fields
            .iter()
            .enumerate()
            .filter_map(move |(i, r)| self.array(packet.schema, r, scope).map(|v| (i, v)))
    }
}

fn member(
    catalog: Catalog,
    group: &NetFieldExportGroup,
    root: u32,
    parent: Field,
    h: u32,
) -> Option<(u32, Layout)> {
    let field = group.get_field(h).filter(|d| d.handle == h)?;
    let crc = field.compatible_checksum;
    let rel = h.checked_sub(parent.handle)?;
    let spec = catalog.member(root, parent.compatible_checksum, rel, crc, &field.name)?;
    if let Some(cpp) = spec.repeated_type {
        let inner = group.repeated_array_element(parent.handle, cpp, spec.enum_width)?;
        if inner.handle != h {
            return None;
        }
    }
    if !particles::verifies(parent.compatible_checksum, rel, &field.name, crc)
        || enums::signature(crc).is_some_and(|v| v.nested && !v.verifies(&field.name))
    {
        return None;
    }
    let layout = match spec.layout {
        Layout::Array(_) => Layout::Array(catalog.resize(crc)),
        other => other,
    };
    Some((crc, layout))
}
