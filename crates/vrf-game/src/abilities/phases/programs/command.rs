#![forbid(unsafe_code)]

//! Timer and trap components can arrive as named fields or as a raw
//! ClassNetCache envelope. Both forms require the canonical declaration.
use super::{Field, Issue, Position, Timer, TimerValue, Trap, TrapKind, receivers};
use crate::rpc;
use vrf_base::Cursor;
use vrf_decode::wire::health;
use vrf_records::{
    FieldRecord, PacketSchema, UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as UNRESOLVED,
};

const TIMER: &str = "/Script/ShooterGame.SyncedTimerComponent_ClassNetCache";
const EXPIRY: &str = "/Script/ShooterGame.SyncedTimerComponent:MulticastSetNetExpireTime";
const DURATION: &str = "/Script/ShooterGame.SyncedTimerComponent:MulticastSetTimerDuration";
const TRAP: &str = "/Script/ShooterGame.TrapComponent";
const TRANSITION: &str = "/Script/ShooterGame.TrapComponent_ClassNetCache";
const PARAMS: &str = "/Script/ShooterGame.TrapComponent:MulticastTransitionToState";

pub(super) fn candidate(row: &FieldRecord) -> Option<Field> {
    let raw = row.field_name.as_deref() == Some(UNRESOLVED);
    match row.group_path.as_ref() {
        TIMER => Some(Field::Timer),
        TRANSITION => Some(Field::Trap),
        TRAP if row.handle == 2 => Some(Field::Trap),
        "Trap Component" | "TrapComp" if raw || row.handle == 2 => Some(Field::Trap),
        other if (raw || row.handle == u32::MAX) && receivers::alias(other) => Some(Field::Timer),
        _ => None,
    }
}
fn packed(input: &mut Cursor<'_>) -> Option<u32> {
    input.read_minimal_int_packed().ok()?
}
fn envelope(row: &FieldRecord, component: &str, trap: bool) -> Option<(u32, Option<u32>)> {
    let raw = row.raw_bits.as_deref()?;
    if row.field_name.as_deref() != Some(UNRESOLVED)
        || row.group_path.as_ref() != component
        || row.handle != u32::MAX
        || row.compatible_checksum.is_some()
        || !row.value.is_none()
        || !vrf_decode::is_zero_padded(raw, row.bit_count)
    {
        return None;
    }
    let mut input = Cursor::with_bit_len(raw, row.bit_count.into()).ok()?;
    let slot = input.read_serialized_int(if trap { 2 } else { 3 }).ok()?;
    if u64::from(packed(&mut input)?) != input.bits_remaining() {
        return None;
    }
    if !trap && slot == 2 {
        return (row.bit_count == 10 && input.at_end()).then_some((slot, None));
    }
    if input.read_bit().ok()? {
        return None;
    }
    let param = packed(&mut input)?;
    if param == 0 {
        return (!trap
            && slot == 1
            && component == "ExpandTimer"
            && row.bit_count == 18
            && input.at_end())
        .then_some((slot, None));
    }
    let (width, expected) = match (trap, slot) {
        (true, 0) => (3, 37),
        (false, 0) => (32, 67),
        (false, 1) => (32, 66),
        _ => return None,
    };
    if param != 1 || packed(&mut input)? != width || row.bit_count != expected {
        return None;
    }
    let value = input.read_bits(width).ok()? as u32;
    (packed(&mut input)? == 0 && input.at_end()).then_some((slot, Some(value)))
}

pub(super) fn timer(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    at: Position,
    class: &str,
    component: &str,
) -> Result<Timer, Issue> {
    let alias = row.group_path.as_ref() != TIMER;
    if !receivers::allows(class, component) || alias != receivers::alias(component) {
        return Err(Issue::Receiver);
    }
    if schema.slot_count(TIMER) != Some(3) {
        return Err(Issue::Declaration);
    }
    let (slot, seconds) = if alias {
        let (slot, n) = envelope(row, component, false).ok_or(Issue::Window)?;
        (slot, n.map(f32::from_bits))
    } else {
        (
            row.handle,
            Some(health::field_float(row).map_err(|_| Issue::Window)?),
        )
    };
    if seconds.is_some_and(|v| !v.is_finite() || v <= 0.) {
        return Err(Issue::Window);
    }
    let rpc = |name, crc| schema.field(TIMER, slot) == Some((name, crc));
    let argument = |path, name, crc| {
        schema.field(path, 0) == Some((name, crc))
            && (alias || rpc::argument(schema, row, path, 0, name, crc))
    };
    let value = match slot {
        0 => {
            if !rpc("MulticastSetNetExpireTime", 3_142_790_753)
                || !argument(EXPIRY, "NewNetExpireTime", 1_476_346_269)
            {
                return Err(Issue::Declaration);
            }
            TimerValue::Expiry(seconds.ok_or(Issue::Window)?)
        }
        1 if matches!(
            component,
            "ActiveTimer"
                | "ContractTimer"
                | "DestroyTimer"
                | "DropGunsTimer"
                | "EndTelegraph"
                | "ExpandTimer"
                | "ReactivationTimer"
                | "SyncedTimer_Expand"
                | "SyncedTimer_Contract"
        ) =>
        {
            if !rpc("MulticastSetTimerDuration", 223_095_281)
                || (seconds.is_some() && !argument(DURATION, "NewDuration", 4_069_010_149))
            {
                return Err(Issue::Declaration);
            }
            match seconds {
                Some(t) => TimerValue::Duration(t),
                None if matches!(
                    class,
                    "GameObject_Wushu_4_SmokeZone_C"
                        | "GameObject_Rift_E_SmokeZone_C"
                        | "GameObject_Rift_E_SmokeZone_Fake_C"
                ) =>
                {
                    TimerValue::OmittedDuration
                }
                None => return Err(Issue::Window),
            }
        }
        2 if alias
            && matches!(
                component,
                "ContractTimer"
                    | "EndTelegraph"
                    | "Explosion Timer"
                    | "InitialFuseTimer"
                    | "RestealthTimer"
            ) =>
        {
            if !rpc("MulticastStopTimer", 3_257_744_030) {
                return Err(Issue::Declaration);
            }
            TimerValue::Stop
        }
        _ => return Err(Issue::Receiver),
    };
    Ok(Timer {
        at,
        component: component.to_owned(),
        value,
        alias,
    })
}
fn trap_supported(component: &str, version: &str) -> bool {
    matches!(
        version,
        "11.07"
            | "11.09"
            | "12.01"
            | "12.04"
            | "12.08"
            | "13.01"
            | "13.02"
            | "13.04"
            | "13.05"
            | "13.10"
            | "13.11"
    ) || (component == "TrapComp" && matches!(version, "11.11" | "12.03" | "china-13.11"))
}
fn transition(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    component: &str,
    alias: bool,
) -> Result<u8, Issue> {
    if schema.slot_count(TRANSITION) != Some(1)
        || schema.slot_count(PARAMS) != Some(2)
        || schema.field(TRANSITION, 0) != Some(("MulticastTransitionToState", 1_108_685_700))
        || schema.field(PARAMS, 0) != Some(("NewState", 1_194_457_553))
    {
        return Err(Issue::Declaration);
    }
    if alias {
        let Some((0, Some(code))) = envelope(row, component, true) else {
            return Err(Issue::Window);
        };
        Ok(code as u8)
    } else {
        if row.handle != 0 || !rpc::argument(schema, row, PARAMS, 0, "NewState", 1_194_457_553) {
            return Err(Issue::Declaration);
        }
        rpc::raw_byte(row, 3).ok_or(Issue::Window)
    }
}
pub(super) fn trap(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    at: Position,
    class: &str,
    component: &str,
    version: &str,
) -> Result<Trap, Issue> {
    let group = row.group_path.as_ref();
    let name = row.field_name.as_deref();
    let alias = matches!(group, "TrapComp" | "Trap Component");
    let accepted = match (class, component, alias) {
        ("GameObject_Nox_WallTrap_C", "TrapComp", true) => [2, 3, 4, 5],
        ("GameObject_Nox_StealthingTrap_Flash_2_C", "Trap Component", true)
        | ("GameObject_Pine_Q_SeizeTrap_C", "TrapComp", true)
        | ("GameObject_Nox_BarbedWire_C", "Trap", false) => [2, 4, 5, 6],
        _ => return Err(Issue::Receiver),
    };
    if alias && (group != component || !trap_supported(component, version)) {
        return Err(Issue::Unsupported);
    }
    if schema.slot_count(TRAP) != Some(4)
        || schema.field(TRAP, 2) != Some(("AuthCurrentState", 419_838_340))
    {
        return Err(Issue::Declaration);
    }
    let (kind, code) = if group == TRANSITION || (alias && name == Some(UNRESOLVED)) {
        let code = transition(schema, row, component, alias)?;
        if !accepted.contains(&code) {
            return Err(Issue::Window);
        }
        (TrapKind::Transition, code)
    } else {
        let valid = if alias {
            name.is_none() && row.compatible_checksum.is_none() && row.value.is_none()
        } else {
            name == Some("AuthCurrentState") && row.compatible_checksum == Some(419_838_340)
        };
        if !valid {
            return Err(Issue::Declaration);
        }
        let state = rpc::raw_byte(row, 3)
            .filter(|v| (1..=5).contains(v))
            .ok_or(Issue::Window)?;
        (TrapKind::State, state)
    };
    Ok(Trap {
        at,
        kind,
        component: component.to_owned(),
        alias,
        code,
        counterpart: None,
    })
}
