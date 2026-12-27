//! Only a complete FiringState tag sequence can describe a shot. Other
//! location plays include pings, collections and armor effects.

use super::{Error, FieldRecord, LocationValues, NetGuidCache, require};
use crate::wire::{
    EffectError, Tagged,
    declarations::{TAGS, tag_name},
};
use smallvec::SmallVec;

const FLOATS: [&str; 6] = [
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
const NOISE: &str = "";

/// Wire references and tagged numbers for one firing play. Projectile
/// vectors remain in [`super::LocationPlay::values`] in attack order.
/// A missing ammo or burst tag has no numeric value. The observed profile
/// bounds ammo and burst at 99, tracer at 1 and yaw switch at 31. These
/// bounds describe the measured tags, not engine limits.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct FiringParameters {
    pub state_net_guid: u32,
    pub state_name: &'static str,
    /// Direct outer of the registered state component.
    pub weapon_net_guid: u32,
    pub player_state_net_guid: u32,
    pub character_net_guid: u32,
    /// Static WrappedNoiseEventData, independently verified when present.
    pub noise_net_guid: Option<u32>,
    pub projectile_count: u8,
    pub burst_shot_number: Option<u8>,
    pub ammo_remaining: Option<u8>,
    pub tracer_option: Option<u8>,
    /// Integral f32 as transmitted. No pre-conversion integer is inferred.
    pub random_seed: f32,
    pub yaw_switch: Option<u8>,
}

type Names<'a> = SmallVec<[&'a str; 16]>;

fn names<'a, T>(
    cache: &'a NetGuidCache,
    slot: u32,
    pairs: &[Tagged<T>],
) -> Result<Names<'a>, Error> {
    let mut names = Names::new();
    if pairs.is_empty() {
        return Ok(names);
    }
    let group = cache.get_group_by_path(TAGS).ok_or(Error::Declaration)?;
    for p in pairs {
        let tag = if slot == 14 && p.tag_index == 65_535 && group.get_field(p.tag_index).is_none() {
            NOISE
        } else {
            let s = tag_name(group, p.tag_index)?;
            require(match slot {
                6 => {
                    matches!(
                        s,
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
                    ) || FLOATS.contains(&s)
                }
                10 => {
                    matches!(
                        s,
                        "248"
                            | "FXC.Direction"
                            | "FXC.Explosion.Dimensions"
                            | "FXC.Explosion.Range"
                            | "FXC.FinalLocation"
                            | "FXC.StartLocation"
                            | "FXC.Right"
                    ) || s.starts_with("FiringState.AttackVector.")
                }
                14 => matches!(s, STATE | PLAYER | CONTEXT | "FXC.Component" | "FXC.Object"),
                _ => false,
            })?;
            s
        };
        require(!names.contains(&tag))?;
        names.push(tag);
    }
    Ok(names)
}

fn noise(cache: &NetGuidCache, id: u32) -> bool {
    let mut current = Some(id);
    for name in [
        "WrappedNoiseEventData",
        "Default__FiringStateComponent",
        "/Script/ShooterGame",
    ] {
        let Some(guid) = current else { return false };
        if guid & 1 == 0 || cache.get_path_by_guid(guid) != Some(name) {
            return false;
        }
        current = cache.get_outer_guid(guid).map(|g| g.0);
    }
    current.is_none()
}

fn numbers(tags: &[&str], floats: &[Tagged<f32>]) -> Result<[Option<f32>; 6], Error> {
    let mut result = [None; 6];
    let mut order = FLOATS.into_iter().enumerate();
    for (&tag, field) in tags.iter().zip(floats) {
        let (i, _) = order
            .find(|&(_, name)| name == tag)
            .ok_or(Error::Declaration)?;
        let n = field.value;
        let valid = match i {
            0 => matches!(n, 1. | 2. | 3. | 12. | 15.),
            1 | 2 => (1.0..=99.).contains(&n),
            3 => n == 1.,
            4 => n as i32 as f32 == n,
            5 => (1.0..=31.).contains(&n),
            _ => false,
        };
        if !valid || n.fract() != 0. {
            return Err(EffectError::LocationProfile.into());
        }
        result[i] = Some(n);
    }
    Ok(result)
}

fn vectors(tags: &[&str], vectors: &[Tagged<[f64; 3]>], count: u8) -> Result<(), Error> {
    require(vectors.len() == usize::from(count))?;
    for (i, (&tag, v)) in tags.iter().zip(vectors).enumerate() {
        require(
            tag.strip_prefix("FiringState.AttackVector.")
                .is_some_and(|suffix| {
                    !suffix.starts_with('0')
                        && suffix.bytes().all(|b| b.is_ascii_digit())
                        && suffix.parse::<usize>() == Ok(i + 1)
                }),
        )?;
        let [x, y, z] = v.value;
        if ((x * x + y * y + z * z).sqrt() - 1.).abs() > 1e-6 {
            return Err(EffectError::LocationProfile.into());
        }
    }
    Ok(())
}

pub(super) fn parameters(
    cache: &NetGuidCache,
    first: &FieldRecord,
    p: &LocationValues,
) -> Result<Option<FiringParameters>, Error> {
    let floats = names(cache, 6, &p.floats)?;
    let directions = names(cache, 10, &p.vectors)?;
    let objects = names(cache, 14, &p.objects)?;
    let fired = floats
        .iter()
        .chain(&directions)
        .chain(&objects)
        .any(|&s| s == NOISE || s.starts_with("FiringState."));
    if !fired {
        require(p.objects.iter().all(|o| {
            o.value > 0
                && o.value & 1 == 0
                && o.value != first.actor_net_guid
                && Some(o.value) != first.object_net_guid
        }))?;
        return Ok(None);
    }
    require(p.wait_on_actor_net_guid == 0 && p.alliance_filter == Some(3))?;
    let [Some(count), burst, ammo, tracer, Some(random_seed), yaw] = numbers(&floats, &p.floats)?
    else {
        return Err(Error::Declaration);
    };
    let projectile_count = count as u8;
    vectors(&directions, &p.vectors, projectile_count)?;
    let noise_net_guid = match objects.as_slice() {
        [STATE, PLAYER, CONTEXT] => None,
        [STATE, PLAYER, NOISE, CONTEXT] => {
            let guid = p.objects[2].value;
            require(noise(cache, guid))?;
            Some(guid)
        }
        _ => return Err(Error::Declaration),
    };
    let state_net_guid = p.objects[0].value;
    let player_state_net_guid = p.objects[1].value;
    let character_net_guid = p.objects[objects.len() - 1].value;
    let state_name = cache
        .get_path_by_guid(state_net_guid)
        .and_then(|name| STATES.iter().find(|&&s| s == name))
        .copied()
        .ok_or(Error::Declaration)?;
    let weapon_net_guid = cache
        .get_outer_guid(state_net_guid)
        .ok_or(Error::Declaration)?
        .0;
    let ids = [
        first.actor_net_guid,
        first.object_net_guid.ok_or(Error::Declaration)?,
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
        projectile_count,
        burst_shot_number: burst.map(|v| v as u8),
        ammo_remaining: ammo.map(|v| v as u8),
        tracer_option: tracer.map(|v| v as u8),
        random_seed,
        yaw_switch: yaw.map(|v| v as u8),
    }))
}
