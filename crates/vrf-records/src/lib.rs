#![forbid(unsafe_code)]

//! Replay-local field declarations, object mappings and plain decoded rows.
//!
//! Each stream owns a [Registry]. An end-of-packet [PacketSchema] borrows
//! its current declarations. Cloning a [FieldRecord] detaches evidence,
//! including the name and checksum that were visible during decoding.
//!
//! ```
//! # #![forbid(unsafe_code)]
//! use vrf_base::Cursor;
//! use vrf_records::{Registry, SchemaError};
//! use vrf_testkit::schema::{Group, Guid, Snapshot};
//! use vrf_testkit::frame::Frame;
//!
//! let exports = Snapshot {
//!     guids: vec![Guid::new(7, 0, "Switch")],
//!     groups: vec![Group::new(1, "S.Switch", 4).field(2, "Enabled", 9)],
//! };
//! let bytes = Frame::new(1.0).schema(&exports).encode();
//! let mut input = Cursor::new(&bytes);
//! input.skip_bits(64)?; // Skip the level index and frame clock.
//! let mut registry = Registry::new();
//! let counts = registry.apply(&mut input)?;
//! assert_eq!(counts.guid_exports, 1);
//! let schema = registry.packet_schema();
//! assert_eq!(schema.slot_count("S.Switch"), Some(4));
//! assert_eq!(schema.field("S.Switch", 1), None);
//! assert_eq!(schema.field("S.Switch", 2), Some(("Enabled", 9)));
//! assert_eq!(schema.guid(7), Some(("Switch", None)));
//! # Ok::<(), SchemaError>(())
//! ```

mod checkpoint;
mod checksum;
mod declaration;
pub mod hash;
mod packet;
mod path;
mod policy;
pub mod record;
mod registry;
mod wire;

pub use checkpoint::{
    CheckpointDeclaration, CheckpointPathMode, CheckpointReadError, CheckpointTableSink,
    CheckpointTables, read_checkpoint_declarations, read_checkpoint_tables,
    read_checkpoint_tables_with_sink, read_checkpoint_tables_with_sink_mode,
};
pub use checksum::{enum_checksum, indexed_property_checksum, property_checksum};
pub use declaration::{ExportFlags, NetFieldExport, NetFieldExportGroup, NetGuid, NetGuidEntry};
pub use hash::{FxHashMap, FxHashSet};
pub use packet::{FieldDeclaration, PacketSchema};
pub use path::{
    CLASS_NET_CACHE_SUFFIX, combined_candidate, find_class_net_cache_key, find_replay_path_key,
    for_each_replay_path_key, has_path_separator,
};
pub use policy::{SchemaError, SchemaLimits};
pub use record::*;
pub use registry::Registry;
pub use wire::{
    ExportCounts, FieldExportCommand, load_object, read_export_guids, read_net_field_exports,
    read_net_field_exports_with,
};
