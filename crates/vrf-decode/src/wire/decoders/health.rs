#![forbid(unsafe_code)]

//! Health section events and damage notifications. Independent clocks,
//! references, transmitted amounts and section deltas are kept separately.

mod damage;
mod reader;
use crate::wire::{
    Error, Route, Scope, Value,
    checks::{Proof, Result, component, require},
};
use crate::{BuildId, life_changes::Layout};
pub use crate::{
    FVector,
    damage_assists::{Assist as AssistValues, Equippable},
    life_changes::Change,
};
use reader::Reader;
pub use reader::{field_bool, field_float, field_guid, field_int, field_vector};
use std::sync::Arc;
use vrf_base::Cursor;
use vrf_data::DeclarationKind;
use vrf_records::{FieldRecord, PacketSchema};

pub const ROUTES: &[Route] = &[
    Route::DamageBase,
    Route::DamagePoint,
    Route::Heal,
    Route::OverhealDecay,
    Route::SectionLifeChange,
];

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Call {
    pub rpc_bits: u32,
    pub parameter_bits: u32,
    pub parameter_count: u8,
    pub update: Update,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Update {
    Damage(Box<Damage>),
    Heal(Heal),
    OverhealDecay(OverhealDecay),
    SectionLifeChange(SectionLifeChange),
}

impl Update {
    pub fn changes(&self) -> &[Change] {
        match self {
            Self::Damage(d) => d.life_changes.as_deref().unwrap_or_default(),
            Self::Heal(h) => std::slice::from_ref(&h.change),
            Self::OverhealDecay(d) => std::slice::from_ref(&d.change),
            Self::SectionLifeChange(s) => &s.changes,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Damage {
    pub damage_taken: f32,
    pub damage_dealt: f32,
    pub killed_target: bool,
    pub alive_after_damage: bool,
    pub event_instigator: u32,
    pub damage_causer: u32,
    pub damage_origin: FVector,
    pub equippable_used: u32,
    pub damage_icon_override: Option<u8>,
    pub damage_type: u32,
    pub life_changes: Option<Vec<Change>>,
    pub event_instigator_pawn: u32,
    pub damager_player_state: u32,
    pub kill_credit_player_state: Option<u32>,
    pub regional_damage: u8,
    pub character: u32,
    pub net_timestamp: f32,
    pub respawn_number: i32,
    pub life_change_event_index: i32,
    pub victim_respawn_number: i32,
    pub equippable_used_zoomed: bool,
    pub equippable_used_in_focus_mode: bool,
    pub point: Option<Point>,
    pub assists: Option<Vec<Assist>>,
    pub kills_for_killer: i32,
    pub kills_for_victim: i32,
    pub death_anim_montage: u32,
    pub death_montage_effect_override: u32,
    pub death_montage_effect_override_context: u32,
    pub death_montage_effect_override_is_queued: bool,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Point {
    pub damaged_component: u32,
    pub damaged_bone: Option<String>,
    pub wall_penetration: bool,
    pub falloff_multiplier: f32,
    pub direction: FVector,
    pub impact_location: FVector,
    pub impact_normal: FVector,
    pub impact_bone_relative_location: FVector,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Assist {
    pub values: AssistValues,
    pub equippable_class: Option<Arc<str>>,
    pub equippable_package: Option<Arc<str>>,
    pub tag_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PlacedActor {
    pub actor_path: Arc<str>,
    pub level_path: Arc<str>,
    pub section_path: Arc<str>,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Heal {
    pub heal_taken: f32,
    pub change: Change,
    pub event_instigator: Option<u32>,
    pub event_instigator_pawn: Option<u32>,
    pub heal_causer: Option<u32>,
    pub placed_actor: Option<Box<PlacedActor>>,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct OverhealDecay {
    pub decay_applied: f32,
    pub change: Change,
    pub event_instigator: u32,
    pub event_instigator_pawn: u32,
    pub decay_causer: u32,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct SectionLifeChange {
    pub changes: Vec<Change>,
    pub alive_on_server: bool,
    pub character: u32,
    pub net_timestamp: f32,
    pub respawn_number: i32,
    pub life_change_event_index: i32,
}

pub(in crate::wire) fn identify(
    build: Option<BuildId>,
    group: &str,
    h: u32,
    name: &str,
) -> Option<Route> {
    match name {
        "MulticastNotifyDamage_Base" => Some(Route::DamageBase),
        "MulticastNotifyDamage_Point" => Some(Route::DamagePoint),
        "MulticastNotifyHeal" => Some(Route::Heal),
        "MulticastNotifyOverhealDecay" => Some(Route::OverhealDecay),
        "MulticastSectionLifeChange" => Some(Route::SectionLifeChange),
        _ if group == "/Script/ShooterGame.DamageableComponent_ClassNetCache" => {
            let build = build?;
            ROUTES.iter().copied().find(|r| {
                r.admission(build, Scope::Main)
                    .required
                    .iter()
                    .any(|key| key.kind == DeclarationKind::Function && key.handle == h)
            })
        }
        _ => None,
    }
}

pub(in crate::wire) fn decode(
    p: Proof<'_>,
    rows: &[FieldRecord],
    bits: Cursor<'_>,
    class: Option<&str>,
) -> Result<Value> {
    let first = &rows[0];
    let dynamic = first.actor_net_guid & 1 == 0;
    let damage = matches!(p.route, Route::DamageBase | Route::DamagePoint);
    let name = component(p.schema, first);
    require(
        dynamic == class.is_some()
            && (name == Some("DamageHandlerComponent")
                || damage && dynamic && name == Some("Damageable")),
    )?;
    let mut reader = Reader::new(p, rows, bits)?;
    let update = if damage {
        Update::Damage(Box::new(damage::decode(&mut reader, class)?))
    } else {
        restore(&mut reader, class)?
    };
    Ok(Value::Health(reader.finish(update)?))
}

fn restore(r: &mut Reader<'_, '_>, class: Option<&str>) -> Result<Update> {
    let actor = r.first.actor_net_guid;
    let placed = actor & 1 == 1;
    let profile = r.proof.spec.profile;
    require(!placed || (r.proof.route == Route::Heal && profile.contains("placed")))?;
    if r.proof.route == Route::SectionLifeChange {
        let changes = r.life(Layout::Section)?;
        require(changes.len() >= 2)?;
        return Ok(Update::SectionLifeChange(SectionLifeChange {
            changes,
            alive_on_server: r.flag(6)?,
            character: r.guid(7)?,
            net_timestamp: r.float(8)?,
            respawn_number: r.int(9)?,
            life_change_event_index: r.int(10)?,
        }));
    }
    let amount = r.float(0)?;
    let [change] = r
        .life(Layout::BySection)?
        .try_into()
        .map_err(|_| Error::Health)?;
    if r.proof.route == Route::OverhealDecay {
        return Ok(Update::OverhealDecay(OverhealDecay {
            decay_applied: amount,
            change,
            event_instigator: r.guid(7)?,
            event_instigator_pawn: r.guid(8)?,
            decay_causer: r.guid(9)?,
        }));
    }
    let mut heal = Heal {
        heal_taken: amount,
        change,
        event_instigator: None,
        event_instigator_pawn: None,
        heal_causer: None,
        placed_actor: None,
    };
    let id = change.component_net_guid;
    let schema = r.proof.schema;
    if placed {
        let component = r.first.object_net_guid.ok_or(Error::Declaration)?;
        heal.placed_actor = Some(Box::new(placed_actor(schema, actor, component, id)?));
    } else {
        if r.has(7)? {
            heal.event_instigator = Some(r.guid(7)?);
            let pawn = r.guid(8)?;
            heal.event_instigator_pawn = Some(pawn);
            if r.has(9)? {
                heal.heal_causer = Some(r.guid(9)?);
                return Ok(Update::Heal(heal));
            }
            require(
                profile.contains("phoenix")
                    && class == Some("/Game/Characters/Phoenix/Phoenix_PC.Phoenix_PC_C")
                    && pawn == actor
                    && amount <= 1.,
            )?;
        } else {
            require(
                profile.contains("grenadier")
                    && class == Some("/Game/Characters/Grenadier/Grenadier_PC.Grenadier_PC_C")
                    && amount <= 100.
                    && change.life_result == amount,
            )?;
        }
        require(
            id != 0
                && id & 1 == 0
                && schema.guid(id) == Some(("HealthDamageSection", Some(actor)))
                && amount > 0.
                && change.delta_life == amount
                && change.alive_after_change,
        )?;
    }
    Ok(Update::Heal(heal))
}

fn placed_actor(
    schema: PacketSchema<'_>,
    actor: u32,
    component: u32,
    section: u32,
) -> Result<PlacedActor> {
    let parent = |id| {
        schema
            .guid(id)
            .and_then(|(s, outer)| outer.map(|p| (s, p)))
            .ok_or(Error::Declaration)
    };
    let (name, level) = parent(actor)?;
    let (level_name, world) = parent(level)?;
    let (map, package) = parent(world)?;
    let (label, owner) = parent(section)?;
    let Some((path, None)) = schema.guid(package) else {
        return Err(Error::Declaration);
    };
    let ids = [actor, component, section, level, world, package];
    require(
        ids.iter()
            .enumerate()
            .all(|(i, id)| id & 1 == 1 && !ids[..i].contains(id)),
    )?;
    let (area, _) = map.split_once('_').ok_or(Error::Declaration)?;
    let damage_section = if name.starts_with("WindowShield") {
        "ChildRegionDamageSection"
    } else {
        "HealthDamageSection"
    };
    require(
        level_name == "PersistentLevel"
            && path
                .strip_prefix("/Game/Maps/")
                .and_then(|s| s.split_once('/'))
                == Some((area, map))
            && actor == owner
            && label == damage_section
            && measured_placement(map, name),
    )?;
    Ok(PlacedActor {
        actor_path: name.into(),
        level_path: map.into(),
        section_path: label.into(),
    })
}

fn measured_placement(map: &str, name: &str) -> bool {
    match map {
        "Ascent_Gameplay_Dynamic" => matches!(
            name,
            "RespawningWallPlate_2"
                | "RespawningWallPlate2_7"
                | "RespawningDestructible_2"
                | "WindowShieldA1"
                | "WindowShieldB1"
        ),
        "Infinity_Gameplay" => matches!(name, "RespawningWallPlate_2" | "RespawningWallPlate2"),
        "Jam_Gameplay" => name == "RespawningWallPlate_2",
        "Juliett_Gameplay" => name == "WindowShieldA3",
        "Triad_Gameplay" => matches!(
            name,
            "RespawningWallPlate_3" | "RespawningWallPlate_7" | "RespawningWallPlate2_2"
        ),
        "Plummet_Gameplay" => {
            let Some(("RespawningPlummetShootable" | "RespawningPlummetShootable3", suffix)) =
                name.split_once("_UAID_")
            else {
                return false;
            };
            suffix.split_once('_').is_some_and(|(hash, n)| {
                hash.len() == 18
                    && hash
                        .bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase())
                    && n.len() == 10
                    && n.bytes().all(|c| c.is_ascii_digit())
            })
        }
        _ => false,
    }
}
