#![forbid(unsafe_code)]

//! The optional icon and kill-credit slots shift the following fields.
//! Read the offsets from the measured assist layout, then consume arguments
//! in order while retaining explicit nulls and omitted arrays separately.

use super::{Assist, Damage, Equippable, Error, Layout, Point, Reader, Result, Route, require};
use crate::{
    damage_assists::{Layout as Assists, Route as Kind},
    wire::checks::{class_package, raw, tag},
};

pub(super) fn decode(r: &mut Reader<'_, '_>, class: Option<&str>) -> Result<Damage> {
    let build = r.proof.catalog.build;
    let layout = Assists::for_branch(build.branch()).ok_or(Error::Unmeasured)?;
    let point = r.proof.route == Route::DamagePoint;
    let kind = if point { Kind::Point } else { Kind::Base };
    let icon = layout.parent(Kind::Point) == 35;
    let credit = layout.parent(Kind::Point) >= 34;
    let life = if icon {
        Layout::DamageWithIcon
    } else {
        Layout::Damage
    };
    let changes = u32::from(life.parent());
    let after = changes + 6;
    let region = after + 2 + u32::from(credit);
    let assist = u32::from(layout.parent(kind));
    let last = assist + 2 + u32::from(layout.member_count());
    let hit = Damage {
        damage_taken: r.float(0)?,
        damage_dealt: r.float(1)?,
        killed_target: r.flag(2)?,
        alive_after_damage: r.flag(3)?,
        event_instigator: r.guid(4)?,
        damage_causer: r.guid(5)?,
        damage_origin: r.point(6, 100)?,
        equippable_used: r.guid(7)?,
        damage_icon_override: if icon {
            if r.byte(8)? != 0 {
                return Err(Error::Code);
            }
            Some(0)
        } else {
            None
        },
        damage_type: r.guid(changes - 1)?,
        life_changes: r.has(changes)?.then(|| r.life(life)).transpose()?,
        event_instigator_pawn: r.guid(after)?,
        damager_player_state: r.guid(after + 1)?,
        kill_credit_player_state: credit.then(|| r.guid(after + 2)).transpose()?,
        regional_damage: r.byte(region)?,
        character: r.guid(region + 1)?,
        net_timestamp: r.float(region + 2)?,
        respawn_number: r.int(region + 3)?,
        life_change_event_index: r.int(region + 4)?,
        victim_respawn_number: r.int(region + 5)?,
        equippable_used_zoomed: r.flag(region + 6)?,
        equippable_used_in_focus_mode: r.flag(region + 7)?,
        point: point.then(|| impact(r, region + 8)).transpose()?,
        assists: r
            .has(assist)?
            .then(|| assists(r, layout, kind, assist))
            .transpose()?,
        kills_for_killer: r.int(last)?,
        kills_for_victim: r.int(last + 1)?,
        death_anim_montage: r.guid(last + 2)?,
        death_montage_effect_override: r.guid(last + 3)?,
        death_montage_effect_override_context: r.guid(last + 4)?,
        death_montage_effect_override_is_queued: r.flag(last + 5)?,
    };
    if hit.life_changes.is_none() {
        require(
            class == Some("/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C")
                && hit.damage_taken == 0.
                && hit.character == r.first.actor_net_guid,
        )?;
    }
    if let Some(impact) = &hit.point {
        let direction = impact.direction.to_array();
        if direction == [1.; 3] || direction.iter().any(|&axis| axis < -1.) {
            saturated(r, &hit, impact, class)?;
        }
    }
    Ok(hit)
}

fn impact(r: &mut Reader<'_, '_>, h: u32) -> Result<Point> {
    let point = Point {
        damaged_component: r.guid(h)?,
        damaged_bone: r.bone(h + 1)?,
        wall_penetration: r.flag(h + 2)?,
        falloff_multiplier: r.float(h + 3)?,
        direction: r.normal(h + 4)?,
        impact_location: r.point(h + 5, 1)?,
        impact_normal: r.normal(h + 6)?,
        impact_bone_relative_location: r.point(h + 7, 1)?,
    };
    if point.impact_normal.to_array().iter().any(|&v| v < -1.) {
        return Err(Error::Code);
    }
    Ok(point)
}

const MISSILE: &str = "/Game/Characters/Cashew/S0/Ability_E/DmgType_Cashew_E_Missile";
const SHELL: &str = "/Game/Characters/Cashew/S0/Ability_Q/DmgType_Cashew_Q_ShellShockGrenade";
const STICKY: &str = "/Game/Characters/Grenadier/S0/Ability_Q/DmgType_Grenadier_StickyGrenade";

fn saturated_package(version: &str, package: &str) -> bool {
    matches!(
        (version, package),
        ("13.01", MISSILE | SHELL) | ("13.02" | "13.11", MISSILE | STICKY)
    )
}

fn saturated_direction(
    version: &str,
    package: &str,
    origin: [f64; 3],
    direction: [f64; 3],
) -> bool {
    const MIN: f64 = -32768. / 32767.;
    // A 13.11 missile hit can also encode the lower endpoint on all
    // axes when the smoke impact has a positive origin height.
    let [x, y, z] = origin;
    (version == "13.11"
        && package == MISSILE
        && x < -1.
        && y < -1.
        && z > 1.
        && direction == [MIN; 3])
        || origin
            .into_iter()
            .zip(direction)
            .all(|(v, d)| v.abs() > 1. && d == if v > 0. { 1. } else { MIN })
}

fn saturated(r: &Reader<'_, '_>, hit: &Damage, point: &Point, class: Option<&str>) -> Result<()> {
    let version = r.proof.catalog.build.version();
    let package = class_package(r.proof.schema, hit.damage_type).ok_or(Error::Declaration)?;
    require(
        saturated_package(version, package)
            && hit.damage_type & 1 == 1
            && class
                == Some(
                    "/Game/Characters/Mage/S0/Ability_E/GameObject_Mage_E_WorldSmoke.GameObject_Mage_E_WorldSmoke_C",
                )
            && hit.character == 0
            && hit.regional_damage == 5
            && point.damaged_component == 0
            && point.damaged_bone.is_none()
            && !point.wall_penetration
            && [
                point.impact_location,
                point.impact_normal,
                point.impact_bone_relative_location,
            ]
            .iter()
            .all(|v| v.to_array() == [0.; 3])
            && saturated_direction(
                version,
                package,
                hit.damage_origin.to_array(),
                point.direction.to_array(),
            ),
    )
}

fn assists(r: &mut Reader<'_, '_>, layout: Assists, kind: Kind, h: u32) -> Result<Vec<Assist>> {
    let row = r.take(h)?;
    let proof = r.proof;
    require(row.value.is_none())?;
    proof.member(h + 1)?;
    proof.member(h + 2)?;
    let items = layout.decode(raw(row)?, row.bit_count, kind)?;
    let mut result = Vec::with_capacity(items.len());
    for values in items {
        let mut assist = Assist {
            values,
            equippable_class: None,
            equippable_package: None,
            tag_name: None,
        };
        if let Some(equip) = values.equippable {
            proof.member(h + 3)?;
            if let Equippable::Class(id) = equip {
                if id != 0 {
                    let path = class_package(proof.schema, id).ok_or(Error::Declaration)?;
                    assist.equippable_package = Some(path.into());
                    assist.equippable_class = proof.schema.guid(id).map(|(name, _)| name.into());
                }
            }
        }
        if let Some(index) = values.tag_index {
            proof.member(h + 4)?;
            if index == u16::MAX {
                require(
                    proof
                        .schema
                        .field("NetworkGameplayTagNodeIndex", index.into())
                        .is_none(),
                )?;
            } else {
                let name = tag(proof.schema, index.into())?;
                require(name.starts_with("Assist.") && name.len() <= 256)?;
                assist.tag_name = Some(name.into());
            }
        }
        result.push(assist);
    }
    Ok(result)
}

#[test]
fn saturated_smoke_packages_are_build_specific() {
    for (version, expected) in [
        ("13.01", [true, true, false, false]),
        ("13.02", [true, false, true, false]),
        ("13.10", [false; 4]),
        ("13.11", [true, false, true, false]),
        ("13.12", [false; 4]),
    ] {
        assert_eq!(
            [MISSILE, SHELL, STICKY, "DmgType_Grenadier_StickyGrenade"]
                .map(|package| saturated_package(version, package)),
            expected,
            "{version}"
        );
    }
}

#[test]
fn only_the_measured_missile_hit_can_invert_the_vertical_endpoint() {
    let min = -32768. / 32767.;
    let origin = [-2., -3., 4.];
    let allowed = saturated_direction;
    assert!(allowed("13.11", MISSILE, origin, [min; 3]));
    assert!(allowed("13.02", MISSILE, origin, [min, min, 1.]));
    assert!(allowed("13.11", STICKY, [2.; 3], [1.; 3]));
    for (version, package) in [("13.02", MISSILE), ("13.11", STICKY), ("13.11", SHELL)] {
        assert!(!allowed(version, package, origin, [min; 3]));
    }
    for from in [[2., -3., 4.], [-2., 3., 4.], [-1., -3., 4.], [-2., -3., 1.]] {
        assert!(!allowed("13.11", MISSILE, from, [min; 3]));
    }
    for to in [[-1.; 3], [min, min, 0.], [1., min, min], [min, 1., min]] {
        assert!(!allowed("13.11", MISSILE, origin, to));
    }
}
