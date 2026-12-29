//! Main-stream `ActiveGameplayEffects` item histories.
//!
//! Changes with the same actor, component and replication ID can be
//! repeated writes or refreshes. A key discontinuity, a conflicting
//! definition or a refused window interrupts the observed sequence. Only
//! a transmitted deletion supplies a deletion clock. Never infer a cast,
//! player credit or an expiration from the duration.
//!
//! ```no_run
//! use vrfkit::gameplay::effects::{self, End};
//! let (history, replay) = effects::read_path("match.vrf")?;
//! for item in history.lifetimes() {
//!     if let End::Deleted(at) = item.end {
//!         println!("{} deleted at row {}", item.definition_path, at.row_ordinal);
//!     }
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod component;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use super::RecordProvenance;
use crate::wire::{self, GameplayEffectSource, Route, RouteCounts, Value};
use crate::{ReadError, ReadOptions, ReplayEvent, ReplayRecords, ReplaySummary};
use component::Component;

/// One observed change or deletion. Ordinals count every main field
/// starting at zero, including unrelated rows and any raw fragments.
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

/// Why this sequence ends. Interruptions do not establish a removal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum End {
    Deleted(Position),
    /// Still open at the last observed main packet.
    StreamEnd,
    /// The next delta named a different base key.
    KeyGap(Position),
    /// A later change reused the ID with a different definition.
    DefinitionConflict(Position),
    /// An undecoded window, indexed in [`History::refusals`].
    RejectedWindow(usize),
}

/// One continuous run of updates to a replication ID on a single component.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Lifetime {
    pub actor_net_guid: u32,
    pub object_net_guid: u32,
    pub replication_id: i32,
    pub definition_net_guid: u32,
    /// Path in the first observed packet, checked against the final registry.
    pub definition_path: Arc<str>,
    pub first: Position,
    /// The last observed change. A deletion does not overwrite this.
    pub last: Position,
    pub observations: u64,
    /// Number of updates with a different start clock from the previous write.
    pub start_time_changes: u64,
    /// Server world clock, distinct from [`Position::time_ms`].
    pub last_start_server_world_time: f32,
    pub last_duration: f32,
    pub last_stack_count: i32,
    pub end: End,
}

/// Refused source range. Consult the original fields for its retained bits.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Refusal {
    pub fields: Range<u64>,
    pub source: RecordProvenance,
    pub error: wire::Error,
}

/// Main windows and item bookkeeping, including explicit zero counts.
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

/// One transmitted change, including repeated clocks and explicit context clears.
/// `lifetime` indexes this history's generations, independent of replication-ID reuse.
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

/// Checked main-stream observations. Checkpoint snapshots never change a history.
#[derive(Debug, Default, PartialEq)]
pub struct History {
    pub coverage: Coverage,
    lifetimes: Vec<Lifetime>,
    changes: Option<Vec<Change>>,
    refusals: Vec<Refusal>,
}

impl History {
    /// In order of first observation, then item order within the same row.
    #[must_use]
    pub fn lifetimes(&self) -> &[Lifetime] {
        &self.lifetimes
    }

    /// Every changed item in wire order if selected by [`Builder::with_changes`].
    #[must_use]
    pub fn changes(&self) -> Option<&[Change]> {
        self.changes.as_deref()
    }

    /// Last transmitted value of each uninterrupted generation on this
    /// recipient, strictly before a main field. Returns change indices and
    /// changes in reverse physical order. Deletion and interruption close
    /// a generation independently of its replicated duration.
    ///
    /// Returns `None` unless collected with [`Builder::with_changes`].
    pub fn latest_before(
        &self,
        recipient: u32,
        row: u64,
    ) -> Option<impl Iterator<Item = (usize, &Change)>> {
        let changes = self.changes()?;
        let end = changes.partition_point(|c| c.at.row_ordinal < row);
        let mut seen = std::collections::BTreeSet::new();
        Some(
            changes[..end]
                .iter()
                .enumerate()
                .rev()
                .filter(move |(_, c)| {
                    let life = &self.lifetimes[c.lifetime];
                    life.actor_net_guid == recipient
                        && seen.insert(c.lifetime)
                        && match life.end {
                            End::StreamEnd => true,
                            End::Deleted(at) | End::DefinitionConflict(at) | End::KeyGap(at) => {
                                at.row_ordinal >= row
                            }
                            End::RejectedWindow(i) => {
                                self.refusals.get(i).is_some_and(|r| r.fields.start >= row)
                            }
                        }
                }),
        )
    }

    /// All generations on this recipient, including interrupted histories.
    pub fn for_recipient(&self, actor: u32) -> impl Iterator<Item = (usize, &Lifetime)> {
        self.lifetimes
            .iter()
            .enumerate()
            .filter(move |(_, item)| item.actor_net_guid == actor)
    }

    /// Explicit deletion positions. A key gap, refusal or changed definition is censored.
    pub fn deletions(&self) -> impl Iterator<Item = (usize, Position)> + '_ {
        self.lifetimes
            .iter()
            .enumerate()
            .filter_map(|(i, item)| match item.end {
                End::Deleted(at) => Some((i, at)),
                _ => None,
            })
    }

    /// In physical field order. A single refusal can interrupt multiple IDs.
    #[must_use]
    pub fn refusals(&self) -> &[Refusal] {
        &self.refusals
    }
}

/// A broken input contract prevents a complete history. Individual wire
/// refusals instead appear in [`History::refusals`].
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

/// Collect all notifications from a single read. Select [`Self::WIRE_ROUTES`]
/// or a superset. A failed read invalidates all provisional results.
#[derive(Default)]
pub struct Builder {
    branch: Option<String>,
    order: crate::reader::RecordOrder,
    components: BTreeMap<(u32, u32), Component>,
    history: History,
    error: Option<Error>,
}

impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = &[Route::GameplayEffects];

    /// Retain per-write effect context and server clocks in addition to the lifetime fold.
    #[must_use]
    pub fn with_changes() -> Self {
        Self {
            history: History {
                changes: Some(Vec::new()),
                ..History::default()
            },
            ..Self::default()
        }
    }

    /// Pass unmodified reader events in file order, including metadata.
    ///
    /// # Errors
    ///
    /// An invalid callback poisons the builder.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        checked_observation!(
            self,
            match (&self.branch, event) {
                (None, ReplayEvent::Metadata(m)) => {
                    self.branch = Some(m.header.replay_version.branch.clone());
                    Ok(())
                }
                (Some(_), ReplayEvent::Records(batch)) => self.records(*batch),
                (Some(_), ReplayEvent::ContainerEvent(_) | ReplayEvent::Checkpoint(_)) => Ok(()),
                _ => Err(Error::Incomplete),
            }
        )
    }

    fn records(&mut self, batch: ReplayRecords<'_>) -> Result<(), Error> {
        if !batch.wire_routes.contains(Route::GameplayEffects) {
            return Err(Error::MissingWire);
        }
        let observations = batch.wire_values.ok_or(Error::MissingWire)?;
        let ordinal = self.order.record(batch).ok_or(Error::Incomplete)?;
        let mut end = 0;
        for obs in observations
            .iter()
            .filter(|v| v.route == Route::GameplayEffects)
        {
            if obs.fields.start < end {
                return Err(Error::Incomplete);
            }
            let rows = obs.source(batch.fields).ok_or(Error::Incomplete)?;
            end = obs.fields.end;
            let start = ordinal + obs.fields.start as u64;
            self.window(batch.schema, rows, start, &obs.value)?;
        }
        Ok(())
    }

    fn window(
        &mut self,
        schema: crate::PacketSchema<'_>,
        rows: &[crate::FieldRecord],
        start: u64,
        value: &Result<Value, wire::Error>,
    ) -> Result<(), Error> {
        let row = rows.first().ok_or(Error::Incomplete)?;
        self.history.coverage.wire.observe(rows, value);
        let actor = row.actor_net_guid;
        match value {
            Err(error) => {
                let index = self.history.refusals.len();
                self.history.refusals.push(Refusal {
                    fields: start..start + rows.len() as u64,
                    source: RecordProvenance::of(row),
                    error: error.clone(),
                });
                if let Some(mut component) = row
                    .object_net_guid
                    .and_then(|id| self.components.remove(&(actor, id)))
                {
                    component.interrupt(&mut self.history, End::RejectedWindow(index));
                }
            }
            Ok(Value::GameplayEffects { source, delta })
                if rows.len() == 1 && GameplayEffectSource::identify(row) == Some(*source) =>
            {
                let object = row.object_net_guid.ok_or(Error::Incomplete)?;
                let at = Position {
                    row_ordinal: start,
                    packet_id: row.packet_id,
                    channel_index: row.channel_index,
                    time_ms: row.time_ms,
                    source: *source,
                    array_replication_key: delta.header.array_replication_key,
                };
                self.components.entry((actor, object)).or_default().apply(
                    &mut self.history,
                    (actor, object),
                    at,
                    delta,
                    schema,
                )?;
            }
            _ => return Err(Error::Incomplete),
        }
        Ok(())
    }

    /// Complete with this read's successful summary. Totals detect dropped
    /// batches, but do not authenticate the file.
    ///
    /// # Errors
    ///
    /// Rejects missing callbacks, missing routes or conflicting definitions.
    pub fn finish(mut self, replay: &ReplaySummary) -> Result<History, Error> {
        super::check_clock(self.error, replay.non_finite_frame_times, Error::Clock)?;
        let counts = replay
            .wire_counts
            .as_ref()
            .filter(|c| c.routes.contains(Route::GameplayEffects))
            .ok_or(Error::MissingWire)?;
        if self.branch.as_ref() != Some(&replay.metadata.header.replay_version.branch)
            || !self
                .order
                .covers(replay.field_rows, replay.actor_rows, replay.packets)
            || &self.history.coverage.wire != counts.get(Route::GameplayEffects)
        {
            return Err(Error::Incomplete);
        }
        if !self.history.lifetimes.is_empty() && !super::ordered_registry(&replay.net_guids) {
            return Err(Error::Definition);
        }
        for item in &self.history.lifetimes {
            let index = replay
                .net_guids
                .binary_search_by_key(&item.definition_net_guid, |g| g.net_guid)
                .map_err(|_| Error::Definition)?;
            if replay.net_guids[index].path != item.definition_path {
                return Err(Error::Definition);
            }
        }
        self.history.coverage.open_at_stream_end =
            self.components.values().map(Component::open).sum();
        Ok(self.history)
    }
}

/// Collect a main-stream history, with movement counted only. Inspect the
/// summary for transport losses and the history for wire refusals.
///
/// # Errors
///
/// Reader failures and [`Builder`] errors are reported separately.
pub fn read_path(
    path: impl AsRef<std::path::Path>,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    let options = ReadOptions::default().with_wire_routes(Builder::WIRE_ROUTES);
    super::read_history(path, options, Builder::observe, Builder::finish)
}
