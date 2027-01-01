#![forbid(unsafe_code)]

//! Validate replay effect calls against the exact location layout and tagged
//! payload. Firing evidence must include a complete, ordered set of attack
//! vectors and distinct references for the controller, weapon and character.

use crate::wire::{
    EffectError, EffectId, Error, LocationValues, Route, Tagged, Value,
    checks::{Proof, Result, arguments, class_package, component, raw, require, tag},
};
use crate::{EffectArrayKind, continuous_effects::Layout, decode_effect_blob_json};
use smallvec::SmallVec;
use vrf_base::Cursor;
use vrf_records::{FieldRecord, PacketSchema};

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct LocationPlay {
    pub values: LocationValues,
    pub firing: Option<FiringParameters>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct FiringParameters {
    pub state_net_guid: u32,
    pub state_name: &'static str,
    pub weapon_net_guid: u32,
    pub player_state_net_guid: u32,
    pub character_net_guid: u32,
    pub noise_net_guid: Option<u32>,
    pub projectile_count: u8,
    pub burst_shot_number: Option<u8>,
    pub ammo_remaining: Option<u8>,
    pub tracer_option: Option<u8>,
    pub random_seed: f32,
    pub yaw_switch: Option<u8>,
}

pub(super) fn decode(
    p: Proof<'_>,
    rows: &[FieldRecord],
    payload: Cursor<'_>,
    class: Option<&str>,
) -> Result<Value> {
    let first = &rows[0];
    require(
        class == Some(p.catalog.build.replay_controller())
            && first.actor_net_guid & 1 == 0
            && component(p.schema, first) == Some("ReplayEffect"),
    )?;
    let layout = Layout::from(p.catalog.build);
    if p.route == Route::LocationStop {
        let stop = layout.decode_location_stop(payload.clone())?;
        if rows.len() != 5 || !arguments(payload, (0..).zip(rows)) {
            return Err(EffectError::Framing.into());
        }
        for (h, row) in (0..).zip(rows) {
            let key = p.parameter(first, row, h)?;
            let valid = if h == 4 {
                row.value_f64() == Some(f64::from(stop.stop_movement_time))
            } else {
                identity(row, key.name, stop.id)
            };
            if !valid {
                return Err(EffectError::Value.into());
            }
        }
        return Ok(Value::LocationStop(stop));
    }
    let values = layout.decode_location_play(payload.clone())?;
    if rows.len() != values.handles().count() || !arguments(payload, values.handles().zip(rows)) {
        return Err(EffectError::Framing.into());
    }
    for (h, row) in values.handles().zip(rows) {
        let key = p.parameter(first, row, h)?;
        let valid = match h {
            0 => row.value_i64() == Some(values.effect_container_net_guid.into()),
            5 => row.value_i64() == Some(values.wait_on_actor_net_guid.into()),
            6 | 10 | 14 => {
                p.member(h + 1)?;
                p.member(h + 2)?;
                let kind = EffectArrayKind::from_param_name(key.name).ok_or(Error::Declaration)?;
                decode_effect_blob_json(kind, raw(row)?, row.bit_count)
                    .is_ok_and(|s| row.value_str() == Some(&s))
            }
            26 => row.value_str() == Some(values.position.to_string().as_str()),
            27 => row.value_str() == Some(values.rotation.to_string().as_str()),
            28 => row.value_i64() == values.alliance_filter.map(i64::from),
            29 => row.value_f64() == Some(f64::from(values.start_movement_time)),
            _ => identity(row, key.name, values.id),
        };
        if !valid {
            return Err(EffectError::Value.into());
        }
    }
    require(class_package(p.schema, values.effect_container_net_guid).is_some())?;
    let firing = firing(p.schema, first, &values)?;
    Ok(Value::LocationPlay(Box::new(LocationPlay {
        values,
        firing,
    })))
}

fn identity(row: &FieldRecord, label: &str, id: EffectId) -> bool {
    match label {
        "EffectID" => row.value_i64() == Some(id.effect_id),
        "SourceID" => row.value_str() == Some(id.source_id.as_str()),
        "bLocalEffect" => row.value_bool() == Some(id.local),
        "bTransient" => row.value_bool() == Some(id.transient),
        _ => false,
    }
}

const SHOT: &[&str; 6] = &[
    "FiringState.NumProjectiles",
    "FiringState.BurstShotNumber",
    "FiringState.AmmoRemaining",
    "FiringState.TracerOption",
    "FiringState.RandomSeed",
    "FiringState.YawSwitch",
];
const STATES: &[&str] = &[
    "FiringState",
    "ZoomedFiringState",
    "SecondaryModeFiringState",
    "BurstFiringState",
    "FiringStateBurst",
    "FiringStateAirBurst",
    "FiringState_FXC_Selector",
    "ZoomedFiringState_FXC_Selector",
];
const STATE: &str = "FiringState.FiringState";
const PLAYER: &str = "FiringState.FiringPlayerState";
const CONTEXT: &str = "FXC.EffectContext";
const VECTOR: &str = "FiringState.AttackVector.";

fn allowed(kind: EffectArrayKind, name: &str) -> bool {
    match kind {
        EffectArrayKind::Float => {
            SHOT.contains(&name)
                || matches!(
                    name,
                    "Gameplay.PlayPingChatMsg"
                        | "FXC.Distance"
                        | "FXC.Delay"
                        | "FXC.Duration"
                        | "FXC.Explosion.WindupDuration"
                        | "FXC.Explosion.Range"
                        | "FXC.Flag"
                        | "FXC.Radius"
                        | "FXC.Rate"
                        | "FXC.Reserve"
                        | "FXC.Max"
                        | "FXC.Current"
                        | "FXC.Scale"
                )
        }
        EffectArrayKind::Vector => {
            name.starts_with(VECTOR)
                || matches!(
                    name,
                    "248"
                        | "FXC.Direction"
                        | "FXC.Explosion.Dimensions"
                        | "FXC.Explosion.Range"
                        | "FXC.FinalLocation"
                        | "FXC.StartLocation"
                        | "FXC.Right"
                )
        }
        EffectArrayKind::Object => matches!(
            name,
            STATE | PLAYER | CONTEXT | "FXC.Component" | "FXC.Object"
        ),
    }
}

fn names<'a, T>(
    schema: PacketSchema<'a>,
    kind: EffectArrayKind,
    items: &[Tagged<T>],
) -> Result<SmallVec<[&'a str; 16]>> {
    let mut names = SmallVec::new();
    if items.is_empty() {
        return Ok(names);
    }
    let tags = schema
        .group("NetworkGameplayTagNodeIndex")
        .ok_or(Error::Declaration)?;
    for item in items {
        let index = item.tag_index;
        let name =
            if kind == EffectArrayKind::Object && index == 65535 && tags.get_field(index).is_none()
            {
                ""
            } else {
                let name = tag(schema, index)?;
                require(allowed(kind, name))?;
                name
            };
        require(!names.contains(&name))?;
        names.push(name);
    }
    Ok(names)
}

fn shot_values(keys: &[&str], values: &[Tagged<f32>]) -> Result<[Option<f32>; 6]> {
    let mut numbers = [None; 6];
    let mut remaining = SHOT.iter().copied().enumerate();
    for (&key, t) in keys.iter().zip(values) {
        let (i, _) = remaining
            .find(|&(_, n)| n == key)
            .ok_or(Error::Declaration)?;
        let n = t.value;
        let measured = match i {
            0 => matches!(n, 1. | 2. | 3. | 12. | 15.),
            1 | 2 => (1.0..=99.).contains(&n),
            3 => n == 1.,
            4 => n as i32 as f32 == n,
            5 => (1.0..=31.).contains(&n),
            _ => false,
        };
        if !measured || n.fract() != 0. {
            return Err(EffectError::LocationProfile.into());
        }
        numbers[i] = Some(n);
    }
    Ok(numbers)
}

fn noise(schema: PacketSchema<'_>, id: u32) -> bool {
    let mut cursor = Some(id);
    for expected in [
        "WrappedNoiseEventData",
        "Default__FiringStateComponent",
        "/Script/ShooterGame",
    ] {
        let Some((name, parent)) = cursor.filter(|n| n & 1 == 1).and_then(|n| schema.guid(n))
        else {
            return false;
        };
        if name != expected {
            return false;
        }
        cursor = parent;
    }
    cursor.is_none()
}

fn firing(
    schema: PacketSchema<'_>,
    owner: &FieldRecord,
    values: &LocationValues,
) -> Result<Option<FiringParameters>> {
    let floats = names(schema, EffectArrayKind::Float, &values.floats)?;
    let vectors = names(schema, EffectArrayKind::Vector, &values.vectors)?;
    let objects = names(schema, EffectArrayKind::Object, &values.objects)?;
    if !floats
        .iter()
        .chain(&vectors)
        .chain(&objects)
        .any(|v| v.is_empty() || v.starts_with("FiringState."))
    {
        require(values.objects.iter().all(|v| {
            v.value != 0
                && v.value & 1 == 0
                && v.value != owner.actor_net_guid
                && Some(v.value) != owner.object_net_guid
        }))?;
        return Ok(None);
    }
    require(values.wait_on_actor_net_guid == 0 && values.alliance_filter == Some(3))?;
    let [Some(count), burst, ammo, tracer, Some(random_seed), yaw] =
        shot_values(&floats, &values.floats)?
    else {
        return Err(Error::Declaration);
    };
    require(vectors.len() == count as usize)?;
    for (i, (name, v)) in vectors.iter().zip(&values.vectors).enumerate() {
        require(name.strip_prefix(VECTOR).is_some_and(|s| {
            !s.starts_with('0')
                && s.bytes().all(|b| b.is_ascii_digit())
                && s.parse::<usize>() == Ok(i + 1)
        }))?;
        let [x, y, z] = v.value;
        if ((x * x + y * y + z * z).sqrt() - 1.).abs() > 1e-6 {
            return Err(EffectError::LocationProfile.into());
        }
    }
    let noise_net_guid = match objects.as_slice() {
        [STATE, PLAYER, CONTEXT] => None,
        [STATE, PLAYER, "", CONTEXT] => {
            let id = values.objects[2].value;
            require(noise(schema, id))?;
            Some(id)
        }
        _ => return Err(Error::Declaration),
    };
    let state_net_guid = values.objects[0].value;
    let player_state_net_guid = values.objects[1].value;
    let character_net_guid = values.objects[objects.len() - 1].value;
    let Some((label, Some(weapon_net_guid))) = schema.guid(state_net_guid) else {
        return Err(Error::Declaration);
    };
    let state_name = STATES
        .iter()
        .copied()
        .find(|&v| v == label)
        .ok_or(Error::Declaration)?;
    let ids = [
        owner.actor_net_guid,
        owner.object_net_guid.ok_or(Error::Declaration)?,
        state_net_guid,
        weapon_net_guid,
        player_state_net_guid,
        character_net_guid,
    ];
    require(
        ids.iter()
            .enumerate()
            .all(|(i, &id)| id != 0 && id & 1 == 0 && !ids[..i].contains(&id)),
    )?;
    Ok(Some(FiringParameters {
        state_net_guid,
        state_name,
        weapon_net_guid,
        player_state_net_guid,
        character_net_guid,
        noise_net_guid,
        projectile_count: count as u8,
        burst_shot_number: burst.map(|n| n as u8),
        ammo_remaining: ammo.map(|n| n as u8),
        tracer_option: tracer.map(|n| n as u8),
        random_seed,
        yaw_switch: yaw.map(|n| n as u8),
    }))
}
