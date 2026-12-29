//! BlindManager histories from sparse ActiveBlinds writes. A blind can
//! change slots. Only an update that removes its ID establishes an end.
//! The movement clock and initial duration never supply replay timestamps.
//!
//! ```no_run
//! use vrfkit::gameplay::blinds;
//! let (h, _) = blinds::read_path("match.vrf")?;
//! for blind in h.active_at(60_000) {
//!     println!("{} {:?}", blind.values.blind_id, blind.causing_class);
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod snapshot;
mod state;
#[cfg(test)]
pub(crate) mod tests;

pub use super::counters::Position;
pub use snapshot::{Comparison, Snapshot, SnapshotBuilder, read_checkpoint};

use super::{
    classes::{self, Class},
    counters::{Origin, Stream, declared},
};
use crate::{
    FieldRecord, PacketSchema, ReadError, ReadOptions, ReplayEvent, ReplayRecords, ReplaySummary,
    wire::{self, EffectSource, Route, RouteCounts, Value},
};
use state::Component;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error("unmeasured blind branch")]
    Unsupported,
    #[error("ActiveBlinds route was not enabled")]
    MissingWire,
    #[error("incomplete or inconsistent blind observations")]
    Incomplete,
    #[error("unverified BlindManager source or payload")]
    Source,
    #[error("incomplete or conflicting blind slot history")]
    Baseline,
    #[error("invalid or unmatched LongestActiveBlindDuration")]
    Duration,
}

/// All nine members after applying a slot's writes. The causer can be
/// explicitly cleared. Checkpoints have their own actor namespace.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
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

/// Position in one updated array, including positions with no new writes.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Slot {
    /// Index in the same population's lifetime list.
    pub lifetime: usize,
    /// Absent for a newly observed ID.
    pub previous_index: Option<u8>,
    pub values: Values,
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Update {
    pub position: Position,
    /// Current order, including a transmitted empty list.
    pub slots: Vec<Slot>,
    /// The adjacent field, only when present and equal to the maximum
    /// initial duration in this update (zero for an empty list).
    pub reported_longest: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Lifetime {
    /// Original values, before any later causer clear.
    pub values: Values,
    /// Exact class of the original causer when available. This link
    /// identifies neither the casting player nor a cast.
    pub causing_class: Option<&'static Class>,
    pub first: Position,
    pub first_index: u8,
    /// Previous lifetime supplying unchanged members at a one-slot handoff.
    pub inherited_from: Option<usize>,
    pub last: Position,
    pub last_index: u8,
    pub moves: u64,
    /// First update changing a nonzero causer to zero, even on a slot move.
    pub causer_clear: Option<Position>,
    /// First subsequent array without this ID. Absent at an open boundary.
    pub end: Option<Position>,
}

impl Lifetime {
    /// Values after one physical field. A later removal in the same millisecond
    /// cannot erase the earlier observation at this cutoff.
    #[must_use]
    pub fn values_at_row(&self, ordinal: u64) -> Option<Values> {
        if self.first.field_row_ordinal > ordinal
            || self.end.is_some_and(|p| p.field_row_ordinal <= ordinal)
        {
            return None;
        }
        let mut values = self.values;
        if self
            .causer_clear
            .is_some_and(|p| p.field_row_ordinal <= ordinal)
        {
            values.causing_actor_net_guid = 0;
        }
        Some(values)
    }

    /// Current values through the last update at this millisecond. A removal
    /// at the cutoff leaves no active value.
    #[must_use]
    pub fn values_at(&self, time_ms: u32) -> Option<Values> {
        if self.first.source.time_ms > time_ms
            || self.end.is_some_and(|p| p.source.time_ms <= time_ms)
        {
            return None;
        }
        let mut values = self.values;
        if self
            .causer_clear
            .is_some_and(|p| p.source.time_ms <= time_ms)
        {
            values.causing_actor_net_guid = 0;
        }
        Some(values)
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct History {
    updates: Vec<Update>,
    lifetimes: Vec<Lifetime>,
}

impl History {
    /// In physical order, including every empty array.
    #[must_use]
    pub fn updates(&self) -> &[Update] {
        &self.updates
    }

    /// First observation order, then slot order in the same update.
    #[must_use]
    pub fn lifetimes(&self) -> &[Lifetime] {
        &self.lifetimes
    }

    /// Removals only, in lifetime order. Moves and causer clears have no end effect.
    pub fn departures(&self) -> impl Iterator<Item = (usize, Position)> + '_ {
        self.lifetimes
            .iter()
            .enumerate()
            .filter_map(|(i, l)| Some((i, l.end?)))
    }

    pub fn for_recipient(&self, actor: u32) -> impl Iterator<Item = (usize, &Lifetime)> {
        self.lifetimes
            .iter()
            .enumerate()
            .filter(move |(_, l)| l.first.source.actor_net_guid == actor)
    }

    /// Observed intervals are half-open at removal. An open interval has
    /// no known end, even beyond the last observation in the recording.
    pub fn active_at(&self, time_ms: u32) -> impl Iterator<Item = &Lifetime> {
        self.lifetimes
            .iter()
            .filter(move |e| e.values_at(time_ms).is_some())
    }
}

#[derive(Default)]
struct Population {
    stream: Stream,
    counts: RouteCounts,
    components: BTreeMap<u32, Component>,
    history: History,
    refreshes: Vec<usize>,
}

const PATH: &str = "/Script/ShooterGame.BlindManagerComponent";
const LONGEST: &str = "LongestActiveBlindDuration";

impl Population {
    fn records(&mut self, batch: ReplayRecords<'_>, checkpoint: bool) -> Result<(), Error> {
        if !batch.wire_routes.contains(Route::ActiveBlinds) {
            return Err(Error::MissingWire);
        }
        let start = self.stream.record(batch).ok_or(Error::Incomplete)?;
        let mut observations = batch
            .wire_values
            .ok_or(Error::MissingWire)?
            .iter()
            .filter(|o| o.route == Route::ActiveBlinds);
        for (i, row) in batch.fields.iter().enumerate() {
            let position = Position::new(row, start + i as u64);
            match row.field_name.as_deref() {
                Some(LONGEST) => self.longest(batch.schema, row, position)?,
                Some("ActiveBlinds") => {
                    let obs = observations.next().ok_or(Error::Incomplete)?;
                    if obs.fields != (i..i + 1) {
                        return Err(Error::Incomplete);
                    }
                    let Ok(Value::ActiveBlinds(delta)) = &obs.value else {
                        return Err(Error::Source);
                    };
                    self.counts.observe(std::slice::from_ref(row), &obs.value);
                    let id = row.object_net_guid.ok_or(Error::Source)?;
                    if row.group_path.as_ref() != PATH
                        || !declared(batch.schema, row, 2, "ActiveBlinds", 3_853_965_310)
                        || batch.schema.guid(id)
                            != Some(("BlindManagerComponent", Some(row.actor_net_guid)))
                        || self.stream.actors.class_at(row).is_none()
                    {
                        return Err(Error::Source);
                    }
                    let update = self.history.updates.len();
                    if let Some(config) = self.components.entry(id).or_default().apply(
                        &mut self.history,
                        position,
                        delta,
                        checkpoint,
                    )? {
                        if self.stream.branch.as_deref() != Some("++Ares-Core+release-13.11")
                            || batch.schema.guid(config).map(|g| g.0)
                                != Some("BlindConfig_Guide_E_Flash_C")
                        {
                            return Err(Error::Baseline);
                        }
                        self.refreshes.push(update);
                    }
                }
                _ => {}
            }
        }
        if observations.next().is_some() {
            return Err(Error::Incomplete);
        }
        Ok(())
    }

    fn longest(
        &mut self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        at: Position,
    ) -> Result<(), Error> {
        let update = self.history.updates.last_mut().ok_or(Error::Duration)?;
        let expected = update
            .slots
            .iter()
            .map(|s| s.values.initial_duration)
            .fold(0., f32::max);
        if update.position.field_row_ordinal + 1 != at.field_row_ordinal
            || update.position.source != at.source
            || row.group_path.as_ref() != PATH
            || !declared(schema, row, 13, LONGEST, 3_668_710_569)
            || row.bit_count != 32
            || row.raw_bits.as_deref() != Some(expected.to_le_bytes().as_slice())
            || row.value_f64() != Some(f64::from(expected))
        {
            return Err(Error::Duration);
        }
        update.reported_longest = Some(expected);
        Ok(())
    }

    fn finish(mut self, counts: Option<&wire::Counts>) -> Result<History, Error> {
        let counts = counts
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
        for entry in &mut self.history.lifetimes {
            entry.causing_class = actors
                .get(entry.values.causing_actor_net_guid)
                .filter(|a| a.active(entry.first.source))
                .and_then(|a| classes::lookup(&a.class));
        }
        for i in self.refreshes {
            let update = &self.history.updates[i];
            let entry = &self.history.lifetimes[update.slots[0].lifetime];
            let Some(prior) = entry.inherited_from else {
                return Err(Error::Baseline);
            };
            let class = entry
                .causing_class
                .filter(|c| c.category == classes::Category::Effect);
            if class.is_none()
                || class != self.history.lifetimes[prior].causing_class
                || class.and_then(|c| c.ability)
                    != Some(classes::Ability {
                        agent: classes::Agent::Guide,
                        slot: classes::Slot::Ability2,
                    })
            {
                return Err(Error::Baseline);
            }
            if update.reported_longest != Some(entry.values.initial_duration) {
                return Err(Error::Duration);
            }
        }
        Ok(self.history)
    }
}

/// Main-stream observations only. Feed every event, then finish with the
/// successful summary from the same read.
#[derive(Default)]
pub struct Builder {
    population: Population,
    error: Option<Error>,
}

impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = &[Route::ActiveBlinds];

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        checked_observation!(self, self.add(event))
    }

    fn add(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        match (&self.population.stream.branch, event) {
            (None, ReplayEvent::Metadata(metadata)) => {
                let branch = &metadata.header.replay_version.branch;
                vrf_decode::measured_version(branch).ok_or(Error::Unsupported)?;
                self.population.stream.branch = Some(branch.clone());
                Ok(())
            }
            (Some(_), ReplayEvent::Records(batch)) => self.population.records(*batch, false),
            (Some(_), ReplayEvent::ContainerEvent(_) | ReplayEvent::Checkpoint(_)) => Ok(()),
            _ => Err(Error::Incomplete),
        }
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        super::check_clock(self.error, replay.non_finite_frame_times, Error::Clock)?;
        if !self.population.stream.complete(replay, Origin::FirstWrite) {
            return Err(Error::Incomplete);
        }
        self.population.finish(replay.wire_counts.as_ref())
    }
}

fn options() -> ReadOptions {
    ReadOptions::default()
        .with_movement_rows(false)
        .with_wire_routes(Builder::WIRE_ROUTES)
}

pub fn read_path(
    path: impl AsRef<std::path::Path>,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    super::read_history(path, options(), Builder::observe, Builder::finish)
}
