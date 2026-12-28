//! Streaming Parquet writers for replay records.
//!
//! [`record`] types and [`ExportError`] are always available. The `parquet`
//! feature adds the Arrow schemas and writer machinery. Each table feature
//! enables its own writer and implies `parquet`.
//!
//! Default features include `fields`, `movement`, `actors`, `net-guids`,
//! `events`, `partials` and the seven `checkpoint-context` tables.
//! `snappy` optionally adds codec support. Writers use ZSTD.
//!
//! Each field row populates at most one of four nullable value columns.
//! Arrow batches stay smaller than the default row groups (131,072 rows,
//! or 262,144 for movement). Payload budgets may close a group early.

#![forbid(unsafe_code)]

#[cfg(any(
    feature = "fields",
    feature = "actors",
    feature = "net-guids",
    feature = "events",
    feature = "checkpoint-context"
))]
mod dictionary;
mod error;
pub mod record;
#[cfg(feature = "parquet")]
pub mod schema;
#[cfg(feature = "parquet")]
pub mod tables;
#[cfg(feature = "parquet")]
pub mod writer;

pub use error::ExportError;
pub use record::{
    ActorRecord, CheckpointActorRecord, CheckpointBlockRecord, CheckpointExportFieldRecord,
    CheckpointExportGroupRecord, CheckpointFieldRecord, CheckpointGuidEntryRecord,
    CheckpointIdentity, CheckpointNetGuidRecord, EventRecord, FieldRecord, FieldValue,
    MovementProvenance, MovementRecord, MovementSource, NetGuidRecord, PartialRecord,
    UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME,
};
#[cfg(feature = "checkpoint-context")]
pub use tables::checkpoints::{
    CheckpointActorWriter, CheckpointActorsTable, CheckpointBlockWriter, CheckpointBlocksTable,
    CheckpointExportFieldWriter, CheckpointExportFieldsTable, CheckpointExportGroupWriter,
    CheckpointExportGroupsTable, CheckpointFieldWriter, CheckpointFieldsTable,
    CheckpointGuidEntriesTable, CheckpointGuidEntryWriter, CheckpointNetGuidWriter,
    CheckpointNetGuidsTable,
};

#[cfg(feature = "actors")]
pub use tables::actors::{ActorWriter, ActorsTable, DEFAULT_ACTOR_ROW_GROUP_SIZE};
#[cfg(feature = "events")]
pub use tables::events::{DEFAULT_EVENT_ROW_GROUP_SIZE, EventWriter, EventsTable};
#[cfg(feature = "fields")]
pub use tables::fields::{DEFAULT_ROW_GROUP_SIZE, FieldWriter, FieldsTable};
#[cfg(feature = "movement")]
pub use tables::movement::{DEFAULT_MOVEMENT_ROW_GROUP_SIZE, MovementTable, MovementWriter};
#[cfg(feature = "net-guids")]
pub use tables::net_guids::{DEFAULT_NET_GUID_ROW_GROUP_SIZE, NetGuidWriter, NetGuidsTable};
#[cfg(feature = "partials")]
pub use tables::partials::{PartialWriter, PartialsTable};
#[cfg(feature = "parquet")]
pub use writer::{Table, TableWriter};
