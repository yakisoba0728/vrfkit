use super::super::{
    Body, Decoder, Delta, Error, Field, MemberValue, ParameterGroup, Scope, Value, packed,
};
use super::{InstanceMethod, InstanceSource, checks, key, registry};
use crate::UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as UNRESOLVED;
use crate::{ActorRecord, FieldRecord, PacketSchema};
use vrf_bitio::BitReader;
use vrf_decode::replicated::{self, delta, value};

const NATIVE: &str = "/Script/ShooterGame.MapTargetingStateComponent_ClassNetCache";

/// One transmitted parameter. Its offset is in the original retained
/// row. Offsets within an array are relative to that parameter's window.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceArgument {
    pub handle: u32,
    pub name: &'static str,
    pub compatible_checksum: u32,
    pub bit_offset: u32,
    pub bit_count: u32,
    pub value: MemberValue,
}

/// A single ClassNetCache call, including the location of the body
/// within the retained block. A zero-bit command still has an envelope
/// when coming from an unresolved block.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceCall {
    pub method: &'static InstanceMethod,
    pub body_bit_offset: u32,
    pub body_bit_count: u32,
    pub arguments: Vec<InstanceArgument>,
}

impl InstanceCall {
    #[must_use]
    pub fn argument(&self, handle: u32) -> Option<&InstanceArgument> {
        self.arguments.iter().find(|a| a.handle == handle)
    }

    #[must_use]
    pub fn scalar(&self, handle: u32) -> Option<&Value> {
        match &self.argument(handle)?.value {
            MemberValue::Scalar(value) => Some(value),
            _ => None,
        }
    }

    #[must_use]
    pub fn array(&self, handle: u32) -> Option<&Delta> {
        match &self.argument(handle)?.value {
            MemberValue::Array(array) => Some(array),
            _ => None,
        }
    }

    /// A supplied response reference on a kill-or-assist notification.
    /// None means omitted. Only explicit nulls have been measured here.
    #[must_use]
    pub fn damage_response(&self) -> Option<u32> {
        match (self.method.name, self.scalar(1)?) {
            ("MulticastKillOrAssist", Value::NetGuid(id)) => Some(*id),
            _ => None,
        }
    }

    /// A numeric phase change on a wall plate or shootable actor.
    #[must_use]
    pub fn phase_code(&self) -> Option<u8> {
        match (self.method.name, self.scalar(0)?) {
            ("OnPhaseChangeEvent", Value::Code(code)) => Some(*code),
            _ => None,
        }
    }

    /// Transmitted life and alive flag. No amount is inferred when omitted.
    #[must_use]
    pub fn life(&self) -> Option<(Option<f32>, bool)> {
        if self.method.name != "MulticastNotifySetLife" {
            return None;
        }
        let Value::Flag(alive) = self.scalar(1)? else {
            return None;
        };
        let amount = match self.scalar(0) {
            Some(Value::F32(v)) => Some(*v),
            None => None,
            _ => return None,
        };
        Some((amount, *alive))
    }

    /// Locations supplied by a single-click or multi-click map command.
    /// This does not establish a successful cast or placement.
    #[must_use]
    pub fn map_locations(&self) -> Option<Vec<vrf_decode::FVector>> {
        match self.method.name {
            "MulticastRespondToValidSingleMapClick" => match self.scalar(0)? {
                Value::Vector(p) => Some(vec![*p]),
                _ => None,
            },
            "MulticastRespondToValidMapClick" => self
                .array(0)?
                .edits
                .iter()
                .map(|edit| match &edit.members.first()?.value {
                    MemberValue::Scalar(Value::Vector(p)) => Some(*p),
                    _ => None,
                })
                .collect(),
            _ => None,
        }
    }
}

struct Window<'a> {
    handle: u32,
    offset: u32,
    bits: u32,
    reader: BitReader<'a>,
}

struct Frame<'a> {
    offset: u32,
    bits: u32,
    handles: u64,
    body: Body,
    fields: Vec<Window<'a>>,
}

impl<'a> Frame<'a> {
    fn parse(row: &'a FieldRecord, slots: u32, mapped: bool) -> Result<(u32, Self), Error> {
        let raw = match row.raw_bits.as_deref() {
            None if mapped && row.bit_count == 0 => &[][..],
            Some(bytes) if row.bit_count != 0 => bytes,
            _ => return Err(Error::Projection),
        };
        let mut r =
            BitReader::with_bit_len(raw, row.bit_count.into()).map_err(|_| Error::Framing)?;
        if !r.matches_remaining(raw, row.bit_count.into()) {
            return Err(Error::Framing);
        }
        let (handle, bits) = if mapped {
            (row.handle, row.bit_count)
        } else {
            let h = r
                .read_serialized_int(slots.max(2))
                .map_err(|_| Error::Framing)?;
            (h, packed(&mut r)?)
        };
        if handle >= slots || r.bits_remaining() != u64::from(bits) {
            return Err(Error::Framing);
        }
        let offset = r.position() as u32;
        let mut fields = Vec::new();
        let mut handles = 0;
        let body = if bits == 0 {
            Body::ZeroBits
        } else {
            if r.read_bit() != Ok(false) {
                return Err(Error::Framing);
            }
            while let Some(h) = packed(&mut r)?.checked_sub(1) {
                if h >= 64 || 1u64 << h <= handles || fields.len() >= 8 {
                    return Err(Error::Framing);
                }
                handles |= 1u64 << h;
                let width = packed(&mut r)?;
                if width == 0 {
                    return Err(Error::Framing);
                }
                fields.push(Window {
                    handle: h,
                    offset: r.position() as u32,
                    bits: width,
                    reader: r.sub_reader(width.into()).map_err(|_| Error::Framing)?,
                });
            }
            if !r.at_end() {
                return Err(Error::Framing);
            }
            if fields.is_empty() {
                Body::Omitted
            } else {
                Body::Parameters
            }
        };
        Ok((
            handle,
            Self {
                offset,
                bits,
                handles,
                body,
                fields,
            },
        ))
    }
}

struct Context<'a> {
    decoder: Decoder,
    schema: PacketSchema<'a>,
    scope: Scope,
    method: &'static InstanceMethod,
    group: ParameterGroup,
}

impl Context<'_> {
    fn argument(&self, w: Window<'_>) -> Result<InstanceArgument, Error> {
        let spec = registry::argument(
            self.decoder,
            self.scope,
            self.schema,
            self.group,
            None,
            w.handle,
        )
        .ok_or(Error::Declaration)?;
        let value = match spec.layout {
            delta::Layout::Scalar(kind) => {
                let value = value::read(w.reader, kind)?;
                if !checks::scalar(self.schema, self.method, spec.name, &value, w.bits) {
                    return Err(replicated::Error::Value.into());
                }
                MemberValue::Scalar(value)
            }
            delta::Layout::Array(policy) => {
                let parent = Field {
                    handle: w.handle,
                    compatible_checksum: spec.crc,
                };
                let array = delta::read(w.reader, parent, policy, |p, h| {
                    if p != parent {
                        return None;
                    }
                    let f = registry::argument(
                        self.decoder,
                        self.scope,
                        self.schema,
                        self.group,
                        Some(p.handle),
                        h,
                    )?;
                    Some((f.crc, f.layout))
                })
                .map_err(|e| match e {
                    replicated::Error::Scope => Error::Declaration,
                    _ => Error::Wire(e),
                })?;
                if !checks::array(spec.name, &array) {
                    return Err(replicated::Error::Value.into());
                }
                MemberValue::Array(array)
            }
            _ => return Err(Error::Declaration),
        };
        Ok(InstanceArgument {
            handle: w.handle,
            name: spec.name,
            compatible_checksum: spec.crc,
            bit_offset: w.offset,
            bit_count: w.bits,
            value,
        })
    }
}

impl Decoder {
    /// All candidate call signatures for the instance name in this stream.
    /// This lookup is independent of any live registration or payload.
    pub fn instance_methods(
        self,
        group: &str,
        scope: Scope,
    ) -> impl Iterator<Item = &'static InstanceMethod> + use<> {
        registry::CALLS
            .get(key(group))
            .into_iter()
            .flatten()
            .filter(move |m| m.coverage.contains(self, scope))
    }

    /// Select one retained block or unnamed map-targeting call. Supply
    /// the current actor open from the same channel and lifetime. The
    /// streaming InstanceReader maintains these registrations for you.
    pub fn instance_call(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        open: Option<&ActorRecord>,
    ) -> Option<Result<InstanceCall, Error>> {
        let mapped = row.group_path.as_ref() == NATIVE && row.field_name.is_none();
        if !mapped && row.field_name.as_deref() != Some(UNRESOLVED) {
            return None;
        }
        let methods = registry::CALLS.get(key(&row.group_path))?;
        Some(self.read_instance(schema, row, scope, open, methods, mapped))
    }

    fn read_instance(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        open: Option<&ActorRecord>,
        methods: &'static [InstanceMethod],
        mapped: bool,
    ) -> Result<InstanceCall, Error> {
        if !row.value.is_none()
            || row.compatible_checksum.is_some()
            || !mapped && row.handle != u32::MAX
        {
            return Err(Error::Projection);
        }
        let open = open.ok_or(Error::Declaration)?;
        let mut options = methods.iter().filter(|m| {
            m.coverage.contains(self, scope)
                && (m.instance.source == InstanceSource::MapTargeting) == mapped
                && m.instance.matches(schema, row, open)
        });
        let first = options.next().ok_or(Error::Scope)?;
        let slots = first.slots;
        if schema.slot_count(first.receiver) != Some(slots)
            || mapped
                && (schema.slot_count(NATIVE) != Some(slots)
                    || schema.field(NATIVE, row.handle).is_some())
            || options.any(|m| m.receiver != first.receiver || m.slots != slots)
        {
            return Err(Error::Declaration);
        }
        let (handle, frame) = Frame::parse(row, slots, mapped)?;
        let mut candidates = methods.iter().filter(|m| {
            m.instance == first.instance
                && m.coverage.contains(self, scope)
                && m.handle == handle
                && m.body == frame.body
                && m.handles == frame.handles
        });
        let method = candidates.next().ok_or(Error::Framing)?;
        if candidates.next().is_some()
            || schema.field(method.receiver, handle)
                != Some((method.name, method.compatible_checksum))
            || !checks::receiver(schema, method)
        {
            return Err(Error::Declaration);
        }
        let mut call = InstanceCall {
            method,
            body_bit_offset: frame.offset,
            body_bit_count: frame.bits,
            arguments: Vec::with_capacity(frame.fields.len()),
        };
        if let Some(group) = method.parameters {
            if schema.slot_count(group.path) != Some(group.slots) {
                return Err(Error::Declaration);
            }
            let context = Context {
                decoder: self,
                scope,
                schema,
                method,
                group,
            };
            for field in frame.fields {
                call.arguments.push(context.argument(field)?);
            }
        }
        Ok(call)
    }
}
