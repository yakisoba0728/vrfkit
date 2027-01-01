#![forbid(unsafe_code)]

//! Capture property values in source order and validate actor lifetimes
//! once the stream is complete. Snapshots omit timer and trap programs.
mod scalars;
use super::{Field, Issue, Properties, Reading, Refusal, Value, loops::CLOUD, programs, targets};
use crate::{
    abilities::lineage::Lifetime,
    actors::Actors,
    classes::Agent,
    counters::{Position, declared},
};
use std::collections::BTreeMap;
use vrf_decode::{StructArrayDecoder, wire::health};
use vrf_engine::ReplayRecords;
use vrf_records::{FieldRecord, PacketSchema};

pub(super) const SCREEN: &str = "/Game/Characters/Pandemic/S0/Ability_E/GameObject_Pandemic_E_SmokeScreenManager.GameObject_Pandemic_E_SmokeScreenManager_C";
pub(super) const GRENADE: &str = "/Game/Characters/Pandemic/S0/Ability_4/Projectile_Pandemic_4_SmokeGrenade.Projectile_Pandemic_4_SmokeGrenade_C";
pub(super) const SCREEN_ITEM: &str = "/Game/Characters/Pandemic/S0/Ability_E/Ability_Pandemic_E_SmokeScreen.Ability_Pandemic_E_SmokeScreen_C";
pub(super) const CLOUD_ITEM: &str = "/Game/Characters/Pandemic/S0/Ability_4/Ability_Pandemic_4_SmokeGrenade.Ability_Pandemic_4_SmokeGrenade_C";
const MACHINE: &str = "/Script/ShooterGame.EquippableStateMachineComponent";
const PRIMARY: &str = "EquippableStateMachine";

impl Field {
    fn select(actors: &Actors, schema: PacketSchema<'_>, row: &FieldRecord) -> Option<Self> {
        let group = row.group_path.as_ref();
        Some(match row.field_name.as_deref()? {
            "WallActivated" => Self::WallActivated,
            "IsActivated" if actors.class_at(row) == Some(SCREEN) => Self::IsActivated,
            "IsArmed" => Self::IsArmed,
            "IsBurrowed" => Self::IsBurrowed,
            "Deployed" => Self::Deployed,
            "CurrentFuel" => Self::CurrentFuel,
            "IsFuelDraining" => Self::IsFuelDraining,
            "ConcussLevel" => Self::ConcussLevel,
            "200" if scalars::smoke(group) => Self::SmokeState,
            "Owner" if matches!(group, SCREEN | CLOUD | GRENADE) => Self::Owner,
            "CurrentState"
                if matches!(actors.class_at(row), Some(SCREEN_ITEM | CLOUD_ITEM))
                    && schema.guid(row.object_net_guid?)?.0 == PRIMARY =>
            {
                Self::CurrentState
            }
            "BeginBuildingWall" if actors.class_at(row) == Some(SCREEN) => Self::BeginBuildingWall,
            "Multicast Destroy Smoke" => Self::DestroySmoke,
            "MulticastBeginDissipate" => Self::MulticastBeginDissipate,
            "BeginFadeOut" => Self::BeginFadeOut,
            "TrailManager" => Self::TrailManager,
            "Trails" => Self::Trails,
            "ProxyManager" => Self::ProxyManager,
            "Spawned Blast" => Self::SpawnedBlast,
            "Projectile" if matches!(group, targets::REDIRECT | targets::FLASH) => Self::Projectile,
            "PlayerLevitatePositions" => Self::PlayerLevitatePositions,
            "ProjectileThrown" => Self::ProjectileThrown,
            "ProjectileStopped" => Self::ProjectileStopped,
            _ => return None,
        })
    }
}
pub(super) fn owner(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    label: Option<&str>,
) -> Result<(), Issue> {
    let actor = row.actor_net_guid;
    match (label, row.object_net_guid) {
        (None, None) => Ok(()),
        (Some(name), Some(id))
            if id != 0
                && id % 2 == 0
                && id != actor
                && schema.guid(id) == Some((name, Some(actor))) =>
        {
            Ok(())
        }
        _ => Err(Issue::Owner),
    }
}
fn state(schema: PacketSchema<'_>, row: &FieldRecord) -> Result<Option<Value>, Issue> {
    owner(schema, row, Some(PRIMARY))?;
    if row.group_path.as_ref() != MACHINE
        || !declared(schema, row, 2, "CurrentState", 4_056_670_932)
    {
        return Err(Issue::Declaration);
    }
    let id = health::field_guid(row).map_err(|_| Issue::Window)?;
    if id == 0 {
        return Ok(None);
    }
    let (name, parent) = schema.guid(id).ok_or(Issue::Owner)?;
    if id % 2 != 0 || parent != Some(row.actor_net_guid) {
        return Err(Issue::Owner);
    }
    Ok(match name {
        "TimedState_DelayBeforeFuelDrain" => Some(Value::DelayBeforeFuelDrain),
        "DeactivateCooldown" => Some(Value::DeactivateCooldown),
        _ => None,
    })
}
#[derive(Default)]
pub(crate) struct Collector {
    saved_only: bool,
    pub(super) programs: programs::Collector,
    arrays: StructArrayDecoder,
    pub(super) channels: BTreeMap<u32, u32>,
    clocks: BTreeMap<(u32, Option<u32>), Position>,
    pub(super) values: Properties,
}
impl Collector {
    pub fn snapshot() -> Self {
        Self {
            saved_only: true,
            ..Self::default()
        }
    }
    pub fn observe(&mut self, actors: &Actors, batch: ReplayRecords<'_>, base: u64, version: &str) {
        for actor in batch
            .actors
            .iter()
            .filter(|a| a.event == "open" && a.actor_net_guid % 2 == 0)
        {
            self.channels
                .entry(actor.actor_net_guid)
                .or_insert(actor.channel_index);
        }
        for (i, row) in batch.fields.iter().enumerate() {
            let ordinal = base + i as u64;
            let Some(field) = Field::select(actors, batch.schema, row) else {
                if !self.saved_only {
                    self.programs
                        .observe(actors, batch.schema, row, ordinal, version);
                }
                continue;
            };
            let at = Position::new(row, ordinal);
            let result = actors
                .class_at(row)
                .ok_or(Issue::Receiver)
                .and_then(|class| self.property(batch.schema, row, at, class, field, version));
            match result {
                Ok(Some(value)) => self.values.readings.push(Reading { at, field, value }),
                Ok(None) => {}
                Err(issue) => self.values.refused.push(Refusal {
                    first: at,
                    field,
                    issue,
                }),
            }
        }
    }

    fn property(
        &mut self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        at: Position,
        class: &str,
        field: Field,
        version: &str,
    ) -> Result<Option<Value>, Issue> {
        let component = (row.actor_net_guid, row.object_net_guid);
        if self
            .clocks
            .get(&component)
            .is_some_and(|prev| !prev.precedes(at))
        {
            return Err(Issue::Clock);
        }
        self.clocks.insert(component, at);
        let value = match field {
            Field::CurrentState => return state(schema, row),
            Field::Owner => {
                owner(schema, row, None)?;
                if row.group_path.as_ref() != class
                    || !declared(schema, row, 11, "Owner", 1_022_089_157)
                {
                    return Err(Issue::Declaration);
                }
                Value::Owner(health::field_guid(row).map_err(|_| Issue::Window)?)
            }
            Field::TrailManager | Field::ProxyManager | Field::SpawnedBlast | Field::Projectile => {
                self.values.references.push(targets::Reference::read(
                    schema, row, at, class, field, version,
                )?);
                return Ok(None);
            }
            Field::Trails => {
                let window = targets::trails(&mut self.arrays, schema, row, at, class)?;
                let size = window.size;
                self.values.trail_windows.push(window);
                Value::Count(size)
            }
            Field::PlayerLevitatePositions => {
                if !targets::paprika(version)
                    || class != targets::ZONE
                    || row.group_path.as_ref() != class
                {
                    return Err(Issue::Receiver);
                }
                owner(schema, row, None)?;
                let values = targets::geometry(&mut self.arrays, schema, row, at)?;
                let count = values.len() as u32;
                self.values.levitations.extend(values);
                Value::Count(count)
            }
            _ => scalars::read(schema, row, class, field, version)?,
        };
        Ok(Some(value))
    }

    pub(super) fn checked(mut self, actors: &Actors) -> Self {
        let h = &mut self.values;
        let mut trails = BTreeMap::<u32, Vec<Position>>::new();
        let mut accept = |at: Position, field: Field| {
            let valid = actors.consistent(at.source);
            if !valid {
                h.refused.push(Refusal {
                    first: at,
                    field,
                    issue: Issue::Receiver,
                });
            }
            valid
        };
        h.readings.retain(|r| accept(r.at, r.field));
        h.trail_windows.retain_mut(|v| {
            if !actors.consistent(v.at.source) {
                return false;
            }
            if let Some(id) = v.at.source.object_net_guid {
                trails.entry(id).or_default().push(v.at);
            }
            v.resolve(actors, &self.channels);
            true
        });
        h.references.retain_mut(|r| {
            if !accept(r.at, r.field) {
                return false;
            }
            r.resolve(actors, &self.channels, &trails);
            true
        });
        h.levitations.retain_mut(|v| {
            if !actors.consistent(v.at.source) {
                return false;
            }
            v.target = self
                .channels
                .get(&v.reference)
                .and_then(|&ch| Lifetime::read(actors, v.reference, ch))
                .filter(|life| {
                    life.includes(v.at) && Agent::from_character_class(&life.path).is_some()
                });
            true
        });
        self
    }
    pub fn saved(self, actors: &Actors) -> Properties {
        self.checked(actors).values
    }
}
