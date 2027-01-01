#![forbid(unsafe_code)]

//! Identify component aliases with independent supporting declarations.
//! A fallback name on an unlabelled row would change the evidence, so the
//! reader returns a candidate and leaves the source intact.

use crate::wire::{
    Packet, code, enums, handler_owner,
    health::{field_bool, field_float, field_guid, field_int},
};
use crate::{BuildId, FVector};
pub use vrf_data::Scope;
use vrf_data::aliases::{self, Alias};
use vrf_records::{FieldRecord, PacketSchema};

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Candidate {
    pub paths: &'static [&'static str],
    pub field_name: &'static str,
    pub compatible_checksum: u32,
    pub declared: bool,
    pub value: Value,
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Value {
    Alive(bool),
    NumModes(i32),
    Active(bool),
    TrapState(enums::Code),
    InternalBool(bool),
    Ammo(i32),
    MaxAmmo(i32),
    Icon(u32),
    CursorWorldLocation(FVector),
    Subequippable(u32),
    Life(f32),
    LastKnownDamageOwner {
        damage_handler_net_guid: u32,
        actor_net_guid: Option<u32>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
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

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decoder(BuildId);

impl From<BuildId> for Decoder {
    fn from(build: BuildId) -> Self {
        Self(build)
    }
}

impl Decoder {
    pub fn for_branch(branch: &str) -> Option<Self> {
        BuildId::for_branch(branch).map(Self)
    }

    pub fn decode(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Option<Result<Candidate>> {
        let alias = aliases::lookup(&row.group_path, row.handle)?;
        Some(self.candidate(alias, schema, row, scope))
    }

    pub fn subequippable(self, schema: PacketSchema<'_>, row: &FieldRecord) -> Option<Result<u32>> {
        let alias = aliases::lookup(&row.group_path, row.handle)?;
        if alias.declaration.name() != "Subequippable" {
            return None;
        }
        Some(
            self.candidate(alias, schema, row, Scope::Main)
                .and_then(|c| match c.value {
                    Value::Subequippable(guid) => Ok(guid),
                    _ => Err(Error::Declaration),
                }),
        )
    }

    pub fn observations(
        self,
        packet: Packet<'_>,
        scope: Scope,
    ) -> impl Iterator<Item = (usize, Result<Candidate>)> {
        packet
            .fields
            .iter()
            .enumerate()
            .filter_map(move |(i, row)| self.decode(packet.schema, row, scope).map(|r| (i, r)))
    }

    fn candidate(
        self,
        alias: &'static Alias,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
    ) -> Result<Candidate> {
        if !alias.coverage.contains(self.0, scope) {
            return Err(Error::Scope);
        }
        if row.actor_net_guid & 1 != u32::from(alias.placed())
            || crate::wire::checks::component(schema, row) != Some(alias.component)
        {
            return Err(Error::Component);
        }
        let paths = alias
            .support(|g, h| schema.field(g, h))
            .ok_or(Error::Declaration)?;
        let declared = alias.declared();
        let field_name = alias.declaration.name();
        let compatible_checksum = alias.declaration.crc();
        if row.field_name.as_deref() != declared.then_some(field_name)
            || row.compatible_checksum != declared.then_some(compatible_checksum)
            || (!declared && schema.field(&row.group_path, row.handle).is_some())
        {
            return Err(Error::Declaration);
        }
        // A declared property may also carry an overlay projection. Its
        // reader checks the projection against the original packed value.
        if !declared && !row.value.is_none() {
            return Err(Error::Value);
        }
        let value = read(alias, schema, row, scope)?;
        Ok(Candidate {
            paths,
            field_name,
            compatible_checksum,
            declared,
            value,
        })
    }
}

fn reference_width(id: u32, width: u32, scope: Scope) -> Result<()> {
    if id != 0 && (scope == Scope::Checkpoint || !matches!(width, 16 | 24)) {
        return Err(Error::Unobserved);
    }
    Ok(())
}

// The referenced actor can open later in this tick. It must be distinct
// from the ability, its component and all registered subobjects.
pub(in crate::wire) fn check_subequippable(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    scope: Scope,
    id: u32,
) -> Result<()> {
    reference_width(id, row.bit_count, scope)?;
    if id & 1 != 0
        || id == row.actor_net_guid
        || Some(id) == row.object_net_guid
        || id != 0 && schema.guid(id).is_some()
    {
        return Err(Error::Component);
    }
    Ok(())
}

fn read(alias: &Alias, schema: PacketSchema<'_>, row: &FieldRecord, scope: Scope) -> Result<Value> {
    let bool_value = || field_bool(row).map_err(|_| Error::Value);
    let integer = || field_int(row).map_err(|_| Error::Value);
    let reference = || field_guid(row).map_err(|_| Error::Value);
    Ok(match alias.declaration.name() {
        "bAlive" => Value::Alive(bool_value()?),
        "InternalBool" => Value::InternalBool(bool_value()?),
        "bIsActive" if bool_value()? => Value::Active(true),
        "NumModes" if integer()? == 2 => Value::NumModes(2),
        "MaxAmmo" if integer()? == 3 => Value::MaxAmmo(3),
        "Ammo" => {
            let n = integer()?;
            if !(0..=3).contains(&n) {
                return Err(Error::Unobserved);
            }
            Value::Ammo(n)
        }
        "Life" => {
            let life = field_float(row).map_err(|_| Error::Value)?;
            if life < 0. {
                return Err(Error::Unobserved);
            }
            Value::Life(life)
        }
        "AuthCurrentState" => {
            let signature = enums::signature(alias.declaration.crc()).ok_or(Error::Declaration)?;
            let value = code(row, signature.width).ok_or(Error::Value)?;
            if !signature.observed(value) {
                return Err(Error::Unobserved);
            }
            Value::TrapState(enums::Code { signature, value })
        }
        "CursorWorldLocation" => {
            let xyz = row
                .raw_bits
                .as_deref()
                .and_then(|b| FVector::from_finite_doubles(b, row.bit_count))
                .ok_or(Error::Value)?;
            if xyz.to_array() == [0.; 3] {
                return Err(Error::Unobserved);
            }
            Value::CursorWorldLocation(xyz)
        }
        "Icon" => {
            let id = reference()?;
            let Some((name, Some(outer))) = schema.guid(id) else {
                return Err(Error::Component);
            };
            let Some((path, None)) = schema.guid(outer) else {
                return Err(Error::Component);
            };
            if row.bit_count != 16
                || (id & outer) & 1 == 0
                || name.is_empty()
                || !path.starts_with("/Game/")
                || path.rsplit('/').next() != Some(name)
            {
                return Err(Error::Component);
            }
            Value::Icon(id)
        }
        "Subequippable" => {
            let id = reference()?;
            check_subequippable(schema, row, scope, id)?;
            Value::Subequippable(id)
        }
        "LastKnownDamageOwner" => {
            let id = reference()?;
            reference_width(id, row.bit_count, scope)?;
            let actor = (id != 0)
                .then(|| handler_owner(schema, id).ok_or(Error::Component))
                .transpose()?;
            Value::LastKnownDamageOwner {
                damage_handler_net_guid: id,
                actor_net_guid: actor,
            }
        }
        _ => return Err(Error::Unobserved),
    })
}
