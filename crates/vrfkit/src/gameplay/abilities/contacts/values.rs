//! Class-scoped movement, counter and indicator declarations.
use super::{
    Collision, Field, HOOK, Indicator, IndicatorRole, Issue, Motion, PRECALC, SPEED, Selection,
    State, Stop, Trail, bolt,
};
use crate::{
    FieldRecord, PacketSchema,
    gameplay::{
        counters::{Position, declared},
        review::rpc,
    },
    wire::health,
};
use vrf_bitio::BitReader;
use vrf_decode::{
    DecodedValue, FieldType, RotatorQuantization as Rotation, VectorQuantization as Location,
    decode_field,
};

const MISSILE: &str = "/Game/Characters/Cashew/S0/Ability_E/AIPawn_Cashew_E_SeekingTargetMissile.AIPawn_Cashew_E_SeekingTargetMissile_C";
const INDICATOR: &str = "/Game/Abilities/GrenadeExplodeIndicator.GrenadeExplodeIndicator_C";
const TRIGGER: &str = "MulticastTriggerExplodeIndicator";
const ARGS: &str = "/Game/Abilities/GrenadeExplodeIndicator.GrenadeExplodeIndicator_C:MulticastTriggerExplodeIndicator";
const MACHINE: &str = "/Script/ShooterGame.EquippableStateMachineComponent";
pub(super) const SELECT: &str = "SelectBounceStateMachine";

pub(super) fn curve(path: &str) -> bool {
    matches!(
        path,
        "/Game/Characters/Phoenix/S0/Ability_E/Production/Projectile_Phoenix_E_FlareCurve_Synced.Projectile_Phoenix_E_FlareCurve_Synced_C"
            | "/Game/Characters/Phoenix/S0/Ability_E/Production/Projectile_Phoenix_E_FlareCurve_Synced_Right.Projectile_Phoenix_E_FlareCurve_Synced_Right_C"
    )
}

pub(super) fn owner(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    label: Option<&str>,
) -> Result<(), Issue> {
    let actor = f.actor_net_guid;
    match (label, f.object_net_guid) {
        (None, None) => Ok(()),
        (Some(name), Some(id))
            if id != 0 && id & 1 == 0 && id != actor && s.guid(id) == Some((name, Some(actor))) =>
        {
            Ok(())
        }
        _ => Err(Issue::Component),
    }
}

pub(super) fn function(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    base: &str,
    h: u32,
    name: &str,
    crc: u32,
) -> Result<(), Issue> {
    if f.group_path.strip_suffix("_ClassNetCache") != Some(base)
        || f.handle != h
        || s.field(&f.group_path, h) != Some((name, crc))
    {
        return Err(Issue::Declaration);
    }
    Ok(())
}

fn empty(f: &FieldRecord) -> Result<(), Issue> {
    (f.bit_count == 0
        && f.raw_bits.as_deref().unwrap_or_default().is_empty()
        && f.value.is_none()
        && f.compatible_checksum.is_none())
    .then_some(())
    .ok_or(Issue::Window)
}

pub(super) fn counter(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    at: Position,
    class: &str,
    previous: Option<&Option<Collision>>,
) -> Result<Collision, Issue> {
    let (group, object) = if curve(class) {
        (PRECALC, "PrecalculatedProjectileMovement")
    } else {
        (SPEED, "FiniteSpeedMovement")
    };
    owner(s, f, Some(object))?;
    if f.group_path.as_ref() != group || !declared(s, f, 7, "NumCollisions", 4158096383) {
        return Err(Issue::Declaration);
    }
    let raw = f
        .raw_bits
        .as_deref()
        .filter(|_| f.bit_count == 32)
        .ok_or(Issue::Window)?;
    let count = u32::from_le_bytes(raw.try_into().map_err(|_| Issue::Window)?);
    if !f.value.is_none() && f.value_i64() != Some(i64::from(count)) {
        return Err(Issue::Projection);
    }
    let last = previous
        .copied()
        .flatten()
        .filter(|c| c.at.source.object_net_guid == f.object_net_guid);
    Ok(Collision {
        at,
        count,
        previous: last.map(|c| c.count),
        initial: previous.is_none(),
    })
}

pub(super) fn movement(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    at: Position,
    class: &str,
) -> Result<Motion, Issue> {
    owner(s, f, None)?;
    if f.group_path.as_ref() != class || !declared(s, f, 10, "ReplicatedMovement", 2749104612) {
        return Err(Issue::Declaration);
    }
    let (rotation, location, width) = match class {
        HOOK => return Err(Issue::Unmeasured),
        MISSILE => (Rotation::ShortComponents, Location::RoundTwoDecimals, 16),
        _ => (Rotation::ByteComponents, Location::RoundWholeNumber, 8),
    };
    let raw = f
        .raw_bits
        .as_deref()
        .filter(|v| vrf_decode::is_zero_padded(v, f.bit_count))
        .ok_or(Issue::Window)?;
    // The measured overlay applies the class divisor and consumes the entire
    // suffix. Read location and velocity from the same bits without JSON.
    let kind = FieldType::RepMovement { rotation, location };
    let rendered = decode_field(kind, raw, f.bit_count).map_err(|_| Issue::Window)?;
    if !matches!(rendered,DecodedValue::Str(ref v) if f.value_str()==Some(v.as_str())) {
        return Err(Issue::Projection);
    }
    let mut bits = BitReader::with_bit_len(raw, f.bit_count.into()).map_err(|_| Issue::Window)?;
    bits.read_bits(4).map_err(|_| Issue::Window)?;
    let location = bits
        .read_quantized_vector(location.scale())
        .map_err(|_| Issue::Window)?;
    bits.read_compressed_rotator(width)
        .map_err(|_| Issue::Window)?;
    let velocity = bits.read_quantized_vector(1).map_err(|_| Issue::Window)?;
    Ok(Motion {
        at,
        location,
        velocity,
    })
}

pub(super) fn trail(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    at: Position,
    class: &str,
    version: &str,
) -> Result<Trail, Issue> {
    let h = if version.starts_with("11.") { 14 } else { 15 };
    owner(s, f, None)?;
    if !bolt(class)
        || f.group_path.as_ref() != class
        || !declared(s, f, h, "TrailPosition", 3110715024)
    {
        return Err(Issue::Declaration);
    }
    Ok(Trail {
        at,
        location: rpc::vector(f).ok_or(Issue::Window)?,
    })
}

pub(super) fn selection(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    at: Position,
) -> Result<Selection, Issue> {
    owner(s, f, Some(SELECT))?;
    if f.group_path.as_ref() != MACHINE || !declared(s, f, 2, "CurrentState", 4056670932) {
        return Err(Issue::Declaration);
    }
    let id = health::field_guid(f).map_err(|_| Issue::Window)?;
    let state = if id == 0 {
        State::Null
    } else {
        let (name, outer) = s.guid(id).ok_or(Issue::Component)?;
        if id & 1 != 0 || outer != Some(f.actor_net_guid) {
            return Err(Issue::Component);
        }
        match name {
            "SelectBounce_0" => State::Zero,
            "SelectBounce_0_Return" => State::Return,
            "SelectBounce_1" => State::One,
            "SelectBounce_2" => State::Two,
            "SelectBounce_Idle" => State::Idle,
            "SelectBounce_ClearSelection" => State::Clear,
            _ => return Err(Issue::Unmeasured),
        }
    };
    Ok(Selection { at, state })
}

pub(super) fn stop(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    at: Position,
    class: &str,
) -> Result<Stop, Issue> {
    let handle = match class.rsplit('.').next() {
        Some(
            "Projectile_Vampire_4_NearsightAoE_C"
            | "Projectile_Clay_Q_Satchel_Arming_C"
            | "Projectile_Wraith_4_Smoke_C"
            | "Projectile_Killjoy_4_RemoteBees_MultiDetonate_C",
        ) => 4,
        Some("Projectile_E_BountyHunter_Divebomb_C") => 5,
        Some("Projectile_Paprika_E_RedirectPull_C" | "Projectile_Paprika_Q_RedirectFlash_C") => 8,
        Some(
            "Projectile_Paprika_E_RedirectPull_Underhand_C"
            | "Projectile_Paprika_Q_RedirectFlash_Underhand_C",
        ) => 9,
        _ => 3,
    };
    owner(s, f, None)?;
    function(s, f, class, handle, "MulticastStopProjectile", 3372807587)?;
    empty(f)?;
    Ok(Stop { at, handle })
}

pub(super) fn maximum(s: PacketSchema<'_>, f: &FieldRecord) -> Result<(), Issue> {
    owner(s, f, Some("FiniteSpeedMovement"))?;
    function(s, f, SPEED, 0, "MulticastOnMaximumRangeReached", 2432062835)?;
    empty(f)
}

pub(super) fn indicator(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    at: Position,
    class: &str,
) -> Result<Indicator, Issue> {
    function(s, f, INDICATOR, 0, TRIGGER, 370073493)?;
    let (name, _) = s
        .guid(f.object_net_guid.ok_or(Issue::Component)?)
        .ok_or(Issue::Component)?;
    owner(s, f, Some(name))?;
    let role = match name {
        "GrenadeExplodeIndicator" if !bolt(class) => IndicatorRole::Generic,
        "GrenadeExplodeIndicator_Bounce" if bolt(class) => IndicatorRole::Bounce,
        "GrenadeExplodeIndicator_Destroy" if bolt(class) => IndicatorRole::Destroy,
        _ => return Err(Issue::Component),
    };
    if !rpc::argument(s, f, ARGS, 0, "IndicatorLocation", 2537364069) {
        return Err(Issue::Declaration);
    }
    Ok(Indicator {
        at,
        role,
        location: rpc::vector(f).ok_or(Issue::Window)?,
    })
}

pub(super) fn source(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    class: &str,
    key: Field,
) -> Result<u32, Issue> {
    owner(s, f, None)?;
    let (h, name, crc) = match key {
        Field::Owner => (11, "Owner", 1022089157),
        Field::Instigator => (13, "Instigator", 220456479),
        _ => return Err(Issue::Declaration),
    };
    if f.group_path.as_ref() != class || !declared(s, f, h, name, crc) {
        return Err(Issue::Declaration);
    }
    health::field_guid(f).map_err(|_| Issue::Window)
}
