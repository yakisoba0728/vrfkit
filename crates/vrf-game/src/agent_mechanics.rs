#![forbid(unsafe_code)]

//! Opt-in main-stream observations of agent mechanics.
//!
//! Counts describe observations. A tablet session can contain many cursor
//! updates and can close without a confirmed cast. A multi-point
//! click emits one event per transmitted point, in wire order. No checkpoint,
//! roster name, account identifier or arbitrary replay string is exported.
//! Coverage follows the measured build catalog. Unrecognized declarations and
//! refused calls produce no event. First actor openings follow the field
//! observations in their packet because the two tables have no shared ordinal.
//!
//! ```
//! #![forbid(unsafe_code)]
//! use vrf_game::agent_mechanics::{AgentMechanicKind, read_agent_mechanics};
//! # let bytes = vrf_testkit::replay_preamble();
//! let report = read_agent_mechanics(&bytes)?;
//! let clicks = report.events.iter().filter(|event| {
//!     event.kind == AgentMechanicKind::MapTargeting
//!         && event.detail_label == "MulticastRespondToValidMapClick"
//! });
//! for point in clicks.filter_map(|event| event.location) {
//!     assert!(point.iter().all(|v| v.is_finite()));
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod capture;
mod classify;
mod json;
mod state;

pub(crate) use capture::Collector;

use std::{
    collections::BTreeMap,
    io::{Read, Seek},
};
use vrf_decode::{Route, Routes};
use vrf_engine::{ReadError, ReplayReader};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[non_exhaustive]
pub enum AgentMechanicKind {
    MapTargeting,
    ZoneWarning,
    ProjectileRedirect,
    CocoonRescue,
    Revive,
    SelfRevive,
    DuelArena,
    Teleport,
    StimDropPod,
    OverdriveRefill,
    OrbitalStrikeUpdate,
    DismissOrDevour,
    OtherSignature,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct AgentMechanicEvent {
    /// Native zero-based round, if a start was observed by this time.
    pub round_number: Option<u32>,
    pub time_ms: u32,
    pub packet_id: u32,
    /// Canonical replay codename from the character catalog.
    pub agent_code: &'static str,
    pub kind: AgentMechanicKind,
    /// Catalog method, property, state transition or actor opening.
    pub detail_label: &'static str,
    pub actor_net_guid: u32,
    /// Replay-local PlayerState NetGUID of the owner or identified rescuer.
    pub owner_player: Option<u32>,
    /// Affected PlayerState NetGUID, when the reference can be verified.
    pub target_player: Option<u32>,
    /// World position in centimeters. Partial coordinates are never padded.
    pub location: Option<[f64; 3]>,
    /// Catalog class of the receiving actor.
    pub source_class: &'static str,
}

#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct AgentMechanicsReport {
    pub events: Vec<AgentMechanicEvent>,
    pub by_agent: BTreeMap<&'static str, u64>,
    pub by_kind: BTreeMap<AgentMechanicKind, u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("unsupported agent mechanics build")]
    Unsupported,
    #[error("incomplete or inconsistent agent mechanics stream")]
    Incomplete,
}

pub(crate) fn reader() -> ReplayReader {
    let routes = Routes::grouped_rpcs().union(Routes::only(&[Route::Resurrect]));
    ReplayReader::new(crate::counts_only().with_routes(routes))
}

/// Collect mechanic evidence from an in-memory replay.
pub fn read_agent_mechanics(bytes: &[u8]) -> Result<AgentMechanicsReport, ReadError<Error>> {
    let mut collector = capture::Collector::default();
    reader().read(bytes, &mut collector)?;
    Ok(collector.finish())
}

/// Collect mechanic evidence from a seekable replay without buffering the file.
pub fn read_agent_mechanics_reader(
    input: impl Read + Seek,
) -> Result<AgentMechanicsReport, ReadError<Error>> {
    let mut collector = capture::Collector::default();
    reader().read_seek(input, &mut collector)?;
    Ok(collector.finish())
}

/// Collect mechanic evidence from a native replay file.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_agent_mechanics_path(
    path: impl AsRef<std::path::Path>,
) -> Result<AgentMechanicsReport, ReadError<Error>> {
    let mut collector = capture::Collector::default();
    crate::paths::visit(reader(), path, &mut collector)?;
    Ok(collector.finish())
}
