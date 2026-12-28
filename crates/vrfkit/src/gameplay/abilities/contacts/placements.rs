//! Match independently recorded coordinates. Require mutual uniqueness before
//! filtering to the measured class pair or using a stop as corroboration.
use super::{Field, History, IndicatorRole, Placement, Reported, capture::Index};
use crate::gameplay::{
    abilities::contexts::{point, quantize},
    actors::Actors,
    counters::Position,
};
use std::collections::{BTreeMap, BTreeSet};
use vrf_decode::FVector;

fn admitted(source: &str, target: &str) -> bool {
    let (Some((_, a)), Some((_, b))) = (source.rsplit_once('.'), target.rsplit_once('.')) else {
        return false;
    };
    matches!(
        (a, b),
        (
            "Projectile_Aggrobot_C_ExplodeyPatch_C",
            "Patch_Aggrobot_C_ExplodeyPatch_C"
        ) | (
            "Projectile_Breach_4_FusionBlast_C",
            "GameObject_Breach_4_FusionBlast_C"
        ) | (
            "Projectile_Cashew_Q_ShellShockGrenade_Bounce_C",
            "GameObject_Cashew_Q_ShellShockGrenade_C"
        ) | (
            "Projectile_Cashew_Q_ShellShockGrenade_C",
            "GameObject_Cashew_Q_ShellShockGrenade_C"
        ) | (
            "Projectile_Clay_Q_Satchel_Arming_C",
            "GameObject_Clay_Q_Explosion_C"
        ) | ("Projectile_Gumshoe_4_CageTrap_C", "Zone_Gumshoe_4_Cage_C")
            | (
                "Projectile_Gumshoe_Q_CageTrap_C",
                "GameObject_Gumshoe_Q_CageTrap_C"
            )
            | (
                "Projectile_Hunter_4_ExplosiveBolt_C",
                "GameObject_Hunter_4_ExplosiveBolt_Explosion_C"
            )
            | (
                "Projectile_Hunter_4_ExplosiveBolt_PrototypeBalance_C",
                "GameObject_Hunter_4_ExplosiveBolt_Explosion_PrototypeBalance_C"
            )
            | (
                "Projectile_Hunter_Q_RevealBolt_C",
                "GameObject_Hunter_Q_SonarBolt_C"
            )
            | (
                "Projectile_Mage_4_SplashGrenade_C",
                "GameObject_Mage_4_SplashGrenade_C"
            )
            | ("Projectile_NetToss_C", "Patch_NetToss_C")
            | ("Projectile_Nox_BarbedWire_C", "GameObject_Nox_BarbedWire_C")
            | (
                "Projectile_Pandemic_Q_AcidGrenade_C",
                "Patch_Pandemic_AcidMolotov_NewMolotov_C"
            )
            | (
                "Projectile_Paprika_E_RedirectPull_C",
                "GameObject_Paprika_E_RedirectPullArea_C"
            )
            | (
                "Projectile_Paprika_X_FullBendPop_C",
                "GameObject_Paprika_X_LevitateZone_C"
            )
            | (
                "Projectile_Phoenix_4_Molotov_Production_C",
                "Patch_Phoenix_MolotovFire_C"
            )
            | (
                "Projectile_Pine_Q_TrapGrenadeUnderhand_C",
                "GameObject_Pine_Q_SeizeTrap_C"
            )
            | (
                "Projectile_Pine_Q_TrapGrenade_C",
                "GameObject_Pine_Q_SeizeTrap_C"
            )
            | (
                "Projectile_Q_BountyHunter_TetherGrenade_SphereExpansion_C",
                "GameObject_Q_BountyHunter_Tether_SphereExpansion_C"
            )
            | (
                "Projectile_Sarge_E_SpeedStim_C",
                "GameObject_Sarge_E_SpeedStim_C"
            )
            | (
                "Projectile_Sarge_Q_Molotov_Production_C",
                "Patch_Sarge_Q_Molotov_Production_C"
            )
            | (
                "Projectile_Terra_C_TimeSlowGrenade_C",
                "GameObject_Terra_C_TimeSlowGrenade_Explosion_C"
            )
            | (
                "Projectile_Thorne_4_SlowFIeld_Production_C",
                "Patch_Thorne_4_SlowField_Production_C"
            )
            | (
                "Projectile_Thumper_Concuss_C",
                "GameObject_Thumper_Concuss_C"
            )
            | ("Projectile_Thumper_Heal_C", "GameObject_Thumper_Heal_C")
            | (
                "Projectile_Wushu_4_Smoke_C",
                "GameObject_Wushu_4_SmokeZone_C"
            )
    )
}

type Key = (u32, u32, [u32; 3]);

fn owner(x: &Index, id: u32) -> Option<u32> {
    let [(_, Some(n))] = x.owners.get(&id)?.as_slice() else {
        return None;
    };
    (*n != 0).then_some(*n)
}

struct Candidate {
    key: Key,
    actor: u32,
    reported: Reported,
    source_write: Position,
}

impl Candidate {
    fn new(x: &Index, actors: &Actors, actor: u32, reported: Reported) -> Option<Self> {
        let (at, [x0, y, z]) = match &reported {
            Reported::Hit(hit) => (hit.first, hit.location),
            Reported::Indicator(ind) => (ind.at, ind.location),
        };
        let &[(source_write, Some(id))] = x.instigators.get(&actor)?.as_slice() else {
            return None;
        };
        let subject = actors.get(id)?;
        if id == 0
            || id & 1 != 0
            || !source_write.precedes(at)
            || !subject.active(source_write.source)
            || !subject.active(at.source)
        {
            return None;
        }
        let q = quantize(FVector { x: x0, y, z })?;
        Some(Self {
            key: (id, at.source.time_ms, q),
            actor,
            reported,
            source_write,
        })
    }

    fn time(&self) -> u64 {
        match &self.reported {
            Reported::Hit(v) => v.first.field_row_ordinal,
            Reported::Indicator(v) => v.at.field_row_ordinal,
        }
    }
}

pub(super) fn collect(h: &History, x: &Index, actors: &Actors) -> Vec<Placement> {
    let indicators = h
        .indicators
        .iter()
        .filter(|v| v.role == IndicatorRole::Generic)
        .filter_map(|v| {
            Candidate::new(
                x,
                actors,
                v.at.source.actor_net_guid,
                Reported::Indicator(*v),
            )
        });
    let hits = h.bolts.iter().filter_map(|b| {
        Candidate::new(
            x,
            actors,
            b.projectile.actor,
            Reported::Hit(Box::new(b.terminal.as_ref()?.hit.clone())),
        )
    });
    let mut candidates: Vec<_> = indicators.chain(hits).collect();
    if candidates.is_empty() {
        return Vec::new();
    }
    candidates.sort_by_key(Candidate::time);
    let mut unique = BTreeMap::new();
    for c in &candidates {
        *unique
            .entry((matches!(c.reported, Reported::Hit(_)), c.key))
            .or_insert(0usize) += 1;
    }
    let mut targets: BTreeMap<Key, Vec<(u32, Position)>> = BTreeMap::new();
    for (&actor, writes) in &x.instigators {
        let Some(op) = actors.get(actor) else {
            continue;
        };
        let Some(q) = x.spawns.get(&actor).and_then(|v| point(v.map(Some))) else {
            continue;
        };
        for &(at, id) in writes {
            if let Some(id) = id.filter(|n| *n != 0 && at.source.time_ms == op.opened.time) {
                targets
                    .entry((id, op.opened.time, q))
                    .or_default()
                    .push((actor, at));
            }
        }
    }
    let mut stops = BTreeMap::<_, Vec<_>>::new();
    for &stop in &h.stops {
        stops
            .entry(stop.at.source.actor_net_guid)
            .or_default()
            .push(stop);
    }
    let disputed: BTreeSet<_> = h
        .refused
        .iter()
        .filter(|r| matches!(r.field, Field::Stop | Field::Cue | Field::Indicator))
        .filter_map(|r| r.projectile)
        .collect();
    candidates
        .into_iter()
        .filter_map(|c| {
            let (instigator, time, _) = c.key;
            let actor = c.actor;
            if disputed.contains(&actor)
                || unique.get(&(matches!(c.reported, Reported::Hit(_)), c.key)) != Some(&1)
            {
                return None;
            }
            let &[(child, destination_write)] = targets.get(&c.key)?.as_slice() else {
                return None;
            };
            let &[stop] = stops.get(&actor)?.as_slice() else {
                return None;
            };
            let destination = x.life(actors, child)?;
            let projectile = x.projectiles.get(&actor)?;
            if stop.at.source.time_ms != time
                || stop.at.source.packet_id >= destination.packet_id
                || destination_write.source.packet_id != destination.packet_id
                || !actors.get(instigator)?.active(destination_write.source)
                || x.instigators.get(&child)?.len() != 1
                || !admitted(&projectile.path, &destination.path)
            {
                return None;
            }
            let child_owner = owner(x, child);
            Some(Placement {
                projectile: projectile.clone(),
                reported: c.reported,
                stop,
                destination,
                spawn: *x.spawns.get(&child)?,
                instigator,
                source_write: c.source_write,
                destination_write,
                direct_owner: child_owner == Some(actor),
                shared_owner: child_owner.is_some() && child_owner == owner(x, actor),
            })
        })
        .collect()
}
