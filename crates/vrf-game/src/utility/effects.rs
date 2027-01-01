#![forbid(unsafe_code)]

//! Fast-array gameplay effects. Each component owns its replication key
//! and item set. A missing window interrupts only that component's history.
mod component;
use crate::{RecordProvenance, projection};
use component::Component;
use std::{collections::BTreeSet, ops::Range, sync::Arc};
use vrf_decode::{
    Route, Routes, Value,
    wire::{self, GameplayEffectSource, RouteCounts},
};
use vrf_engine::{RecordOrder, ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::FxHashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Position {
    pub row_ordinal: u64,
    pub packet_id: u32,
    pub channel_index: u32,
    pub time_ms: u32,
    pub source: GameplayEffectSource,
    pub array_replication_key: i32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum End {
    Deleted(Position),
    StreamEnd,
    KeyGap(Position),
    DefinitionConflict(Position),
    RejectedWindow(usize),
}
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Lifetime {
    pub actor_net_guid: u32,
    pub object_net_guid: u32,
    pub replication_id: i32,
    pub definition_net_guid: u32,
    pub definition_path: Arc<str>,
    pub first: Position,
    pub last: Position,
    pub observations: u64,
    pub start_time_changes: u64,
    pub last_start_server_world_time: f32,
    pub last_duration: f32,
    pub last_stack_count: i32,
    pub end: End,
}
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Refusal {
    pub fields: Range<u64>,
    pub source: RecordProvenance,
    pub error: wire::Error,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Coverage {
    pub wire: RouteCounts,
    pub changed_items: u64,
    pub deleted_items: u64,
    pub modified_attributes: u64,
    pub evaluated_magnitudes: u64,
    pub key_gaps: u64,
    pub definition_conflicts: u64,
    pub orphan_deletions: u64,
    pub first_observations: u64,
    pub repeated_updates: u64,
    pub start_time_changes: u64,
    pub deleted_histories: u64,
    pub interrupted_histories: u64,
    pub open_at_stream_end: u64,
}
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Change {
    pub lifetime: usize,
    pub at: Position,
    pub context: wire::EffectContext,
    pub start_server_world_time: f32,
    pub duration: f32,
    pub period: f32,
    pub stack_count: i32,
}
#[derive(Debug, Default, PartialEq)]
pub struct History {
    pub coverage: Coverage,
    lifetimes: Vec<Lifetime>,
    changes: Option<Vec<Change>>,
    refusals: Vec<Refusal>,
}
impl History {
    pub fn lifetimes(&self) -> &[Lifetime] {
        &self.lifetimes
    }
    pub fn changes(&self) -> Option<&[Change]> {
        self.changes.as_deref()
    }
    pub fn refusals(&self) -> &[Refusal] {
        &self.refusals
    }
    pub fn latest_before(
        &self,
        recipient: u32,
        row: u64,
    ) -> Option<impl Iterator<Item = (usize, &Change)>> {
        let changes = self.changes()?;
        let n = changes.partition_point(|c| c.at.row_ordinal < row);
        let mut seen = BTreeSet::new();
        Some(changes[..n].iter().enumerate().rev().filter(move |(_, c)| {
            let life = &self.lifetimes[c.lifetime];
            if life.actor_net_guid != recipient || !seen.insert(c.lifetime) {
                return false;
            }
            match life.end {
                End::StreamEnd => true,
                End::RejectedWindow(i) => {
                    self.refusals.get(i).is_some_and(|r| r.fields.start >= row)
                }
                End::KeyGap(p) | End::DefinitionConflict(p) | End::Deleted(p) => {
                    p.row_ordinal >= row
                }
            }
        }))
    }
    pub fn for_recipient(&self, actor: u32) -> impl Iterator<Item = (usize, &Lifetime)> {
        self.lifetimes
            .iter()
            .enumerate()
            .filter(move |(_, item)| item.actor_net_guid == actor)
    }
    pub fn deletions(&self) -> impl Iterator<Item = (usize, Position)> + '_ {
        self.lifetimes.iter().enumerate().filter_map(|(i, life)| {
            let End::Deleted(p) = life.end else {
                return None;
            };
            Some((i, p))
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error("gameplay effect observations were not enabled")]
    MissingWire,
    #[error("incomplete or inconsistent gameplay effect callbacks")]
    Incomplete,
    #[error("missing or conflicting gameplay effect definition path")]
    Definition,
}

#[derive(Default)]
pub struct Builder {
    branch: Option<String>,
    order: RecordOrder,
    components: FxHashMap<(u32, u32), Component>,
    paths: FxHashMap<u32, Arc<str>>,
    history: History,
    error: Option<Error>,
}

history!(Routes::only(Builder::WIRE_ROUTES));
impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = &[Route::GameplayEffects];
    pub fn with_changes() -> Self {
        let mut builder = Self::default();
        builder.history.changes = Some(Vec::new());
        builder
    }
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            projection::enter(&mut self.branch, event, Error::Incomplete)?;
            if let ReplayEvent::Records(rows) = event {
                self.packet(*rows)?
            }
            Ok(())
        })
    }
    fn packet(&mut self, batch: ReplayRecords<'_>) -> Result<(), Error> {
        if !batch.wire_routes.contains(Route::GameplayEffects) {
            return Err(Error::MissingWire);
        }
        let observations = batch.wire_values.ok_or(Error::MissingWire)?;
        let first = self.order.record(batch).ok_or(Error::Incomplete)?;
        let mut next = 0;
        for obs in observations {
            if obs.route != Route::GameplayEffects {
                continue;
            }
            if obs.fields.start < next {
                return Err(Error::Incomplete);
            }
            next = obs.fields.end;
            let rows = obs.source(batch.fields).ok_or(Error::Incomplete)?;
            let row = rows.first().ok_or(Error::Incomplete)?;
            let ordinal = first + obs.fields.start as u64;
            let owner = row.object_net_guid.map(|obj| (row.actor_net_guid, obj));
            self.history.coverage.wire.observe(rows, &obs.value);
            match &obs.value {
                Err(error) => {
                    let id = self.history.refusals.len();
                    self.history.refusals.push(Refusal {
                        fields: ordinal..ordinal + rows.len() as u64,
                        source: RecordProvenance::of(row),
                        error: error.clone(),
                    });
                    if let Some(mut state) = owner.and_then(|k| self.components.remove(&k)) {
                        state.interrupt(&mut self.history, End::RejectedWindow(id));
                    }
                }
                Ok(Value::GameplayEffects { source, delta }) => {
                    let name = row.field_name.as_deref().ok_or(Error::Incomplete)?;
                    if rows.len() != 1
                        || GameplayEffectSource::identify(&row.group_path, name) != Some(*source)
                    {
                        return Err(Error::Incomplete);
                    }
                    let at = Position {
                        row_ordinal: ordinal,
                        packet_id: row.packet_id,
                        time_ms: row.time_ms,
                        channel_index: row.channel_index,
                        source: *source,
                        array_replication_key: delta.header.array_replication_key,
                    };
                    self.apply(owner.ok_or(Error::Incomplete)?, at, delta, batch.schema)?;
                }
                _ => return Err(Error::Incomplete),
            }
        }
        Ok(())
    }

    pub fn finish(mut self, replay: &ReplaySummary) -> Result<History, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        let wire = replay
            .wire_counts
            .as_ref()
            .filter(|c| c.routes.contains(Route::GameplayEffects))
            .ok_or(Error::MissingWire)?;
        if self.branch.as_deref() != Some(projection::branch(replay))
            || !self
                .order
                .covers(replay.field_rows, replay.actor_rows, replay.packets)
            || wire.get(Route::GameplayEffects) != &self.history.coverage.wire
        {
            return Err(Error::Incomplete);
        }
        let registry = &replay.net_guids;
        if !self.history.lifetimes.is_empty() && !projection::ordered_registry(registry) {
            return Err(Error::Definition);
        }
        for item in &self.history.lifetimes {
            let i = registry
                .binary_search_by_key(&item.definition_net_guid, |v| v.net_guid)
                .map_err(|_| Error::Definition)?;
            if registry[i].path != item.definition_path {
                return Err(Error::Definition);
            }
        }
        self.history.coverage.open_at_stream_end =
            self.components.values().map(Component::open).sum();
        Ok(self.history)
    }
}
