//! The armor Blueprint declares its own calls. Their arguments can be
//! inherited from either of two distinct native components.

use super::{
    Error, FieldRecord, NetGuidCache, Plan, Route, Signature, Value, argument, call_group,
    declares,
    health::{field_bool, field_float, field_guid},
    matches_from, require, source_component,
};
use vrf_bitio::BitReader;

const GROUP: &str =
    "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C_ClassNetCache";
const SET: &str = "/Script/ShooterGame.AttachedDamageSectionComponent:MulticastSetNewDamageOwner";
const LIFE: &str = "/Script/ShooterGame.DamageSectionComponent:MulticastNotifySetLife";
const OWNER: &[Signature] = &[("NewDamageOwner", 860_202_361)];
const STATE: &[Signature] = &[("NewLife", 483_411_744), ("bNewAlive", 3_653_658_445)];

/// An attached armor section's own broadcast. A life value can be absent
/// even on a complete call. The alive flag refers to this section.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum ArmorUpdate {
    ClearOwner,
    SetOwner {
        damage_handler_net_guid: u32,
        /// Direct outer of the registered damage handler.
        actor_net_guid: u32,
    },
    SetLife {
        life: Option<f32>,
        alive: bool,
    },
}

impl ArmorUpdate {
    pub(in crate::wire) fn parameters(self) -> usize {
        match self {
            Self::ClearOwner => 0,
            Self::SetOwner { .. } => 1,
            Self::SetLife { life, .. } => 1 + usize::from(life.is_some()),
        }
    }
}

pub(crate) struct Spec {
    pub route: Route,
    signature: Signature,
}

const SPECS: &[Spec] = &[
    Spec {
        route: Route::ArmorClearOwner,
        signature: ("MulticastClearDamageOwner", 3_028_079_814),
    },
    Spec {
        route: Route::ArmorSetOwner,
        signature: ("MulticastSetNewDamageOwner", 3_554_924_304),
    },
    Spec {
        route: Route::ArmorSetLife,
        signature: ("MulticastNotifySetLife", 34_054_743),
    },
];

pub(in crate::wire) fn spec(group: &str, slot: u32) -> Option<&'static Spec> {
    if group != GROUP {
        return None;
    }
    SPECS.get(slot as usize)
}

pub(in crate::wire) fn handler_owner(cache: &NetGuidCache, handler: u32) -> Option<u32> {
    let owner = cache.get_outer_guid(handler)?.0;
    (handler != 0
        && owner != 0
        && owner != handler
        && (owner | handler) & 1 == 0
        && cache.get_path_by_guid(handler) == Some("DamageHandlerComponent"))
    .then_some(owner)
}

impl Spec {
    pub(in crate::wire) fn decode(
        &self,
        plan: Plan,
        cache: &NetGuidCache,
        rows: &[FieldRecord],
        parameters: Option<&str>,
        payload: BitReader<'_>,
    ) -> Result<Value, Error> {
        if !plan.characters {
            return Err(Error::Unmeasured);
        }
        let first = rows.first().ok_or(Error::Health)?;
        let slot = first.handle;
        require(
            first.actor_net_guid & 1 == 0
                && source_component(cache, first, GROUP, |s| s == "AttachedDamageSection")
                && spec(GROUP, slot).is_some_and(|s| s.route == self.route),
        )?;
        let (path, members) = match self.route {
            Route::ArmorClearOwner => {
                require(
                    cache
                        .get_group_by_path(GROUP)
                        .is_some_and(|g| g.path == GROUP && declares(g, slot, &[self.signature]))
                        && first.field_name.as_deref() == Some(self.signature.0)
                        && first.compatible_checksum.is_none(),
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
            Route::ArmorSetOwner => (SET, OWNER),
            Route::ArmorSetLife => (LIFE, STATE),
            _ => return Err(Error::Unmeasured),
        };
        let start = members.len().checked_sub(rows.len()).ok_or(Error::Health)?;
        let args = call_group(cache, parameters, GROUP, slot, self.signature, path)?;
        // A first alive-only call can precede the NewLife declaration.
        let offset = if start == 1 && args.get_field(0).is_none() {
            1
        } else {
            0
        };
        require(
            declares(args, offset as u32, &members[offset..])
                && rows
                    .iter()
                    .zip(&members[start..])
                    .all(|(r, &sig)| argument(first, r, slot, self.signature.0, sig)),
        )?;
        if !matches_from(payload, rows, start as u32) {
            return Err(Error::Health);
        }
        if self.route == Route::ArmorSetOwner {
            let id = field_guid(first)?;
            if !matches!(first.bit_count, 16 | 24) {
                return Err(Error::Code);
            }
            let actor = handler_owner(cache, id).ok_or(Error::Declaration)?;
            return Ok(Value::Armor(ArmorUpdate::SetOwner {
                damage_handler_net_guid: id,
                actor_net_guid: actor,
            }));
        }
        let life = (start == 0).then(|| field_float(first)).transpose()?;
        let alive = field_bool(&rows[rows.len() - 1])?;
        if !alive || life.is_some_and(|v| v <= 0.) {
            return Err(Error::Code);
        }
        Ok(Value::Armor(ArmorUpdate::SetLife { life, alive }))
    }
}

#[cfg(test)]
mod tests;
