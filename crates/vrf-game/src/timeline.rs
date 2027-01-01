#![forbid(unsafe_code)]

//! Opt-in, chronological gameplay observations from one main-stream read.
//!
//! Each selected observer sees physical order. Only after a successful read
//! and resolution of deferred evidence do we sort by [TimelineEvent::key].
//! Native container events have no packet and sort last at their timestamp.
//! Use [crate::stream] for immediate, physical-order gameplay callbacks.
//!
//! The report contains event rows, not a replay summary. Derived tables such
//! as attempt pairings and status intervals remain in their dedicated readers.
//! Gadget lifetimes are anchored at spawn and retain their nested signals.
//! Distinct evidence layers can describe the same action (for example a
//! native death and its fatal damage). Counts measure rows, not unique actions.
//!
//! ```
//! #![forbid(unsafe_code)]
//! use vrf_game::timeline::{EventMask, read_timeline};
//! # let bytes = vrf_testkit::replay_preamble();
//! let mask = EventMask::GAMEPLAY | EventMask::FOOTSTEPS;
//! let report = read_timeline(&bytes, mask)?;
//! assert_eq!(report.enabled, mask);
//! assert!(report.events.windows(2).all(|w| w[0].key() < w[1].key()));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod builder;
mod collect;
mod json;
mod model;

pub use builder::{Builder, Error};
pub use model::{Category, EventMask, Payload, Tag};

use std::{
    collections::BTreeMap,
    io::{Read, Seek},
};
use vrf_engine::{ReadError, ReplayReader};

/// Sort coordinate for container observations with no packet provenance.
pub const NO_PACKET: u32 = u32::MAX;

/// Default maximum number of collected output rows. This is an in-memory
/// collector. The individual histories also need working memory during decode.
pub const MAX_EVENTS: usize = 1_000_000;

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct TimelineEvent {
    pub time_ms: u32,
    pub packet_id: u32,
    /// Zero-based position in this category's output, independent of mask.
    pub sequence: u64,
    pub payload: Payload,
}

impl TimelineEvent {
    pub fn tag(&self) -> Tag {
        self.payload.tag()
    }

    pub fn category(&self) -> Category {
        self.tag().category()
    }

    pub fn key(&self) -> (u32, u32, u8, u64) {
        (
            self.time_ms,
            self.packet_id,
            self.tag() as u8,
            self.sequence,
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct TimelineReport {
    pub enabled: EventMask,
    /// One entry per enabled category, including those with zero observations.
    pub counts: BTreeMap<Category, usize>,
    pub events: Vec<TimelineEvent>,
}

/// The complete collected timeline for the requested mask.
pub type FullTimeline = TimelineReport;

/// Decode an in-memory replay. No events are returned on failure.
pub fn read_timeline(bytes: &[u8], mask: EventMask) -> Result<TimelineReport, ReadError<Error>> {
    let builder = Builder::new(mask);
    ReplayReader::new(builder.requirements())
        .project(bytes, builder)
        .map(|d| d.value)
}

/// Decode a stable seekable source without buffering the entire input.
pub fn read_timeline_reader(
    input: impl Read + Seek,
    mask: EventMask,
) -> Result<TimelineReport, ReadError<Error>> {
    let builder = Builder::new(mask);
    ReplayReader::new(builder.requirements())
        .project_seek(input, builder)
        .map(|d| d.value)
}

/// Decode a replay using the native path adapter.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_timeline_path(
    path: impl AsRef<std::path::Path>,
    mask: EventMask,
) -> Result<TimelineReport, ReadError<Error>> {
    let builder = Builder::new(mask);
    crate::paths::project(ReplayReader::new(builder.requirements()), path, builder).map(|d| d.value)
}
