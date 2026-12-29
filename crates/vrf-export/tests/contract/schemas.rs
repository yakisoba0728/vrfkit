#![forbid(unsafe_code)]

//! Independent column and writer contracts. A trailing question mark marks
//! a nullable field. dict is Dictionary<Int32, Utf8>, never plain text.

use std::fs::File;
use std::sync::Arc;

use arrow_schema::{DataType, Schema, SchemaRef};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use vrf_export::{schema::*, *};
use vrf_testkit::TestDir;

const FIELDS: &str = "
    time_ms:u32 packet_id:u32 channel_index:u32 actor_net_guid:u32 object_net_guid:u32?
    group_path:dict handle:u32 field_name:dict? compatible_checksum:u32? bit_count:u32
    raw_bits:bytes? value_i64:i64? value_f64:f64? value_bool:bool? value_str:dict?";
const MOVEMENT: &str = "
    time_ms:u32 packet_id:u32 character_net_guid:u32 pos_x:f32 pos_y:f32 pos_z:f32
    yaw:f32 pitch:f32 vel_x:f32 vel_y:f32 vel_z:f32 timestamp:u32 movement_state:u8 move_type:u8";
const ACTORS: &str = "
    time_ms:u32 packet_id:u32 channel_index:u32 actor_net_guid:u32 event:str
    class_path:dict? archetype_path:dict? spawn_x:f32? spawn_y:f32? spawn_z:f32?
    spawn_pitch:f32? spawn_yaw:f32? spawn_roll:f32? spawn_vx:f32? spawn_vy:f32? spawn_vz:f32?";
const GUIDS: &str = "net_guid:u32 path:dict outer_net_guid:u32?";
const EVENTS: &str = "
    id:str group:dict metadata:str time1:u32 time2:u32 payload_size:i32 raw_payload:bytes
    word0:u32? word1:u32? payload_tag:u32? payload_name:str? payload_seconds:f32?";
const PARTIALS: &str = "
    source:str checkpoint_id:str? payload_kind:str reason:str source_packet_id:i32
    source_payload_bit_offset:i64 rejection_packet_id:i32? channel_index:u32 channel_sequence:i32
    open:bool close:bool dormant:bool replication_paused:bool reliable:bool partial:bool
    partial_initial:bool partial_final:bool has_package_map_exports:bool has_must_be_mapped_guids:bool
    close_reason:u8 source_payload_bit_count:i32 bit_count:u64 raw_bits:bytes";
const BLOCKS: &str = "
    block_index:u32 time_ms:u32 packet_id:u32 channel_index:u32 actor_net_guid:u32
    object_net_guid:u32? class_net_guid:u32? outer_net_guid:u32? has_rep_layout:bool is_actor:bool
    is_deleted:bool is_stably_named:bool delete_flags:u8 resolved_group_path:str
    group_resolution_source:str group_declared:bool resolution_memo_hit:bool function_count:u32
    function_count_source:str actor_archetype_path:str? actor_archetype_outer_path:str?
    actor_guid_path:str? class_guid_path:str? object_guid_path:str? object_outer_path:str?
    field_row_start:u64 field_row_count:u32";
const ENTRIES: &str = "
    ordinal:u32 net_guid:u32 outer_net_guid:u32 path_is_string:bool literal_path:str?
    name_index:u32? flags:u8";
const GROUPS: &str = "ordinal:u32 path_name_index:u32 group_path:str declared_slots:u32";
const SLOTS: &str = "
    group_ordinal:u32 path_name_index:u32 slot:u32 handle:u32 compatible_checksum:u32
    rendered_name:str exported_flag:u8 fname_kind:u8 fname_base:str? fname_index:u32? fname_number:i32?";

fn column_type(kind: &str) -> DataType {
    use DataType::*;
    match kind {
        "u8" => UInt8,
        "u32" => UInt32,
        "u64" => UInt64,
        "i32" => Int32,
        "i64" => Int64,
        "f32" => Float32,
        "f64" => Float64,
        "str" => Utf8,
        "bool" => Boolean,
        "bytes" => Binary,
        "dict" => Dictionary(Box::new(Int32), Box::new(Utf8)),
        _ => panic!("unknown type {kind}"),
    }
}

fn check<T: Table>(
    name: &str,
    owned: Schema,
    shared: SchemaRef,
    payload: &str,
    dictionaries: &str,
    budget_mib: usize,
) {
    assert_eq!(T::FILE_NAME, format!("{name}.parquet"));
    assert_eq!(&owned, shared.as_ref());
    assert!(Arc::ptr_eq(&T::schema(), &shared));
    assert!(owned.metadata().is_empty());
    let prefix = if name.starts_with("checkpoint_") {
        "checkpoint_index:u32 checkpoint_id:str"
    } else {
        ""
    };
    let columns = prefix
        .split_whitespace()
        .chain(payload.split_whitespace())
        .collect::<Vec<_>>();
    assert_eq!(columns.len(), owned.fields().len(), "{name}");
    for (encoded, field) in columns.into_iter().zip(owned.fields()) {
        let (key, ty) = encoded.split_once(':').unwrap();
        assert_eq!(key, field.name(), "{name}");
        assert_eq!(
            field.data_type(),
            &column_type(ty.trim_end_matches('?')),
            "{name}.{key}"
        );
        assert_eq!(field.is_nullable(), ty.ends_with('?'), "{name}.{key}");
        assert!(field.metadata().is_empty());
        assert!(!field.dict_is_ordered().unwrap_or_default());
    }
    assert_eq!(
        T::DEFAULT_ROW_GROUP_SIZE,
        if name == "movement" { 262_144 } else { 131_072 }
    );
    assert_eq!(T::MAX_BUFFERED_BYTES, budget_mib << 20);
    assert_eq!(
        T::DICTIONARY_COLUMNS,
        dictionaries.split_whitespace().collect::<Vec<_>>()
    );
    assert_eq!(T::build_batch(&[]).unwrap().schema(), shared);

    let dir = TestDir::temp();
    let path = dir.join(T::FILE_NAME);
    let writer = TableWriter::<T, _>::new(File::create_new(&path).unwrap()).unwrap();
    let stats = writer.close().unwrap();
    let file = File::open(path).unwrap();
    assert_eq!(stats.bytes, file.metadata().unwrap().len());
    assert!(stats.bytes > 8);
    assert_eq!((stats.rows, stats.row_groups), (0, 0));
    let builder = ParquetRecordBatchReaderBuilder::try_new(file).unwrap();
    assert_eq!(builder.schema(), &shared, "{name}");
    assert_eq!(builder.metadata().num_row_groups(), 0);
    assert_eq!(builder.metadata().file_metadata().num_rows(), 0);
    assert!(builder.build().unwrap().next().is_none());
}

#[test]
fn main_layouts_and_empty_outputs() {
    check::<FieldsTable>(
        "fields",
        fields_schema(),
        fields_schema_ref(),
        FIELDS,
        "channel_index actor_net_guid group_path handle field_name bit_count value_i64 value_str",
        32,
    );
    check::<MovementTable>(
        "movement",
        movement_schema(),
        movement_schema_ref(),
        MOVEMENT,
        "character_net_guid vel_x vel_y vel_z movement_state move_type",
        0,
    );
    check::<ActorsTable>(
        "actors",
        actors_schema(),
        actors_schema_ref(),
        ACTORS,
        "channel_index event class_path archetype_path",
        8,
    );
    check::<NetGuidsTable>(
        "net_guids",
        net_guids_schema(),
        net_guids_schema_ref(),
        GUIDS,
        "path",
        0,
    );
    check::<EventsTable>(
        "events",
        events_schema(),
        events_schema_ref(),
        EVENTS,
        "id group metadata payload_size word0 word1 payload_tag payload_name",
        8,
    );
    check::<PartialsTable>(
        "partials",
        partials_schema(),
        partials_schema_ref(),
        PARTIALS,
        "source checkpoint_id payload_kind reason",
        8,
    );
}

#[test]
fn checkpoint_layouts_and_empty_outputs() {
    check::<CheckpointFieldsTable>(
        "checkpoint_fields",
        checkpoint_fields_schema(),
        checkpoint_fields_schema_ref(),
        FIELDS,
        "checkpoint_index checkpoint_id time_ms group_path handle field_name bit_count raw_bits value_i64 value_f64 value_str",
        32,
    );
    check::<CheckpointActorsTable>(
        "checkpoint_actors",
        checkpoint_actors_schema(),
        checkpoint_actors_schema_ref(),
        ACTORS,
        "checkpoint_id channel_index event class_path archetype_path spawn_x spawn_y spawn_z spawn_yaw",
        8,
    );
    check::<CheckpointNetGuidsTable>(
        "checkpoint_net_guids",
        checkpoint_net_guids_schema(),
        checkpoint_net_guids_schema_ref(),
        GUIDS,
        "checkpoint_index checkpoint_id path",
        32,
    );
    check::<CheckpointBlocksTable>("checkpoint_blocks", checkpoint_blocks_schema(), checkpoint_blocks_schema_ref(), BLOCKS,
        "checkpoint_id class_net_guid resolved_group_path group_resolution_source function_count_source
         actor_archetype_path actor_archetype_outer_path actor_guid_path class_guid_path object_guid_path
         object_outer_path field_row_count", 8);
    check::<CheckpointGuidEntriesTable>(
        "checkpoint_guid_entries",
        checkpoint_guid_entries_schema(),
        checkpoint_guid_entries_schema_ref(),
        ENTRIES,
        "checkpoint_id literal_path flags",
        8,
    );
    check::<CheckpointExportGroupsTable>(
        "checkpoint_export_groups",
        checkpoint_export_groups_schema(),
        checkpoint_export_groups_schema_ref(),
        GROUPS,
        "checkpoint_id group_path",
        8,
    );
    check::<CheckpointExportFieldsTable>(
        "checkpoint_export_fields",
        checkpoint_export_fields_schema(),
        checkpoint_export_fields_schema_ref(),
        SLOTS,
        "checkpoint_id rendered_name fname_kind fname_base",
        8,
    );
}
