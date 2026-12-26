//! Compare gameplay effect contexts with independently observed cast
//! locations, actor spawns, rounds, owners and inventory. This retrospective
//! comparison neither assigns player credit nor infers the context word.
//!
//! ```no_run
//! use vrfkit::gameplay::abilities::contexts::{self, View};
//! let (history, _) = contexts::read_path("match.vrf")?;
//! for group in history.groups() {
//!     if let Ok(link) = group.result(View::All) {
//!         println!("cast {}, {} matching positions, observed earlier {}",
//!             link.cast, group.candidates(View::All).count(), link.observed_before());
//!     }
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod compare;

use super::{RecordProvenance, Slot, health};
use crate::gameplay::effects;
use crate::wire::{Route, Value};
use crate::{ReadError, ReadOptions, ReplayEvent, ReplayReader, ReplayRecords, ReplaySummary};
use std::{collections::BTreeMap, sync::Arc};
use vrf_decode::gameplay_effects::EffectContext;

/// The original four context values. All three actor references must be
/// distinct, dynamic and nonzero. An absent word differs from a written zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub struct Key {
    pub source_net_guid: u32,
    pub causer_net_guid: u32,
    pub associated_net_guid: u32,
    pub extra_word: Option<u32>,
}

impl Key {
    fn from_context(context: EffectContext) -> Option<Self> {
        let source = context.source_net_guid?;
        let causer = context.causer_net_guid?;
        let item = context.associated_net_guid?;
        if source == causer
            || source == item
            || causer == item
            || [source, causer, item].iter().any(|n| *n == 0 || n & 1 != 0)
        {
            return None;
        }
        Some(Self {
            source_net_guid: source,
            causer_net_guid: causer,
            associated_net_guid: item,
            extra_word: context.extra_word,
        })
    }
}

/// An individual change. The field actor and object are the receiving
/// actor and component. The replication ID belongs to that component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub row_ordinal: u64,
    pub source: RecordProvenance,
    pub replication_id: i32,
    pub definition_net_guid: u32,
}

/// The causer's first opening, including a missing or partial spawn point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Opening {
    pub actor_row_ordinal: u64,
    pub time_ms: u32,
    pub packet_id: u32,
    pub position: [Option<f32>; 3],
}

/// Choose which observations can support or contradict a comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// The last frame of each observed cast and its last location writes.
    Final,
    /// All observations, including subsequently overwritten or removed positions.
    All,
}

/// A matching field row and the first frame reporting it at this cast and
/// index. Sparse updates can carry a row written before the cast was seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observation {
    pub frame: usize,
    pub row_ordinal: u64,
}

/// A position with the same quantized coordinates as the spawn. Indices
/// select [`super::History::casts`] and [`super::Values::locations`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Candidate {
    pub cast: usize,
    pub location: usize,
    pub first_cast_ms: u32,
    /// True when the last frame of this cast still reports a match here.
    pub retained: bool,
    /// Matching writes in frame order. Explicit rewrites are preserved.
    /// Frames carrying the same write are coalesced, even in [`View::Final`].
    pub observations: Vec<Observation>,
}

/// A single cast supported by every matching position. Inspect the entire
/// [`Group::candidates`] list for multiple positions within that cast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Link {
    pub cast: usize,
    pub owner_row_ordinal: u64,
    pub inventory: Slot,
    /// The causer was active by packet as well as time at every update.
    pub active_by_packet: bool,
    /// The first cast observation precedes the first context change.
    pub cast_preceding: bool,
    /// At least one matching position in this view was already observed
    /// for this cast by the first context change.
    pub location_preceding: bool,
}

impl Link {
    /// Check the preceding observations and causer packet interval.
    /// A previously observed position can have changed since then. Even
    /// a positive result uses the full replay to check for competing casts.
    #[must_use]
    pub fn observed_before(&self) -> bool {
        self.active_by_packet && self.cast_preceding && self.location_preceding
    }
}

/// First unsuccessful test. No nearest-point or context-word fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reason {
    UnresolvedActor,
    OutsideActorInterval,
    UnmatchedLocation,
    MultipleCasts,
    RoundDisagreement,
    OwnerUnverified,
    InventoryUnverified,
}

#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub struct Group {
    pub key: Key,
    pub changes: Vec<Change>,
    pub opening: Option<Opening>,
    positions: Arc<[Candidate]>,
    final_positions: Result<Link, Reason>,
    all_positions: Result<Link, Reason>,
}

impl Group {
    /// All matching positions, even if another test failed. Ordered by
    /// cast and then by effect-location index. The causer must open within
    /// 20 seconds of the first cast observation, in either direction.
    pub fn candidates(&self, view: View) -> impl Iterator<Item = &Candidate> {
        compare::candidates(&self.positions, self.opening, view)
    }

    /// A link requires one distinct cast, even with several matching positions.
    ///
    /// # Errors
    ///
    /// Returns the first failed check in this view.
    pub fn result(&self, view: View) -> Result<Link, Reason> {
        match view {
            View::Final => self.final_positions,
            View::All => self.all_positions,
        }
    }
}

/// Resolved groups, counting each distinct [`Key`] once per view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Counts {
    pub unique_position: u64,
    pub repeated_position: u64,
    /// Subset satisfying [`Link::observed_before`].
    pub previously_observed: u64,
}

/// Change counts include repeat writes. The remaining counts refer to groups.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Coverage {
    pub excluded_changes: u64,
    pub candidate_changes: u64,
    pub final_positions: Counts,
    pub all_positions: Counts,
}

#[derive(Debug, PartialEq)]
pub struct History {
    pub coverage: Coverage,
    abilities: super::History,
    effects: effects::History,
    groups: Vec<Group>,
}

impl History {
    /// Distinct keys in order of first transmission, including unresolved ones.
    #[must_use]
    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    /// Complete casts and counters from the same pass.
    #[must_use]
    pub fn abilities(&self) -> &super::History {
        &self.abilities
    }

    /// Component-local item histories from the same pass.
    #[must_use]
    pub fn effects(&self) -> &effects::History {
        &self.effects
    }

    /// Count unresolved groups for a given reason, including zero.
    #[must_use]
    pub fn unresolved(&self, view: View, reason: Reason) -> usize {
        self.groups
            .iter()
            .filter(|g| g.result(view) == Err(reason))
            .count()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Abilities(#[from] super::Error),
    #[error(transparent)]
    Effects(#[from] effects::Error),
    #[error("incomplete effect context evidence")]
    Incomplete,
}

#[derive(Default)]
struct Evidence {
    spawns: BTreeMap<u32, [Option<f32>; 3]>,
    owners: BTreeMap<u32, Vec<health::Evidence>>,
    indices: BTreeMap<Key, usize>,
    changes: Vec<(Key, Vec<Change>)>,
    coverage: Coverage,
}

impl Evidence {
    fn push(&mut self, context: EffectContext, change: Change) {
        let Some(key) = Key::from_context(context) else {
            self.coverage.excluded_changes += 1;
            return;
        };
        self.coverage.candidate_changes += 1;
        let index = self.indices.entry(key).or_insert_with(|| {
            self.changes.push((key, Vec::new()));
            self.changes.len() - 1
        });
        self.changes[*index].1.push(change);
    }

    fn capture(
        &mut self,
        batch: ReplayRecords<'_>,
        offset: u64,
        health: &health::Builder,
    ) -> Result<(), Error> {
        for a in batch.actors {
            if a.event == "open" && a.actor_net_guid != 0 && a.actor_net_guid & 1 == 0 {
                self.spawns
                    .entry(a.actor_net_guid)
                    .or_insert([a.spawn_x, a.spawn_y, a.spawn_z]);
            }
        }
        for (i, row) in batch.fields.iter().enumerate() {
            if let Some(e) = health.supporting(row, batch.schema, offset + i as u64, |kind, _| {
                kind == health::EvidenceKind::Owner
            }) {
                self.owners.entry(row.actor_net_guid).or_default().push(e);
            }
        }
        for obs in batch.wire_values.ok_or(Error::Incomplete)? {
            if obs.route != Route::GameplayEffects {
                continue;
            }
            let Ok(Value::GameplayEffects { delta, .. }) = &obs.value else {
                return Err(Error::Incomplete);
            };
            let row = batch
                .fields
                .get(obs.fields.start)
                .ok_or(Error::Incomplete)?;
            for item in &delta.changed_items {
                self.push(
                    item.context,
                    Change {
                        row_ordinal: offset + obs.fields.start as u64,
                        source: RecordProvenance::of(row),
                        replication_id: item.replication_id,
                        definition_net_guid: item.definition_net_guid,
                    },
                );
            }
        }
        Ok(())
    }
}

/// Collect every event of one read with [`Self::WIRE_ROUTES`] selected.
/// Each history and all comparisons use the same main-stream row ordinals.
#[derive(Default)]
pub struct Builder {
    abilities: super::Builder,
    effects: effects::Builder,
    data: Evidence,
    error: Option<Error>,
}

impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = &[
        Route::DamageBase,
        Route::DamagePoint,
        Route::Heal,
        Route::OverhealDecay,
        Route::SectionLifeChange,
        Route::MultiContents,
        Route::GameplayEffects,
    ];

    /// Pass each callback in order. Checkpoints are independent.
    ///
    /// # Errors
    ///
    /// A refused callback or effect window invalidates this builder.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let result = self.add(event);
        self.error = result.err();
        result
    }

    fn add(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        let start = self.abilities.fields;
        self.abilities.observe(event)?;
        self.effects.observe(event)?;
        if let ReplayEvent::Records(batch) = event {
            self.data.capture(*batch, start, &self.abilities.health)?;
        }
        Ok(())
    }

    /// Finish with the successful summary from this read.
    ///
    /// # Errors
    ///
    /// Rejects a missing or inconsistent callback sequence.
    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let (abilities, actors, loadout) = self.abilities.finish_with_evidence(replay)?;
        let effects = self.effects.finish(replay)?;
        let n = self.data.coverage;
        if n.excluded_changes + n.candidate_changes != effects.coverage.changed_items {
            return Err(Error::Incomplete);
        }
        Ok(self.data.compare(abilities, effects, actors, loadout))
    }
}

/// Read cast, effect and context evidence in a single pass.
///
/// # Errors
///
/// Reader errors and [`Builder`] refusals remain distinct.
pub fn read_path(
    path: impl AsRef<std::path::Path>,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    let mut builder = Builder::default();
    let replay = ReplayReader.read_path_with_options(
        path,
        ReadOptions::default()
            .with_movement_rows(false)
            .with_wire_routes(Builder::WIRE_ROUTES),
        |event| builder.observe(&event),
    )?;
    let history = builder.finish(&replay).map_err(ReadError::Consumer)?;
    Ok((history, replay))
}
