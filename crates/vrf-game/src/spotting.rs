#![forbid(unsafe_code)]

//! Opt-in, main-stream minimap observations. A last-seen snapshot is evidence
//! of a server update, not the instant an enemy first acquired line of sight.
//! It identifies neither an observer nor the duration of visibility. A radar
//! pulse changes a gadget's minimap presentation and need not reveal anyone.
//!
//! Times are replay packet times in milliseconds. Player references are
//! replay-local PlayerState network GUIDs. Missing or ambiguous ownership
//! stays absent. Coordinates are world centimeters.
//!
//! ```
//! #![forbid(unsafe_code)]
//! # let bytes = vrf_testkit::replay_preamble();
//! let decoded = vrf_game::spotting::read_spotting(&bytes)?;
//! let json = decoded.value.to_json();
//! assert!(json.ends_with('\n'));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod capture;
mod json;

pub(crate) use capture::Capture;
use std::io::{Read, Seek};
use vrf_decode::Routes;
use vrf_engine::{Decoded, ReadError, ReplayReader};

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct MinimapSnapshotEvent {
    /// Native zero-based round, absent before the first round start.
    pub round_number: Option<u32>,
    pub time_ms: u32,
    pub packet_id: u32,
    /// First physical argument, for ordering calls in the same packet.
    pub field_row_ordinal: u64,
    pub subject_actor_guid: u32,
    pub subject_player: Option<u32>,
    pub snapshot_location: Option<[f64; 3]>,
    /// Horizontal yaw in degrees, in [-180, 180]. None for a vertical vector.
    pub snapshot_facing: Option<f64>,
    /// The original SnapshotFacing vector, including its vertical component.
    pub facing_vector: [f64; 3],
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct MinimapPulseEvent {
    pub round_number: Option<u32>,
    pub time_ms: u32,
    pub packet_id: u32,
    pub field_row_ordinal: u64,
    pub source_actor_guid: u32,
    /// Class path from the measured receiver declaration.
    pub source_class: &'static str,
    /// Player of the source's corroborated instigator.
    pub owner_player: Option<u32>,
    /// None means the call omitted Pulsate. No default is inferred.
    pub pulsate: Option<bool>,
    /// Source movement or spawn at this replay millisecond. The RPC has no position field.
    pub location: Option<[f64; 3]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SpottingRound {
    pub round_number: u32,
    pub start_ms: u32,
    pub snapshot_count: usize,
    pub pulse_count: usize,
    /// Earliest observed last-seen update, breaking ties in wire order.
    pub first_spot_ms: Option<u32>,
    /// Index into SpottingReport::snapshots for the full first-spot evidence.
    pub first_snapshot_index: Option<usize>,
    pub first_pulse_ms: Option<u32>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SpottingSummary {
    pub snapshot_count: usize,
    pub pulse_count: usize,
    pub rounds_with_spots: usize,
    pub resolved_subjects: usize,
    pub resolved_owners: usize,
}

#[derive(Debug, Default, Clone, PartialEq)]
#[non_exhaustive]
pub struct SpottingReport {
    pub snapshots: Vec<MinimapSnapshotEvent>,
    pub pulses: Vec<MinimapPulseEvent>,
    /// All native round starts, including rounds without minimap evidence.
    pub rounds: Vec<SpottingRound>,
    pub summary: SpottingSummary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SpottingError {
    #[error("invalid or unordered native round starts")]
    Round,
    #[error("incomplete spotting stream or invalid clock")]
    Incomplete,
}

type Result<T> = std::result::Result<T, ReadError<SpottingError>>;

pub(crate) fn reader() -> ReplayReader {
    ReplayReader::new(
        vrf_engine::ReadOptions::default()
            .with_movement(vrf_engine::MovementMode::Rows)
            .with_routes(Routes::grouped_rpcs()),
    )
}

/// Read measured main-stream calls in wire order. Unmeasured calls are skipped.
pub fn read_spotting(bytes: &[u8]) -> Result<Decoded<SpottingReport>> {
    reader().project(bytes, Capture::default())
}

/// Read from a seekable input without retaining the whole file.
pub fn read_spotting_reader(input: impl Read + Seek) -> Result<Decoded<SpottingReport>> {
    reader().project_seek(input, Capture::default())
}

#[cfg(not(target_arch = "wasm32"))]
pub fn read_spotting_path(path: impl AsRef<std::path::Path>) -> Result<Decoded<SpottingReport>> {
    crate::paths::project(reader(), path, Capture::default())
}
