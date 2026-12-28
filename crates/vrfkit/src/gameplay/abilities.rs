//! Sparse ability statistics in the main stream and indexed checkpoints.
//!
//! Each update keeps the component's array indices separately from cast
//! identity. A repeated value retains the ordinal of the last explicit
//! write, including a write of zero. Subjects are compared in memory and
//! never copied into the resulting history.
//!
//! ```no_run
//! use vrfkit::gameplay::abilities::{self, Prefix};
//! let (stats, replay) = abilities::read_path("match.vrf")?;
//! for change in stats.changes() {
//!     for target in &change.targets {
//!         if let Some(Prefix::Unique(proof)) = &target.healing {
//!             println!("{} calls agree at row {}",
//!                 proof.calls.len(), target.delta.current.ordinal);
//!         }
//!     }
//! }
//! println!("{} casts, {:?}", stats.casts().len(), replay.block_verdict());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod casts;
pub mod contexts;
mod healing;
pub mod lineage;
mod loadout;
mod matching;
mod snapshot;
mod sources;
mod statistic;
#[cfg(test)]
mod tests;
#[cfg(all(test, feature = "vrfview"))]
pub(crate) use tests::example_cast;
pub mod contacts;
pub mod phases;
mod timing;
pub mod walls;
mod window;

pub use healing::{Binding, Comparison, Counter, Heal, Prefix, Proof, Reason};
pub use loadout::Slot;
pub use matching::{Differences, PositionMatch, SavedComparison};
pub use snapshot::{SavedFrame, SavedUpdate, Snapshot, SnapshotBuilder, read_checkpoint};
pub use sources::Possession;
pub use statistic::Statistic;
pub use timing::{CastClock, TimeEstimate};
pub use vrf_decode::FVector;

use std::{ops::Range, sync::Arc};
use vrf_decode::replicated::ModifierLayout;

use super::{GameplayKind, RecordProvenance, RoundStart, health, native_event};
use crate::wire::Route;
use crate::{ReadError, ReadOptions, ReplayEvent, ReplayRecords, ReplaySummary};

/// One field and the zero-based field ordinal of its last write in this population.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Write<T> {
    pub ordinal: u64,
    pub value: T,
}

/// A single PlayerState account write matched the cast subject.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Player {
    pub player_state_net_guid: u32,
    pub identity_row_ordinal: u64,
}

/// The complete string table reference used with a numeric statistic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    pub table: &'static str,
    pub key: Arc<str>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub player_state: Write<u32>,
    pub value: Write<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Effect {
    pub statistic: Write<u8>,
    pub label: Write<Label>,
    pub value: Write<f32>,
    pub time: Write<f32>,
    pub targets: Vec<Target>,
}

/// Current contents of a cast slot after applying an entire update.
#[derive(Clone, Debug, PartialEq)]
pub struct Values {
    /// Matched only against account writes preceding this field.
    pub player: Write<Option<Player>>,
    pub slot: Write<u8>,
    pub round: Write<i32>,
    pub round_phase: Write<u8>,
    pub cast_time: Write<f32>,
    pub location: Write<FVector>,
    pub destroyed: Write<i32>,
    pub locations: Vec<Write<FVector>>,
    pub effects: Vec<Effect>,
}

/// The path of a sparse array. Indices refer to this update only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Array {
    Casts,
    Locations { cast: u8 },
    Effects { cast: u8 },
    Targets { cast: u8, effect: u8 },
}

const MAX_EFFECTS: usize = 3;

/// Array members present after applying one cast position. An explicit
/// empty list remains present until a replacement drops the member.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ArrayPresence {
    pub locations: bool,
    pub effects: bool,
    targets: [bool; MAX_EFFECTS],
}

impl ArrayPresence {
    /// Presence of AffectedTargetsArray for this zero-based effect slot.
    /// An absent effect has no target array.
    #[must_use]
    pub fn targets(&self, effect: usize) -> bool {
        self.targets.get(effect).copied().unwrap_or(false)
    }
}

/// One transmitted array, including an unchanged or cleared one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shape {
    pub array: Array,
    /// Only the root and location arrays have a separate field row.
    pub ordinal: Option<u64>,
    pub capacity: u8,
    pub written: Vec<u8>,
    pub extra_zero: bool,
}

/// One retained child or parent, in physical order. The source row is
/// the start of [`Update::fields`] plus the index in [`Update::widths`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldWidth {
    pub handle: u32,
    pub bit_count: u32,
}

/// Physical rows of one update, including the parent at `fields.end - 1`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    pub source: RecordProvenance,
    pub fields: Range<u64>,
    pub widths: Vec<FieldWidth>,
    pub shapes: Vec<Shape>,
    /// Range in [`History::frames`] or [`Snapshot::frames`], including unchanged positions.
    pub frames: Range<usize>,
    pub body: Option<health::Body>,
    pub possession: Option<Possession>,
}

/// A cast observed at one position. Equal identities at several positions
/// are distinguished by the number of later occurrences in this array.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub update: usize,
    pub cast: usize,
    pub position: u8,
    pub rank_from_end: u8,
    /// Present only when the account write agrees with the reciprocal body.
    pub source: Option<health::Body>,
    pub values: Arc<Values>,
}

/// Indices in [`History::frames`] for a continuous observed cast identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cast {
    pub first: usize,
    pub last: usize,
}

/// A new or changed value. A missing predecessor never implies zero.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Delta {
    pub previous: Option<Write<f32>>,
    pub current: Write<f32>,
    pub ambiguous: bool,
}

impl Delta {
    #[must_use]
    pub fn difference(self) -> Option<f64> {
        self.previous
            .map(|old| f64::from(self.current.value) - f64::from(old.value))
    }
}

/// One target in a changed effect, even when its own value was repeated.
#[derive(Clone, Debug, PartialEq)]
pub struct TargetChange {
    pub index: u8,
    pub previous_index: Option<u8>,
    pub delta: Delta,
    /// Set only for the exact reported `HealingDone` table, key and code.
    pub healing: Option<Prefix>,
}

/// Indices point into [`History::frames`] and [`Values::effects`].
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub frame: usize,
    pub effect: u8,
    pub previous_effect: Option<u8>,
    pub delta: Delta,
    pub targets: Vec<TargetChange>,
}

/// Counts include explicit zeroes. An unresolved prefix is kept in
/// [`TargetChange::healing`] with its reason.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Coverage {
    pub cast_rows: u64,
    /// Total wire bits, charging each outer array once.
    pub parent_bits: u64,
    /// Sum of all retained widths, including children inside parents.
    pub projected_bits: u64,
    /// Updates with a parent but no projected children.
    pub empty_updates: u64,
    pub inventory_rows: u64,
    pub controlled_updates: u64,
    pub verified_frames: u64,
    pub extra_zero_arrays: u64,
    pub bound_heals: u64,
    pub matched_heals: u64,
    pub healing_targets: u64,
    pub unique_prefixes: u64,
    pub unchanged_targets: u64,
}

/// Ordered observations with zero-based, replay-local indices. No account
/// strings, account hashes or original parent bytes appear in this result.
#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub coverage: Coverage,
    rounds: Vec<RoundStart>,
    updates: Vec<Update>,
    components: std::collections::BTreeMap<(u32, u32), Vec<usize>>,
    frames: Vec<Frame>,
    presence: Vec<ArrayPresence>,
    casts: Vec<Cast>,
    changes: Vec<Change>,
    health: health::History,
    heals: Vec<Heal>,
}

impl History {
    /// Native round starts in file order.
    #[must_use]
    pub fn rounds(&self) -> &[RoundStart] {
        &self.rounds
    }

    /// Every cast-array parent, including those without any children.
    #[must_use]
    pub fn updates(&self) -> &[Update] {
        &self.updates
    }

    /// Every position after each update, including retained values.
    #[must_use]
    pub fn frames(&self) -> &[Frame] {
        &self.frames
    }

    /// Distinguish an omitted list from an explicitly empty list in this frame.
    #[must_use]
    pub fn presence(&self, frame: usize) -> Option<ArrayPresence> {
        self.presence.get(frame).copied()
    }

    /// Continuous cast identities in order of first observation.
    #[must_use]
    pub fn casts(&self) -> &[Cast] {
        &self.casts
    }

    /// Frames of one cast, even if it changed position. Unknown indices
    /// yield an empty iterator.
    pub fn cast_frames(&self, index: usize) -> impl Iterator<Item = &Frame> {
        self.casts
            .get(index)
            .into_iter()
            .flat_map(|c| &self.frames[c.first..=c.last])
            .filter(move |f| f.cast == index)
    }

    /// New and changed effects in observation order, including changes
    /// in target array presence with an unchanged numeric value.
    #[must_use]
    pub fn changes(&self) -> &[Change] {
        &self.changes
    }

    /// The independent call history used in comparisons.
    #[must_use]
    pub fn health(&self) -> &health::History {
        &self.health
    }

    /// All heals, including calls without a matching target write.
    #[must_use]
    pub fn heals(&self) -> &[Heal] {
        &self.heals
    }

    /// Retrieve both the original call and its evidence by heal index,
    /// including an index taken from [`Proof::calls`].
    #[must_use]
    pub fn heal_evidence(&self, index: usize) -> Option<(&health::Call, &health::Links)> {
        let link = &self.health.links()[self.heals.get(index)?.link];
        Some((&self.health.calls()[link.call], link))
    }

    /// Count unresolved healing observations for one reason, including zero.
    #[must_use]
    pub fn unresolved(&self, reason: Reason) -> usize {
        self.changes
            .iter()
            .flat_map(|c| &c.targets)
            .filter(|t| matches!(t.healing, Some(Prefix::Unresolved(r,_)) if r==reason))
            .count()
    }
}

/// A rejected input invalidates this analysis. A valid but inconclusive
/// arithmetic comparison remains visible in its [`Prefix`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error(transparent)]
    Health(#[from] health::Error),
    #[error("missing or inconsistent ability callbacks")]
    Incomplete,
    #[error("unexpected ability component or member declaration")]
    Declaration,
    #[error("invalid sparse ability array or projected field")]
    Window,
    #[error("missing baseline for an ability array position")]
    Baseline,
    #[error("inconsistent ability actor or account evidence")]
    Actor,
    #[error("malformed or missing ability inventory evidence")]
    Inventory,
    #[error("invalid or missing round start evidence")]
    Round,
    #[error("invalid call or counter sequence")]
    Counter,
}

type Result<T> = std::result::Result<T, Error>;

/// Observe all callbacks from one read with [`Self::WIRE_ROUTES`] enabled.
/// Checkpoints neither contribute nor reset main-stream state.
#[derive(Default)]
pub struct Builder {
    health: health::Builder,
    fields: u64,
    events: u64,
    layout: Option<ModifierLayout>,
    legacy: bool,
    stage: window::Stage,
    accounts: sources::Accounts,
    extra: Vec<health::Evidence>,
    loadout: loadout::Loadout,
    history: History,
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
    ];

    /// Supply each callback in file order, starting with metadata.
    ///
    /// # Errors
    ///
    /// A refusal invalidates further observations and completion.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<()> {
        checked_observation!(self, self.add(event))
    }

    fn add(&mut self, event: &ReplayEvent<'_>) -> Result<()> {
        self.health.observe(event)?;
        match event {
            ReplayEvent::Metadata(meta) => {
                let branch = &meta.header.replay_version.branch;
                self.layout = ModifierLayout::for_branch(branch);
                self.legacy = window::legacy(branch);
            }
            ReplayEvent::Records(batch) => self.records(*batch)?,
            ReplayEvent::ContainerEvent(chunk) => self.event(chunk)?,
            ReplayEvent::Checkpoint(_) => {}
        }
        Ok(())
    }

    fn event(&mut self, chunk: &crate::EventChunk<'_>) -> Result<()> {
        if chunk.group == "roundStarted" {
            let Some(GameplayKind::RoundStarted { round_number }) = native_event(chunk)
                .map_err(|_| Error::Round)?
                .map(|e| e.kind)
            else {
                return Err(Error::Round);
            };
            let rounds = &mut self.history.rounds;
            if round_number as usize != rounds.len()
                || rounds.last().is_some_and(|r| r.time_ms >= chunk.time1)
            {
                return Err(Error::Round);
            }
            rounds.push(RoundStart {
                event_row_ordinal: self.events,
                time_ms: chunk.time1,
                round_number,
            });
        } else if vrf_container::parse_event_payload(chunk.payload, 1).is_some_and(|p| {
            Some(p.name.as_str()) == vrf_container::known_event_payload_name("roundStarted")
        }) {
            return Err(Error::Round);
        }
        self.events += 1;
        Ok(())
    }

    fn cast_update(
        &mut self,
        batch: ReplayRecords<'_>,
        first: u64,
        rows: &[crate::FieldRecord],
    ) -> Result<()> {
        let mut update = Update::new(first, rows)?;
        let previous = self.history.previous(&update)?;
        let old = previous
            .clone()
            .map(|j| window::State {
                values: Arc::clone(&self.history.frames[j].values),
                presence: self.history.presence[j],
            })
            .collect();
        let decoder = window::Decoder {
            schema: batch.schema,
            accounts: &self.accounts,
            actors: self.health.actors(),
            legacy: self.legacy,
        };
        let values = decoder.decode(&mut self.stage, &mut update, rows, old)?;
        let counts = &mut self.history.coverage;
        counts.cast_rows += rows.len() as u64;
        counts.empty_updates += u64::from(rows.len() == 1);
        counts.parent_bits += u64::from(rows.last().expect("cast parent").bit_count);
        counts.projected_bits += rows.iter().map(|f| u64::from(f.bit_count)).sum::<u64>();
        self.history.apply(update, values, previous);
        Ok(())
    }

    fn records(&mut self, batch: ReplayRecords<'_>) -> Result<()> {
        let layout = self.layout.ok_or(Error::Incomplete)?;
        if !batch.wire_routes.contains(Route::MultiContents) {
            return Err(Error::Incomplete);
        }
        let mut multi = batch
            .wire_values
            .ok_or(Error::Incomplete)?
            .iter()
            .filter(|v| v.route == Route::MultiContents)
            .peekable();
        for input in window::inputs(batch.fields, self.fields) {
            let (ordinal, row) = match input? {
                window::Input::Cast(first, rows) => {
                    self.cast_update(batch, first, rows)?;
                    continue;
                }
                window::Input::Other(ordinal, row) => (ordinal, row),
            };
            let actors = self.health.actors();
            self.accounts.observe(row, ordinal, batch.schema, actors)?;
            if let Some(write) =
                self.health
                    .supporting(row, batch.schema, ordinal, sources::additional)
            {
                if write.value.is_none() {
                    return Err(Error::Actor);
                }
                self.extra.push(write);
            }
            self.loadout.observe(
                row,
                ordinal,
                batch.schema,
                actors,
                layout,
                multi.next_if(|v| v.fields.start as u64 == ordinal - self.fields),
            )?;
        }
        if multi.next().is_some() {
            return Err(Error::Inventory);
        }
        self.fields += batch.fields.len() as u64;
        Ok(())
    }

    /// Complete with the successful summary of the same read. Counts detect
    /// omitted batches but cannot authenticate the source file.
    ///
    /// # Errors
    ///
    /// Refuses missing or inconsistent callbacks, evidence and order.
    pub fn finish(self, replay: &ReplaySummary) -> Result<History> {
        self.finish_with_evidence(replay)
            .map(|(history, ..)| history)
    }

    fn finish_with_evidence(
        mut self,
        replay: &ReplaySummary,
    ) -> Result<(History, super::actors::Actors, loadout::Loadout)> {
        super::check_clock(self.error, replay.non_finite_frame_times, Error::Clock)?;
        let wire = replay.wire_counts.as_ref().ok_or(Error::Incomplete)?;
        if self.events != replay.event_chunks
            || !wire.routes.contains(Route::MultiContents)
            || wire.get(Route::MultiContents) != &self.loadout.multi
        {
            return Err(Error::Incomplete);
        }
        if self.history.rounds.is_empty() {
            return Err(Error::Round);
        }
        self.stage
            .finish(&replay.metadata.header.replay_version.branch, false)?;
        let (health, actors) = self.health.finish_with_actors(replay)?;
        if health.coverage.rejected_calls != 0 || health.coverage.rejected_writes != 0 {
            return Err(Error::Counter);
        }
        self.history.health = health;
        self.history.coverage.inventory_rows = self.loadout.rows();
        self.history.resolve(&actors, &self.extra)?;
        self.history.compare(&self.loadout)?;
        Ok((self.history, actors, self.loadout))
    }
}

/// Read main-stream casts, effect counters and independently attributed heals.
///
/// # Errors
///
/// Distinguishes transport errors from a refusal by [`Builder`].
pub fn read_path(
    path: impl AsRef<std::path::Path>,
) -> std::result::Result<(History, ReplaySummary), ReadError<Error>> {
    let options = ReadOptions::default().with_wire_routes(Builder::WIRE_ROUTES);
    super::read_history(path, options, Builder::observe, Builder::finish)
}
