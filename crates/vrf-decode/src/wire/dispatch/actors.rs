#![forbid(unsafe_code)]

//! Armor, resurrection and reset calls have independent receiver slots.
//! Omitted defaults keep their original positions in the argument sequence.

use crate::wire::{
    Error, Route, Value,
    checks::{Proof, Result, arguments, component, raw, require},
    health::{field_bool, field_float, field_guid, field_int, field_vector},
};
use crate::{Catalog, reset_pose};
use vrf_base::Cursor;
use vrf_data::DeclarationKind;
use vrf_records::{FieldRecord, PacketSchema};

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum ArmorUpdate {
    ClearOwner,
    SetOwner {
        damage_handler_net_guid: u32,
        actor_net_guid: u32,
    },
    SetLife {
        life: Option<f32>,
        alive: bool,
    },
}

impl ArmorUpdate {
    pub const fn parameters(self) -> usize {
        match self {
            Self::ClearOwner => 0,
            Self::SetOwner { .. } | Self::SetLife { life: None, .. } => 1,
            Self::SetLife { life: Some(_), .. } => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Resurrection {
    pub caster_player_state: u32,
    pub target_player_state: u32,
    pub caster_kills: Option<i32>,
    pub target_kills: Option<i32>,
}

impl Resurrection {
    pub fn parameter_count(self) -> usize {
        2 + usize::from(self.caster_kills.is_some()) + usize::from(self.target_kills.is_some())
    }
}

pub fn handler_owner(schema: PacketSchema<'_>, handler: u32) -> Option<u32> {
    let ("DamageHandlerComponent", Some(owner)) = schema.guid(handler)? else {
        return None;
    };
    (handler != 0 && owner != 0 && owner != handler && (owner | handler) & 1 == 0).then_some(owner)
}

pub(super) fn armor(p: Proof<'_>, rows: &[FieldRecord], payload: Cursor<'_>) -> Result<Value> {
    let first = rows.first().ok_or(Error::Health)?;
    require(
        first.actor_net_guid & 1 == 0
            && component(p.schema, first) == Some("AttachedDamageSection"),
    )?;
    if p.route == Route::ArmorClearOwner {
        require(
            first.field_name.as_deref() == Some(p.root.name) && first.compatible_checksum.is_none(),
        )?;
        if rows.len() != 1
            || !payload.at_end()
            || first.bit_count != 0
            || first.raw_bits.is_some()
            || !first.value.is_none()
        {
            return Err(Error::Health);
        }
        return Ok(Value::Armor(ArmorUpdate::ClearOwner));
    }
    let owner = p.route == Route::ArmorSetOwner;
    let width = if owner { 1usize } else { 2 };
    let start = width.checked_sub(rows.len()).ok_or(Error::Health)? as u32;
    if start == 1
        && p.param_group()
            .and_then(|group| p.schema.field(group, 0))
            .is_some()
    {
        p.at(DeclarationKind::Parameter, 0)?;
    }
    for (h, r) in (start..).zip(rows) {
        p.parameter(first, r, h)?;
    }
    if !arguments(payload, (start..).zip(rows)) {
        return Err(Error::Health);
    }
    let update = if owner {
        let id = field_guid(first)?;
        if !matches!(first.bit_count, 16 | 24) {
            return Err(Error::Code);
        }
        ArmorUpdate::SetOwner {
            damage_handler_net_guid: id,
            actor_net_guid: handler_owner(p.schema, id).ok_or(Error::Declaration)?,
        }
    } else {
        let life = (start == 0).then(|| field_float(first)).transpose()?;
        let alive = field_bool(rows.last().ok_or(Error::Health)?)?;
        if !alive || life.is_some_and(|n| n <= 0.) {
            return Err(Error::Code);
        }
        ArmorUpdate::SetLife { life, alive }
    };
    Ok(Value::Armor(update))
}

pub(super) fn unmeasured(catalog: Catalog, route: Route, path: &str) -> bool {
    matches!(
        path,
        crate::wire::capture::BOMB | crate::wire::capture::SWIFT
    ) && !catalog
        .route(route)
        .required
        .iter()
        .any(|req| req.kind == DeclarationKind::Function && req.group.matches(path))
}

pub(super) fn spawn(
    p: Proof<'_>,
    rows: &[FieldRecord],
    payload: Cursor<'_>,
    class: Option<&str>,
) -> Result<Value> {
    let first = &rows[0];
    require(
        class == p.receiver.strip_suffix("_ClassNetCache")
            && first.actor_net_guid != 0
            && first.actor_net_guid & 1 == 0
            && first.object_net_guid.is_none(),
    )?;
    let slots: &[u32] = match (p.route, rows) {
        (_, [_, _, _, _]) => &[0, 1, 2, 3],
        (Route::Resurrect, [_, _]) => &[0, 1],
        (Route::Resurrect, [_, _, last]) => {
            if p.spec
                .watch
                .iter()
                .any(|r| r.handle == 3 && Some(r.crc) == last.compatible_checksum)
            {
                &[0, 1, 3]
            } else {
                &[0, 1, 2]
            }
        }
        _ => return Err(Error::Code),
    };
    let args = slots.iter().copied().zip(rows);
    for (h, r) in args.clone() {
        p.parameter(first, r, h)?;
    }
    if !arguments(payload, args) {
        return Err(Error::Code);
    }
    if p.route == Route::Resurrect {
        let state = |r: &FieldRecord| {
            let id = field_guid(r)?;
            (matches!(r.bit_count, 8 | 16)
                && id != 0
                && id & 1 == 0
                && id != r.actor_net_guid
                && r.value_i64() == Some(id.into()))
            .then_some(id)
            .ok_or(Error::Code)
        };
        let kills = |h| {
            let Some(i) = slots.iter().position(|&s| s == h) else {
                return Ok(None);
            };
            let n = field_int(&rows[i])?;
            (n > 0 && rows[i].value_i64() == Some(n.into()))
                .then_some(Some(n))
                .ok_or(Error::Code)
        };
        return Ok(Value::Resurrect(Resurrection {
            caster_player_state: state(first)?,
            target_player_state: state(&rows[1])?,
            caster_kills: kills(2)?,
            target_kills: kills(3)?,
        }));
    }
    let layout =
        reset_pose::Layout::for_branch(p.catalog.build.branch()).ok_or(Error::Unmeasured)?;
    let part = |i: usize| raw(&rows[i]).map(|slice| (slice, rows[i].bit_count));
    let pose = layout.decode([part(0)?, part(1)?, part(2)?, part(3)?])?;
    if first.actor_net_guid == pose.character_net_guid
        || first.value_i64() != Some(pose.character_net_guid.into())
    {
        return Err(Error::Code);
    }
    for (row, xyz) in rows[1..]
        .iter()
        .zip([pose.rotation_xyz, pose.translation, pose.scale])
    {
        if row.value_str().is_none() {
            return Err(Error::Code);
        }
        field_vector(row, xyz)?;
    }
    Ok(Value::ResetForRespawn(pose))
}
