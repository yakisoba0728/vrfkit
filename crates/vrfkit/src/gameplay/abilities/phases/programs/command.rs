//! Flat RPC arguments and complete component aliases have different framing.
//! The three functions use a serialized integer with a non-power-of-two bound.
use super::{Field, Issue, Position, Timer, TimerValue, Trap, TrapKind, receivers};
use crate::{FieldRecord, PacketSchema, gameplay::review::rpc, wire::health};
use vrf_bitio::BitReader;

const UNRESOLVED: &str = "__vrfkit_unresolved_class_net_cache_payload__";
const TIMER: &str = "/Script/ShooterGame.SyncedTimerComponent_ClassNetCache";
const EXPIRY: &str = "/Script/ShooterGame.SyncedTimerComponent:MulticastSetNetExpireTime";
const DURATION: &str = "/Script/ShooterGame.SyncedTimerComponent:MulticastSetTimerDuration";
const TRAP: &str = "/Script/ShooterGame.TrapComponent";
const TRANSITION: &str = "/Script/ShooterGame.TrapComponent_ClassNetCache";
const PARAMETER: &str = "/Script/ShooterGame.TrapComponent:MulticastTransitionToState";

pub(super) fn candidate(f: &FieldRecord) -> Option<Field> {
    match f.group_path.as_ref() {
        TIMER => Some(Field::Timer),
        TRANSITION => Some(Field::Trap),
        TRAP if f.handle == 2 => Some(Field::Trap),
        "Trap Component" | "TrapComp"
            if f.handle == 2 || f.field_name.as_deref() == Some(UNRESOLVED) =>
        {
            Some(Field::Trap)
        }
        // Ignore ordinary property writes on these same components.
        name if (f.handle == u32::MAX || f.field_name.as_deref() == Some(UNRESOLVED))
            && receivers::alias(name) =>
        {
            Some(Field::Timer)
        }
        _ => None,
    }
}

fn packed(bits: &mut BitReader<'_>) -> Option<u32> {
    bits.read_minimal_int_packed().ok().flatten()
}

/// A complete alias, including the omitted-duration and no-body branches.
fn envelope(f: &FieldRecord, component: &str, trap: bool) -> Option<(u32, Option<u32>)> {
    let raw = f.raw_bits.as_deref()?;
    if f.field_name.as_deref() != Some(UNRESOLVED)
        || f.group_path.as_ref() != component
        || f.handle != u32::MAX
        || f.compatible_checksum.is_some()
        || !f.value.is_none()
        || !vrf_decode::is_zero_padded(raw, f.bit_count)
    {
        return None;
    }
    let mut b = BitReader::with_bit_len(raw, f.bit_count.into()).ok()?;
    let h = b.read_serialized_int(if trap { 2 } else { 3 }).ok()?;
    let width = packed(&mut b)?;
    if u64::from(width) != b.bits_remaining() {
        return None;
    }
    if !trap && h == 2 {
        return (f.bit_count == 10 && b.at_end()).then_some((h, None));
    }
    if b.read_bit().ok()? {
        return None;
    }
    let key = packed(&mut b)?;
    if key == 0 {
        return (!trap && h == 1 && component == "ExpandTimer" && f.bit_count == 18 && b.at_end())
            .then_some((h, None));
    }
    let bits = if trap { 3 } else { 32 };
    if key != 1 || packed(&mut b)? != bits || (trap && h != 0) {
        return None;
    }
    let x = b.read_bits(bits).ok()? as u32;
    let expected = if trap {
        37
    } else if h == 0 {
        67
    } else {
        66
    };
    (f.bit_count == expected && packed(&mut b)? == 0 && b.at_end()).then_some((h, Some(x)))
}

pub(super) fn timer(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    at: Position,
    class: &str,
    component: &str,
) -> Result<Timer, Issue> {
    let alias = f.group_path.as_ref() != TIMER;
    if !receivers::allows(class, component) || alias != receivers::alias(component) {
        return Err(Issue::Receiver);
    }
    if s.slot_count(TIMER) != Some(3) {
        return Err(Issue::Declaration);
    }
    let (h, seconds) = if alias {
        let (slot, value) = envelope(f, component, false).ok_or(Issue::Window)?;
        (slot, value.map(f32::from_bits))
    } else {
        (
            f.handle,
            Some(health::field_float(f).map_err(|_| Issue::Window)?),
        )
    };
    if seconds.is_some_and(|v| !v.is_finite() || v <= 0.) {
        return Err(Issue::Window);
    }
    let value = match h {
        0 => {
            if s.field(TIMER, 0) != Some(("MulticastSetNetExpireTime", 3142790753))
                || s.field(EXPIRY, 0) != Some(("NewNetExpireTime", 1476346269))
                || !alias && !rpc::argument(s, f, EXPIRY, 0, "NewNetExpireTime", 1476346269)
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
            if s.field(TIMER, 1) != Some(("MulticastSetTimerDuration", 223095281))
                || seconds.is_some() && s.field(DURATION, 0) != Some(("NewDuration", 4069010149))
                || !alias && !rpc::argument(s, f, DURATION, 0, "NewDuration", 4069010149)
            {
                return Err(Issue::Declaration);
            }
            match seconds {
                Some(v) => TimerValue::Duration(v),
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
            if s.field(TIMER, 2) != Some(("MulticastStopTimer", 3257744030)) {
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

fn trap_build(component: &str, version: &str) -> bool {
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
    ) || component == "TrapComp" && matches!(version, "11.11" | "12.03" | "china-13.11")
}

pub(super) fn trap(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    at: Position,
    class: &str,
    component: &str,
    version: &str,
) -> Result<Trap, Issue> {
    let group = f.group_path.as_ref();
    let name = f.field_name.as_deref();
    let alias = matches!(group, "TrapComp" | "Trap Component");
    let transition = group == TRANSITION || alias && name == Some(UNRESOLVED);
    let codes: &[u8] = match (class, component) {
        ("GameObject_Nox_WallTrap_C", "TrapComp") if alias => &[2, 3, 4, 5],
        ("GameObject_Nox_StealthingTrap_Flash_2_C", "Trap Component")
        | ("GameObject_Pine_Q_SeizeTrap_C", "TrapComp")
            if alias =>
        {
            &[2, 4, 5, 6]
        }
        ("GameObject_Nox_BarbedWire_C", "Trap") if !alias => &[2, 4, 5, 6],
        _ => return Err(Issue::Receiver),
    };
    if alias && (group != component || !trap_build(component, version)) {
        return Err(Issue::Unsupported);
    }
    if s.field(TRAP, 2) != Some(("AuthCurrentState", 419838340)) || s.slot_count(TRAP) != Some(4) {
        return Err(Issue::Declaration);
    }
    let (kind, code) = if transition {
        if s.slot_count(TRANSITION) != Some(1)
            || s.slot_count(PARAMETER) != Some(2)
            || s.field(TRANSITION, 0) != Some(("MulticastTransitionToState", 1108685700))
            || s.field(PARAMETER, 0) != Some(("NewState", 1194457553))
        {
            return Err(Issue::Declaration);
        }
        let value = if alias {
            let (0, Some(x)) = envelope(f, component, true).ok_or(Issue::Window)? else {
                return Err(Issue::Window);
            };
            x as u8
        } else {
            if f.handle != 0 || !rpc::argument(s, f, PARAMETER, 0, "NewState", 1194457553) {
                return Err(Issue::Declaration);
            }
            rpc::raw_byte(f, 3).ok_or(Issue::Window)?
        };
        if !codes.contains(&value) {
            return Err(Issue::Window);
        }
        (TrapKind::Transition, value)
    } else {
        if alias && (name.is_some() || f.compatible_checksum.is_some() || !f.value.is_none())
            || !alias
                && (name != Some("AuthCurrentState") || f.compatible_checksum != Some(419838340))
        {
            return Err(Issue::Declaration);
        }
        let value = rpc::raw_byte(f, 3)
            .filter(|v| (1..=5).contains(v))
            .ok_or(Issue::Window)?;
        (TrapKind::State, value)
    };
    Ok(Trap {
        at,
        component: component.to_owned(),
        kind,
        alias,
        code,
        counterpart: None,
    })
}
