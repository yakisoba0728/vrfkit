#![forbid(unsafe_code)]

//! A later matching actor is kept distinct from a reference verified when
//! written. Trail managers refer to component writes, not actor openings.
mod windows;
use super::{Field, Issue, capture};
use crate::{
    abilities::lineage::Lifetime,
    actors::Actors,
    counters::{Position, declared},
};
use std::collections::BTreeMap;
use vrf_decode::wire::health;
use vrf_records::{FieldRecord, PacketSchema};
pub(super) use windows::{geometry, trails};

const BIND: &str = "/Game/Characters/BountyHunter/S0/Ability_4/State_ActorTrailTargeting_BountyHunter.State_ActorTrailTargeting_BountyHunter_C";
const TRACK: &str = "/Game/Characters/BountyHunter/S0/Ability_4/Ability_BountyHunter_4_WolfHoundBendable.Ability_BountyHunter_4_WolfHoundBendable_C";
const USER: &str =
    "/Game/Characters/Paprika/S0/Ability_X/Comp_ForceProxyManagerUser.Comp_ForceProxyManagerUser_C";
pub(super) const FULL_BEND: &str = "/Game/Characters/Paprika/S0/Ability_X/Ability_Paprika_X_FullBendPop.Ability_Paprika_X_FullBendPop_C";
const PROXY: &str = "/Game/Characters/Paprika/S0/Ability_X/GameObject_Paprika_X_ForceProxyManager.GameObject_Paprika_X_ForceProxyManager_C";
const PULL: &str = "/Game/Characters/Paprika/S0/Ability_4/Ability_Paprika_4_PullBlast.Ability_Paprika_4_PullBlast_C";
const BLAST: &str = "/Game/Characters/Paprika/S0/Ability_4/GameObject_Paprika_4_PullBlast.GameObject_Paprika_4_PullBlast_C";
pub(super) const REDIRECT: &str = "/Game/Characters/Paprika/S0/Ability_E/Ability_Paprika_E_RedirectPull.Ability_Paprika_E_RedirectPull_C";
pub(super) const FLASH: &str = "/Game/Characters/Paprika/S0/Ability_Q/Ability_Paprika_Q_RedirectFlash.Ability_Paprika_Q_RedirectFlash_C";
pub(super) const ZONE: &str = "/Game/Characters/Paprika/S0/Ability_X/GameObject_Paprika_X_LevitateZone.GameObject_Paprika_X_LevitateZone_C";
const TRAIL_PATH: &str = "/Game/Characters/BountyHunter/S0/Global/Trails/Path_BountyHunter_Trail.Path_BountyHunter_Trail_C";

pub(super) fn paprika(version: &str) -> bool {
    matches!(version, "13.09" | "13.10" | "13.11" | "china-13.11")
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Target {
    Null,
    Unknown,
    Live(Lifetime),
    Later(Lifetime),
    TrailWrite { at: Position, prior: bool },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub at: Position,
    pub field: Field,
    pub reference: u32,
    pub target: Target,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Levitation {
    pub at: Position,
    pub index: u32,
    pub reference: u32,
    pub target: Option<Lifetime>,
    pub start: [f64; 3],
    pub floor: [f64; 3],
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trail {
    pub index: u32,
    pub reference: u32,
    pub path: Option<Lifetime>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrailWindow {
    pub at: Position,
    pub size: u32,
    pub writes: Vec<Trail>,
}

fn compatible(class: &str, path: &str) -> bool {
    match class {
        FULL_BEND => path == PROXY,
        PULL => path == BLAST,
        FLASH => matches!(
            path,
            "/Game/Characters/Paprika/S0/Ability_Q/Projectile_Paprika_Q_RedirectFlash.Projectile_Paprika_Q_RedirectFlash_C"
                | "/Game/Characters/Paprika/S0/Ability_Q/Projectile_Paprika_Q_RedirectFlash_Underhand.Projectile_Paprika_Q_RedirectFlash_Underhand_C"
        ),
        REDIRECT => matches!(
            path,
            "/Game/Characters/Paprika/S0/Ability_E/Projectile_Paprika_E_RedirectPull.Projectile_Paprika_E_RedirectPull_C"
                | "/Game/Characters/Paprika/S0/Ability_E/Projectile_Paprika_E_RedirectPull_Underhand.Projectile_Paprika_E_RedirectPull_Underhand_C"
        ),
        _ => false,
    }
}
impl Reference {
    pub(super) fn read(
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        at: Position,
        class: &str,
        field: Field,
        version: &str,
    ) -> Result<Self, Issue> {
        if field != Field::TrailManager && !paprika(version) {
            return Err(Issue::Unsupported);
        }
        let (group, handle, name, crc, component) = match (class, field) {
            (TRACK, Field::TrailManager) => (
                BIND,
                2,
                "TrailManager",
                1_902_105_441,
                Some("State_ActorTrailTargeting_BountyHunter"),
            ),
            (FULL_BEND, Field::ProxyManager) => (
                USER,
                2,
                "ProxyManager",
                570_240_597,
                Some("Comp_ForceProxyManagerUser"),
            ),
            (PULL, Field::SpawnedBlast) => (class, 60, "Spawned Blast", 1_702_104_533, None),
            (REDIRECT | FLASH, Field::Projectile) => (class, 60, "Projectile", 1_148_466_504, None),
            _ => return Err(Issue::Receiver),
        };
        if row.group_path.as_ref() != group || !declared(schema, row, handle, name, crc) {
            return Err(Issue::Declaration);
        }
        capture::owner(schema, row, component)?;
        let reference = health::field_guid(row).map_err(|_| Issue::Window)?;
        if reference % 2 != 0
            || reference == row.actor_net_guid
            || row.object_net_guid == Some(reference)
        {
            return Err(Issue::Window);
        }
        let target = if reference == 0 {
            Target::Null
        } else {
            Target::Unknown
        };
        Ok(Self {
            at,
            field,
            reference,
            target,
        })
    }
    pub(super) fn resolve(
        &mut self,
        actors: &Actors,
        channels: &BTreeMap<u32, u32>,
        trails: &BTreeMap<u32, Vec<Position>>,
    ) {
        if self.reference == 0 {
            return;
        }
        if self.field == Field::TrailManager {
            self.target = trails
                .get(&self.reference)
                .and_then(|history| trail_write(self.at, actors, history))
                .unwrap_or(Target::Unknown);
            return;
        }
        let Some(source) = actors.get(self.at.source.actor_net_guid) else {
            return;
        };
        let Some(life) = channels
            .get(&self.reference)
            .and_then(|&ch| Lifetime::read(actors, self.reference, ch))
        else {
            return;
        };
        if !compatible(&source.class, &life.path) {
            return;
        }
        if life.includes(self.at) {
            self.target = Target::Live(life);
        } else if life.start_ms >= self.at.source.time_ms
            && life.packet_id >= self.at.source.packet_id
        {
            self.target = Target::Later(life);
        }
    }
}
fn trail_write(at: Position, actors: &Actors, history: &[Position]) -> Option<Target> {
    let start = *history.first()?;
    let sender = start.source.actor_net_guid;
    if !actors.get(sender)?.active(at.source)
        || history.iter().any(|v| v.source.actor_net_guid != sender)
    {
        return None;
    }
    match history.iter().rev().find(|v| v.precedes(at)) {
        Some(&p) => Some(Target::TrailWrite { at: p, prior: true }),
        None => at.precedes(start).then_some(Target::TrailWrite {
            at: start,
            prior: false,
        }),
    }
}
impl TrailWindow {
    pub(super) fn resolve(&mut self, actors: &Actors, channels: &BTreeMap<u32, u32>) {
        for v in &mut self.writes {
            v.path = channels
                .get(&v.reference)
                .and_then(|&ch| Lifetime::read(actors, v.reference, ch))
                .filter(|life| life.path.as_ref() == TRAIL_PATH && life.includes(self.at));
        }
    }
}
