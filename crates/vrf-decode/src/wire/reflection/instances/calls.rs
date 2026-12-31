#![forbid(unsafe_code)]

//! Decode precisely one unresolved call. An unnamed native map-targeting
//! row already has a function handle. Every other candidate carries its
//! handle and body length in the retained bytes.

use super::super::{Body, ParameterGroup, packed};
use super::{
    Decoder, Delta, Error, InstanceMethod, InstanceSource, MemberValue, Result, Scope, Value, base,
    checks, declared, matches_open, member_error, registered_class,
};
use crate::{
    Catalog, FVector,
    replicated::{
        self,
        delta::{self, Field, Layout},
        value,
    },
};
use smallvec::SmallVec;
use vrf_base::{BitSpan, Cursor};
use vrf_data::reflection::{INSTANCE_METHODS, InstanceParameter, spelling};
use vrf_records::{
    ActorRecord, FieldRecord, PacketSchema, UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as WHOLE,
};

const MAP: &str = "/Script/ShooterGame.MapTargetingStateComponent_ClassNetCache";

#[derive(Clone, Debug, PartialEq)]
pub struct InstanceArgument {
    pub handle: u32,
    pub name: &'static str,
    pub compatible_checksum: u32,
    pub bit_offset: u32,
    pub bit_count: u32,
    pub value: MemberValue,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InstanceCall {
    pub method: &'static InstanceMethod,
    pub body_bit_offset: u32,
    pub body_bit_count: u32,
    pub arguments: Vec<InstanceArgument>,
}

impl InstanceCall {
    pub fn argument(&self, handle: u32) -> Option<&InstanceArgument> {
        self.arguments.iter().find(|p| p.handle == handle)
    }
    pub fn scalar(&self, handle: u32) -> Option<&Value> {
        let MemberValue::Scalar(v) = &self.argument(handle)?.value else {
            return None;
        };
        Some(v)
    }
    pub fn array(&self, handle: u32) -> Option<&Delta> {
        let MemberValue::Array(v) = &self.argument(handle)?.value else {
            return None;
        };
        Some(v)
    }
    pub fn damage_response(&self) -> Option<u32> {
        let ("MulticastKillOrAssist", Value::NetGuid(id)) = (self.method.name, self.scalar(1)?)
        else {
            return None;
        };
        Some(*id)
    }
    pub fn phase_code(&self) -> Option<u8> {
        let ("OnPhaseChangeEvent", Value::Code(code)) = (self.method.name, self.scalar(0)?) else {
            return None;
        };
        Some(*code)
    }
    pub fn life(&self) -> Option<(Option<f32>, bool)> {
        let ("MulticastNotifySetLife", Value::Flag(alive)) = (self.method.name, self.scalar(1)?)
        else {
            return None;
        };
        let amount = match self.scalar(0) {
            None => None,
            Some(Value::F32(v)) => Some(*v),
            Some(_) => return None,
        };
        Some((amount, *alive))
    }
    pub fn map_locations(&self) -> Option<Vec<FVector>> {
        match self.method.name {
            "MulticastRespondToValidSingleMapClick" => {
                let Value::Vector(p) = self.scalar(0)? else {
                    return None;
                };
                Some(vec![*p])
            }
            "MulticastRespondToValidMapClick" => self
                .array(0)?
                .edits
                .iter()
                .map(|edit| {
                    let MemberValue::Scalar(Value::Vector(p)) = edit.members.first()?.value else {
                        return None;
                    };
                    Some(p)
                })
                .collect(),
            _ => None,
        }
    }
}

struct Slice<'a> {
    handle: u32,
    offset: u32,
    payload: BitSpan<'a>,
}

struct Frame<'a> {
    handle: u32,
    offset: u32,
    width: u32,
    shape: Body,
    mask: u64,
    args: SmallVec<[Slice<'a>; 4]>,
}

fn parse(row: &FieldRecord, slots: u32, mapped: bool) -> Result<Frame<'_>> {
    let data = match (row.raw_bits.as_deref(), row.bit_count) {
        (None, 0) if mapped => &[][..],
        (Some(raw), 1..) => raw,
        _ => return Err(Error::Projection),
    };
    if !crate::is_zero_padded(data, row.bit_count) {
        return Err(Error::Framing);
    }
    let mut r = Cursor::with_bit_len(data, row.bit_count.into()).map_err(|_| Error::Framing)?;
    let handle = if mapped {
        row.handle
    } else {
        let h = r.read_uint(slots.max(2)).map_err(|_| Error::Framing)?;
        let len = packed(&mut r)?;
        if r.remaining() != u64::from(len) {
            return Err(Error::Framing);
        }
        h
    };
    if handle >= slots {
        return Err(Error::Framing);
    }
    let mut frame = Frame {
        handle,
        offset: r.bit_pos() as u32,
        width: r.remaining() as u32,
        shape: Body::ZeroBits,
        mask: 0,
        args: SmallVec::new(),
    };
    if r.at_end() {
        return Ok(frame);
    }
    if r.read_bit() != Ok(false) {
        return Err(Error::Framing);
    }
    let mut first = 0;
    while let Some(h) = packed(&mut r)?.checked_sub(1) {
        if h < first || h >= 64 || frame.args.len() >= 8 {
            return Err(Error::Framing);
        }
        let bits = packed(&mut r)?;
        if bits == 0 {
            return Err(Error::Framing);
        }
        frame.mask |= 1u64 << h;
        first = h + 1;
        frame.args.push(Slice {
            handle: h,
            offset: r.bit_pos() as u32,
            payload: r.take(bits.into()).map_err(|_| Error::Framing)?,
        });
    }
    if !r.at_end() {
        return Err(Error::Framing);
    }
    frame.shape = if frame.mask == 0 {
        Body::Omitted
    } else {
        Body::Parameters
    };
    Ok(frame)
}

struct Params<'a> {
    catalog: Catalog,
    schema: PacketSchema<'a>,
    group: ParameterGroup,
    method: &'static InstanceMethod,
}

impl Params<'_> {
    fn resolve(&self, parent: Option<u32>, h: u32) -> Option<&'static InstanceParameter> {
        let spec = self.catalog.instance_parameter(self.group, parent, h)?;
        let (name, crc) = self.schema.field(self.group.path, h)?;
        if crc != spec.compatible_checksum || !spelling(name, spec.name, spec.spelling_crc) {
            return None;
        }
        if let Some(ty) = spec.repeated_type() {
            self.schema
                .group(self.group.path)?
                .repeated_array_element(parent?, ty, None)?;
        }
        Some(spec)
    }

    fn read(&self, arg: Slice<'_>) -> Result<InstanceArgument> {
        let spec = self.resolve(None, arg.handle).ok_or(Error::Declaration)?;
        let bits = arg.payload.bit_len() as u32;
        let r = arg.payload.cursor();
        let value = match spec.layout {
            Layout::Scalar(kind) => {
                let v = value::read(r, kind)?;
                if !checks::scalar(self.schema, self.method, spec.name, &v, bits) {
                    return Err(replicated::Error::Value.into());
                }
                MemberValue::Scalar(v)
            }
            Layout::Array(resize) => {
                let root = Field {
                    handle: arg.handle,
                    compatible_checksum: spec.compatible_checksum,
                };
                let delta = delta::read(r, root, resize, |parent, h| {
                    if parent != root {
                        return None;
                    }
                    let m = self.resolve(Some(root.handle), h)?;
                    Some((m.compatible_checksum, m.layout))
                })
                .map_err(member_error)?;
                if !checks::array(spec.name, &delta) {
                    return Err(replicated::Error::Value.into());
                }
                MemberValue::Array(delta)
            }
            _ => return Err(Error::Declaration),
        };
        Ok(InstanceArgument {
            name: spec.name,
            handle: arg.handle,
            compatible_checksum: spec.compatible_checksum,
            bit_count: bits,
            bit_offset: arg.offset,
            value,
        })
    }
}

fn checked_call(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    class: Result<Option<&str>>,
    mapped: bool,
) -> Result<InstanceCall> {
    if !row.value.is_none()
        || row.compatible_checksum.is_some()
        || (!mapped && row.handle != u32::MAX)
    {
        return Err(Error::Projection);
    }
    let class = class?;
    let mut methods = catalog.instance_methods(&row.group_path).filter(|m| {
        (m.instance.source == InstanceSource::MapTargeting) == mapped
            && registered_class(m.instance, schema, row, class)
    });
    let first = methods.next().ok_or(Error::Scope)?;
    if schema.slot_count(first.receiver) != Some(first.slots)
        || mapped
            && (schema.slot_count(MAP) != Some(first.slots)
                || schema.field(MAP, row.handle).is_some())
        || methods.any(|m| m.receiver != first.receiver || m.slots != first.slots)
    {
        return Err(Error::Declaration);
    }
    let frame = parse(row, first.slots, mapped)?;
    let mut exact = catalog
        .instance_calls(&row.group_path, frame.handle)
        .filter(|m| {
            m.instance == first.instance && m.body == frame.shape && m.transmitted == frame.mask
        });
    let method = exact.next().ok_or(Error::Framing)?;
    if exact.next().is_some()
        || schema.field(method.receiver, frame.handle)
            != Some((method.name, method.compatible_checksum))
        || method.support().is_some_and(|s| {
            schema.slot_count(s.group.path) != Some(s.group.slots)
                || !declared(schema, s.group.path, s.fields)
        })
    {
        return Err(Error::Declaration);
    }
    let arguments = if let Some(group) = method.parameters {
        if schema.slot_count(group.path) != Some(group.slots) {
            return Err(Error::Declaration);
        }
        let params = Params {
            catalog,
            schema,
            group,
            method,
        };
        frame
            .args
            .into_iter()
            .map(|a| params.read(a))
            .collect::<Result<_>>()?
    } else {
        Vec::new()
    };
    Ok(InstanceCall {
        method,
        body_bit_offset: frame.offset,
        body_bit_count: frame.width,
        arguments,
    })
}

impl Decoder {
    pub fn instance_methods(
        self,
        group: &str,
        scope: Scope,
    ) -> impl Iterator<Item = &'static InstanceMethod> + use<> {
        self.catalog(scope).instance_methods(group)
    }

    pub fn instance_call(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        open: Option<&ActorRecord>,
    ) -> Option<Result<InstanceCall>> {
        let mapped = row.group_path.as_ref() == MAP && row.field_name.is_none();
        if !mapped && row.field_name.as_deref() != Some(WHOLE) {
            return None;
        }
        let name = base(&row.group_path);
        INSTANCE_METHODS
            .binary_search_by(|m| m.instance.name.cmp(name))
            .ok()?;
        let class = open.ok_or(Error::Declaration).and_then(|actor| {
            matches_open(actor, row)
                .then_some(actor.class_path.as_deref())
                .ok_or(Error::Scope)
        });
        Some(checked_call(
            self.catalog(scope),
            schema,
            row,
            class,
            mapped,
        ))
    }

    /// The packet walker already holds the live class for this actor and
    /// channel. Keep the same registration and frame checks as instance_call.
    pub(in crate::wire) fn component_call(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        class: &str,
    ) -> Result<InstanceCall> {
        if row.field_name.as_deref() != Some(WHOLE) {
            return Err(Error::Projection);
        }
        checked_call(self.catalog(scope), schema, row, Ok(Some(class)), false)
    }
}
