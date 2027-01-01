#![forbid(unsafe_code)]

//! Opt-in main-stream combat status evidence. Times are first and last
//! observed replay times. Server timers do not determine interval endpoints.
//! A single ability can produce several independent events (for example,
//! a pulse notification, a target effect, then a deletion). Counts are
//! observations. Several events can refer to one cast or one affected player.
//! Assist credit, HUD notifications and movement flags are instantaneous.
//! A `team_reveal` interval tracks membership in the replicated team debuff
//! list. Its separate `last_reveal_source` property may change without a
//! target write, so it is never assigned to a list member by proximity.
//! Shield attachment and removal are notices. A regeneration interval
//! requires a start and end during the same attachment.
//! A target can be a utility actor. Only reciprocal player-state and pawn
//! references preceding the event identify a player.
//!
//! Player fields are replay-local player-state NetGUIDs. An absent target
//! on a field or pulse means the call does not identify a recipient.
//! No player names, account IDs or replay metadata are serialized.

mod capture;
mod definitions;
mod json;
mod recon;
mod signals;
mod timeline;

pub use capture::{Builder, Error};
use std::collections::BTreeMap;
use vrf_engine::{ReadError, ReplayReader};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
#[non_exhaustive]
pub enum StatusCategory {
    Concuss,
    Suppress,
    Decay,
    Vulnerable,
    Slow,
    Detain,
    Reveal,
    Stim,
    Heal,
    Overheal,
    RegenShield,
    ArmorBreak,
    Other,
}

impl StatusCategory {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Concuss => "concuss",
            Self::Suppress => "suppress",
            Self::Decay => "decay",
            Self::Vulnerable => "vulnerable",
            Self::Slow => "slow",
            Self::Detain => "detain",
            Self::Reveal => "reveal",
            Self::Stim => "stim",
            Self::Heal => "heal",
            Self::Overheal => "overheal",
            Self::RegenShield => "regen_shield",
            Self::ArmorBreak => "armor_break",
            Self::Other => "other",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum StatusPhase {
    Start,
    Update,
    End,
    Instant,
}

impl StatusPhase {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Update => "update",
            Self::End => "end",
            Self::Instant => "instant",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct StatusEvent {
    /// Zero-based native round, absent before the first observed start.
    pub round_number: Option<u32>,
    pub time_ms: u32,
    pub packet_id: u32,
    pub category: StatusCategory,
    pub kind_label: &'static str,
    pub phase: StatusPhase,
    pub target_actor_guid: Option<u32>,
    pub target_player: Option<u32>,
    pub source_actor_guid: Option<u32>,
    pub source_player: Option<u32>,
    /// Wire value in native units. Missing values stay absent, including
    /// omitted RPC arguments. Life and pool levels are absolute readings.
    /// For `slow_field` this is the transmitted movement flag (0 or 1).
    /// For effects it is the named MovementSlow modifier when present,
    /// otherwise the sole evaluated magnitude, if unambiguous.
    pub magnitude: Option<f64>,
    /// Recognized effect definition, component, ability or item class.
    pub source_class: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct StatusInterval {
    pub start_ms: u32,
    pub end_ms: u32,
    pub duration_ms: u32,
    pub category: StatusCategory,
    pub target_player: Option<u32>,
    pub source_player: Option<u32>,
    /// Indices into the same report's events, disambiguating overlaps.
    pub start_event: usize,
    pub end_event: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct StatusesReport {
    pub events: Vec<StatusEvent>,
    /// Only windows with both endpoints observed. Gaps and stream end do
    /// not manufacture an end time.
    pub intervals: Vec<StatusInterval>,
    /// Event counts for categories present in this replay.
    pub counts: BTreeMap<StatusCategory, usize>,
}

type Result = std::result::Result<StatusesReport, ReadError<Error>>;

/// Decode a complete replay from memory.
pub fn read_statuses(bytes: &[u8]) -> Result {
    let builder = Builder::default();
    ReplayReader::new(builder.requirements())
        .project(bytes, builder)
        .map(|d| d.value)
}

/// Decode from a seekable source without loading the complete file.
pub fn read_statuses_reader(reader: impl std::io::Read + std::io::Seek) -> Result {
    let builder = Builder::default();
    ReplayReader::new(builder.requirements())
        .project_seek(reader, builder)
        .map(|d| d.value)
}

/// Open a replay using the native reader when enabled.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_statuses_path(path: impl AsRef<std::path::Path>) -> Result {
    let builder = Builder::default();
    crate::paths::project(ReplayReader::new(builder.requirements()), path, builder).map(|d| d.value)
}
