#![forbid(unsafe_code)]

//! Per-table Parquet settings. The payload limits count logical bytes across
//! the whole open row group, including repeated references to shared strings.

use std::sync::{Arc, LazyLock};

use arrow_schema::{Schema, SchemaRef};

use crate::columns::Layout;
use crate::record::*;
use crate::writer::{MAX_BUFFERED_ROWS, Table, TableWriter};

pub use crate::schema::{
    ActorsTable, CheckpointActorsTable, CheckpointBlocksTable, CheckpointExportFieldsTable,
    CheckpointExportGroupsTable, CheckpointFieldsTable, CheckpointGuidEntriesTable,
    CheckpointNetGuidsTable, EventsTable, FieldsTable, MovementTable, NetGuidsTable, PartialsTable,
};

pub const DEFAULT_ROW_GROUP_SIZE: usize = 131_072;
pub const DEFAULT_MOVEMENT_ROW_GROUP_SIZE: usize = 262_144;
pub const DEFAULT_ACTOR_ROW_GROUP_SIZE: usize = DEFAULT_ROW_GROUP_SIZE;
pub const DEFAULT_NET_GUID_ROW_GROUP_SIZE: usize = DEFAULT_ROW_GROUP_SIZE;
pub const DEFAULT_EVENT_ROW_GROUP_SIZE: usize = DEFAULT_ROW_GROUP_SIZE;

const SMALL: usize = 8 << 20;
const LARGE: usize = 32 << 20;

macro_rules! table {
    ($name:ident => $writer:ident ($row:ty), $file:literal,
     $group:expr, $reserve:expr, $limit:expr, |$r:ident| $charge:expr,
     [$($dict:ident),+ $(,)?]) => {
        #[doc = concat!("Writer for `", $file, "`.")]
        pub type $writer<W> = TableWriter<$name, W>;

        impl Table for $name {
            type Row = $row;
            const FILE_NAME: &'static str = $file;
            const DEFAULT_ROW_GROUP_SIZE: usize = $group;
            const MAX_BUFFERED_BYTES: usize = $limit;
            const DICTIONARY_COLUMNS: &'static [&'static str] = &[$(stringify!($dict)),+];

            #[inline]
            fn retained_bytes($r: &Self::Row) -> usize {
                $charge
            }

            fn initial_capacity(batch_rows: usize) -> usize {
                batch_rows.min($reserve)
            }

            fn schema() -> SchemaRef {
                static SCHEMA: LazyLock<SchemaRef> =
                    LazyLock::new(|| Arc::new(Schema::new($name::fields())));
                Arc::clone(&SCHEMA)
            }
        }
    };
}

table!(
    FieldsTable => FieldWriter(FieldRecord), "fields.parquet",
    DEFAULT_ROW_GROUP_SIZE, MAX_BUFFERED_ROWS, LARGE, |r| r.variable_bytes(),
    [channel_index, actor_net_guid, group_path, handle, field_name, bit_count, value_i64, value_str]
);
table!(
    MovementTable => MovementWriter(MovementRecord), "movement.parquet",
    DEFAULT_MOVEMENT_ROW_GROUP_SIZE, MAX_BUFFERED_ROWS, 0, |_r| 0,
    [character_net_guid, vel_x, vel_y, vel_z, movement_state, move_type]
);
table!(
    ActorsTable => ActorWriter(ActorRecord), "actors.parquet",
    DEFAULT_ACTOR_ROW_GROUP_SIZE, 4096, SMALL, |r| r.variable_bytes(),
    [channel_index, event, class_path, archetype_path]
);
table!(
    NetGuidsTable => NetGuidWriter(NetGuidRecord), "net_guids.parquet",
    DEFAULT_NET_GUID_ROW_GROUP_SIZE, 4096, 0, |_r| 0,
    [path]
);
table!(
    EventsTable => EventWriter(EventRecord), "events.parquet",
    DEFAULT_EVENT_ROW_GROUP_SIZE, 256, SMALL, |r| [
        r.id.len(), r.group.len(), r.metadata.len(), r.raw_payload.len(),
        r.payload_name.as_deref().map_or(0, str::len),
    ].into_iter().fold(0, usize::saturating_add),
    [id, group, metadata, payload_size, word0, word1, payload_tag, payload_name]
);
table!(
    PartialsTable => PartialWriter(PartialRecord), "partials.parquet",
    DEFAULT_ROW_GROUP_SIZE, 256, SMALL, |r| r.raw_bits.len()
        .saturating_add(r.checkpoint_id.as_deref().map_or(0, str::len)),
    [source, checkpoint_id, payload_kind, reason]
);

table!(
    CheckpointFieldsTable => CheckpointFieldWriter(CheckpointFieldRecord), "checkpoint_fields.parquet",
    DEFAULT_ROW_GROUP_SIZE, MAX_BUFFERED_ROWS, LARGE, |r| saved_size(&r.checkpoint, r.field.variable_bytes()),
    [checkpoint_index, checkpoint_id, time_ms, group_path, handle, field_name, bit_count,
        raw_bits, value_i64, value_f64, value_str]
);
table!(
    CheckpointActorsTable => CheckpointActorWriter(CheckpointActorRecord), "checkpoint_actors.parquet",
    DEFAULT_ROW_GROUP_SIZE, 4096, SMALL, |r| saved_size(&r.checkpoint, r.actor.variable_bytes()),
    [checkpoint_id, channel_index, event, class_path, archetype_path, spawn_x, spawn_y, spawn_z, spawn_yaw]
);
table!(
    CheckpointNetGuidsTable => CheckpointNetGuidWriter(CheckpointNetGuidRecord), "checkpoint_net_guids.parquet",
    DEFAULT_ROW_GROUP_SIZE, 4096, LARGE, |r| saved_size(&r.checkpoint, r.net_guid.path.len()),
    [checkpoint_index, checkpoint_id, path]
);
table!(
    CheckpointBlocksTable => CheckpointBlockWriter(CheckpointBlockRecord), "checkpoint_blocks.parquet",
    DEFAULT_ROW_GROUP_SIZE, MAX_BUFFERED_ROWS, SMALL, |r| {
        let bytes = saved_size(&r.checkpoint, r.resolved_group_path.len());
        [
            &r.actor_archetype_path, &r.actor_archetype_outer_path, &r.actor_guid_path,
            &r.class_guid_path, &r.object_guid_path, &r.object_outer_path,
        ].into_iter().flatten().fold(bytes, |size, path| size.saturating_add(path.len()))
    },
    [checkpoint_id, class_net_guid, resolved_group_path, group_resolution_source,
        function_count_source, actor_archetype_path, actor_archetype_outer_path, actor_guid_path,
        class_guid_path, object_guid_path, object_outer_path, field_row_count]
);
table!(
    CheckpointGuidEntriesTable => CheckpointGuidEntryWriter(CheckpointGuidEntryRecord), "checkpoint_guid_entries.parquet",
    DEFAULT_ROW_GROUP_SIZE, MAX_BUFFERED_ROWS, SMALL, |r|
        saved_size(&r.checkpoint, r.literal_path.as_deref().map_or(0, str::len)),
    [checkpoint_id, literal_path, flags]
);
table!(
    CheckpointExportGroupsTable => CheckpointExportGroupWriter(CheckpointExportGroupRecord), "checkpoint_export_groups.parquet",
    DEFAULT_ROW_GROUP_SIZE, MAX_BUFFERED_ROWS, SMALL, |r| saved_size(&r.checkpoint, r.group_path.len()),
    [checkpoint_id, group_path]
);
table!(
    CheckpointExportFieldsTable => CheckpointExportFieldWriter(CheckpointExportFieldRecord), "checkpoint_export_fields.parquet",
    DEFAULT_ROW_GROUP_SIZE, MAX_BUFFERED_ROWS, SMALL, |r| saved_size(&r.checkpoint, r.rendered_name.len())
        .saturating_add(r.fname_base.as_deref().map_or(0, str::len)),
    [checkpoint_id, rendered_name, fname_kind, fname_base]
);

#[inline]
pub(crate) fn saved_size(identity: &CheckpointIdentity, bytes: usize) -> usize {
    bytes.saturating_add(identity.checkpoint_id.len())
}

/// Publication allowlist in output order.
pub const MAIN_TABLES: [&str; 6] = [
    FieldsTable::FILE_NAME,
    MovementTable::FILE_NAME,
    ActorsTable::FILE_NAME,
    NetGuidsTable::FILE_NAME,
    EventsTable::FILE_NAME,
    PartialsTable::FILE_NAME,
];

/// Additional files produced when checkpoint decoding is enabled.
pub const CHECKPOINT_TABLES: [&str; 7] = [
    CheckpointFieldsTable::FILE_NAME,
    CheckpointActorsTable::FILE_NAME,
    CheckpointNetGuidsTable::FILE_NAME,
    CheckpointBlocksTable::FILE_NAME,
    CheckpointGuidEntriesTable::FILE_NAME,
    CheckpointExportGroupsTable::FILE_NAME,
    CheckpointExportFieldsTable::FILE_NAME,
];

pub const MANIFEST: &str = "manifest.json";

pub fn output_names(checkpoints: bool) -> impl Iterator<Item = &'static str> {
    MAIN_TABLES
        .into_iter()
        .chain(CHECKPOINT_TABLES.into_iter().take(if checkpoints {
            CHECKPOINT_TABLES.len()
        } else {
            0
        }))
        .chain([MANIFEST])
}
