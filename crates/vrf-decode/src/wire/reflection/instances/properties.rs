#![forbid(unsafe_code)]

//! Unnamed properties retain their source group. The checked declaration
//! belongs to a support class and must be unique for this live actor.

use super::{
    Decoder, Delta, Error, InstanceBinding, InstanceSource, MemberValue, Result, Scope, Value,
    base, declared, member_error, registered,
};
use crate::{
    replicated::{
        self,
        delta::{self, Field, Layout},
        value::{self, Kind},
    },
    wire::{aliases, enums},
};
use vrf_data::{
    client::ROLE_FIELDS,
    reflection::{INSTANCE_BINDINGS, spelling},
};
use vrf_records::{ActorRecord, FieldRecord, PacketSchema, property_checksum};

/// Use the source-ordered catalog here so an unmeasured instance can
/// produce Scope even if the active stream has no matching declarations.
fn candidates(group: &str, handle: u32) -> impl Iterator<Item = &'static InstanceBinding> + use<> {
    let name = base(group);
    let begin = INSTANCE_BINDINGS.partition_point(|b| b.group.instance.name < name);
    let tail = &INSTANCE_BINDINGS[begin..];
    let count = tail.partition_point(|b| b.group.instance.name == name);
    tail[..count].iter().filter(move |b| b.handle == handle)
}

pub(super) fn role_candidate(name: &str, handle: u32) -> bool {
    candidates(name, handle).any(|b| {
        ROLE_FIELDS
            .iter()
            .any(|&(_, _, crc)| b.value.compatible_checksum == crc)
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct InstanceProperty {
    pub binding: &'static InstanceBinding,
    pub value: MemberValue,
}

impl InstanceProperty {
    pub fn scalar(&self) -> Option<&Value> {
        let MemberValue::Scalar(v) = &self.value else {
            return None;
        };
        Some(v)
    }
    pub fn array(&self) -> Option<&Delta> {
        let MemberValue::Array(v) = &self.value else {
            return None;
        };
        Some(v)
    }
    pub fn enum_code(&self) -> Option<enums::Code> {
        let Value::Code(value) = *self.scalar()? else {
            return None;
        };
        let signature = enums::signature(self.binding.value.compatible_checksum)?;
        Some(enums::Code { signature, value })
    }

    fn valid(&self, schema: PacketSchema<'_>, row: &FieldRecord, scope: Scope) -> bool {
        let crc = self.binding.value.compatible_checksum;
        if let Some(code) = self.enum_code() {
            return code.observed() && (crc != 4109980037 || code.value == 1);
        }
        let patch = match self.binding.group.instance.name {
            "Usable_FakeRift" => return self.scalar() == Some(&Value::Flag(true)),
            "Comp_Equippable_Subequippable" => {
                return matches!(self.scalar(), Some(Value::NetGuid(id))
                    if aliases::check_subequippable(schema, row, scope, *id).is_ok());
            }
            name => name == "PatchVolume",
        };
        let capsule = |id: u32| {
            id & 1 != 0 && schema.guid(id) == Some(("CapsuleComponent_0", row.object_net_guid))
        };
        if let Some(delta) = self.array() {
            return delta.edits.iter().all(|e| {
                let [member] = e.members.as_slice() else {
                    return false;
                };
                let MemberValue::Scalar(Value::NetGuid(id)) = member.value else {
                    return false;
                };
                match crc {
                    810359350 if patch => capsule(id),
                    2412573141 | 3019321445 => id & 1 != 0 && schema.guid(id).is_some(),
                    _ => true,
                }
            });
        }
        match (patch, self.binding.handle, self.scalar()) {
            (true, 2, Some(Value::NetGuid(id))) => {
                id & 1 == 0
                    && Some(*id) != row.object_net_guid
                    && schema.guid(*id) == Some(("SceneRoot", Some(row.actor_net_guid)))
            }
            (true, 19, Some(Value::NetGuid(id))) => capsule(*id),
            _ => true,
        }
    }
}

fn verify(schema: PacketSchema<'_>, binding: &InstanceBinding) -> bool {
    let source = binding.group;
    let fact = binding.value;
    let Some((name, crc)) = schema.field(source.support, binding.handle) else {
        return false;
    };
    if crc != fact.compatible_checksum || !spelling(name, fact.name, fact.spelling_crc) {
        return false;
    }
    use InstanceSource::*;
    match source.instance.source {
        Actor | Level | Placed if !declared(schema, source.support, &ROLE_FIELDS) => return false,
        MapTargeting if schema.slot_count(source.instance.name) != Some(5) => return false,
        _ => {}
    }
    if matches!(fact.layout, Layout::Scalar(Kind::Code(_))) {
        enums::signature(crc).is_some_and(|s| s.verifies(name))
    } else {
        fact.spelling_crc.is_none() || property_checksum(name, "int32", 1080220422) == Some(crc)
    }
}

fn read(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    binding: &'static InstanceBinding,
    scope: Scope,
) -> Result<InstanceProperty> {
    if !verify(schema, binding) {
        return Err(Error::Declaration);
    }
    let bytes = row.raw_bits.as_deref().ok_or(Error::Projection)?;
    let fact = binding.value;
    if !fact.widths.contains(&row.bit_count) {
        return Err(replicated::Error::Layout.into());
    }
    let value = match fact.layout {
        Layout::Scalar(kind) => MemberValue::Scalar(value::decode(bytes, row.bit_count, kind)?),
        Layout::Array(resize) => {
            let group = schema
                .group(binding.group.support)
                .ok_or(Error::Declaration)?;
            let root = Field {
                handle: binding.handle,
                compatible_checksum: fact.compatible_checksum,
            };
            let delta = delta::decode(bytes, row.bit_count, root, resize, |parent, h| {
                if parent != root || h != root.handle.checked_add(1)? {
                    return None;
                }
                let field = group.repeated_array_element(root.handle, fact.child_type?, None)?;
                (field.handle == h
                    && field.name == fact.name
                    && field.compatible_checksum == fact.child_checksum?)
                    .then_some((field.compatible_checksum, Layout::Scalar(Kind::NetGuid)))
            })
            .map_err(member_error)?;
            MemberValue::Array(delta)
        }
        _ => return Err(Error::Declaration),
    };
    let property = InstanceProperty { binding, value };
    if !property.valid(schema, row, scope) {
        return Err(replicated::Error::Value.into());
    }
    Ok(property)
}

impl Decoder {
    pub fn instance_bindings(
        self,
        group: &str,
        handle: u32,
        scope: Scope,
    ) -> impl Iterator<Item = &'static InstanceBinding> + use<> {
        self.catalog(scope).instance_bindings(group, handle)
    }

    pub fn instance_property(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        open: Option<&ActorRecord>,
    ) -> Option<Result<InstanceProperty>> {
        self.resolve_property(
            schema,
            row,
            scope,
            |instance| open.is_some_and(|a| registered(instance, schema, row, a)),
            open.is_some(),
        )
    }

    /// The packet walker already owns the active channel and actor binding.
    /// Use its class while the physical block is still live.
    pub(in crate::wire) fn component_property(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        class: &str,
    ) -> Option<Result<InstanceProperty>> {
        self.resolve_property(
            schema,
            row,
            scope,
            |instance| {
                instance.source == InstanceSource::Component
                    && instance.registered(
                        &row.group_path,
                        row.actor_net_guid,
                        row.object_net_guid,
                        Some(class),
                        |id| schema.guid(id),
                    )
            },
            true,
        )
    }

    fn resolve_property(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        owns: impl Fn(super::Instance) -> bool,
        opened: bool,
    ) -> Option<Result<InstanceProperty>> {
        if row.field_name.is_some() || row.compatible_checksum.is_some() {
            return None;
        }
        let group = &row.group_path;
        let mut all = candidates(group, row.handle).peekable();
        all.peek()?;
        if !opened {
            return Some(Err(Error::Declaration));
        }
        let mut measured = all
            .filter(|b| b.group.coverage.contains(self.build(), scope) && owns(b.group.instance))
            .peekable();
        if measured.peek().is_none() {
            return Some(Err(Error::Scope));
        }
        let mut supported =
            measured.filter(|b| schema.slot_count(b.group.support) == Some(b.group.slots));
        let Some(binding) = supported.next() else {
            return Some(Err(Error::Declaration));
        };
        if supported.next().is_some() || schema.field(group, row.handle).is_some() {
            return Some(Err(Error::Declaration));
        }
        if !row.value.is_none() {
            return Some(Err(Error::Projection));
        }
        Some(read(schema, row, binding, scope))
    }
}
