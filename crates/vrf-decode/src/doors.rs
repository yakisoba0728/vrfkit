#![forbid(unsafe_code)]

//! Explicit world-door opt-in. These declarations have no default route.
//! Property and function handles are distinct namespaces. In particular,
//! OnDie uses the window function table and its inherited parameter group.

use crate::{BuildId, Scope, is_zero_padded, replicated};
use vrf_records::{FieldRecord, PacketSchema};

pub const TIMED_DOOR: &str = "/Game/Interactable/TimedDoorEvac.TimedDoorEvac_C";
pub const TIMED_FUNCTIONS: &str = "/Game/Interactable/TimedDoorEvac.TimedDoorEvac_C_ClassNetCache";
pub const WINDOW: &str = "/Game/Interactable/RespawningDestructible.RespawningDestructible_C";
pub const WINDOW_FUNCTIONS: &str =
    "/Game/Interactable/RespawningDestructible.RespawningDestructible_C_ClassNetCache";
pub const DEATH_PARAMETERS: &str =
    "/Game/Interactable/RespawningDestructible.RespawningDestructible_C:OnDie";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Declaration {
    pub path: &'static str,
    pub slots: u32,
    pub handle: u32,
    pub name: &'static str,
    pub checksum: u32,
}

impl Declaration {
    pub fn matches(self, schema: PacketSchema<'_>) -> bool {
        schema.slot_count(self.path) == Some(self.slots)
            && schema.field(self.path, self.handle) == Some((self.name, self.checksum))
    }
}

const fn key(
    path: &'static str,
    slots: u32,
    handle: u32,
    name: &'static str,
    checksum: u32,
) -> Declaration {
    Declaration {
        path,
        slots,
        handle,
        name,
        checksum,
    }
}

pub const DOOR_STATE: Declaration = key(TIMED_DOOR, 22, 17, "DoorState", 1168757683);
pub const TRANSITION: Declaration = key(TIMED_DOOR, 22, 18, "Transition", 3431642597);
pub const TIMED_BEGIN: Declaration = key(TIMED_FUNCTIONS, 1, 0, "MulticastRoundBegin", 3153099415);
pub const HIDDEN: Declaration = key(WINDOW, 17, 1, "bHidden", 4123802426);
pub const ALIVE: Declaration = key(WINDOW, 17, 15, "IsAlive", 445799890);
pub const ON_DIE: Declaration = key(WINDOW_FUNCTIONS, 2, 0, "OnDie", 2178076575);
pub const WINDOW_BEGIN: Declaration =
    key(WINDOW_FUNCTIONS, 2, 1, "RoundBeginBroadcast", 3486129426);
pub const CAUSER: Declaration = key(DEATH_PARAMETERS, 2, 0, "DamageCauser", 60302591);

pub const DECLARATIONS: &[Declaration] = &[
    DOOR_STATE,
    TRANSITION,
    TIMED_BEGIN,
    HIDDEN,
    ALIVE,
    ON_DIE,
    WINDOW_BEGIN,
    CAUSER,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Value {
    DoorState(u8),
    Transition(u8),
    TimedRoundBegin,
    Hidden(bool),
    Alive(bool),
    OnDie { damage_causer: u32 },
    WindowRoundBegin,
}

fn scalar(row: &FieldRecord, width: u32) -> Option<u8> {
    let [value] = row.raw_bits.as_deref()? else {
        return None;
    };
    if row.bit_count != width || !is_zero_padded(&[*value], width) {
        return None;
    }
    let consistent = row.value.is_none()
        || row.value_i64() == Some(i64::from(*value))
        || (width == 1 && row.value_bool() == Some(*value != 0));
    consistent.then_some(*value)
}

/// Interpret one retained actor row. The game builder is responsible for
/// joining a decoded value to the corresponding placed map actor.
pub fn decode(
    build: BuildId,
    scope: Scope,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
) -> Option<Value> {
    if build.version() != "13.11"
        || scope != Scope::Main
        || row.actor_net_guid == 0
        || row.object_net_guid.is_some()
    {
        return None;
    }
    let key = match (row.group_path.as_ref(), row.handle) {
        (TIMED_DOOR, 17) => DOOR_STATE,
        (TIMED_DOOR, 18) => TRANSITION,
        (TIMED_FUNCTIONS, 0) => TIMED_BEGIN,
        (WINDOW, 1) => HIDDEN,
        (WINDOW, 15) => ALIVE,
        (WINDOW_FUNCTIONS, 0) => ON_DIE,
        (WINDOW_FUNCTIONS, 1) => WINDOW_BEGIN,
        _ => return None,
    };
    if !key.matches(schema) {
        return None;
    }
    if key == ON_DIE {
        if !CAUSER.matches(schema)
            || row.field_name.as_deref() != Some("OnDie.DamageCauser")
            || row.compatible_checksum != Some(CAUSER.checksum)
        {
            return None;
        }
        let damage_causer = replicated::net_guid(row.raw_bits.as_deref()?, row.bit_count).ok()?;
        return (row.value.is_none() || row.value_i64() == Some(damage_causer.into()))
            .then_some(Value::OnDie { damage_causer });
    }
    // The packet walker emits zero-bit function markers without a row CRC.
    let marker = matches!(key, TIMED_BEGIN | WINDOW_BEGIN) && row.compatible_checksum.is_none();
    if row.field_name.as_deref() != Some(key.name)
        || (!marker && row.compatible_checksum != Some(key.checksum))
    {
        return None;
    }
    Some(match key {
        DOOR_STATE => Value::DoorState(scalar(row, 3)?),
        TRANSITION => Value::Transition(scalar(row, 2)?),
        HIDDEN => Value::Hidden(scalar(row, 1)? != 0),
        ALIVE => Value::Alive(scalar(row, 1)? != 0),
        TIMED_BEGIN | WINDOW_BEGIN
            if row.bit_count == 0
                && row.raw_bits.as_deref().is_none_or(<[u8]>::is_empty)
                && row.value.is_none() =>
        {
            if key == TIMED_BEGIN {
                Value::TimedRoundBegin
            } else {
                Value::WindowRoundBegin
            }
        }
        _ => return None,
    })
}
