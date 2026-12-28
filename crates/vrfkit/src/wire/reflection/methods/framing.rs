use super::super::{MemberValue, packed, properties, table};
use super::{
    ArgumentSource, Body, Decoder, Error, Method, MethodCall, Parameter, ParameterGroup,
    ParameterKind, ParameterValue, Scope, modifiers, registry,
};
use crate::wire::{declarations::same_source, enums};
use crate::{FieldRecord, PacketSchema};
use vrf_bitio::BitReader;
use vrf_decode::replicated::value;

fn marker(
    method: &'static Method,
    source: &[FieldRecord],
    mut payload: BitReader<'_>,
) -> Result<MethodCall, Error> {
    let [row] = source else {
        return Err(Error::Framing);
    };
    if row.compatible_checksum.is_some()
        || row.field_name.as_deref() != Some(method.name)
        || !row.value.is_none()
    {
        return Err(Error::Declaration);
    }
    let valid = match method.body {
        Body::ZeroBits => row.raw_bits.is_none() && row.bit_count == 0 && payload.at_end(),
        Body::Omitted => {
            row.raw_bits.as_deref() == Some(&[0, 0][..])
                && row.bit_count == 9
                && payload.read_bits(9) == Ok(0)
                && payload.at_end()
        }
        Body::Parameters => false,
    };
    if !valid {
        return Err(Error::Framing);
    }
    Ok(MethodCall {
        method,
        argument_source: ArgumentSource::Named,
        payload_bits: row.bit_count,
        parameter_bits: 0,
        arguments: Vec::new(),
    })
}

// Existing exports can precede a parent with flattened child rows.
// They have their own display labels, but repeat the parent's source bits.
fn child_name(checksum: u32) -> Option<&'static str> {
    match checksum {
        3965480401 => Some("WorldLocation"),
        428236735 => Some("ElapsedSeconds"),
        3297288707 => Some("Location"),
        3164680651 => Some("Velocity"),
        2283422916 => Some("SpottedCharacter"),
        18986202 => Some("CharacterPosition"),
        2985638132 => Some("ChangedComponent"),
        2384793873 => Some("LifeResult"),
        1890135745 => Some("DeltaLife"),
        592661714 => Some("bAliveAfterChange"),
        _ => None,
    }
}

fn children(
    row: &FieldRecord,
    before: &[FieldRecord],
    value: &ParameterValue,
) -> Result<(), Error> {
    if before.is_empty() {
        return Ok(());
    }
    let ParameterValue::Array(array) = value else {
        return Err(Error::Framing);
    };
    let name = row.field_name.as_deref().ok_or(Error::Projection)?;
    let raw = row.raw_bits.as_deref().ok_or(Error::Projection)?;
    let window =
        BitReader::with_bit_len(raw, row.bit_count.into()).map_err(|_| Error::Projection)?;
    let mut supplied = before.iter();
    for edit in &array.delta.edits {
        for member in &edit.members {
            let child = supplied.next().ok_or(Error::Projection)?;
            let MemberValue::Scalar(v) = &member.value else {
                return Err(Error::Projection);
            };
            let leaf = child_name(member.field.compatible_checksum).ok_or(Error::Projection)?;
            let suffix = child
                .field_name
                .as_deref()
                .and_then(|s| s.strip_prefix(name)?.strip_prefix('['))
                .and_then(|s| s.split_once("]."))
                .ok_or(Error::Projection)?;
            let mut cursor = window.clone();
            let bits = u64::from(member.bit_count);
            let bytes = child.raw_bits.as_deref().ok_or(Error::Projection)?;
            if child.bit_count != member.bit_count
                || suffix.1 != leaf
                || suffix.0.parse::<u32>() != Ok(edit.index)
                || !properties::consistent(&child.value, v)
                || cursor.skip_bits(member.bit_offset.into()).is_err()
                || !cursor
                    .sub_reader(bits)
                    .is_ok_and(|p| p.matches_remaining(bytes, bits))
            {
                return Err(Error::Projection);
            }
        }
    }
    supplied
        .next()
        .is_none()
        .then_some(())
        .ok_or(Error::Projection)
}

struct Frame<'a> {
    argument_source: ArgumentSource,
    decoder: Decoder,
    scope: Scope,
    schema: PacketSchema<'a>,
    group: ParameterGroup,
    function: &'static str,
}

impl Frame<'_> {
    fn argument(
        &self,
        row: &FieldRecord,
        handle: u32,
        row_index: usize,
        bit_offset: u32,
    ) -> Result<Parameter, Error> {
        let spec = registry::argument(self.decoder, self.scope, self.group, handle)
            .ok_or(Error::Declaration)?;
        let (name, crc) = self
            .schema
            .field(self.group.path, handle)
            .ok_or(Error::Declaration)?;
        let labelled = match self.argument_source {
            ArgumentSource::Named => {
                row.compatible_checksum == Some(crc)
                    && row.field_name.as_deref().and_then(|s| s.split_once('.'))
                        == Some((self.function, name))
            }
            ArgumentSource::Handles { .. } => modifiers::placeholder(row, handle),
        };
        if crc != spec.crc || !table::parameter_name(name, spec.name, spec.crc) || !labelled {
            return Err(Error::Declaration);
        }
        let scalar = |kind| {
            let raw = row.raw_bits.as_deref().ok_or(Error::Projection)?;
            let value = value::decode(raw, row.bit_count, kind)?;
            if !properties::consistent(&row.value, &value)
                || (self.argument_source != ArgumentSource::Named
                    && !modifiers::accepts(name, row.bit_count, &value))
            {
                return Err(Error::Projection);
            }
            Ok(ParameterValue::Scalar(value))
        };
        let value = match spec.kind {
            ParameterKind::Array => ParameterValue::Array(
                self.decoder
                    .array(self.schema, row, self.scope)
                    .ok_or(Error::Declaration)??,
            ),
            ParameterKind::Scalar(kind) => scalar(kind)?,
            ParameterKind::Enum(width) => {
                let sig = enums::signature(crc).ok_or(Error::Declaration)?;
                if sig.nested || sig.width != width || !sig.verifies(name) {
                    return Err(Error::Declaration);
                }
                scalar(super::Kind::Code(width))?
            }
        };
        Ok(Parameter {
            handle,
            name: spec.name,
            compatible_checksum: crc,
            kind: spec.kind,
            row_index,
            bit_offset,
            bit_count: row.bit_count,
            value,
        })
    }

    fn read(
        &self,
        first: &FieldRecord,
        source: &[FieldRecord],
        mut payload: BitReader<'_>,
    ) -> Result<(u64, Vec<Parameter>, u32), Error> {
        let start = payload.position();
        if payload.read_bit() != Ok(false) {
            return Err(Error::Framing);
        }
        let mut arguments = Vec::with_capacity(source.len().min(self.group.slots as usize));
        let mut handles = 0;
        let mut parameter_bits = 0u32;
        let mut next = 0;
        while let Some(handle) = packed(&mut payload)?.checked_sub(1) {
            if handle >= self.group.slots || handle >= 64 || (1u64 << handle) <= handles {
                return Err(Error::Framing);
            }
            handles |= 1u64 << handle;
            let count = packed(&mut payload)?;
            let offset = u32::try_from(payload.position() - start).map_err(|_| Error::Framing)?;
            let bits = u64::from(count);
            let data = payload.sub_reader(bits).map_err(|_| Error::Framing)?;
            let child_start = next;
            let row = loop {
                let Some(row) = source.get(next) else {
                    return Err(Error::Projection);
                };
                if !same_source(first, row) || row.handle != first.handle {
                    return Err(Error::Declaration);
                }
                if self.argument_source != ArgumentSource::Named
                    || row.compatible_checksum.is_some()
                {
                    break row;
                }
                next += 1;
            };
            let raw = row.raw_bits.as_deref().ok_or(Error::Projection)?;
            if count != row.bit_count || !data.matches_remaining(raw, bits) {
                return Err(Error::Projection);
            }
            let param = self.argument(row, handle, next, offset)?;
            children(row, &source[child_start..next], &param.value)?;
            arguments.push(param);
            parameter_bits = parameter_bits.checked_add(count).ok_or(Error::Framing)?;
            next += 1;
        }
        if !payload.at_end() || handles == 0 || next != source.len() {
            return Err(Error::Framing);
        }
        Ok((handles, arguments, parameter_bits))
    }
}

impl Decoder {
    pub(in crate::wire) fn call_window(
        self,
        schema: PacketSchema<'_>,
        scope: Scope,
        source: &[FieldRecord],
        parameters: Option<&str>,
        payload: BitReader<'_>,
    ) -> Result<MethodCall, Error> {
        let first = source.first().ok_or(Error::Projection)?;
        let receiver = first.group_path.as_ref();
        let payload_bits = u32::try_from(payload.bits_remaining()).map_err(|_| Error::Framing)?;
        let body = match payload_bits {
            0 => Body::ZeroBits,
            9 => Body::Omitted,
            _ => Body::Parameters,
        };
        let (name, crc) = schema
            .field(receiver, first.handle)
            .ok_or(Error::Declaration)?;
        let slots = schema.slot_count(receiver).ok_or(Error::Declaration)?;
        let mut choices = self
            .method_bindings(receiver, first.handle, scope)
            .filter(|m| {
                m.name == name
                    && m.compatible_checksum == crc
                    && m.slots == slots
                    && m.body == body
                    && first.actor_net_guid != 0
                    && table::owns(first, m.component)
            });
        let method = choices.next().ok_or(Error::Declaration)?;
        let Some(group) = method.parameters else {
            return marker(method, source, payload);
        };
        if schema.slot_count(group.path) != Some(group.slots) {
            return Err(Error::Declaration);
        }
        let argument_source = modifiers::source(self, schema, first, method, group, parameters)?;
        let frame = Frame {
            argument_source,
            decoder: self,
            scope,
            schema,
            group,
            function: method.name,
        };
        let (handles, arguments, parameter_bits) = frame.read(first, source, payload)?;
        let method = std::iter::once(method)
            .chain(choices)
            .find(|m| m.handles == handles && m.parameters == Some(group))
            .ok_or(Error::Framing)?;
        Ok(MethodCall {
            method,
            argument_source,
            payload_bits,
            parameter_bits,
            arguments,
        })
    }
}
