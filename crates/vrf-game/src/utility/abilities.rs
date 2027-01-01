#![forbid(unsafe_code)]

//! Ability statistics, reduced in packet order. Sparse arrays keep the
//! physical ordinal of every retained value. Cast identities use previous
//! component state only. Checkpoints have an independent baseline.
mod capture;
mod casts;
pub mod contacts;
pub mod contexts;
mod healing;
pub mod lineage;
mod loadout;
mod matching;
pub mod phases;
mod snapshot;
mod sources;
mod statistic;
mod tagged;
mod timing;
pub mod walls;
mod window;

pub use crate::ownership::Possession;
pub use capture::Builder;
pub use healing::{Binding, Comparison, Counter, Heal, Prefix, Proof, Reason};
pub use loadout::Slot;
pub use matching::{Differences, PositionMatch, SavedComparison};
pub use snapshot::{SavedFrame, SavedUpdate, Snapshot, SnapshotBuilder, read_checkpoint};
pub use statistic::Statistic;
pub use timing::{CastClock, TimeEstimate};
pub use vrf_decode::FVector;

use crate::{RecordProvenance, RoundStart, health};
use std::{collections::BTreeMap, ops::Range, sync::Arc};
use vrf_decode::Routes;
history!(Routes::only(Builder::WIRE_ROUTES));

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

/// Last write, including the ordinal in the relevant stream.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Write<T> {
    pub ordinal: u64,
    pub value: T,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Player {
    pub player_state_net_guid: u32,
    pub identity_row_ordinal: u64,
}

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

#[derive(Clone, Debug, PartialEq)]
pub struct Values {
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

/// Physical arrays, indexed from zero at each level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Array {
    Casts,
    Locations { cast: u8 },
    Effects { cast: u8 },
    Targets { cast: u8, effect: u8 },
}
const MAX_EFFECTS: usize = 3;

/// An omitted array and an explicit empty array carry different evidence.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ArrayPresence {
    pub locations: bool,
    pub effects: bool,
    targets: [bool; MAX_EFFECTS],
}
impl ArrayPresence {
    pub fn targets(&self, effect: usize) -> bool {
        matches!(self.targets.get(effect), Some(true))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shape {
    pub array: Array,
    pub ordinal: Option<u64>,
    pub capacity: u8,
    pub written: Vec<u8>,
    pub extra_zero: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldWidth {
    pub handle: u32,
    pub bit_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    pub source: RecordProvenance,
    pub fields: Range<u64>,
    pub widths: Vec<FieldWidth>,
    pub shapes: Vec<Shape>,
    pub frames: Range<usize>,
    pub body: Option<health::Body>,
    pub possession: Option<Possession>,
}

/// A fully reconstructed array element at a particular update.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub update: usize,
    pub cast: usize,
    pub position: u8,
    pub rank_from_end: u8,
    pub source: Option<health::Body>,
    pub values: Arc<Values>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cast {
    pub first: usize,
    pub last: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Delta {
    pub previous: Option<Write<f32>>,
    pub current: Write<f32>,
    pub ambiguous: bool,
}
impl Delta {
    pub fn difference(self) -> Option<f64> {
        Some(f64::from(self.current.value) - f64::from(self.previous?.value))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TargetChange {
    pub index: u8,
    pub previous_index: Option<u8>,
    pub delta: Delta,
    pub healing: Option<Prefix>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub frame: usize,
    pub effect: u8,
    pub previous_effect: Option<u8>,
    pub delta: Delta,
    pub targets: Vec<TargetChange>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Coverage {
    pub cast_rows: u64,
    pub parent_bits: u64,
    pub projected_bits: u64,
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

#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub coverage: Coverage,
    rounds: Vec<RoundStart>,
    components: BTreeMap<(u32, u32), Vec<usize>>,
    updates: Vec<Update>,
    frames: Vec<Frame>,
    presence: Vec<ArrayPresence>,
    casts: Vec<Cast>,
    changes: Vec<Change>,
    health: health::History,
    heals: Vec<Heal>,
}
impl History {
    pub fn rounds(&self) -> &[RoundStart] {
        &self.rounds
    }
    pub fn updates(&self) -> &[Update] {
        &self.updates
    }
    pub fn frames(&self) -> &[Frame] {
        &self.frames
    }
    pub fn casts(&self) -> &[Cast] {
        &self.casts
    }
    pub fn changes(&self) -> &[Change] {
        &self.changes
    }
    pub fn health(&self) -> &health::History {
        &self.health
    }
    pub fn heals(&self) -> &[Heal] {
        &self.heals
    }
    pub fn presence(&self, frame: usize) -> Option<ArrayPresence> {
        self.presence.get(frame).copied()
    }
    pub fn cast_frames(&self, index: usize) -> impl Iterator<Item = &Frame> {
        let span = self
            .casts
            .get(index)
            .map_or(&[][..], |c| &self.frames[c.first..=c.last]);
        span.iter().filter(move |f| f.cast == index)
    }
    pub fn heal_evidence(&self, index: usize) -> Option<(&health::Call, &health::Links)> {
        let link = self.health.links().get(self.heals.get(index)?.link)?;
        Some((self.health.calls().get(link.call)?, link))
    }
    pub fn unresolved(&self, reason: Reason) -> usize {
        self.changes()
            .iter()
            .flat_map(|c| &c.targets)
            .filter(|t| matches!(t.healing, Some(Prefix::Unresolved(r, _)) if r == reason))
            .count()
    }
}
