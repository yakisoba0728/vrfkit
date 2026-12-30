#![forbid(unsafe_code)]

//! Project only values whose field declaration, actor/component ownership,
//! raw payload and any separately decoded value agree.
use super::{
    Collision, Field, HOOK, Indicator, IndicatorRole, Issue, Motion, PRECALC, Position, SPEED,
    Selection, State, Stop, Trail, bolt,
};
use crate::{counters::declared, rpc};
use vrf_base::Cursor;
use vrf_decode::{
    FRepMovement, RotatorQuantization as Rotation, VectorQuantization as Location, wire::health,
};
use vrf_records::{CLASS_NET_CACHE_SUFFIX, FieldRecord, PacketSchema};

const MISSILE: &str = "/Game/Characters/Cashew/S0/Ability_E/AIPawn_Cashew_E_SeekingTargetMissile.AIPawn_Cashew_E_SeekingTargetMissile_C";
const INDICATOR: &str = "/Game/Abilities/GrenadeExplodeIndicator.GrenadeExplodeIndicator_C";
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
    match (f.object_net_guid, label) {
        (None, None) => Ok(()),
        (Some(id), Some(name))
            if id != actor && id != 0 && id % 2 == 0 && s.guid(id) == Some((name, Some(actor))) =>
        {
            Ok(())
        }
        _ => Err(Issue::Component),
    }
}
pub(super) fn function(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    path: &str,
    h: u32,
    name: &str,
    crc: u32,
) -> Result<(), Issue> {
    let group = f.group_path.as_ref();
    (group.strip_suffix(CLASS_NET_CACHE_SUFFIX) == Some(path)
        && f.handle == h
        && s.field(group, h) == Some((name, crc)))
    .then_some(())
    .ok_or(Issue::Declaration)
}
fn empty(f: &FieldRecord) -> Result<(), Issue> {
    (f.bit_count == 0
        && f.raw_bits.as_deref().is_none_or(<[u8]>::is_empty)
        && f.value.is_none()
        && f.compatible_checksum.is_none())
    .then_some(())
    .ok_or(Issue::Window)
}
fn property(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    path: &str,
    h: u32,
    name: &str,
    crc: u32,
) -> Result<(), Issue> {
    (f.group_path.as_ref() == path && declared(s, f, h, name, crc))
        .then_some(())
        .ok_or(Issue::Declaration)
}

pub(super) fn counter(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    at: Position,
    path: &str,
    prior: Option<&Option<Collision>>,
) -> Result<Collision, Issue> {
    let (group, name) = if curve(path) {
        (PRECALC, "PrecalculatedProjectileMovement")
    } else {
        (SPEED, "FiniteSpeedMovement")
    };
    owner(s, f, Some(name))?;
    property(s, f, group, 7, "NumCollisions", 4_158_096_383)?;
    let bytes = f
        .raw_bits
        .as_deref()
        .filter(|_| f.bit_count == 32)
        .ok_or(Issue::Window)?;
    let count = u32::from_le_bytes(bytes.try_into().map_err(|_| Issue::Window)?);
    if !f.value.is_none() && f.value_i64() != Some(i64::from(count)) {
        return Err(Issue::Projection);
    }
    let previous = prior
        .copied()
        .flatten()
        .filter(|p| p.at.source.object_net_guid == f.object_net_guid)
        .map(|p| p.count);
    Ok(Collision {
        at,
        count,
        previous,
        initial: prior.is_none(),
    })
}

pub(super) fn movement(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    at: Position,
    path: &str,
) -> Result<Motion, Issue> {
    owner(s, f, None)?;
    property(s, f, path, 10, "ReplicatedMovement", 2_749_104_612)?;
    let (rotation, location) = match path {
        HOOK => return Err(Issue::Unmeasured),
        MISSILE => (Rotation::ShortComponents, Location::RoundTwoDecimals),
        _ => (Rotation::ByteComponents, Location::RoundWholeNumber),
    };
    let bytes = f
        .raw_bits
        .as_deref()
        .filter(|v| vrf_decode::is_zero_padded(v, f.bit_count))
        .ok_or(Issue::Window)?;
    let mut bits = Cursor::with_bit_len(bytes, f.bit_count.into()).map_err(|_| Issue::Window)?;
    let m = FRepMovement::read(&mut bits, location, Some(rotation)).map_err(|_| Issue::Window)?;
    if !bits.at_end() {
        return Err(Issue::Window);
    }
    if f.value_str() != Some(m.to_string().as_str()) {
        return Err(Issue::Projection);
    }
    Ok(Motion {
        at,
        location: m.location.to_array(),
        velocity: m.linear_velocity.to_array(),
    })
}

pub(super) fn trail(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    at: Position,
    path: &str,
    version: &str,
) -> Result<Trail, Issue> {
    owner(s, f, None)?;
    if !bolt(path) {
        return Err(Issue::Declaration);
    }
    let handle = if version.starts_with("11.") { 14 } else { 15 };
    property(s, f, path, handle, "TrailPosition", 3_110_715_024)?;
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
    property(s, f, MACHINE, 2, "CurrentState", 4_056_670_932)?;
    let id = health::field_guid(f).map_err(|_| Issue::Window)?;
    if id == 0 {
        return Ok(Selection {
            at,
            state: State::Null,
        });
    }
    let (name, _) = s
        .guid(id)
        .filter(|(_, outer)| id % 2 == 0 && *outer == Some(f.actor_net_guid))
        .ok_or(Issue::Component)?;
    let state = match name {
        "SelectBounce_0" => State::Zero,
        "SelectBounce_0_Return" => State::Return,
        "SelectBounce_1" => State::One,
        "SelectBounce_2" => State::Two,
        "SelectBounce_Idle" => State::Idle,
        "SelectBounce_ClearSelection" => State::Clear,
        _ => return Err(Issue::Unmeasured),
    };
    Ok(Selection { at, state })
}
pub(super) fn stop(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    at: Position,
    path: &str,
) -> Result<Stop, Issue> {
    let handle = match path.rsplit('.').next().unwrap_or_default() {
        "Projectile_Vampire_4_NearsightAoE_C"
        | "Projectile_Clay_Q_Satchel_Arming_C"
        | "Projectile_Wraith_4_Smoke_C"
        | "Projectile_Killjoy_4_RemoteBees_MultiDetonate_C" => 4,
        "Projectile_E_BountyHunter_Divebomb_C" => 5,
        "Projectile_Paprika_E_RedirectPull_C" | "Projectile_Paprika_Q_RedirectFlash_C" => 8,
        "Projectile_Paprika_E_RedirectPull_Underhand_C"
        | "Projectile_Paprika_Q_RedirectFlash_Underhand_C" => 9,
        _ => 3,
    };
    owner(s, f, None)?;
    function(s, f, path, handle, "MulticastStopProjectile", 3_372_807_587)?;
    empty(f)?;
    Ok(Stop { at, handle })
}
pub(super) fn maximum(s: PacketSchema<'_>, f: &FieldRecord) -> Result<(), Issue> {
    owner(s, f, Some("FiniteSpeedMovement"))?;
    function(
        s,
        f,
        SPEED,
        0,
        "MulticastOnMaximumRangeReached",
        2_432_062_835,
    )?;
    empty(f)
}
pub(super) fn indicator(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    at: Position,
    path: &str,
) -> Result<Indicator, Issue> {
    function(
        s,
        f,
        INDICATOR,
        0,
        "MulticastTriggerExplodeIndicator",
        370_073_493,
    )?;
    let (name, _) = f
        .object_net_guid
        .and_then(|id| s.guid(id))
        .ok_or(Issue::Component)?;
    owner(s, f, Some(name))?;
    let role = match (bolt(path), name) {
        (false, "GrenadeExplodeIndicator") => IndicatorRole::Generic,
        (true, "GrenadeExplodeIndicator_Bounce") => IndicatorRole::Bounce,
        (true, "GrenadeExplodeIndicator_Destroy") => IndicatorRole::Destroy,
        _ => return Err(Issue::Component),
    };
    if !rpc::argument(s, f, ARGS, 0, "IndicatorLocation", 2_537_364_069) {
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
    path: &str,
    key: Field,
) -> Result<u32, Issue> {
    owner(s, f, None)?;
    match key {
        Field::Owner => property(s, f, path, 11, "Owner", 1_022_089_157)?,
        Field::Instigator => property(s, f, path, 13, "Instigator", 220_456_479)?,
        _ => return Err(Issue::Declaration),
    }
    health::field_guid(f).map_err(|_| Issue::Window)
}
