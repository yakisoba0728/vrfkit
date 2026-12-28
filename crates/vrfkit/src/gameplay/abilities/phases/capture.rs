//! Candidate capture at the live packet declaration. A later contradictory
//! actor opening invalidates the corresponding generation at finish.
mod scalars;
use super::{
    Field, History, Issue, Reading, Refusal, Value,
    loops::{BOT, CLOUD},
    targets::{self, Levitation, Reference},
};
use crate::{
    FieldRecord, PacketSchema, ReplayRecords,
    gameplay::{
        abilities::lineage::Lifetime,
        actors::Actors,
        classes,
        counters::{Position, declared},
    },
    wire::health,
};
use std::collections::BTreeMap;
use vrf_decode::StructArrayDecoder;

pub(super) const SCREEN: &str = "/Game/Characters/Pandemic/S0/Ability_E/GameObject_Pandemic_E_SmokeScreenManager.GameObject_Pandemic_E_SmokeScreenManager_C";
pub(super) const GRENADE: &str = "/Game/Characters/Pandemic/S0/Ability_4/Projectile_Pandemic_4_SmokeGrenade.Projectile_Pandemic_4_SmokeGrenade_C";
pub(super) const SCREEN_ITEM: &str = "/Game/Characters/Pandemic/S0/Ability_E/Ability_Pandemic_E_SmokeScreen.Ability_Pandemic_E_SmokeScreen_C";
pub(super) const CLOUD_ITEM: &str = "/Game/Characters/Pandemic/S0/Ability_4/Ability_Pandemic_4_SmokeGrenade.Ability_Pandemic_4_SmokeGrenade_C";
const MACHINE: &str = "/Script/ShooterGame.EquippableStateMachineComponent";
const PRIMARY: &str = "EquippableStateMachine";

impl Field {
    fn candidate(actors: &Actors, s: PacketSchema<'_>, f: &FieldRecord) -> Option<Self> {
        let g = f.group_path.as_ref();
        Some(match f.field_name.as_deref()? {
            "CurrentFuel" => Self::CurrentFuel,
            "IsFuelDraining" => Self::IsFuelDraining,
            "ConcussLevel" => Self::ConcussLevel,
            "Deployed" => Self::Deployed,
            "200" if scalars::smoke(g) => Self::SmokeState,
            "IsBurrowed" => Self::IsBurrowed,
            "IsArmed" => Self::IsArmed,
            "WallActivated" => Self::WallActivated,
            "IsActivated" if actors.class_at(f) == Some(SCREEN) => Self::IsActivated,
            "Owner" if matches!(g, CLOUD | GRENADE | SCREEN) => Self::Owner,
            "CurrentState"
                if matches!(actors.class_at(f), Some(SCREEN_ITEM | CLOUD_ITEM))
                    && s.guid(f.object_net_guid?)?.0 == PRIMARY =>
            {
                Self::CurrentState
            }
            "BeginBuildingWall" if actors.class_at(f) == Some(SCREEN) => Self::BeginBuildingWall,
            "Multicast Destroy Smoke" => Self::DestroySmoke,
            "MulticastBeginDissipate" => Self::MulticastBeginDissipate,
            "BeginFadeOut" => Self::BeginFadeOut,
            "TrailManager" => Self::TrailManager,
            "Trails" => Self::Trails,
            "ProxyManager" => Self::ProxyManager,
            "Spawned Blast" => Self::SpawnedBlast,
            "Projectile" if matches!(g, targets::REDIRECT | targets::FLASH) => Self::Projectile,
            "PlayerLevitatePositions" => Self::PlayerLevitatePositions,
            "ProjectileThrown" => Self::ProjectileThrown,
            "ProjectileStopped" => Self::ProjectileStopped,
            _ => return None,
        })
    }
}

pub(super) fn owner(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    label: Option<&str>,
) -> Result<(), Issue> {
    let actor = f.actor_net_guid;
    match (label, f.object_net_guid) {
        (None, None) => Ok(()),
        (Some(name), Some(id))
            if id != 0 && id & 1 == 0 && id != actor && s.guid(id) == Some((name, Some(actor))) =>
        {
            Ok(())
        }
        _ => Err(Issue::Owner),
    }
}

fn state(s: PacketSchema<'_>, f: &FieldRecord) -> Result<Option<Value>, Issue> {
    owner(s, f, Some(PRIMARY))?;
    if f.group_path.as_ref() != MACHINE || !declared(s, f, 2, "CurrentState", 4056670932) {
        return Err(Issue::Declaration);
    }
    let id = health::field_guid(f).map_err(|_| Issue::Window)?;
    if id == 0 {
        return Ok(None);
    }
    let (name, parent) = s.guid(id).ok_or(Issue::Owner)?;
    if id & 1 != 0 || parent != Some(f.actor_net_guid) {
        return Err(Issue::Owner);
    }
    Ok(match name {
        "TimedState_DelayBeforeFuelDrain" => Some(Value::DelayBeforeFuelDrain),
        "DeactivateCooldown" => Some(Value::DeactivateCooldown),
        _ => None,
    })
}

#[derive(Default)]
pub(in crate::gameplay) struct Collector {
    snapshot: bool,
    programs: super::programs::Collector,
    arrays: StructArrayDecoder,
    channels: BTreeMap<u32, u32>,
    clocks: BTreeMap<(u32, Option<u32>), Position>,
    readings: Vec<Reading>,
    refs: Vec<Reference>,
    heights: Vec<Levitation>,
    trail_windows: Vec<targets::TrailWindow>,
    refused: Vec<Refusal>,
}

impl Collector {
    pub fn snapshot() -> Self {
        Self {
            snapshot: true,
            ..Self::default()
        }
    }

    pub fn observe(
        &mut self,
        actors: &Actors,
        batch: ReplayRecords<'_>,
        first: u64,
        version: &str,
    ) {
        for row in batch.actors {
            if row.event == "open" && row.actor_net_guid & 1 == 0 {
                self.channels
                    .entry(row.actor_net_guid)
                    .or_insert(row.channel_index);
            }
        }
        for (i, f) in batch.fields.iter().enumerate() {
            let Some(field) = Field::candidate(actors, batch.schema, f) else {
                if !self.snapshot {
                    self.programs
                        .observe(actors, batch.schema, f, first + i as u64, version);
                }
                continue;
            };
            let at = Position::new(f, first + i as u64);
            let result = actors
                .class_at(f)
                .ok_or(Issue::Receiver)
                .and_then(|class| self.read(batch.schema, f, at, class, field, version));
            match result {
                Ok(Some(value)) => self.readings.push(Reading { at, field, value }),
                Ok(None) => {}
                Err(issue) => self.refused.push(Refusal {
                    first: at,
                    field,
                    issue,
                }),
            }
        }
    }

    fn read(
        &mut self,
        s: PacketSchema<'_>,
        f: &FieldRecord,
        at: Position,
        class: &str,
        field: Field,
        version: &str,
    ) -> Result<Option<Value>, Issue> {
        let clock = (f.actor_net_guid, f.object_net_guid);
        if self.clocks.get(&clock).is_some_and(|p| !p.precedes(at)) {
            return Err(Issue::Clock);
        }
        self.clocks.insert(clock, at);
        let value = match field {
            Field::CurrentState => return state(s, f),
            Field::Owner => {
                owner(s, f, None)?;
                if f.group_path.as_ref() != class || !declared(s, f, 11, "Owner", 1022089157) {
                    return Err(Issue::Declaration);
                }
                Value::Owner(health::field_guid(f).map_err(|_| Issue::Window)?)
            }
            Field::TrailManager | Field::ProxyManager | Field::SpawnedBlast | Field::Projectile => {
                self.refs
                    .push(Reference::read(s, f, at, class, field, version)?);
                return Ok(None);
            }
            Field::Trails => {
                let window = targets::trails(&mut self.arrays, s, f, at, class)?;
                let size = window.size;
                self.trail_windows.push(window);
                Value::Count(size)
            }
            Field::PlayerLevitatePositions => {
                if !targets::paprika(version)
                    || class != targets::ZONE
                    || f.group_path.as_ref() != class
                {
                    return Err(Issue::Receiver);
                }
                owner(s, f, None)?;
                let entries = targets::geometry(&mut self.arrays, s, f, at)?;
                let n = entries.len() as u32;
                self.heights.extend(entries);
                Value::Count(n)
            }
            _ => scalars::read(s, f, class, field, version)?,
        };
        Ok(Some(value))
    }

    fn checked(mut self, actors: &Actors) -> Self {
        let mut trails = BTreeMap::<u32, Vec<Position>>::new();
        let mut valid = |at: Position, field: Field| {
            if actors.consistent(at.source) {
                return true;
            }
            self.refused.push(Refusal {
                first: at,
                field,
                issue: Issue::Receiver,
            });
            false
        };
        self.readings.retain(|v| valid(v.at, v.field));
        self.trail_windows.retain_mut(|window| {
            if !actors.consistent(window.at.source) {
                return false;
            }
            if let Some(id) = window.at.source.object_net_guid {
                trails.entry(id).or_default().push(window.at);
            }
            window.resolve(actors, &self.channels);
            true
        });
        self.refs.retain_mut(|r| {
            if !valid(r.at, r.field) {
                return false;
            }
            r.resolve(actors, &self.channels, &trails);
            true
        });
        self.heights.retain_mut(|entry| {
            if !actors.consistent(entry.at.source) {
                return false;
            }
            entry.target = self
                .channels
                .get(&entry.reference)
                .and_then(|ch| Lifetime::read(actors, entry.reference, *ch))
                .filter(|life| {
                    life.includes(entry.at)
                        && classes::Agent::from_character_class(&life.path).is_some()
                });
            true
        });
        self
    }

    pub fn saved(self, actors: &Actors) -> super::Properties {
        let values = self.checked(actors);
        super::Properties {
            readings: values.readings,
            references: values.refs,
            trail_windows: values.trail_windows,
            levitations: values.heights,
            refused: values.refused,
        }
    }

    pub fn finish(self, actors: &Actors, history: &mut History) {
        let values = self.checked(actors);
        history.programs = values.programs.finish(actors, &values.channels);
        history.readings = values.readings;
        history.references = values.refs;
        history.trail_windows = values.trail_windows;
        history.levitations = values.heights;
        history.refused = values.refused;
        history.fold(actors, &values.channels);
    }
}
