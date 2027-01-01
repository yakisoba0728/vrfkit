#![forbid(unsafe_code)]

//! Bounded Parquet export of borrowed replay rows.
//!
//! [TableWriter] accepts individual rows, slices borrowed during a packet
//! callback, or owned buffers. [MainWriters] and [CheckpointWriters] keep
//! unrelated streams separate until the final partial-fragment table.
//! File publication and destination rollback belong to the native caller.
//!
//! ```
//! #![forbid(unsafe_code)]
//! use vrf_export::{ActorRecord, ActorWriter, ExportError};
//! let mut output = Vec::new();
//! let mut actors = ActorWriter::new(&mut output)?;
//! actors.push(ActorRecord { event: "close", ..Default::default() })?;
//! let stats = actors.finish()?;
//! assert_eq!(stats.rows, 1);
//! assert_eq!(stats.bytes, output.len() as u64);
//! # Ok::<(), ExportError>(())
//! ```

pub mod analytics;
mod columns;
mod encode;
mod error;
pub mod manifest;
pub mod ndjson;
pub mod schema;
mod stream;
pub mod tables;
pub mod writer;

pub use error::ExportError;
pub use manifest::{Manifest, PRODUCER_VERSION};
pub use stream::*;
pub use tables::*;
pub use vrf_records::{record, record::*};
pub use writer::{FileStats, Table, TableWriter};
