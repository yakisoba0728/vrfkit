#![forbid(unsafe_code)]

//! Read a completed match with [gameplay::read] or subscribe in source
//! order with [gameplay::stream]. Match summaries retain private evidence.
//! Use [gameplay::MatchSummary::write_json] to publish gameplay v1.
//!
//! For a redacted 2D bundle, enable `vrfview` and call
//! `vrfview::read(bytes, vrfview::Options::default())`. The `vrfview-gzip`
//! and `vrfview-browser` features select the native gzip writer and the
//! bounded, two-pass browser projection independently.
//!
//! A [ReplayReader] is reusable. Each call creates new decoding state. Packet
//! slices and schema views last for one callback. Consumers that finalize a
//! result after a successful read can implement [RecordSink].
//!
//! ```
//! #![forbid(unsafe_code)]
//! use std::convert::Infallible;
//! use vrfkit::{ReadOptions, ReplayEvent, ReplayReader, Routes};
//!
//! # let bytes = vrf_testkit::replay_preamble();
//! let reader = ReplayReader::new(ReadOptions::default().with_routes(Routes::GAMEPLAY));
//! let mut seen = 0;
//! let summary = reader.read(&bytes, &mut |event: ReplayEvent<'_>| {
//!     if let ReplayEvent::Records(packet) = event {
//!         seen += packet.fields.len() as u64;
//!     }
//!     Ok::<_, Infallible>(())
//! })?;
//! assert_eq!(seen, summary.field_rows);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! Keep summaries, raw events, diagnostics and exports private. Native
//! commands select fields individually when producing public reports.
//! Disable default features to omit Parquet and its compression libraries.

pub use vrf_base::{ByteLimit, Fault, ReadError};
pub use vrf_container::{
    ChunkHeader, ChunkType, ContainerError, ContainerReadError, EventChunk, EventKind,
    EventObservation, EventObservationError, MAX_HEADER_CHUNK_BYTES, Preamble, ReplayHeader,
    ReplayInfo, ReplayVersion, preamble, read_preamble_seek,
};
pub use vrf_decode::{
    BuildId, Counts, MovementMode, Observation, OverlayErrorRow, Route, Routes, wire,
};
pub use vrf_engine::seek;
pub use vrf_engine::{
    ActorListComparator, ActorListComparison, ActorListHistory, ActorListState,
    CheckpointComparator, CheckpointComparison, CheckpointEvent, CheckpointMetadata,
    CheckpointMode, CheckpointStats, CheckpointSummary, CheckpointTotals, ComparisonError,
    DecodeStats, Decoded, DiagnosticSummary, PlayerIdentity, ReadOptions, RecordOrder, RecordSink,
    ReplayEvent, ReplayReader, ReplayRecords, ReplaySummary, ReplayVisitor, SchemaStats,
    ValidationSummary, Verdict as ValidationVerdict, may_follow_rpc_params,
};
pub use vrf_net::{FrameSkips, FrameTimeRange, FramingResiduals, NetStats};
pub use vrf_records::{
    CheckpointDeclaration, CheckpointTables, FieldDeclaration, PacketSchema, SchemaError,
    SchemaLimits, record::*,
};

/// Exact replay branches with registered payload transforms. Several
/// regional releases can share one measured [BuildId] catalog column.
pub const SUPPORTED_BRANCHES: &[&str] = vrf_net::Transform::BRANCHES;

/// The error returned by the replay layer of a [ReadError].
pub use vrf_base::Fault as ReplayError;
#[cfg(feature = "vrfview-browser")]
pub use vrf_engine::browser;
/// Completed matches, event subscriptions and opt-in evidence histories.
pub use vrf_game as gameplay;
/// Redacted 2D projection and serialization.
#[cfg(feature = "vrfview")]
pub use vrf_view as vrfview;

#[cfg(not(target_arch = "wasm32"))]
pub use vrf_engine::{CheckpointLocation, CheckpointReader, ReplayFile};

#[cfg(not(target_arch = "wasm32"))]
mod command;
#[cfg(not(target_arch = "wasm32"))]
pub use command::CommandError;
#[cfg(not(target_arch = "wasm32"))]
pub mod cli;
#[cfg(not(target_arch = "wasm32"))]
mod report;
#[cfg(not(target_arch = "wasm32"))]
pub use cli::run_cli;

#[cfg(all(feature = "export", not(target_arch = "wasm32")))]
pub mod analytics_export;
#[cfg(all(feature = "export", not(target_arch = "wasm32")))]
pub mod native;
#[cfg(all(feature = "export", not(target_arch = "wasm32")))]
pub use native::{ExportReceipt, ExportRequest};

/// Table writers and schemas for applications supplying their own sinks.
/// Use [native::publish] to replace a complete export on disk.
#[cfg(all(feature = "export", not(target_arch = "wasm32")))]
pub mod export {
    pub use crate::native::{ExportReceipt, ExportRequest, publish};
    pub use vrf_export::*;
}
