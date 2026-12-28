//! Read VALORANT replay metadata and stream decoded records without writing files.
//!
//! [`ReplayReader`] drives the same ordered decode pass as the CLI. Record
//! batches borrow reusable parser buffers; clone only the rows you need to
//! retain. A returned [`ReplaySummary`] reports the work and its limitations,
//! including skipped checkpoints or the counts of explicitly enabled snapshots.
//!
//! ```no_run
//! use std::convert::Infallible;
//! use vrfkit::{ReplayEvent, ReplayReader};
//!
//! let mut fields = 0_u64;
//! let summary = ReplayReader::new().read_path("match.vrf", |event| {
//!     if let ReplayEvent::Records(batch) = event {
//!         fields += batch.fields.len() as u64;
//!     }
//!     Ok::<(), Infallible>(())
//! })?;
//! assert_eq!(fields, summary.field_rows);
//! println!("{:?}", summary.block_verdict());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! [`gameplay::read_path`] assembles main-stream players, rounds, spike
//! observations and deaths. [`CheckpointReader`] can index and read a single
//! independent checkpoint. [`ReadOptions::with_wire_values`] attaches selected
//! wire observations to the original field batches.
//!
//! Disable default features to omit Arrow, Parquet and Zstd. The reader still
//! performs the complete main-stream and optional checkpoint decode. The
//! optional `export` feature enables the CLI's Parquet writers and the
//! `vrfview` v1 JSON exporter.

#![forbid(unsafe_code)]

mod checkpoints;
mod cli;
mod diagnose;
#[cfg(feature = "export")]
mod driver;
mod error;
pub mod gameplay;
mod gameplay_cli;
mod groups;
mod inspect;
mod json;
#[cfg(feature = "export")]
mod manifest;
mod oracle;
mod pass;
mod reader;
mod reader_input;
mod report;
mod sink;
mod terminal;
#[cfg(feature = "vrfview")]
pub mod vrfview;
pub mod wire;

pub use checkpoints::{
    ActorListComparator, ActorListComparison, ActorListHistory, ActorListState,
    CheckpointComparator, CheckpointComparison, CheckpointEvent, CheckpointMetadata,
    CheckpointSummary, CheckpointTotals, ComparisonError,
};
pub use error::CliError as ReplayError;
pub use oracle::Verdict as ValidationVerdict;
pub use reader::{
    FieldDeclaration, PacketSchema, ReadError, ReadOptions, ReplayEvent, ReplayReader,
    ReplayRecords, ReplaySummary,
};
pub use reader_input::index::{CheckpointLocation, CheckpointReader};
pub use vrf_container::{EventChunk, Preamble};
pub use vrf_decode::OverlayErrorRow;
pub use vrf_export::{
    ActorRecord, CheckpointBlockRecord, CheckpointExportFieldRecord, CheckpointExportGroupRecord,
    CheckpointGuidEntryRecord, CheckpointIdentity, FieldRecord, FieldValue, MovementProvenance,
    MovementRecord, MovementSource, NetGuidRecord, PartialRecord,
    UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME,
};
pub use vrf_frame::{FrameSkips, FrameTimeRange};
pub use vrf_movement::MovementWire;
pub use vrf_net::stats::{FramingResiduals, NetStats};
pub use vrf_schema::{CheckpointTables, SchemaError, SchemaLimits};

/// Run the existing command-line dispatcher, including its stdout/stderr output.
///
/// `args[0]` is the program name. The result is the command's exit code; a
/// successful dispatch can return a failed validation verdict. Library users
/// wanting records without terminal output should use [`ReplayReader`].
pub fn run_cli(args: &[String]) -> Result<u8, ReplayError> {
    cli::run(args)
}
