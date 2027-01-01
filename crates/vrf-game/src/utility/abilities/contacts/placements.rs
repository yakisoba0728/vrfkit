#![forbid(unsafe_code)]

//! A projectile may create an actor at its landing point. Require a
//! unique report and spawn at that position, time and instigator, plus a
//! measured class pair. Report ownership separately from this association.
use super::{Field, History, IndicatorRole, Placement, Position, Reported, capture::Index};
use crate::{
    abilities::contexts::{point, quantize},
    actors::Actors,
};
use std::collections::{BTreeMap, BTreeSet};

fn destination(source: &str) -> Option<&'static str> {
    Some(match source.rsplit_once('.')?.1 {
        "Projectile_Aggrobot_C_ExplodeyPatch_C" => "Patch_Aggrobot_C_ExplodeyPatch_C",
        "Projectile_Breach_4_FusionBlast_C" => "GameObject_Breach_4_FusionBlast_C",
        "Projectile_Cashew_Q_ShellShockGrenade_Bounce_C"
        | "Projectile_Cashew_Q_ShellShockGrenade_C" => "GameObject_Cashew_Q_ShellShockGrenade_C",
        "Projectile_Clay_Q_Satchel_Arming_C" => "GameObject_Clay_Q_Explosion_C",
        "Projectile_Gumshoe_4_CageTrap_C" => "Zone_Gumshoe_4_Cage_C",
        "Projectile_Gumshoe_Q_CageTrap_C" => "GameObject_Gumshoe_Q_CageTrap_C",
        "Projectile_Hunter_4_ExplosiveBolt_C" => "GameObject_Hunter_4_ExplosiveBolt_Explosion_C",
        "Projectile_Hunter_4_ExplosiveBolt_PrototypeBalance_C" => {
            "GameObject_Hunter_4_ExplosiveBolt_Explosion_PrototypeBalance_C"
        }
        "Projectile_Hunter_Q_RevealBolt_C" => "GameObject_Hunter_Q_SonarBolt_C",
        "Projectile_Mage_4_SplashGrenade_C" => "GameObject_Mage_4_SplashGrenade_C",
        "Projectile_NetToss_C" => "Patch_NetToss_C",
        "Projectile_Nox_BarbedWire_C" => "GameObject_Nox_BarbedWire_C",
        "Projectile_Pandemic_Q_AcidGrenade_C" => "Patch_Pandemic_AcidMolotov_NewMolotov_C",
        "Projectile_Paprika_E_RedirectPull_C" => "GameObject_Paprika_E_RedirectPullArea_C",
        "Projectile_Paprika_X_FullBendPop_C" => "GameObject_Paprika_X_LevitateZone_C",
        "Projectile_Phoenix_4_Molotov_Production_C" => "Patch_Phoenix_MolotovFire_C",
        "Projectile_Pine_Q_TrapGrenadeUnderhand_C" | "Projectile_Pine_Q_TrapGrenade_C" => {
            "GameObject_Pine_Q_SeizeTrap_C"
        }
        "Projectile_Q_BountyHunter_TetherGrenade_SphereExpansion_C" => {
            "GameObject_Q_BountyHunter_Tether_SphereExpansion_C"
        }
        "Projectile_Sarge_E_SpeedStim_C" => "GameObject_Sarge_E_SpeedStim_C",
        "Projectile_Sarge_Q_Molotov_Production_C" => "Patch_Sarge_Q_Molotov_Production_C",
        "Projectile_Terra_C_TimeSlowGrenade_C" => "GameObject_Terra_C_TimeSlowGrenade_Explosion_C",
        "Projectile_Thorne_4_SlowFIeld_Production_C" => "Patch_Thorne_4_SlowField_Production_C",
        "Projectile_Thumper_Concuss_C" => "GameObject_Thumper_Concuss_C",
        "Projectile_Thumper_Heal_C" => "GameObject_Thumper_Heal_C",
        "Projectile_Wushu_4_Smoke_C" => "GameObject_Wushu_4_SmokeZone_C",
        _ => return None,
    })
}

type Key = (u32, u32, [u32; 3]);
fn owner(index: &Index, actor: u32) -> Option<u32> {
    match index.owners.get(&actor)?.as_slice() {
        [(_, Some(id))] if *id != 0 => Some(*id),
        _ => None,
    }
}
struct Candidate {
    key: Key,
    actor: u32,
    reported: Reported,
    source_write: Position,
    row: u64,
}
impl Candidate {
    fn read(index: &Index, actors: &Actors, actor: u32, reported: Reported) -> Option<Self> {
        let (at, xyz) = match &reported {
            Reported::Indicator(i) => (i.at, i.location),
            Reported::Hit(hit) => (hit.first, hit.location),
        };
        let &[(source_write, Some(id))] = index.instigators.get(&actor)?.as_slice() else {
            return None;
        };
        let subject = actors.get(id)?;
        if id == 0
            || id % 2 != 0
            || !source_write.precedes(at)
            || !subject.active(source_write.source)
            || !subject.active(at.source)
        {
            return None;
        }
        let key = (id, at.source.time_ms, quantize(xyz.into())?);
        Some(Self {
            key,
            actor,
            reported,
            source_write,
            row: at.field_row_ordinal,
        })
    }
    fn report_id(&self) -> (bool, Key) {
        (matches!(self.reported, Reported::Hit(_)), self.key)
    }
}

fn unique<K: Ord, V>(map: &mut BTreeMap<K, Option<V>>, key: K, value: V) {
    map.entry(key)
        .and_modify(|v| *v = None)
        .or_insert(Some(value));
}
pub(super) fn collect(h: &History, index: &Index, actors: &Actors) -> Vec<Placement> {
    let indicators = h
        .indicators
        .iter()
        .filter(|v| v.role == IndicatorRole::Generic)
        .filter_map(|&v| {
            Candidate::read(
                index,
                actors,
                v.at.source.actor_net_guid,
                Reported::Indicator(v),
            )
        });
    let hits = h.bolts.iter().filter_map(|b| {
        let hit = b.terminal.as_ref()?.hit.clone();
        Candidate::read(
            index,
            actors,
            b.projectile.actor,
            Reported::Hit(Box::new(hit)),
        )
    });
    let mut sources: Vec<_> = indicators.chain(hits).collect();
    if sources.is_empty() {
        return vec![];
    }
    sources.sort_by_key(|c| c.row);
    let mut reports = BTreeMap::new();
    for c in &sources {
        unique(&mut reports, c.report_id(), ());
    }
    let mut targets = BTreeMap::new();
    for (&child, writes) in &index.instigators {
        let Some(life) = actors.get(child) else {
            continue;
        };
        let Some(coords) = index.spawns.get(&child).and_then(|v| point(v.map(Some))) else {
            continue;
        };
        let time = life.opened.time;
        for &(at, subject) in writes {
            if let Some(id) = subject.filter(|&id| id != 0 && at.source.time_ms == time) {
                unique(&mut targets, (id, time, coords), (child, at));
            }
        }
    }
    let mut stops = BTreeMap::new();
    for &s in &h.stops {
        unique(&mut stops, s.at.source.actor_net_guid, s);
    }
    let disputed: BTreeSet<_> = h
        .refused
        .iter()
        .filter(|r| matches!(r.field, Field::Stop | Field::Cue | Field::Indicator))
        .filter_map(|r| r.projectile)
        .collect();
    sources
        .into_iter()
        .filter_map(|c| {
            if disputed.contains(&c.actor) {
                return None;
            }
            reports.get(&c.report_id())?.as_ref()?;
            let (instigator, time, _) = c.key;
            let (child, destination_write) = (*targets.get(&c.key)?)?;
            let stop = (*stops.get(&c.actor)?)?;
            let target = index.life(actors, child)?;
            let projectile = index.projectiles.get(&c.actor)?;
            if stop.at.source.time_ms != time
                || stop.at.source.packet_id >= target.packet_id
                || destination_write.source.packet_id != target.packet_id
                || !actors.get(instigator)?.active(destination_write.source)
                || index.instigators.get(&child)?.len() != 1
                || destination(&projectile.path)? != target.path.rsplit_once('.')?.1
            {
                return None;
            }
            let child_owner = owner(index, child);
            Some(Placement {
                projectile: projectile.clone(),
                reported: c.reported,
                stop,
                destination: target,
                spawn: *index.spawns.get(&child)?,
                instigator,
                source_write: c.source_write,
                destination_write,
                direct_owner: child_owner == Some(c.actor),
                shared_owner: child_owner.is_some() && child_owner == owner(index, c.actor),
            })
        })
        .collect()
}
