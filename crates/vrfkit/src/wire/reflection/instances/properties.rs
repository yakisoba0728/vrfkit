//! Evidence for rows with neither a field name nor a compatible checksum.
//! Preserve the identity of the supporting declaration separately.

#[cfg(test)]
mod tests;

use super::super::table::{self, Coverage, number, rows};
use super::super::{Decoder, Delta, Error, Field, MemberValue, Scope, Value};
use super::{Instance, InstanceSource, key};
use crate::wire::enums;
use crate::{ActorRecord, FieldRecord, PacketSchema};
use std::sync::LazyLock;
use vrf_decode::replicated::{self, delta, value};
use vrf_schema::FxHashMap;

const SOURCES: &str = include_str!("../instance_properties.tsv");
const TYPES: &str = include_str!("../instance_values.tsv");

struct Fact {
    name: &'static str,
    spelling: Option<u32>,
    layout: delta::Layout,
    child: Option<u32>,
    cpp: Option<&'static str>,
    widths: Vec<u32>,
}

static TYPES_BY_CRC: LazyLock<FxHashMap<u32, Fact>> = LazyLock::new(|| {
    rows(TYPES)
        .map(|[crc, name, fp, kind, child, cpp, widths]| {
            let fact = Fact {
                name,
                spelling: (fp != "-").then(|| number(fp)),
                layout: if kind == "resize" {
                    delta::Layout::Array(delta::Resize::AllowDoubleZero)
                } else {
                    table::layout(kind)
                },
                child: (child != "-").then(|| number(child)),
                cpp: (cpp != "-").then_some(cpp),
                widths: widths.split(',').map(number).collect(),
            };
            (number(crc), fact)
        })
        .collect()
});

/// A supporting declaration. Its checksum belongs to the declared group,
/// never to the original instance row. Multiple subclasses can inherit
/// the same field, especially the Role and RemoteRole pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct InstanceBinding {
    pub instance: Instance,
    pub support: &'static str,
    pub slots: u32,
    pub handle: u32,
    pub name: &'static str,
    pub compatible_checksum: u32,
    pub child_checksum: Option<u32>,
    coverage: Coverage,
}

type Index = FxHashMap<&'static str, FxHashMap<u32, Vec<InstanceBinding>>>;

static BINDINGS: LazyLock<Index> = LazyLock::new(|| {
    let mut map = Index::default();
    for [leaf, mode, context, support, slots, handles, mask] in rows(SOURCES) {
        let instance = Instance::new(leaf, mode, context);
        let coverage = Coverage::parse(mask);
        let slots = number(slots);
        let entry = map.entry(leaf).or_default();
        for pair in handles.split(',') {
            let (h, crc) = pair.split_once('=').unwrap();
            let handle = number(h);
            let compatible_checksum = number(crc);
            let fact = &TYPES_BY_CRC[&compatible_checksum];
            entry.entry(handle).or_default().push(InstanceBinding {
                instance,
                support,
                slots,
                handle,
                name: fact.name,
                compatible_checksum,
                child_checksum: fact.child,
                coverage,
            });
        }
    }
    map
});

/// A complete observed scalar or sparse array delta. Omitted members
/// remain absent. No inferred values are copied into the source row.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceProperty {
    pub binding: &'static InstanceBinding,
    pub value: MemberValue,
}

impl InstanceProperty {
    #[must_use]
    pub fn scalar(&self) -> Option<&Value> {
        match &self.value {
            MemberValue::Scalar(value) => Some(value),
            _ => None,
        }
    }

    #[must_use]
    pub fn array(&self) -> Option<&Delta> {
        match &self.value {
            MemberValue::Array(delta) => Some(delta),
            _ => None,
        }
    }

    /// A numeric door, transition, trap, phase or role code.
    #[must_use]
    pub fn enum_code(&self) -> Option<enums::Code> {
        let Value::Code(value) = self.scalar()? else {
            return None;
        };
        let signature = enums::signature(self.binding.compatible_checksum)?;
        Some(enums::Code {
            signature,
            value: *value,
        })
    }
}

impl InstanceBinding {
    fn verifies(&self, schema: PacketSchema<'_>, fact: &Fact) -> bool {
        let Some((name, crc)) = schema.field(self.support, self.handle) else {
            return false;
        };
        if crc != self.compatible_checksum
            || !table::spelling(name, self.name, fact.spelling)
            || self.slots != schema.slot_count(self.support).unwrap_or(0)
        {
            return false;
        }
        if matches!(
            self.instance.source,
            InstanceSource::Actor | InstanceSource::Level | InstanceSource::Placed
        ) && (schema.field(self.support, 3) != Some(("216", 4_109_980_037))
            || schema.field(self.support, 12) != Some(("215", 1_710_918_439)))
        {
            return false;
        }
        if self.instance.source == InstanceSource::MapTargeting
            && schema.slot_count(self.instance.name) != Some(5)
        {
            return false;
        }
        if matches!(fact.layout, delta::Layout::Scalar(value::Kind::Code(_))) {
            return enums::signature(crc).is_some_and(|s| s.verifies(name));
        }
        if fact.spelling.is_some() {
            // RandomInt and SplineArrayIndex share the same struct seed.
            return vrf_schema::property_checksum(name, "int32", 1_080_220_422) == Some(crc);
        }
        true
    }

    fn read(
        &'static self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
    ) -> Result<InstanceProperty, Error> {
        let fact = &TYPES_BY_CRC[&self.compatible_checksum];
        if !self.verifies(schema, fact) {
            return Err(Error::Declaration);
        }
        let raw = row.raw_bits.as_deref().ok_or(Error::Projection)?;
        if !fact.widths.contains(&row.bit_count) {
            return Err(replicated::Error::Layout.into());
        }
        let value = match fact.layout {
            delta::Layout::Scalar(kind) => {
                MemberValue::Scalar(value::decode(raw, row.bit_count, kind)?)
            }
            delta::Layout::Array(policy) => {
                let group = schema.group(self.support).ok_or(Error::Declaration)?;
                let root = Field {
                    handle: self.handle,
                    compatible_checksum: self.compatible_checksum,
                };
                let delta = delta::decode(raw, row.bit_count, root, policy, |parent, h| {
                    if parent != root || h != parent.handle.checked_add(1)? {
                        return None;
                    }
                    let field = group.get_field(h)?;
                    if field.handle != h
                        || field.name != self.name
                        || field.compatible_checksum != fact.child?
                    {
                        return None;
                    }
                    group.repeated_array_element(parent.handle, fact.cpp?, None)?;
                    Some((
                        field.compatible_checksum,
                        delta::Layout::Scalar(value::Kind::NetGuid),
                    ))
                })
                .map_err(|e| match e {
                    replicated::Error::Scope => Error::Declaration,
                    _ => Error::Wire(e),
                })?;
                MemberValue::Array(delta)
            }
            _ => return Err(Error::Declaration),
        };
        let result = InstanceProperty {
            binding: self,
            value,
        };
        if !result.valid(schema, row) {
            return Err(replicated::Error::Value.into());
        }
        Ok(result)
    }
}

impl InstanceProperty {
    fn valid(&self, schema: PacketSchema<'_>, row: &FieldRecord) -> bool {
        if let Some(code) = self.enum_code() {
            // The unnamed RemoteRole rows used just one of the two measured codes.
            return code.observed()
                && (self.binding.compatible_checksum != 4_109_980_037 || code.value == 1);
        }
        let patch = self.binding.instance.name == "PatchVolume";
        let shape = |id: u32| {
            id & 1 != 0 && schema.guid(id) == Some(("CapsuleComponent_0", row.object_net_guid))
        };
        if let Some(delta) = self.array() {
            let condition = |id: u32| match self.binding.compatible_checksum {
                810_359_350 if patch => shape(id),
                2_412_573_141 | 3_019_321_445 => id & 1 != 0 && schema.guid(id).is_some(),
                _ => true,
            };
            return delta.edits.iter().all(|e| {
                matches!(e.members.as_slice(), [m] if matches!(m.value, MemberValue::Scalar(Value::NetGuid(id)) if condition(id)))
            });
        }
        if patch {
            match (self.binding.handle, self.scalar()) {
                (2, Some(Value::NetGuid(id))) => {
                    return id & 1 == 0
                        && Some(*id) != row.object_net_guid
                        && schema.guid(*id) == Some(("SceneRoot", Some(row.actor_net_guid)));
                }
                (19, Some(Value::NetGuid(id))) => return shape(*id),
                _ => {}
            }
        }
        true
    }
}

impl Decoder {
    /// Candidate bindings for an unnamed instance field. The support
    /// group, owner and payload still require live verification.
    pub fn instance_bindings(
        self,
        group: &str,
        handle: u32,
        scope: Scope,
    ) -> impl Iterator<Item = &'static InstanceBinding> + use<> {
        BINDINGS
            .get(key(group))
            .and_then(|m| m.get(&handle))
            .into_iter()
            .flatten()
            .filter(move |b| b.coverage.contains(self, scope))
    }

    /// Query a single anonymous write with the actor's matching open.
    /// No packet from a later tick or checkpoint supplies a declaration.
    pub fn instance_property(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        open: Option<&ActorRecord>,
    ) -> Option<Result<InstanceProperty, Error>> {
        if row.field_name.is_some() || row.compatible_checksum.is_some() {
            return None;
        }
        let group = row.group_path.as_ref();
        let candidates = BINDINGS.get(key(group))?.get(&row.handle)?;
        let Some(open) = open else {
            return Some(Err(Error::Declaration));
        };
        let mut contexts = candidates
            .iter()
            .filter(|b| b.coverage.contains(self, scope) && b.instance.matches(schema, row, open))
            .peekable();
        if contexts.peek().is_none() {
            return Some(Err(Error::Scope));
        }
        // SoundBarrier has both 16 and 17 slots in the same release.
        let mut matches = contexts.filter(|b| schema.slot_count(b.support) == Some(b.slots));
        let Some(binding) = matches.next() else {
            return Some(Err(Error::Declaration));
        };
        if matches.next().is_some() || schema.field(group, row.handle).is_some() {
            return Some(Err(Error::Declaration));
        }
        if !row.value.is_none() {
            return Some(Err(Error::Projection));
        }
        Some(binding.read(schema, row))
    }
}

pub(super) fn role_candidate(name: &str, handle: u32) -> bool {
    BINDINGS
        .get(name)
        .and_then(|m| m.get(&handle))
        .is_some_and(|items| {
            items
                .iter()
                .any(|b| matches!(b.compatible_checksum, 4_109_980_037 | 1_710_918_439))
        })
}
