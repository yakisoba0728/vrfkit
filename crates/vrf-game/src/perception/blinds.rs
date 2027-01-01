#![forbid(unsafe_code)]

//! BlindManager writes, active slot lifetimes and independent checkpoint
//! comparisons. Reported duration is evidence only when adjacent and exact.
mod slots;
mod snapshot;
pub use crate::counters::Position;
use crate::{
    classes::{self, Class},
    counters::{Origin, Stream, declared},
    projection,
};
use slots::Component;
pub use snapshot::{Comparison, Snapshot, SnapshotBuilder, read_checkpoint};
use vrf_decode::{
    Route, Routes, Value,
    wire::{Counts, EffectSource, RouteCounts},
};
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::{FieldRecord, FxHashMap, PacketSchema};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error("unknown blind layout")]
    Unsupported,
    #[error("ActiveBlinds is not selected")]
    MissingWire,
    #[error("inconsistent blind write coverage")]
    Incomplete,
    #[error("invalid BlindManager source or payload")]
    Source,
    #[error("conflicting blind slots or missing baseline")]
    Baseline,
    #[error("inconsistent LongestActiveBlindDuration")]
    Duration,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Values {
    pub blind_id: u32,
    pub source_id: EffectSource,
    pub effect_id: i64,
    pub local: bool,
    pub transient: bool,
    pub initial_duration: f32,
    pub start_net_movement_time: f32,
    pub blind_config_net_guid: u32,
    pub causing_actor_net_guid: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Slot {
    pub lifetime: usize,
    pub previous_index: Option<u8>,
    pub values: Values,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    pub position: Position,
    pub slots: Vec<Slot>,
    pub reported_longest: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lifetime {
    pub values: Values,
    pub causing_class: Option<&'static Class>,
    pub first: Position,
    pub first_index: u8,
    pub inherited_from: Option<usize>,
    pub last: Position,
    pub last_index: u8,
    pub moves: u64,
    pub causer_clear: Option<Position>,
    pub end: Option<Position>,
}

impl Lifetime {
    fn at(&self, passed: impl Fn(Position) -> bool) -> Option<Values> {
        if !passed(self.first) || self.end.is_some_and(&passed) {
            return None;
        }
        let mut current = self.values;
        if self.causer_clear.is_some_and(passed) {
            current.causing_actor_net_guid = 0;
        }
        Some(current)
    }

    pub fn values_at_row(&self, ordinal: u64) -> Option<Values> {
        self.at(|p| p.field_row_ordinal <= ordinal)
    }
    pub fn values_at(&self, time_ms: u32) -> Option<Values> {
        self.at(|p| p.source.time_ms <= time_ms)
    }
}

#[derive(Default, Debug, PartialEq)]
pub struct History {
    updates: Vec<Update>,
    lifetimes: Vec<Lifetime>,
}

impl History {
    pub fn updates(&self) -> &[Update] {
        &self.updates
    }
    pub fn lifetimes(&self) -> &[Lifetime] {
        &self.lifetimes
    }
    pub fn departures(&self) -> impl Iterator<Item = (usize, Position)> + '_ {
        self.lifetimes
            .iter()
            .enumerate()
            .filter_map(|(i, life)| Some((i, life.end?)))
    }
    pub fn for_recipient(&self, actor: u32) -> impl Iterator<Item = (usize, &Lifetime)> {
        self.lifetimes
            .iter()
            .enumerate()
            .filter(move |(_, l)| l.first.source.actor_net_guid == actor)
    }
    pub fn active_at(&self, time_ms: u32) -> impl Iterator<Item = &Lifetime> {
        self.lifetimes
            .iter()
            .filter(move |l| l.values_at(time_ms).is_some())
    }
}

#[derive(Default)]
struct Population {
    stream: Stream,
    counts: RouteCounts,
    components: FxHashMap<u32, Component>,
    history: History,
    refreshes: Vec<(usize, classes::Agent)>,
}

const PATH: &str = "/Script/ShooterGame.BlindManagerComponent";
const LONGEST: &str = "LongestActiveBlindDuration";
const ACTIVE: &str = "ActiveBlinds";

impl Population {
    fn packet(&mut self, rows: ReplayRecords<'_>, checkpoint: bool) -> Result<(), Error> {
        if !rows.wire_routes.contains(Route::ActiveBlinds) {
            return Err(Error::MissingWire);
        }
        let first = self.stream.record(rows).ok_or(Error::Incomplete)?;
        let mut changes = rows
            .wire_values
            .ok_or(Error::MissingWire)?
            .iter()
            .filter(|o| o.route == Route::ActiveBlinds);
        for (i, field) in rows.fields.iter().enumerate() {
            match field.field_name.as_deref() {
                Some(LONGEST) => {
                    self.duration(rows.schema, field, Position::new(field, first + i as u64))?
                }
                Some(ACTIVE) => {
                    let obs = changes
                        .next()
                        .filter(|o| o.fields == (i..i + 1))
                        .ok_or(Error::Incomplete)?;
                    let Ok(Value::ActiveBlinds(delta)) = &obs.value else {
                        return Err(Error::Source);
                    };
                    self.counts.observe(std::slice::from_ref(field), &obs.value);
                    let id = field.object_net_guid.ok_or(Error::Source)?;
                    if field.group_path.as_ref() != PATH
                        || !declared(rows.schema, field, 2, ACTIVE, 3_853_965_310)
                        || rows.schema.guid(id)
                            != Some(("BlindManagerComponent", Some(field.actor_net_guid)))
                        || self.stream.actors.class_at(field).is_none()
                    {
                        return Err(Error::Source);
                    }
                    let position = Position::new(field, first + i as u64);
                    let component = self.components.entry(id).or_default();
                    let update = self.history.updates.len();
                    if let Some(config) =
                        component.apply(&mut self.history, position, delta, checkpoint)?
                    {
                        if self.stream.branch.as_deref() != Some("++Ares-Core+release-13.11") {
                            return Err(Error::Baseline);
                        }
                        let agent = match rows.schema.guid(config).map(|item| item.0) {
                            Some("BlindConfig_Guide_E_Flash_C") => classes::Agent::Guide,
                            Some("BlindConfig_Phoenix_E_Flash_C") => classes::Agent::Phoenix,
                            Some("BlindConfig_Stealth_Q_Flash_C") => classes::Agent::Stealth,
                            _ => return Err(Error::Baseline),
                        };
                        self.refreshes.push((update, agent));
                    }
                }
                _ => {}
            }
        }
        if changes.next().is_some() {
            return Err(Error::Incomplete);
        }
        Ok(())
    }

    fn duration(
        &mut self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        at: Position,
    ) -> Result<(), Error> {
        let prev = self.history.updates.last_mut().ok_or(Error::Duration)?;
        let value = prev
            .slots
            .iter()
            .map(|s| s.values.initial_duration)
            .fold(0.0, f32::max);
        if prev.position.field_row_ordinal + 1 != at.field_row_ordinal
            || prev.position.source != at.source
            || row.group_path.as_ref() != PATH
            || !declared(schema, row, 13, LONGEST, 3_668_710_569)
            || row.bit_count != 32
            || row.raw_bits.as_deref() != Some(&value.to_le_bytes())
            || row.value_f64() != Some(f64::from(value))
        {
            return Err(Error::Duration);
        }
        prev.reported_longest = Some(value);
        Ok(())
    }

    fn finish(mut self, wire: Option<&Counts>) -> Result<History, Error> {
        let counts = wire
            .filter(|c| c.routes.contains(Route::ActiveBlinds))
            .ok_or(Error::MissingWire)?;
        if counts.get(Route::ActiveBlinds) != &self.counts {
            return Err(Error::Incomplete);
        }
        let actors = self.stream.actors;
        if self
            .history
            .updates
            .iter()
            .any(|u| !actors.consistent(u.position.source))
        {
            return Err(Error::Source);
        }
        for life in &mut self.history.lifetimes {
            life.causing_class = actors
                .get(life.values.causing_actor_net_guid)
                .filter(|a| a.active(life.first.source))
                .and_then(|a| classes::lookup(&a.class));
        }
        for (i, agent) in self.refreshes {
            let update = &self.history.updates[i];
            let life = &self.history.lifetimes[update.slots[0].lifetime];
            let prior = &self.history.lifetimes[life.inherited_from.ok_or(Error::Baseline)?];
            let same_source =
                life.values.causing_actor_net_guid == prior.values.causing_actor_net_guid;
            let (category, slot) = match agent {
                classes::Agent::Guide if same_source => {
                    (classes::Category::Effect, classes::Slot::Ability2)
                }
                classes::Agent::Phoenix => (classes::Category::Projectile, classes::Slot::Ability2),
                classes::Agent::Stealth if same_source => {
                    (classes::Category::Projectile, classes::Slot::Ability1)
                }
                _ => return Err(Error::Baseline),
            };
            let expected = classes::Ability { agent, slot };
            for entry in [prior, life] {
                let class = entry.causing_class.ok_or(Error::Baseline)?;
                if class.category != category || class.ability != Some(expected) {
                    return Err(Error::Baseline);
                }
            }
            if same_source && update.reported_longest != Some(life.values.initial_duration) {
                return Err(Error::Duration);
            }
        }
        Ok(self.history)
    }
}

#[derive(Default)]
pub struct Builder {
    population: Population,
    error: Option<Error>,
}
history!(Routes::only(Builder::WIRE_ROUTES));
impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = &[Route::ActiveBlinds];
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            if let Some(branch) =
                projection::enter(&mut self.population.stream.branch, event, Error::Incomplete)?
            {
                vrf_decode::measured_version(branch).ok_or(Error::Unsupported)?;
            }
            if let ReplayEvent::Records(rows) = event {
                self.population.packet(*rows, false)?;
            }
            Ok(())
        })
    }
    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        if !self.population.stream.complete(replay, Origin::FirstWrite) {
            return Err(Error::Incomplete);
        }
        self.population.finish(replay.wire_counts.as_ref())
    }
}
