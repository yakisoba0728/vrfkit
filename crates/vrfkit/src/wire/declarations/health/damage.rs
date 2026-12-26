//! The two damage calls share parameter roles. Most checksums before the
//! assist list differ, even for members at identical positions.

use super::super::{TAGS, declares, game_class, payload, tag_name};
use super::{
    Assist, Assists, Cursor, Damage, Equippable, Error, FVector, NetGuidCache, Notification, Point,
    require,
};
use vrf_decode::life_changes::Layout;

const POST_DEATH: &str = "/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C";
const WORLD_SMOKE: &str = "/Game/Characters/Mage/S0/Ability_E/GameObject_Mage_E_WorldSmoke.GameObject_Mage_E_WorldSmoke_C";
const MISSILE: &str = "/Game/Characters/Cashew/S0/Ability_E/DmgType_Cashew_E_Missile";
const SHELL: &str = "/Game/Characters/Cashew/S0/Ability_Q/DmgType_Cashew_Q_ShellShockGrenade";
const STICKY: &str = "/Game/Characters/Grenadier/S0/Ability_Q/DmgType_Grenadier_StickyGrenade";

#[derive(Debug, Clone, Copy)]
pub(super) struct Smoke(&'static [&'static str]);

fn axes(v: FVector) -> [f64; 3] {
    [v.x, v.y, v.z]
}

impl Smoke {
    pub(super) fn new(version: &str) -> Self {
        Self(match version {
            "13.01" => &[MISSILE, SHELL],
            "13.02" => &[STICKY, MISSILE],
            _ => &[],
        })
    }

    // A single positive endpoint is ordinary. Three of them together
    // and the negative overflow both need the entire measured context.
    fn check(
        self,
        hit: &Damage,
        point: &Point,
        cache: &NetGuidCache,
        class: Option<&str>,
    ) -> Result<(), Error> {
        let direction = axes(point.direction);
        if !direction.iter().any(|v| *v < -1.) && direction != [1.; 3] {
            return Ok(());
        }
        let guid = hit.damage_type;
        require(
            class == Some(WORLD_SMOKE)
                && hit.character == 0
                && point.damaged_component == 0
                && point.damaged_bone.is_none()
                && hit.regional_damage == 5
                && !point.wall_penetration
                && [
                    point.impact_location,
                    point.impact_normal,
                    point.impact_bone_relative_location,
                ]
                .into_iter()
                .all(|v| axes(v) == [0.; 3])
                && guid & 1 == 1
                && game_class(cache, guid)
                && cache
                    .get_outer_path_arc(guid)
                    .is_some_and(|p| self.0.contains(&p.as_ref()))
                && axes(hit.damage_origin)
                    .into_iter()
                    .zip(direction)
                    .all(|(origin, d)| {
                        origin.abs() > 1. && d == if origin > 0. { 1. } else { -32768. / 32767. }
                    }),
        )
    }
}

pub(super) fn read(
    args: &mut Cursor<'_, '_>,
    layout: Assists,
    kind: Notification,
    cache: &NetGuidCache,
    smoke: Smoke,
    actor_class: Option<&str>,
) -> Result<Damage, Error> {
    let is_point = kind == Notification::Point;
    let sig = |name, point, base| (name, if is_point { point } else { base });
    let icon = layout.parent(Notification::Point) == 35;
    let credit = layout.parent(Notification::Point) >= 34;
    let life = if icon {
        Layout::DamageWithIcon
    } else {
        Layout::Damage
    };
    let h = u32::from(life.parent());
    let post = h + 6;
    let region = post + 2 + u32::from(credit);
    let parent = u32::from(layout.parent(kind));
    let tail = parent + u32::from(layout.member_count()) + 2;

    let hit = Damage {
        damage_taken: args.float(0, sig("DamageTaken", 373546733, 2316259323))?,
        damage_dealt: args.float(1, sig("DamageDealt", 2411199848, 335244414))?,
        killed_target: args.boolean(2, sig("bDamageKilledTarget", 1627280815, 1228896670))?,
        alive_after_damage: args.boolean(3, sig("bAliveAfterDamage", 3523006155, 1964615831))?,
        event_instigator: args.reference(4, sig("EventInstigator", 3181839897, 1154088297))?,
        damage_causer: args.reference(5, sig("DamageCauser", 3250755477, 2455349017))?,
        damage_origin: args.point(6, sig("DamageOrigin", 3533997598, 1801693496), 100)?,
        equippable_used: args.reference(7, sig("EquippableUsed", 3290343956, 3217918666))?,
        damage_icon_override: if icon {
            let value = args.byte(8, sig("DamageIconOverride", 3769672885, 434003909))?;
            if value != 0 {
                return Err(Error::Code);
            }
            Some(value)
        } else {
            None
        },
        damage_type: args.reference(h - 1, sig("DamageType", 4169273793, 2026678879))?,
        life_changes: args.has(h)?.then(|| args.life(life)).transpose()?,
        event_instigator_pawn: args
            .reference(post, sig("EventInstigatorPawn", 2473927862, 3295323353))?,
        damager_player_state: args
            .reference(post + 1, sig("DamagerPlayerState", 2682914242, 2156436059))?,
        kill_credit_player_state: credit
            .then(|| {
                args.reference(
                    post + 2,
                    sig("KillCreditPlayerState", 2211868506, 2653195176),
                )
            })
            .transpose()?,
        regional_damage: args.byte(region, sig("RegionalDamage", 4009348978, 1857516780))?,
        character: args.reference(region + 1, sig("Character", 3039481810, 1975676705))?,
        net_timestamp: args.float(region + 2, sig("NetTimestamp", 2428555334, 3459000585))?,
        respawn_number: args.integer(region + 3, sig("RespawnNumber", 3039845814, 2991234449))?,
        life_change_event_index: args.integer(
            region + 4,
            sig("LifeChangeEventIndex", 3084601965, 3814972267),
        )?,
        victim_respawn_number: args.integer(
            region + 5,
            sig("VictimRespawnNumber", 3358662469, 564281702),
        )?,
        equippable_used_zoomed: args.boolean(
            region + 6,
            sig("bEquippableUsedZoomed", 1364725577, 105352998),
        )?,
        equippable_used_in_focus_mode: args.boolean(
            region + 7,
            sig("bEquippableUsedInFocusMode", 2201769827, 4176443325),
        )?,
        point: is_point.then(|| point(args, region + 8)).transpose()?,
        assists: args
            .has(parent)?
            .then(|| assists(args, layout, kind, cache, parent))
            .transpose()?,
        kills_for_killer: args.integer(tail, ("KillsForKiller", 2119060437))?,
        kills_for_victim: args.integer(tail + 1, ("KillsForVictim", 2146627669))?,
        death_anim_montage: args.reference(tail + 2, ("DeathAnimMontage", 106995534))?,
        death_montage_effect_override: args
            .reference(tail + 3, ("DeathMontageEffectOverride", 1712763745))?,
        death_montage_effect_override_context: args
            .reference(tail + 4, ("DeathMontageEffectOverrideContext", 2397897524))?,
        death_montage_effect_override_is_queued: args
            .boolean(tail + 5, ("DeathMontageEffectOverrideIsQueued", 2973509700))?,
    };
    if hit.life_changes.is_none() {
        require(
            actor_class == Some(POST_DEATH)
                && hit.damage_taken == 0.
                && hit.character == args.first.actor_net_guid,
        )?;
    }
    if let Some(point) = &hit.point {
        smoke.check(&hit, point, cache, actor_class)?;
    }
    Ok(hit)
}

fn point(args: &mut Cursor<'_, '_>, start: u32) -> Result<Point, Error> {
    let point = Point {
        damaged_component: args.reference(start, ("DamagedComponent", 187630108))?,
        damaged_bone: args.bone(start + 1, ("DamagedBone", 2979173670))?,
        wall_penetration: args.boolean(start + 2, ("bIsWallPenetration", 269137466))?,
        falloff_multiplier: args.float(start + 3, ("FalloffMultiplier", 4122399917))?,
        direction: args.normal(start + 4, ("DamageDirection", 1928409662))?,
        impact_location: args.point(start + 5, ("DamageImpactLocation", 1759610743), 1)?,
        impact_normal: args.normal(start + 6, ("DamageImpactNormal", 3521208826))?,
        impact_bone_relative_location: args.point(
            start + 7,
            ("DamageImpactBoneRelativeLocation", 602636452),
            1,
        )?,
    };
    if axes(point.impact_normal).iter().any(|v| *v < -1.) {
        return Err(Error::Code);
    }
    Ok(point)
}

fn assists(
    args: &mut Cursor<'_, '_>,
    layout: Assists,
    kind: Notification,
    cache: &NetGuidCache,
    parent: u32,
) -> Result<Vec<Assist>, Error> {
    let row = args.take(parent, ("AssistsList", 785905880))?;
    require(
        row.value.is_none()
            && declares(
                args.group,
                parent + 1,
                &[("AssistType", 3629164937), ("Assister", 2565130596)],
            ),
    )?;
    let (raw, bits) = payload(row)?;
    let items = layout.decode(raw, bits, kind)?;
    let mut result = Vec::with_capacity(items.len());
    for values in items {
        let mut equippable_class = None;
        let mut equippable_package = None;
        match values.equippable {
            None => (),
            Some(Equippable::Instance(_)) => require(declares(
                args.group,
                parent + 3,
                &[("AssistingEquippable", 1085356819)],
            ))?,
            Some(Equippable::Class(guid)) => {
                require(declares(
                    args.group,
                    parent + 3,
                    &[("AssistingEquippableClass", 3029460868)],
                ))?;
                if guid != 0 {
                    require(game_class(cache, guid))?;
                    equippable_class = cache.get_path_arc_by_guid(guid);
                    equippable_package = cache.get_outer_path_arc(guid);
                }
            }
        }
        let tag_name = if let Some(index) = values.tag_index {
            require(declares(
                args.group,
                parent + 4,
                &[("AssistTag", 2025165489)],
            ))?;
            let table = cache.get_group_by_path(TAGS);
            let index = u32::from(index);
            if index == 65535 {
                require(table.is_none_or(|g| g.get_field(index).is_none()))?;
                None
            } else {
                let tag = tag_name(table.ok_or(Error::Declaration)?, index)?;
                require(tag.len() <= 256 && tag.starts_with("Assist."))?;
                Some(tag.to_owned())
            }
        } else {
            None
        };
        result.push(Assist {
            values,
            equippable_class,
            equippable_package,
            tag_name,
        });
    }
    Ok(result)
}
