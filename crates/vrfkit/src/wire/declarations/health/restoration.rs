//! Healing and decay share a section layout. The shorter healing
//! broadcasts have measured actor, build and registry constraints.

use super::{
    Change, Cursor, Error, Heal, NetGuidCache, OverhealDecay, PlacedActor, Route,
    SectionLifeChange, Update, require,
};
use vrf_decode::life_changes;

const PHOENIX: &str = "/Game/Characters/Phoenix/Phoenix_PC.Phoenix_PC_C";
const GRENADIER: &str = "/Game/Characters/Grenadier/Grenadier_PC.Grenadier_PC_C";

#[derive(Debug, Clone, Copy)]
pub(super) struct Layout {
    placed: bool,
    phoenix: bool,
    grenadier: bool,
}

impl Layout {
    pub(super) fn new(version: &str) -> Self {
        Self {
            placed: matches!(
                version,
                "11.06"
                    | "11.07"
                    | "11.09"
                    | "11.10"
                    | "11.11"
                    | "12.00"
                    | "12.01"
                    | "12.02"
                    | "12.03"
                    | "12.04"
                    | "12.05"
                    | "12.06"
                    | "13.01"
                    | "13.02"
                    | "13.04"
                    | "13.05"
                    | "13.06"
                    | "13.08"
                    | "13.10"
                    | "13.11"
                    | "china-13.11"
            ),
            phoenix: matches!(
                version,
                "11.07"
                    | "11.08"
                    | "11.09"
                    | "11.10"
                    | "12.01"
                    | "12.03"
                    | "12.09"
                    | "13.01"
                    | "13.02"
                    | "13.04"
                    | "13.05"
                    | "13.10"
                    | "13.11"
            ),
            grenadier: matches!(
                version,
                "12.03" | "12.07" | "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11"
            ),
        }
    }

    pub(super) fn read(
        self,
        args: &mut Cursor<'_, '_>,
        route: Route,
        cache: &NetGuidCache,
        actor_class: Option<&str>,
    ) -> Result<Update, Error> {
        let actor = args.first.actor_net_guid;
        let placed = actor & 1 != 0;
        require(!placed || route == Route::Heal && self.placed)?;
        if route == Route::SectionLifeChange {
            let changes = args.life(life_changes::Layout::Section)?;
            require(changes.len() >= 2)?;
            return Ok(Update::SectionLifeChange(SectionLifeChange {
                changes,
                alive_on_server: args.boolean(6, ("bAliveOnServer", 4168057455))?,
                character: args.reference(7, ("Character", 3546095736))?,
                net_timestamp: args.float(8, ("NetTimestamp", 80663166))?,
                respawn_number: args.integer(9, ("RespawnNumber", 3939115845))?,
                life_change_event_index: args.integer(10, ("LifeChangeEventIndex", 4106646596))?,
            }));
        }
        let decay = route == Route::OverhealDecay;
        let amount = args.float(
            0,
            if decay {
                ("DecayApplied", 1863096949)
            } else {
                ("HealTaken", 1894010429)
            },
        )?;
        let [change] = args
            .life(life_changes::Layout::BySection)?
            .try_into()
            .map_err(|_| Error::Health)?;
        let source = |args: &mut Cursor<'_, '_>| -> Result<_, Error> {
            Ok((
                args.reference(7, ("EventInstigator", 3087885251))?,
                args.reference(8, ("EventInstigatorPawn", 3901949544))?,
            ))
        };
        if decay {
            let (event_instigator, event_instigator_pawn) = source(args)?;
            return Ok(Update::OverhealDecay(OverhealDecay {
                decay_applied: amount,
                change,
                event_instigator,
                event_instigator_pawn,
                decay_causer: args.reference(9, ("DecayCauser", 3648603088))?,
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
        if placed {
            heal.placed_actor = Some(Box::new(check_placed(
                cache,
                actor,
                args.first.object_net_guid.ok_or(Error::Declaration)?,
                change.component_net_guid,
            )?));
        } else if args.has(7)? {
            let (instigator, pawn) = source(args)?;
            heal.event_instigator = Some(instigator);
            heal.event_instigator_pawn = Some(pawn);
            if args.has(9)? {
                heal.heal_causer = Some(args.reference(9, ("HealCauser", 546618027))?);
            } else {
                require(
                    self.phoenix && actor_class == Some(PHOENIX) && pawn == actor && amount <= 1.,
                )?;
                short_heal(cache, actor, change, amount)?;
            }
        } else {
            require(
                self.grenadier
                    && actor_class == Some(GRENADIER)
                    && amount <= 100.
                    && change.life_result == amount,
            )?;
            short_heal(cache, actor, change, amount)?;
        }
        Ok(Update::Heal(heal))
    }
}

fn short_heal(cache: &NetGuidCache, actor: u32, change: Change, amount: f32) -> Result<(), Error> {
    let guid = change.component_net_guid;
    require(
        guid != 0
            && guid & 1 == 0
            && cache.get_outer_guid(guid).map(|g| g.0) == Some(actor)
            && cache.get_path_by_guid(guid) == Some("HealthDamageSection")
            && amount > 0.
            && change.delta_life == amount
            && change.alive_after_change,
    )
}

fn check_placed(
    cache: &NetGuidCache,
    actor: u32,
    component: u32,
    section: u32,
) -> Result<PlacedActor, Error> {
    let outer = |id| {
        cache
            .get_outer_guid(id)
            .map(|g| g.0)
            .ok_or(Error::Declaration)
    };
    let path = |id| cache.get_path_by_guid(id).ok_or(Error::Declaration);
    let level = outer(actor)?;
    let world = outer(level)?;
    let package = outer(world)?;
    let ids = [actor, component, section, level, world, package];
    require(
        ids.iter()
            .enumerate()
            .all(|(i, id)| id & 1 == 1 && !ids[..i].contains(id)),
    )?;
    let map = path(world)?;
    let name = path(actor)?;
    let area = map.split_once('_').ok_or(Error::Declaration)?.0;
    let label = if name.starts_with("WindowShield") {
        "ChildRegionDamageSection"
    } else {
        "HealthDamageSection"
    };
    require(
        path(level)? == "PersistentLevel"
            && cache.get_outer_guid(package).is_none()
            && path(package)?
                .strip_prefix("/Game/Maps/")
                .and_then(|p| p.split_once('/'))
                == Some((area, map))
            && outer(section)? == actor
            && path(section)? == label
            && placed_actor(map, name),
    )?;
    let named = |id| cache.get_path_arc_by_guid(id).ok_or(Error::Declaration);
    Ok(PlacedActor {
        actor_path: named(actor)?,
        level_path: named(world)?,
        section_path: named(section)?,
    })
}

fn placed_actor(map: &str, name: &str) -> bool {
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
            matches!(name.split_once("_UAID_"),Some(("RespawningPlummetShootable"|"RespawningPlummetShootable3",tail))
            if tail.split_once('_').is_some_and(|(hex,num)|hex.len()==18&&hex.bytes().all(|v|v.is_ascii_hexdigit()&&!v.is_ascii_lowercase())&&num.len()==10&&num.bytes().all(|v|v.is_ascii_digit())))
        }
        _ => false,
    }
}
