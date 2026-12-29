#![forbid(unsafe_code)]

//! Complete method observations. A call is accepted only when the ordered
//! parameter mask, live signatures and original payload all agree. Derived
//! array rows can precede the retained parent but cannot replace it.

use super::{
    ArrayUpdate, Body, Decoder, Error, Kind, MemberValue, Method, ParameterGroup, ParameterKind,
    Result, Scope, Value, bindings::consistent, packed,
};
use crate::{
    FTextTree,
    replicated::value,
    wire::{LiveSchema, same_source},
};
use vrf_base::Cursor;
use vrf_data::{Catalog, enums, reflection::parameter_name};
use vrf_records::{FieldRecord, PacketSchema};

pub use vrf_data::reflection::Parameter as ParameterBinding;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArgumentSource {
    Named,
    Handles { agreeing: Option<ParameterGroup> },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModifierChange<'a> {
    Boolean {
        calling_player: u32,
        new_value: Option<bool>,
    },
    Choice {
        calling_player: u32,
        selected_display_name: &'a FTextTree,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Parameter {
    pub name: &'static str,
    pub compatible_checksum: u32,
    pub handle: u32,
    pub kind: ParameterKind,
    pub row_index: usize,
    pub bit_offset: u32,
    pub bit_count: u32,
    pub value: ParameterValue,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ParameterValue {
    Scalar(Value),
    Array(ArrayUpdate),
}

#[derive(Clone, Debug, PartialEq)]
pub struct MethodCall {
    pub method: &'static Method,
    pub argument_source: ArgumentSource,
    pub payload_bits: u32,
    pub parameter_bits: u32,
    pub arguments: Vec<Parameter>,
}

impl MethodCall {
    pub fn argument(&self, handle: u32) -> Option<&Parameter> {
        let index = self
            .arguments
            .binary_search_by_key(&handle, |p| p.handle)
            .ok()?;
        self.arguments.get(index)
    }
    pub fn named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Parameter> {
        self.arguments.iter().filter(move |p| p.name == name)
    }
    pub fn scalar(&self, handle: u32) -> Option<&Value> {
        let ParameterValue::Scalar(value) = &self.argument(handle)?.value else {
            return None;
        };
        Some(value)
    }
    pub fn array(&self, handle: u32) -> Option<&ArrayUpdate> {
        let ParameterValue::Array(value) = &self.argument(handle)?.value else {
            return None;
        };
        Some(value)
    }
    pub fn modifier_change(&self) -> Option<ModifierChange<'_>> {
        if self.method.name != "ClientNotifyValueChanged" {
            return None;
        }
        let Value::NetGuid(calling_player) = *self.scalar(0)? else {
            return None;
        };
        let new_value = match self.scalar(1) {
            Some(Value::Text(t)) => {
                return Some(ModifierChange::Choice {
                    calling_player,
                    selected_display_name: t,
                });
            }
            Some(Value::Flag(v)) => Some(*v),
            None => None,
            _ => return None,
        };
        Some(ModifierChange::Boolean {
            calling_player,
            new_value,
        })
    }
}

impl Decoder {
    pub fn method_bindings(
        self,
        receiver: &str,
        handle: u32,
        scope: Scope,
    ) -> impl Iterator<Item = &'static Method> + use<> {
        self.catalog(scope).methods(receiver, handle)
    }
    pub fn parameter_binding(
        self,
        method: &Method,
        handle: u32,
        scope: Scope,
    ) -> Option<ParameterBinding> {
        self.catalog(scope).parameter(method, handle).copied()
    }

    pub fn method_call<'a>(
        self,
        schema: impl Into<LiveSchema<'a>>,
        scope: Scope,
        source: &[FieldRecord],
        raw: &[u8],
        bits: u32,
    ) -> Result<MethodCall> {
        let live = schema.into();
        if !crate::is_zero_padded(raw, bits) {
            return Err(Error::Framing);
        }
        let payload = Cursor::with_bit_len(raw, bits.into()).map_err(|_| Error::Framing)?;
        let params = source
            .iter()
            .find(|r| r.compatible_checksum.is_some())
            .and_then(|r| live.schema.declaration(r))
            .map(|d| d.group_path);
        self.call_window(live, scope, source, params, payload)
    }

    pub(crate) fn call_window(
        self,
        live: LiveSchema<'_>,
        scope: Scope,
        source: &[FieldRecord],
        params: Option<&str>,
        payload: Cursor<'_>,
    ) -> Result<MethodCall> {
        let schema = live.schema;
        let first = source.first().ok_or(Error::Projection)?;
        let payload_bits = u32::try_from(payload.remaining()).map_err(|_| Error::Framing)?;
        let body = match payload_bits {
            0 => Body::ZeroBits,
            9 => Body::Omitted,
            _ => Body::Parameters,
        };
        let receiver = &first.group_path;
        let (name, crc) = schema
            .field(receiver, first.handle)
            .ok_or(Error::Declaration)?;
        let slots = schema.slot_count(receiver).ok_or(Error::Declaration)?;
        let component = match first.object_net_guid {
            Some(id) if id == 0 || id == first.actor_net_guid => return Err(Error::Declaration),
            Some(_) => true,
            None => false,
        };
        let mut choices = self
            .method_bindings(receiver, first.handle, scope)
            .filter(|m| {
                m.name == name
                    && m.compatible_checksum == crc
                    && m.slots == slots
                    && m.body == body
                    && first.actor_net_guid != 0
                    && m.component == component
            });
        let candidate = choices.next().ok_or(Error::Declaration)?;
        let Some(group) = candidate.parameters else {
            return marker(candidate, source, payload);
        };
        if schema.slot_count(group.path) != Some(group.slots) {
            return Err(Error::Declaration);
        }
        let catalog = self.catalog(scope);
        let origin = origin(catalog, live, first, group, params)?;
        let ctx = Arguments {
            catalog,
            schema,
            group,
            origin,
            function: candidate.name,
        };
        let (mask, arguments, parameter_bits) =
            ctx.read(first, source, payload.remaining_span().cursor())?;
        let method = std::iter::once(candidate)
            .chain(choices)
            .find(|m| m.transmitted == mask && m.parameters == Some(group))
            .ok_or(Error::Framing)?;
        Ok(MethodCall {
            method,
            argument_source: origin,
            payload_bits,
            parameter_bits,
            arguments,
        })
    }
}

fn marker(method: &'static Method, rows: &[FieldRecord], mut r: Cursor<'_>) -> Result<MethodCall> {
    let [row] = rows else {
        return Err(Error::Framing);
    };
    if row.compatible_checksum.is_some()
        || row.field_name.as_deref() != Some(method.name)
        || !row.value.is_none()
    {
        return Err(Error::Declaration);
    }
    match (method.body, row.bit_count, row.raw_bits.as_deref()) {
        (Body::ZeroBits, 0, None) if r.at_end() => {}
        (Body::Omitted, 9, Some([0, 0])) if r.read_bits(9) == Ok(0) && r.at_end() => {}
        _ => return Err(Error::Framing),
    }
    Ok(MethodCall {
        method,
        argument_source: ArgumentSource::Named,
        payload_bits: row.bit_count,
        parameter_bits: 0,
        arguments: Vec::new(),
    })
}

fn origin(
    catalog: Catalog,
    live: LiveSchema<'_>,
    row: &FieldRecord,
    group: ParameterGroup,
    supplied: Option<&str>,
) -> Result<ArgumentSource> {
    let Some(modifier) = catalog.handle_modifier(&row.group_path) else {
        return (supplied == Some(group.path))
            .then_some(ArgumentSource::Named)
            .ok_or(Error::Declaration);
    };
    let obj = row.object_net_guid.ok_or(Error::Declaration)?;
    let schema = live.schema;
    let paths = live
        .groups
        .ok_or(Error::Declaration)?
        .iter()
        .map(|g| g.path.as_str());
    if supplied.is_some()
        || modifier.parameters() != group
        || (obj | row.actor_net_guid) & 1 != 0
        || schema.guid(obj) != Some((modifier.component(), Some(row.actor_net_guid)))
        || !modifier.supported(paths, |p| schema.slot_count(p), |p, h| schema.field(p, h))
    {
        return Err(Error::Declaration);
    }
    Ok(ArgumentSource::Handles {
        agreeing: modifier.agreeing(),
    })
}

fn accepted_placeholder(name: &str, bits: u32, v: &Value) -> bool {
    match (name, bits, v) {
        ("CallingPlayer", 8, Value::NetGuid(id)) => *id != 0 && id & 1 == 0,
        ("NewValue", 1, Value::Flag(_)) => true,
        ("SelectedDisplayName", 689 | 713, Value::Text(text)) => {
            matches!(text.as_ref(),FTextTree::StringTable{flags:0,table,key} if table.number==0 && [&table.name,key].iter().all(|s|!s.is_empty() && !s.contains('\0')))
        }
        _ => false,
    }
}

struct Arguments<'a> {
    catalog: Catalog,
    schema: PacketSchema<'a>,
    group: ParameterGroup,
    origin: ArgumentSource,
    function: &'static str,
}

impl Arguments<'_> {
    fn read(
        &self,
        first: &FieldRecord,
        source: &[FieldRecord],
        mut r: Cursor<'_>,
    ) -> Result<(u64, Vec<Parameter>, u32)> {
        if r.read_bit() != Ok(false) {
            return Err(Error::Framing);
        }
        let mut mask = 0;
        let mut args = Vec::with_capacity(source.len().min(self.group.slots as usize));
        let mut total = 0u32;
        let mut index = 0;
        while let Some(h) = packed(&mut r)?.checked_sub(1) {
            if h >= self.group.slots || h >= 64 || 1u64 << h <= mask {
                return Err(Error::Framing);
            }
            mask |= 1u64 << h;
            let count = packed(&mut r)?;
            let offset = r.bit_pos() as u32;
            let span = r.sub_reader(count.into()).map_err(|_| Error::Framing)?;
            let start = index;
            let row = loop {
                let row = source.get(index).ok_or(Error::Projection)?;
                if row.handle != first.handle || !same_source(first, row) {
                    return Err(Error::Declaration);
                }
                if self.origin != ArgumentSource::Named || row.compatible_checksum.is_some() {
                    break row;
                }
                index += 1;
            };
            let raw = row.raw_bits.as_deref().ok_or(Error::Projection)?;
            if count != row.bit_count || !span.matches_remaining(raw, count.into()) {
                return Err(Error::Projection);
            }
            let param = self.parameter(row, h, index, offset)?;
            check_children(row, &source[start..index], &param.value)?;
            total = total.checked_add(count).ok_or(Error::Framing)?;
            args.push(param);
            index += 1;
        }
        if !r.at_end() || mask == 0 || index != source.len() {
            return Err(Error::Framing);
        }
        Ok((mask, args, total))
    }

    fn parameter(
        &self,
        row: &FieldRecord,
        handle: u32,
        row_index: usize,
        bit_offset: u32,
    ) -> Result<Parameter> {
        let spec = self
            .catalog
            .argument(self.group, handle)
            .ok_or(Error::Declaration)?;
        let (name, crc) = self
            .schema
            .field(self.group.path, handle)
            .ok_or(Error::Declaration)?;
        let label = row.field_name.as_deref().and_then(|s| s.split_once('.'));
        let valid = match self.origin {
            ArgumentSource::Named => {
                row.compatible_checksum == Some(crc) && label == Some((self.function, name))
            }
            ArgumentSource::Handles { .. } => {
                row.compatible_checksum.is_none()
                    && row.value.is_none()
                    && matches!(
                        (handle, label),
                        (0, Some(("ClientNotifyValueChanged", "_h0")))
                            | (1, Some(("ClientNotifyValueChanged", "_h1")))
                    )
            }
        };
        if !valid || spec.compatible_checksum != crc || !parameter_name(name, spec.name, crc) {
            return Err(Error::Declaration);
        }
        let kind = spec.kind;
        let bit_count = row.bit_count;
        let scalar = |k| {
            let raw = row.raw_bits.as_deref().ok_or(Error::Projection)?;
            let v = value::decode(raw, bit_count, k)?;
            if !consistent(&row.value, &v)
                || (self.origin != ArgumentSource::Named
                    && !accepted_placeholder(name, bit_count, &v))
            {
                return Err(Error::Projection);
            }
            Ok(ParameterValue::Scalar(v))
        };
        let value = match kind {
            ParameterKind::Array => ParameterValue::Array(
                Decoder(self.catalog.build)
                    .array(self.schema, row, self.catalog.scope)
                    .ok_or(Error::Declaration)??,
            ),
            ParameterKind::Scalar(k) => scalar(k)?,
            ParameterKind::Enum(width) => {
                if !enums::signature(crc)
                    .is_some_and(|s| !s.nested && s.width == width && s.verifies(name))
                {
                    return Err(Error::Declaration);
                }
                scalar(Kind::Code(width))?
            }
        };
        Ok(Parameter {
            name: spec.name,
            compatible_checksum: crc,
            handle,
            kind,
            row_index,
            bit_offset,
            bit_count,
            value,
        })
    }
}

fn child_label(crc: u32) -> Option<&'static str> {
    Some(match crc {
        3965480401 => "WorldLocation",
        428236735 => "ElapsedSeconds",
        3297288707 => "Location",
        3164680651 => "Velocity",
        2283422916 => "SpottedCharacter",
        18986202 => "CharacterPosition",
        2985638132 => "ChangedComponent",
        2384793873 => "LifeResult",
        1890135745 => "DeltaLife",
        592661714 => "bAliveAfterChange",
        _ => return None,
    })
}

fn check_children(
    parent: &FieldRecord,
    children: &[FieldRecord],
    v: &ParameterValue,
) -> Result<()> {
    if children.is_empty() {
        return Ok(());
    }
    let ParameterValue::Array(update) = v else {
        return Err(Error::Framing);
    };
    let prefix = parent.field_name.as_deref().ok_or(Error::Projection)?;
    let raw = parent.raw_bits.as_deref().ok_or(Error::Projection)?;
    let root = Cursor::with_bit_len(raw, parent.bit_count.into()).map_err(|_| Error::Projection)?;
    let mut rows = children.iter();
    for edit in &update.delta.edits {
        for member in &edit.members {
            let row = rows.next().ok_or(Error::Projection)?;
            let MemberValue::Scalar(value) = &member.value else {
                return Err(Error::Projection);
            };
            let label = child_label(member.field.compatible_checksum).ok_or(Error::Projection)?;
            let (index, field) = row
                .field_name
                .as_deref()
                .and_then(|name| {
                    name.strip_prefix(prefix)?
                        .strip_prefix('[')?
                        .split_once("].")
                })
                .ok_or(Error::Projection)?;
            let bits = member.bit_count.into();
            let raw = row.raw_bits.as_deref().ok_or(Error::Projection)?;
            let mut cursor = root.clone();
            if row.bit_count != member.bit_count
                || field != label
                || index.parse::<u32>() != Ok(edit.index)
                || !consistent(&row.value, value)
                || cursor.skip_bits(member.bit_offset.into()).is_err()
                || !cursor
                    .sub_reader(bits)
                    .is_ok_and(|p| p.matches_remaining(raw, bits))
            {
                return Err(Error::Projection);
            }
        }
    }
    if rows.next().is_some() {
        return Err(Error::Projection);
    }
    Ok(())
}
