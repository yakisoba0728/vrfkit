#![forbid(unsafe_code)]

//! Streaming replay decoding. Each read owns its schema, network state, field
//! plans and packet buffers. The callbacks lend these results in physical order.
//! Checkpoint namespaces are independent even when two snapshots share an ID.
//!
//! ```
//! #![forbid(unsafe_code)]
//! use std::convert::Infallible;
//! use vrf_engine::{ReplayEvent, ReplayReader};
//!
//! # let bytes = vrf_testkit::replay_preamble();
//! let mut fields = 0;
//! let summary = ReplayReader::default().read(&bytes, &mut |event: ReplayEvent<'_>| {
//!     if let ReplayEvent::Records(rows) = event {
//!         fields += rows.fields.len() as u64;
//!     }
//!     Ok::<_, Infallible>(())
//! })?;
//! assert_eq!(fields, summary.field_rows);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! All events are provisional until the call succeeds. Use [RecordSink] to
//! finalize a projection only after all streams have finished. Metadata,
//! diagnostics and rows can contain private data. Keep them local.

#[cfg(feature = "browser")]
pub mod browser;
mod comparison;
mod counters;
mod diagnostics;
mod event;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
mod index;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
mod native;
mod packet;
mod reader;
pub mod seek;
mod source;
mod stream;
mod summary;
mod walk;

pub use comparison::{
    ActorListComparator, ActorListComparison, ActorListHistory, ActorListState,
    CheckpointComparator, CheckpointComparison, ComparisonError,
};
pub use counters::{DecodeStats, PlayerIdentity, SchemaStats};
pub use diagnostics::{
    FailureAggregate, FailureCell, FailureKey, FailureSample, MAX_FAILURE_CELLS,
    MAX_SAMPLE_PAYLOAD_BYTES, MAX_SAMPLES_PER_CELL,
};
pub use event::*;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub use index::{CheckpointLocation, CheckpointReader};
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub use native::{MainStats, ReplayFile, TableBatch, TableEvent};
pub use packet::may_follow_rpc_params;
pub use reader::{CheckpointMode, ReadOptions, ReplayReader};
pub use summary::*;
pub use vrf_base::{ByteLimit, Fault, ReadError};
pub use vrf_container::{EventChunk, Preamble};
pub use vrf_decode::{
    Counts, MovementMode, Observation, OverlayErrorReport, OverlayErrorRow, OverlayStats, Route,
    Routes,
};
pub use vrf_net::{FrameSkips, FrameTimeRange, NetStats};
pub use vrf_records::{FieldDeclaration, MovementWire, PacketSchema, SchemaLimits};
