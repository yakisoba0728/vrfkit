//! Component and actor references at the time of the write. A later
//! target opening is retained as a distinct observation.
use super::{Field, Issue};
use crate::{
    FieldRecord, PacketSchema,
    gameplay::{
        abilities::lineage::Lifetime,
        actors::Actors,
        counters::{Position, declared},
        review::rpc,
    },
    wire::health,
};
use std::collections::{BTreeMap, BTreeSet};
use vrf_bitio::BitReader;
use vrf_decode::{ArrayDecodeStats, FVector, StructArrayDecoder};

const BIND: &str = "/Game/Characters/BountyHunter/S0/Ability_4/State_ActorTrailTargeting_BountyHunter.State_ActorTrailTargeting_BountyHunter_C";
const TRACK: &str = "/Game/Characters/BountyHunter/S0/Ability_4/Ability_BountyHunter_4_WolfHoundBendable.Ability_BountyHunter_4_WolfHoundBendable_C";
const TRAILS: &str = "/Game/Characters/BountyHunter/S0/Global/Trails/Comp_GameState_BountyHunter_TrailManager.Comp_GameState_BountyHunter_TrailManager_C";
pub(super) const USER: &str =
    "/Game/Characters/Paprika/S0/Ability_X/Comp_ForceProxyManagerUser.Comp_ForceProxyManagerUser_C";
pub(super) const FULL_BEND: &str = "/Game/Characters/Paprika/S0/Ability_X/Ability_Paprika_X_FullBendPop.Ability_Paprika_X_FullBendPop_C";
const PROXY: &str = "/Game/Characters/Paprika/S0/Ability_X/GameObject_Paprika_X_ForceProxyManager.GameObject_Paprika_X_ForceProxyManager_C";
const PULL: &str = "/Game/Characters/Paprika/S0/Ability_4/Ability_Paprika_4_PullBlast.Ability_Paprika_4_PullBlast_C";
const BLAST: &str = "/Game/Characters/Paprika/S0/Ability_4/GameObject_Paprika_4_PullBlast.GameObject_Paprika_4_PullBlast_C";
pub(super) const REDIRECT: &str = "/Game/Characters/Paprika/S0/Ability_E/Ability_Paprika_E_RedirectPull.Ability_Paprika_E_RedirectPull_C";
pub(super) const FLASH: &str = "/Game/Characters/Paprika/S0/Ability_Q/Ability_Paprika_Q_RedirectFlash.Ability_Paprika_Q_RedirectFlash_C";
pub(super) const ZONE: &str = "/Game/Characters/Paprika/S0/Ability_X/GameObject_Paprika_X_LevitateZone.GameObject_Paprika_X_LevitateZone_C";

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

fn expected(path: &str, target: &str) -> bool {
    match path {
        FULL_BEND => target == PROXY,
        PULL => target == BLAST,
        FLASH => matches!(
            target,
            "/Game/Characters/Paprika/S0/Ability_Q/Projectile_Paprika_Q_RedirectFlash.Projectile_Paprika_Q_RedirectFlash_C"
                | "/Game/Characters/Paprika/S0/Ability_Q/Projectile_Paprika_Q_RedirectFlash_Underhand.Projectile_Paprika_Q_RedirectFlash_Underhand_C"
        ),
        REDIRECT => matches!(
            target,
            "/Game/Characters/Paprika/S0/Ability_E/Projectile_Paprika_E_RedirectPull.Projectile_Paprika_E_RedirectPull_C"
                | "/Game/Characters/Paprika/S0/Ability_E/Projectile_Paprika_E_RedirectPull_Underhand.Projectile_Paprika_E_RedirectPull_Underhand_C"
        ),
        _ => false,
    }
}

impl Reference {
    pub(super) fn read(
        schema: PacketSchema<'_>,
        f: &FieldRecord,
        at: Position,
        class: &str,
        field: Field,
        version: &str,
    ) -> Result<Self, Issue> {
        if !paprika(version) && field != Field::TrailManager {
            return Err(Issue::Unsupported);
        }
        let (group, slot, name, crc, label) = match (class, field) {
            (TRACK, Field::TrailManager) => (
                BIND,
                2,
                "TrailManager",
                1902105441,
                Some("State_ActorTrailTargeting_BountyHunter"),
            ),
            (FULL_BEND, Field::ProxyManager) => (
                USER,
                2,
                "ProxyManager",
                570240597,
                Some("Comp_ForceProxyManagerUser"),
            ),
            (PULL, Field::SpawnedBlast) => (PULL, 60, "Spawned Blast", 1702104533, None),
            (REDIRECT | FLASH, Field::Projectile) => (class, 60, "Projectile", 1148466504, None),
            _ => return Err(Issue::Receiver),
        };
        if f.group_path.as_ref() != group || !declared(schema, f, slot, name, crc) {
            return Err(Issue::Declaration);
        }
        super::capture::owner(schema, f, label)?;
        let reference = health::field_guid(f).map_err(|_| Issue::Window)?;
        if reference & 1 != 0
            || reference == at.source.actor_net_guid
            || Some(reference) == at.source.object_net_guid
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
            self.target = trail_write(self.at, trails.get(&self.reference), actors)
                .unwrap_or(Target::Unknown);
            return;
        }
        let Some(sender) = actors.get(self.at.source.actor_net_guid) else {
            return;
        };
        let Some(&channel) = channels.get(&self.reference) else {
            return;
        };
        let Some(lifetime) = Lifetime::read(actors, self.reference, channel) else {
            return;
        };
        if !expected(&sender.class, &lifetime.path) {
            return;
        }
        self.target = if lifetime.includes(self.at) {
            Target::Live(lifetime)
        } else if lifetime.start_ms >= self.at.source.time_ms
            && lifetime.packet_id >= self.at.source.packet_id
        {
            Target::Later(lifetime)
        } else {
            Target::Unknown
        };
    }
}

fn trail_write(at: Position, history: Option<&Vec<Position>>, actors: &Actors) -> Option<Target> {
    let writes = history?;
    let first = *writes.first()?;
    let id = first.source.actor_net_guid;
    if !actors.get(id)?.active(at.source) || writes.iter().any(|p| p.source.actor_net_guid != id) {
        return None;
    }
    if let Some(&p) = writes.iter().rev().find(|p| p.precedes(at)) {
        Some(Target::TrailWrite { at: p, prior: true })
    } else {
        at.precedes(first).then_some(Target::TrailWrite {
            at: first,
            prior: false,
        })
    }
}

fn capacity(f: &FieldRecord) -> Option<u32> {
    if !f.value.is_none() {
        return None;
    }
    BitReader::with_bit_len(f.raw_bits.as_deref()?, f.bit_count.into())
        .ok()?
        .read_minimal_int_packed()
        .ok()?
}

const TRAIL_ROOT: vrf_decode::ArrayFieldSchema = vrf_decode::ArrayFieldSchema {
    sub_arrays: &[],
    field_names: &[(3, "Trails")],
};
const TRAIL_PATH: &str = "/Game/Characters/BountyHunter/S0/Global/Trails/Path_BountyHunter_Trail.Path_BountyHunter_Trail_C";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trail {
    pub index: u32,
    pub reference: u32,
    /// A live path actor is not evidence of which character it tracks.
    pub path: Option<Lifetime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrailWindow {
    pub at: Position,
    pub size: u32,
    pub writes: Vec<Trail>,
}

impl TrailWindow {
    pub(super) fn resolve(&mut self, actors: &Actors, channels: &BTreeMap<u32, u32>) {
        for item in &mut self.writes {
            item.path = channels
                .get(&item.reference)
                .and_then(|&ch| Lifetime::read(actors, item.reference, ch))
                .filter(|life| life.path.as_ref() == TRAIL_PATH && life.includes(self.at));
        }
    }
}

pub(super) fn trails(
    arrays: &mut StructArrayDecoder,
    s: PacketSchema<'_>,
    f: &FieldRecord,
    at: Position,
    class: &str,
) -> Result<TrailWindow, Issue> {
    if !(class == crate::groups::BOMB_GAME_STATE
        || Some(class) == crate::groups::SWIFT_STATE_CNC.strip_suffix("_ClassNetCache"))
        || !f
            .object_net_guid
            .is_some_and(|id| id != 0 && id & 1 == 0 && id != f.actor_net_guid)
    {
        return Err(Issue::Owner);
    }
    if f.group_path.as_ref() != TRAILS
        || !declared(s, f, 2, "Trails", 452421793)
        || s.field(TRAILS, 3) != Some(("Trails", 2532514693))
    {
        return Err(Issue::Declaration);
    }
    let size = capacity(f).ok_or(Issue::Window)?;
    let mut stats = ArrayDecodeStats::default();
    let leaves = arrays
        .decode_checked(
            f.raw_bits.as_deref().ok_or(Issue::Window)?,
            f.bit_count,
            Some(&TRAIL_ROOT),
            &[],
            &mut stats,
            |m| m.depth == 0 && !m.is_array && m.handle == 3,
        )
        .ok_or(Issue::Window)?;
    if stats.elements_decoded != leaves.len() as u64 {
        return Err(Issue::Window);
    }
    let mut writes = Vec::with_capacity(leaves.len());
    for leaf in leaves {
        let index = leaf
            .path
            .strip_prefix('[')
            .and_then(|v| v.strip_suffix("].Trails"))
            .and_then(|v| v.parse::<u32>().ok())
            .filter(|&v| v < size)
            .ok_or(Issue::Window)?;
        let reference = vrf_decode::replicated::net_guid(&leaf.raw_bits, leaf.bit_count)
            .map_err(|_| Issue::Window)?;
        if reference & 1 != 0 {
            return Err(Issue::Window);
        }
        writes.push(Trail {
            index,
            reference,
            path: None,
        });
    }
    Ok(TrailWindow { at, size, writes })
}

pub(super) fn geometry(
    arrays: &mut StructArrayDecoder,
    s: PacketSchema<'_>,
    f: &FieldRecord,
    at: Position,
) -> Result<Vec<Levitation>, Issue> {
    if !declared(s, f, 15, "PlayerLevitatePositions", 2706379034) {
        return Err(Issue::Declaration);
    }
    for (h, base, prefix, crc, ty) in [
        (16, "Player", "Player_7_", 1627709180, "AActor*"),
        (
            17,
            "PlayerStartLocation",
            "PlayerStartLocation_2_",
            1653133176,
            "FVector",
        ),
        (
            18,
            "FloorLocation",
            "FloorLocation_4_",
            824292044,
            "FVector",
        ),
    ] {
        let (name, checksum) = s.field(ZONE, h).ok_or(Issue::Declaration)?;
        if crc != checksum
            || !rpc::member(name, base)
            || !name.starts_with(prefix)
            || vrf_schema::property_checksum(name, ty, 2744927690) != Some(crc)
        {
            return Err(Issue::Declaration);
        }
    }
    let size = capacity(f)
        .filter(|n| (1..=5).contains(n))
        .ok_or(Issue::Window)?;
    let mut stats = ArrayDecodeStats::default();
    let mut i = 0;
    let leaves = arrays
        .decode_checked(
            f.raw_bits.as_deref().ok_or(Issue::Window)?,
            f.bit_count,
            None,
            &[],
            &mut stats,
            |m| {
                let h = 16 + i % 3;
                i += 1;
                m.depth == 0 && !m.is_array && m.handle == h && (h == 16 || m.bit_count == 192)
            },
        )
        .ok_or(Issue::Window)?;
    if stats.elements_decoded != size as u64 || leaves.len() != 3 * size as usize {
        return Err(Issue::Window);
    }
    let mut changes = Vec::new();
    let mut seen = BTreeSet::new();
    for (index, batch) in leaves.chunks_exact(3).enumerate() {
        let prefix = format!("[{index}]");
        if batch.iter().any(|v| !v.path.starts_with(&prefix)) {
            return Err(Issue::Window);
        }
        let member = &batch[0];
        let reference = vrf_decode::replicated::net_guid(&member.raw_bits, member.bit_count)
            .map_err(|_| Issue::Window)?;
        let vector = |i: usize| {
            FVector::from_finite_doubles(&batch[i].raw_bits, batch[i].bit_count)
                .map(|v| v.to_array())
                .ok_or(Issue::Window)
        };
        let (start, floor) = (vector(1)?, vector(2)?);
        if reference == 0
            || reference & 1 != 0
            || !seen.insert(reference)
            || start[..2] != floor[..2]
            || start[2] < floor[2]
        {
            return Err(Issue::Window);
        }
        changes.push(Levitation {
            at,
            index: index as u32,
            reference,
            target: None,
            start,
            floor,
        });
    }
    Ok(changes)
}
