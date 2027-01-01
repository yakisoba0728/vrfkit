#![forbid(unsafe_code)]

//! Opt-in, chronological gameplay observations from one main-stream read.
//!
//! Each selected observer sees physical order. Only after a successful read
//! and resolution of deferred evidence do we sort by [TimelineEvent::key].
//! Native container events have no packet and sort last at their timestamp.
//! Use [crate::stream] for immediate, physical-order gameplay callbacks.
//! By default a refusal fails the entire read. Use [read_timeline_partial]
//! to retain the categories that completed successfully.
//!
//! [EventMask::ALL] keeps the original 23 categories and the v1 JSON format.
//! [EventMask::EXTENDED] selects eleven additional histories. [EventMask::EVERYTHING]
//! selects all 34. A timeline always skips checkpoints, even when a standalone
//! history includes them. Only observations from the main stream participate.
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
mod rules;

pub use builder::{Builder, Error};
pub use model::{Category, EventMask, ParseMaskError, Payload, Tag};
pub use rules::{RuleChange, RuleObservation, RuleValue};

use std::{
    collections::BTreeMap,
    io::{Read, Seek},
};
use vrf_engine::{ReadError, ReplayReader, ReplaySummary};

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

/// The first error from an individual category. The source is the same
/// projection error exposed by [Error::Projection] in a strict read.
#[derive(Debug, thiserror::Error)]
#[error("{category:?} projection failed: {source}")]
#[non_exhaustive]
pub struct CategoryRefusal {
    pub category: Category,
    #[source]
    pub source: Box<dyn std::error::Error + Send + Sync>,
}

/// A single pass over the requested categories, with local failures isolated.
#[derive(Debug)]
#[non_exhaustive]
pub struct PartialTimelineReport {
    /// Only successful categories are enabled. Their counts include measured
    /// zeroes. Refused categories contribute neither counts nor event prefixes.
    pub timeline: TimelineReport,
    /// One entry per refused category, ordered by [Category].
    pub refusals: Vec<CategoryRefusal>,
}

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

/// Keep successful categories when an individual projection refuses the input.
/// Reader errors, shared stream or clock failures, and the timeline event limit
/// still fail the entire read. Check [PartialTimelineReport::refusals] before
/// interpreting an absent category.
///
/// ```
/// #![forbid(unsafe_code)]
/// use vrf_game::timeline::{Category, EventMask, read_timeline_partial};
/// # let bytes = vrf_testkit::replay_preamble();
/// let mask = EventMask::GAMEPLAY | EventMask::PINGS;
/// let report = read_timeline_partial(&bytes, mask)?;
/// for refusal in &report.refusals {
///     eprintln!("{} was unavailable", refusal.category.as_str());
/// }
/// // A successful observation of zero pings is distinct from a refusal.
/// let pings = report.timeline.counts.get(&Category::Pings).copied();
/// # assert_eq!(pings, Some(0));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn read_timeline_partial(
    bytes: &[u8],
    mask: EventMask,
) -> Result<PartialTimelineReport, ReadError<Error>> {
    partial(mask, |reader, builder| reader.read(bytes, builder))
}

/// Seekable equivalent of [read_timeline_partial]. The reader is traversed once.
pub fn read_timeline_partial_reader(
    input: impl Read + Seek,
    mask: EventMask,
) -> Result<PartialTimelineReport, ReadError<Error>> {
    partial(mask, |reader, builder| reader.read_seek(input, builder))
}

/// Native file equivalent of [read_timeline_partial].
#[cfg(not(target_arch = "wasm32"))]
pub fn read_timeline_partial_path(
    path: impl AsRef<std::path::Path>,
    mask: EventMask,
) -> Result<PartialTimelineReport, ReadError<Error>> {
    partial(mask, |reader, builder| {
        crate::paths::visit(reader, path, builder)
    })
}

fn partial(
    mask: EventMask,
    read: impl FnOnce(ReplayReader, &mut Builder) -> Result<ReplaySummary, ReadError<Error>>,
) -> Result<PartialTimelineReport, ReadError<Error>> {
    let mut builder = Builder::partial(mask);
    let summary = read(ReplayReader::new(builder.requirements()), &mut builder)?;
    builder.finish_report(&summary).map_err(ReadError::Consumer)
}
