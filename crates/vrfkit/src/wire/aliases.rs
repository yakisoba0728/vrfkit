//! Candidate properties for exact component instances. The declaration
//! paths belong to this packet's registry. They do not replace the source
//! group's name or supply a missing physical checksum.
//!
//! The named Subequippable successor shares the same value grammar and is
//! marked [declared](Candidate::declared). No wire routes are required.

mod catalog;
#[cfg(test)]
mod tests;

use super::{
    declarations::{armor::handler_owner, code},
    enums,
    health::{field_bool, field_float, field_guid, field_int},
};
use crate::{FieldRecord, PacketSchema, ReplayRecords};
use catalog::Kind;
use vrf_decode::FVector;
pub use vrf_decode::continuous_effects::SnapshotScope as Scope;

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Candidate {
    /// Every matching declaration group, at the source row's handle.
    pub paths: &'static [&'static str],
    pub field_name: &'static str,
    pub compatible_checksum: u32,
    /// True only if the source row itself carries this name and checksum.
    pub declared: bool,
    pub value: Value,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Value {
    Alive(bool),
    /// Number of modes. Does not identify an active mode.
    NumModes(i32),
    Active(bool),
    TrapState(enums::Code),
    InternalBool(bool),
    Ammo(i32),
    MaxAmmo(i32),
    /// Registered static texture reference.
    Icon(u32),
    /// One cursor sample, independent of clicks or placements.
    CursorWorldLocation(FVector),
    /// Zero clears the link. A weapon may open later in the same millisecond.
    Subequippable(u32),
    Life(f32),
    /// The explicit zero reference has no outer.
    LastKnownDamageOwner {
        damage_handler_net_guid: u32,
        actor_net_guid: Option<u32>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("unmeasured component version or stream")]
    Scope,
    #[error("wrong registered component, outer or reference")]
    Component,
    #[error("missing or conflicting local declaration")]
    Declaration,
    #[error("invalid component value window")]
    Value,
    #[error("component value outside the measured set")]
    Unobserved,
}

/// Stateless projection over an individual packet's field rows.
#[derive(Debug, Clone, Copy)]
pub struct Decoder<'a>(&'a str);

impl<'a> Decoder<'a> {
    #[must_use]
    pub fn for_branch(branch: &'a str) -> Option<Self> {
        vrf_decode::measured_version(branch).map(Self)
    }

    /// Unrelated component and handle pairs return `None`. A refusal
    /// leaves the original row untouched, including any unknown code.
    pub fn decode(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Option<Result<Candidate, Error>> {
        let kind = Kind::identify(&row.group_path, row.handle)?;
        Some(self.project(kind, schema, row, scope))
    }

    pub(crate) fn subequippable(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
    ) -> Option<Result<u32, Error>> {
        if row.handle != 2 || !matches!(row.group_path.as_ref(), catalog::LEGACY_GUN | catalog::GUN)
        {
            return None;
        }
        self.decode(schema, row, Scope::Main).map(|r| {
            r.and_then(|c| match c.value {
                Value::Subequippable(id) => Ok(id),
                _ => Err(Error::Declaration),
            })
        })
    }

    /// Candidate row offsets in physical order, including refusals.
    pub fn observations(
        self,
        packet: ReplayRecords<'_>,
        scope: Scope,
    ) -> impl Iterator<Item = (usize, Result<Candidate, Error>)> {
        packet
            .fields
            .iter()
            .enumerate()
            .filter_map(move |(i, row)| self.decode(packet.schema, row, scope).map(|v| (i, v)))
    }

    fn project(
        self,
        kind: Kind,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Result<Candidate, Error> {
        if !kind.measured(self.0, scope) {
            return Err(Error::Scope);
        }
        let actor = row.actor_net_guid;
        let obj = row.object_net_guid.ok_or(Error::Component)?;
        let parity = u32::from(kind == Kind::Useable);
        if actor == 0
            || actor == obj
            || obj == 0
            || actor & 1 != parity
            || obj & 1 != parity
            || schema.guid(obj) != Some((kind.component(&row.group_path), Some(actor)))
        {
            return Err(Error::Component);
        }
        let (paths, (field_name, compatible_checksum)) = kind
            .declarations(schema, row.handle)
            .ok_or(Error::Declaration)?;
        let declared = kind == Kind::Gun;
        if row.field_name.as_deref() != declared.then_some(field_name)
            || row.compatible_checksum != declared.then_some(compatible_checksum)
            || !declared && schema.field(&row.group_path, row.handle).is_some()
        {
            return Err(Error::Declaration);
        }
        if !row.value.is_none() {
            return Err(Error::Value);
        }
        Ok(Candidate {
            paths,
            field_name,
            compatible_checksum,
            declared,
            value: read(kind, schema, row, scope, compatible_checksum)?,
        })
    }
}

fn read(
    kind: Kind,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    scope: Scope,
    crc: u32,
) -> Result<Value, Error> {
    use Kind::*;
    let checkpoint = scope == Scope::Checkpoint;
    let value = match kind {
        Alive => Value::Alive(field_bool(row).map_err(|_| Error::Value)?),
        Consume | Force | Steroid => {
            Value::InternalBool(field_bool(row).map_err(|_| Error::Value)?)
        }
        Rift | Useable if field_bool(row).map_err(|_| Error::Value)? => Value::Active(true),
        Burst | Secondary if field_int(row).map_err(|_| Error::Value)? == 2 => Value::NumModes(2),
        Maximum if field_int(row).map_err(|_| Error::Value)? == 3 => Value::MaxAmmo(3),
        Ammo => match field_int(row).map_err(|_| Error::Value)? {
            n @ 0..=3 => Value::Ammo(n),
            _ => return Err(Error::Unobserved),
        },
        Trap => {
            let signature = enums::signature(crc).ok_or(Error::Declaration)?;
            let value = code(row, signature.width.into()).map_err(|_| Error::Value)?;
            if !signature.observed(value) {
                return Err(Error::Unobserved);
            }
            Value::TrapState(enums::Code { signature, value })
        }
        Cursor => {
            let raw = row.raw_bits.as_deref().ok_or(Error::Value)?;
            let point = FVector::from_finite_doubles(raw, row.bit_count).ok_or(Error::Value)?;
            if point.to_array() == [0.; 3] {
                return Err(Error::Unobserved);
            }
            Value::CursorWorldLocation(point)
        }
        Life => {
            let n = field_float(row).map_err(|_| Error::Value)?;
            if n < 0. {
                return Err(Error::Unobserved);
            }
            Value::Life(n)
        }
        Icon => {
            let id = field_guid(row).map_err(|_| Error::Value)?;
            let (name, Some(outer)) = schema.guid(id).ok_or(Error::Component)? else {
                return Err(Error::Component);
            };
            let Some((package, None)) = schema.guid(outer) else {
                return Err(Error::Component);
            };
            if row.bit_count != 16
                || (id & outer) & 1 == 0
                || name.is_empty()
                || !package.starts_with("/Game/")
                || package.rsplit('/').next() != Some(name)
            {
                return Err(Error::Component);
            }
            Value::Icon(id)
        }
        Gun | LegacyGun | Owner => {
            let id = field_guid(row).map_err(|_| Error::Value)?;
            if id != 0 && (checkpoint || !matches!(row.bit_count, 16 | 24)) {
                return Err(Error::Unobserved);
            }
            if kind == Owner {
                let actor = (id != 0)
                    .then(|| handler_owner(schema.0, id).ok_or(Error::Component))
                    .transpose()?;
                Value::LastKnownDamageOwner {
                    damage_handler_net_guid: id,
                    actor_net_guid: actor,
                }
            } else {
                if id & 1 != 0
                    || id == row.actor_net_guid
                    || Some(id) == row.object_net_guid
                    || id != 0 && schema.guid(id).is_some()
                {
                    return Err(Error::Component);
                }
                Value::Subequippable(id)
            }
        }
        _ => return Err(Error::Unobserved),
    };
    Ok(value)
}
