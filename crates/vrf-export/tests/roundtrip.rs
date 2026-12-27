//! Round-trip tests for the Parquet writers: values and nulls survive, row
//! groups are cut at the row-group size, and each file's dictionary pages match
//! its table's `DICTIONARY_COLUMNS`. Gated on the five main table features (the
//! default), so `--no-default-features` still builds this target.

#![forbid(unsafe_code)]
#![cfg(all(
    feature = "fields",
    feature = "movement",
    feature = "actors",
    feature = "net-guids",
    feature = "events"
))]

use std::fs;
use std::path::{Path, PathBuf};

use arrow_array::cast::AsArray;
use arrow_array::types::{
    ArrowPrimitiveType, Float32Type, Int32Type, Int64Type, UInt8Type, UInt32Type,
};
use arrow_array::{Array, ArrayAccessor, ArrayRef, RecordBatch, StringArray};
use arrow_schema::DataType;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::file::reader::{FileReader, SerializedFileReader};

use vrf_export::{
    ActorRecord, ActorsTable, EventRecord, EventsTable, FieldRecord, FieldValue, FieldWriter,
    FieldsTable, MovementRecord, MovementTable, MovementWriter, NetGuidRecord, NetGuidsTable,
    Table, TableWriter,
};

/// CI reads the `interop` subdirectory of `VRFKIT_INTEROP_DIR`.
fn test_dir() -> PathBuf {
    let dir = std::env::var_os("VRFKIT_INTEROP_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("vrf-export"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_field_record(i: u32) -> FieldRecord {
    FieldRecord {
        time_ms: i * 10,
        packet_id: i,
        channel_index: i % 8,
        actor_net_guid: 1000 + (i % 20),
        // Every third record describes the actor itself, the rest a subobject.
        object_net_guid: if i % 3 == 0 { None } else { Some(9000 + i) },
        group_path: format!("Group_{}", i % 5).into(),
        handle: i % 64,
        field_name: if i % 3 == 0 {
            None
        } else {
            Some(format!("Field_{}", i % 10).into())
        },
        compatible_checksum: None,
        bit_count: (i % 128) + 1,
        raw_bits: if i % 4 == 0 {
            None
        } else {
            Some(vec![(i & 0xFF) as u8; ((i % 16) + 1) as usize].into())
        },
        value: match i % 5 {
            0 => FieldValue::I64(i as i64 * 100),
            1 => FieldValue::F64(i as f64 * 0.1),
            2 => FieldValue::Bool(i % 2 == 0),
            3 => FieldValue::Str(format!("val_{}", i)),
            _ => FieldValue::None,
        },
    }
}

fn make_movement_record(i: u32) -> MovementRecord {
    MovementRecord {
        time_ms: i * 16,
        packet_id: i / 2,
        character_net_guid: 100 + (i % 10),
        pos_x: i as f32 * 1.5,
        pos_y: i as f32 * 2.0,
        pos_z: 100.0 + (i as f32 * 0.1),
        yaw: ((i % 360) as f32) - 180.0,
        pitch: ((i % 180) as f32) - 90.0,
        vel_x: if i % 3 == 0 { 0.0 } else { i as f32 },
        vel_y: if i % 3 == 1 { 0.0 } else { -(i as f32) },
        vel_z: 0.0,
        // All three vary, so a round trip tells a real copy from a constant.
        timestamp: i * 3,
        movement_state: (i % 5) as u8,
        move_type: (i % 2) as u8,
    }
}

#[test]
fn zero_row_group_size_returns_a_controlled_error() {
    let path = test_dir().join("zero_row_group_size.parquet");
    let file = fs::File::create(path).unwrap();

    assert!(FieldWriter::with_row_group_size(file, 0).is_err());
}

#[cfg(feature = "checkpoint-context")]
#[test]
fn repeated_checkpoint_id_cannot_overflow_an_arrow_string_column() {
    use vrf_export::{
        CheckpointActorRecord, CheckpointActorsTable, CheckpointIdentity, ExportError,
    };

    // One shared allocation, but the Arrow column would need 2^31 bytes.
    let row = CheckpointActorRecord {
        checkpoint: CheckpointIdentity::new(0, "x".repeat(256 * 1024)),
        actor: ActorRecord::default(),
    };
    let rows = vec![row; 8192];
    assert!(matches!(
        CheckpointActorsTable::build_batch(&rows),
        Err(ExportError::Usage(_))
    ));
}

#[cfg(feature = "checkpoint-context")]
#[test]
fn streamed_checkpoint_ids_count_once_per_row_even_when_shared() {
    use vrf_export::{CheckpointActorRecord, CheckpointActorsTable, CheckpointIdentity};

    let row = CheckpointActorRecord {
        checkpoint: CheckpointIdentity::new(0, "x".repeat(256 * 1024)),
        actor: ActorRecord::default(),
    };
    let path = write_rows::<CheckpointActorsTable>("long_id", 8192, vec![row; 33], true);
    assert_eq!(row_groups(&path), [32, 1]);
}

fn read_all_batches(path: &Path) -> Vec<RecordBatch> {
    let file = fs::File::open(path).unwrap();
    let reader = ParquetRecordBatchReaderBuilder::try_new(file)
        .unwrap()
        .build()
        .unwrap();
    reader.collect::<Result<Vec<_>, _>>().unwrap()
}

fn write_rows<T: Table>(
    name: &str,
    row_group_size: usize,
    rows: impl IntoIterator<Item = T::Row>,
    one_batch: bool,
) -> PathBuf {
    let path = test_dir().join(format!("{name}.parquet"));
    let file = fs::File::create(&path).unwrap();
    let mut writer = TableWriter::<T, fs::File>::with_row_group_size(file, row_group_size).unwrap();
    if one_batch {
        writer.push_batch(rows).unwrap();
    } else {
        for row in rows {
            writer.push(row).unwrap();
        }
    }
    writer.finish().unwrap();
    path
}

fn roundtrip<T: Table>(name: &str, rows: impl IntoIterator<Item = T::Row>) -> RecordBatch {
    let mut batches = read_all_batches(&write_rows::<T>(name, 1024, rows, false));
    assert_eq!(batches.len(), 1, "{name}: one batch expected");
    batches.remove(0)
}

fn col<'a>(batch: &'a RecordBatch, name: &str) -> &'a ArrayRef {
    batch
        .column_by_name(name)
        .unwrap_or_else(|| panic!("no column named {name}"))
}

#[track_caller]
fn values<T: ArrowPrimitiveType>(
    batch: &RecordBatch,
    name: &str,
    expected: impl IntoIterator<Item = Option<T::Native>>,
) {
    let actual = col(batch, name).as_primitive::<T>().iter();
    assert_eq!(
        actual.collect::<Vec<_>>(),
        expected.into_iter().collect::<Vec<_>>(),
        "{name}"
    );
}

#[track_caller]
fn dictionary<'a>(
    batch: &RecordBatch,
    name: &str,
    expected: impl IntoIterator<Item = Option<&'a str>>,
) {
    let dict = col(batch, name).as_dictionary::<Int32Type>();
    let strings = dict.downcast_dict::<StringArray>().unwrap();
    let actual = (0..batch.num_rows()).map(|i| dict.is_valid(i).then(|| strings.value(i)));
    assert_eq!(
        actual.collect::<Vec<_>>(),
        expected.into_iter().collect::<Vec<_>>(),
        "{name}"
    );
}

#[test]
fn field_roundtrip_basic() {
    let batch = roundtrip::<FieldsTable>("field_roundtrip_basic", (0..50).map(make_field_record));
    assert_eq!(batch.num_rows(), 50);
    values::<UInt32Type>(&batch, "time_ms", (0..50).map(|i| Some(i * 10)));
}

#[test]
fn field_null_preservation() {
    let batch = roundtrip::<FieldsTable>(
        "field_null_preservation",
        [
            make_field_record(0),
            FieldRecord {
                // The top handle: array-truncation rows may use it.
                handle: u32::MAX,
                field_name: Some("Health".into()),
                raw_bits: Some(vec![0xAB].into()),
                value: FieldValue::Str("hello".into()),
                ..make_field_record(1)
            },
            // A zero-bit recovered RPC can have an empty body, while a
            // zero-bit marker can omit the payload entirely.
            FieldRecord {
                bit_count: 0,
                raw_bits: Some(Default::default()),
                value: FieldValue::None,
                ..make_field_record(2)
            },
            FieldRecord {
                bit_count: 0,
                raw_bits: None,
                value: FieldValue::None,
                ..make_field_record(3)
            },
        ],
    );

    values::<UInt32Type>(&batch, "handle", [0, u32::MAX, 2, 3].map(Some));
    values::<UInt32Type>(&batch, "bit_count", [1, 2, 0, 0].map(Some));
    dictionary(
        &batch,
        "field_name",
        [None, Some("Health"), Some("Field_2"), None],
    );
    let raw = col(&batch, "raw_bits").as_binary::<i32>();
    assert_eq!(
        raw.iter().collect::<Vec<_>>(),
        [None, Some(&[0xAB][..]), Some(&[]), None]
    );
    values::<Int64Type>(&batch, "value_i64", [Some(0), None, None, None]);
    dictionary(&batch, "value_str", [None, Some("hello"), None, None]);
    for name in ["value_f64", "value_bool"] {
        assert_eq!(col(&batch, name).null_count(), 4, "{name}");
    }
}

#[test]
fn field_binary_preservation() {
    // Every byte value, 0x00 included.
    let payload: Vec<u8> = (0..=255).collect();
    let batch = roundtrip::<FieldsTable>(
        "field_binary_preservation",
        [FieldRecord {
            bit_count: 256 * 8,
            raw_bits: Some(payload.clone().into()),
            ..make_field_record(0)
        }],
    );

    let raw_bits = col(&batch, "raw_bits").as_binary::<i32>();
    assert_eq!(raw_bits.value(0), payload.as_slice());
    let bit_count = col(&batch, "bit_count").as_primitive::<UInt32Type>();
    assert_eq!(bit_count.value(0), 256 * 8);
}

#[test]
fn group_path_runs_keep_exact_parquet_bytes_across_batches() {
    use std::sync::Arc;

    use arrow_array::builder::StringDictionaryBuilder;
    use arrow_schema::Schema;
    use vrf_export::ExportError;
    use vrf_export::writer::MAX_BUFFERED_ROWS;

    struct ElementwiseFields;
    impl Table for ElementwiseFields {
        type Row = FieldRecord;
        const DEFAULT_ROW_GROUP_SIZE: usize = FieldsTable::DEFAULT_ROW_GROUP_SIZE;
        const DICTIONARY_COLUMNS: &'static [&'static str] = FieldsTable::DICTIONARY_COLUMNS;

        fn schema() -> Arc<Schema> {
            FieldsTable::schema()
        }

        fn build_batch(rows: &[FieldRecord]) -> Result<RecordBatch, ExportError> {
            let batch = FieldsTable::build_batch(rows)?;
            let mut columns = batch.columns().to_vec();
            let mut builder = StringDictionaryBuilder::<Int32Type>::with_capacity(
                rows.len(),
                256,
                rows.len() * 20,
            );
            builder.extend(rows.iter().map(|row| Some(row.group_path.as_ref())));
            columns[batch.schema().index_of("group_path").unwrap()] = Arc::new(builder.finish());
            RecordBatch::try_new(batch.schema(), columns)
                .map_err(|error| ExportError::Parquet(error.into()))
        }
    }

    fn encode<T: Table<Row = FieldRecord>>(rows: &[FieldRecord], group_size: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut writer = TableWriter::<T, _>::with_row_group_size(&mut bytes, group_size).unwrap();
        writer.push_batch(rows.iter().cloned()).unwrap();
        writer.finish().unwrap();
        bytes
    }

    let shared: Arc<str> = Arc::from("shared group");
    let rows: Vec<_> = (0..2 * MAX_BUFFERED_ROWS + 19)
        .map(|i| FieldRecord {
            // Runs cross both the Arrow batch and custom row-group boundary;
            // equal strings also arrive through different allocations.
            group_path: match i % 23 {
                0..=7 => shared.clone(),
                8..=15 => Arc::from("same text, distinct allocation"),
                16..=20 => Arc::from(""),
                _ => Arc::from(format!("singleton-{i}")),
            },
            ..make_field_record(i as u32)
        })
        .collect();
    for group_size in [
        1_024,
        MAX_BUFFERED_ROWS + 7,
        FieldsTable::DEFAULT_ROW_GROUP_SIZE,
    ] {
        let actual = encode::<FieldsTable>(&rows, group_size);
        let expected = encode::<ElementwiseFields>(&rows, group_size);
        assert_eq!(actual.len(), expected.len());
        assert!(
            actual == expected,
            "Parquet bytes differ at row-group size {group_size}"
        );
    }
}

#[test]
fn movement_keeps_column_order_narrow_types_and_exact_values() {
    let extreme = MovementRecord {
        pos_x: std::f32::consts::PI,
        pos_y: -std::f32::consts::E,
        pos_z: f32::MIN_POSITIVE,
        vel_x: f32::MAX,
        vel_y: f32::MIN,
        timestamp: u32::MAX,
        movement_state: u8::MAX,
        move_type: 1,
        ..make_movement_record(20)
    };
    let rows: Vec<MovementRecord> = (0..20).map(make_movement_record).chain([extreme]).collect();
    let batch = roundtrip::<MovementTable>("movement_roundtrip", rows.iter().copied());
    assert_eq!(batch.num_rows(), rows.len());

    use DataType::{Float32, UInt8, UInt32};
    let schema = batch.schema();
    // Movement consumers rely on positional columns and narrow integers.
    let columns = [
        ("time_ms", UInt32),
        ("packet_id", UInt32),
        ("character_net_guid", UInt32),
        ("pos_x", Float32),
        ("pos_y", Float32),
        ("pos_z", Float32),
        ("yaw", Float32),
        ("pitch", Float32),
        ("vel_x", Float32),
        ("vel_y", Float32),
        ("vel_z", Float32),
        ("timestamp", UInt32),
        ("movement_state", UInt8),
        ("move_type", UInt8),
    ];
    assert_eq!(schema.fields().len(), columns.len());
    for (field, (name, kind)) in schema.fields().iter().zip(columns) {
        assert_eq!(field.name(), name);
        assert_eq!(field.data_type(), &kind, "{name}");
        assert!(!field.is_nullable(), "{name}");
        assert_eq!(col(&batch, name).null_count(), 0, "{name}");
    }

    let floats = [
        "pos_x", "pos_y", "pos_z", "yaw", "pitch", "vel_x", "vel_y", "vel_z",
    ]
    .map(|name| col(&batch, name).as_primitive::<Float32Type>());
    let ints = ["time_ms", "packet_id", "character_net_guid", "timestamp"]
        .map(|name| col(&batch, name).as_primitive::<UInt32Type>());
    for (i, r) in rows.iter().enumerate() {
        let expected = [
            r.pos_x, r.pos_y, r.pos_z, r.yaw, r.pitch, r.vel_x, r.vel_y, r.vel_z,
        ];
        assert_eq!(
            floats.map(|c| c.value(i).to_bits()),
            expected.map(f32::to_bits),
            "row {i}"
        );
        assert_eq!(
            ints.map(|c| c.value(i)),
            [r.time_ms, r.packet_id, r.character_net_guid, r.timestamp],
            "row {i}"
        );
    }
    values::<UInt8Type>(
        &batch,
        "movement_state",
        rows.iter().map(|r| Some(r.movement_state)),
    );
    values::<UInt8Type>(&batch, "move_type", rows.iter().map(|r| Some(r.move_type)));
}

/// Write the files python_interop.py verifies.
#[test]
fn write_interop_files() {
    let dir = test_dir().join("interop");
    fs::create_dir_all(&dir).unwrap();

    let file = fs::File::create(dir.join("fields_interop.parquet")).unwrap();
    let mut writer = FieldWriter::with_row_group_size(file, 4096).unwrap();
    writer
        .push_batch((0..10_000).map(make_field_record))
        .unwrap();
    writer.finish().unwrap();

    let file = fs::File::create(dir.join("movement_interop.parquet")).unwrap();
    let mut writer = MovementWriter::with_row_group_size(file, 8192).unwrap();
    writer
        .push_batch((0..50_000).map(make_movement_record))
        .unwrap();
    writer.finish().unwrap();
}

fn make_actor_record(i: u32, is_open: bool) -> ActorRecord {
    let agent = i % 5;
    let base = format!("/Game/Characters/Agent_{agent}/Agent_{agent}_PC");
    let rotated = is_open && i % 2 == 0;
    ActorRecord {
        time_ms: i * 16,
        packet_id: i / 2,
        channel_index: i % 64,
        actor_net_guid: 2000 + i,
        event: if is_open { "open" } else { "close" },
        class_path: (i % 4 != 0).then(|| format!("{base}.Agent_{agent}_PC_C").into()),
        archetype_path: (is_open && i % 3 != 0)
            .then(|| format!("{base}.Default__Agent_{agent}_PC_C").into()),
        spawn_x: is_open.then_some(i as f32 * 10.0),
        spawn_y: is_open.then_some(i as f32 * 20.0),
        spawn_z: is_open.then_some(100.0),
        spawn_pitch: rotated.then_some(5.0),
        spawn_yaw: rotated.then_some(90.0),
        spawn_roll: rotated.then_some(0.0),
        spawn_vx: is_open.then_some(-(i as f32)),
        spawn_vy: is_open.then_some(0.0),
        spawn_vz: is_open.then_some(3200.0),
    }
}

#[test]
fn actor_roundtrip_keeps_events_null_paths_and_open_only_spawns() {
    let rows: Vec<_> = (0..100).map(|i| make_actor_record(i, i % 3 != 2)).collect();
    let batch = roundtrip::<ActorsTable>("actor_roundtrip", rows.iter().cloned());
    assert_eq!(batch.num_rows(), 100);
    values::<UInt32Type>(&batch, "time_ms", (0..100).map(|i| Some(i * 16)));
    let event = col(&batch, "event").as_string::<i32>();
    let class = col(&batch, "class_path").as_dictionary::<Int32Type>();
    assert_eq!(event.value(0), "open");
    assert_eq!(event.value(2), "close");
    assert!(class.is_null(0));
    assert_eq!(
        rows[1].class_path.as_deref(),
        Some("/Game/Characters/Agent_1/Agent_1_PC.Agent_1_PC_C")
    );
    let classes = rows.iter().map(|r| r.class_path.as_deref());
    let archetypes = rows.iter().map(|r| r.archetype_path.as_deref());
    dictionary(&batch, "class_path", classes);
    dictionary(&batch, "archetype_path", archetypes);
    let spawned =
        |value: fn(f32) -> f32| (0..100).map(move |i| (i % 3 != 2).then(|| value(i as f32)));
    values::<Float32Type>(&batch, "spawn_x", spawned(|i| i * 10.0));
    values::<Float32Type>(&batch, "spawn_y", spawned(|i| i * 20.0));
    values::<Float32Type>(&batch, "spawn_z", spawned(|_| 100.0));
    values::<Float32Type>(&batch, "spawn_vx", spawned(|i| -i));
    values::<Float32Type>(&batch, "spawn_vy", spawned(|_| 0.0));
    values::<Float32Type>(&batch, "spawn_vz", spawned(|_| 3200.0));
}

#[test]
fn net_guid_roundtrip_preserves_outer_chain() {
    let batch = roundtrip::<NetGuidsTable>(
        "net_guid_roundtrip",
        [
            // A weapon actor: no outer.
            NetGuidRecord {
                net_guid: 2910,
                path: "/Game/Equippables/Guns/Sidearms/Revolver/RevolverPistol.RevolverPistol_C"
                    .into(),
                outer_net_guid: None,
            },
            // Its FiringState subobject: outer points back at the weapon.
            NetGuidRecord {
                net_guid: 3086,
                path: "FiringState".into(),
                outer_net_guid: Some(2910),
            },
        ],
    );
    assert_eq!(batch.num_rows(), 2);

    values::<UInt32Type>(&batch, "net_guid", [Some(2910), Some(3086)]);
    let paths = col(&batch, "path").as_dictionary::<Int32Type>();
    assert_eq!(
        paths.downcast_dict::<StringArray>().unwrap().value(1),
        "FiringState"
    );
    values::<UInt32Type>(&batch, "outer_net_guid", [None, Some(2910)]);
}

#[test]
fn field_object_net_guid_roundtrips_and_is_nullable() {
    let row = |i, object_net_guid| FieldRecord {
        object_net_guid,
        ..make_field_record(i)
    };
    let rows = [row(1, None), row(2, Some(4242))];
    let batch = roundtrip::<FieldsTable>("field_object_net_guid", rows);
    values::<UInt32Type>(&batch, "object_net_guid", [None, Some(4242)]);
    let sentinel = FieldsTable::build_batch(&[row(1, None), row(2, Some(0))]).unwrap();
    values::<UInt32Type>(&sentinel, "object_net_guid", [None, Some(0)]);
}

/// Embedded NULs and a non-UTF-8 tail must survive Parquet encoding.
const REFERENCE_EVENT_PAYLOAD: [u8; 46] = [
    0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1E, 0x00, 0x00, 0x00, b'E', b'R', b'e', b'p',
    b'l', b'a', b'y', b'E', b'v', b'e', b'n', b't', b'G', b'r', b'o', b'u', b'p', b':', b':', b'R',
    b'o', b'u', b'n', b'd', b'S', b't', b'a', b'r', b't', 0x00, 0x22, 0xC0, 0x7F, 0x3D,
];

#[test]
fn event_roundtrip_preserves_payload_bytes_exactly() {
    const ROUND: &str = "test-round-start";
    const DEATH: &str = "test-character-death";
    let batch = roundtrip::<EventsTable>(
        "event_roundtrip",
        [
            EventRecord {
                id: ROUND.into(),
                group: "roundStarted".into(),
                metadata: "0".into(),
                time1: 62,
                time2: 62,
                payload_size: REFERENCE_EVENT_PAYLOAD.len() as i32,
                raw_payload: REFERENCE_EVENT_PAYLOAD.to_vec(),
                word0: None,
                word1: None,
                payload_tag: Some(2),
                payload_name: Some("EReplayEventGroup::RoundStart".into()),
                payload_seconds: Some(f32::from_bits(0x3D7F_C022)),
            },
            // A second group, so the dictionary column carries more than one value.
            EventRecord {
                id: DEATH.into(),
                group: "characterDeath".into(),
                metadata: String::new(),
                time1: 50402,
                time2: 50402,
                payload_size: 3,
                raw_payload: vec![0x00, 0xFF, 0x80],
                word0: None,
                word1: None,
                payload_tag: None,
                payload_name: None,
                payload_seconds: None,
            },
        ],
    );
    assert_eq!(batch.num_rows(), 2);

    let strings = |name| {
        col(&batch, name)
            .as_string::<i32>()
            .iter()
            .collect::<Vec<_>>()
    };
    assert_eq!(strings("id"), [Some(ROUND), Some(DEATH)]);
    dictionary(
        &batch,
        "group",
        [Some("roundStarted"), Some("characterDeath")],
    );
    assert_eq!(strings("metadata"), [Some("0"), Some("")]);
    for name in ["time1", "time2"] {
        values::<UInt32Type>(&batch, name, [Some(62), Some(50402)]);
    }
    values::<Int32Type>(&batch, "payload_size", [Some(46), Some(3)]);
    let raw = col(&batch, "raw_payload").as_binary::<i32>();
    assert_eq!(raw.value(0), REFERENCE_EVENT_PAYLOAD);
    assert_eq!(raw.value(1), [0x00, 0xFF, 0x80]);
    let sizes = raw
        .iter()
        .map(|payload| payload.map(|bytes| bytes.len() as i32));
    values::<Int32Type>(&batch, "payload_size", sizes);
    values::<UInt32Type>(&batch, "payload_tag", [Some(2), None]);
    assert_eq!(
        strings("payload_name"),
        [Some("EReplayEventGroup::RoundStart"), None]
    );
    let seconds = col(&batch, "payload_seconds").as_primitive::<Float32Type>();
    assert_eq!(
        seconds
            .iter()
            .map(|v| v.map(f32::to_bits))
            .collect::<Vec<_>>(),
        [Some(0x3D7F_C022), None]
    );
}

#[test]
fn compatible_checksum_round_trips_with_its_nulls() {
    let rows = (0..8u32).map(|i| FieldRecord {
        compatible_checksum: (i % 2 == 0).then_some(1_000_000 + i),
        ..make_field_record(i)
    });
    let batch = roundtrip::<FieldsTable>("checksum_roundtrip", rows);

    values::<UInt32Type>(
        &batch,
        "compatible_checksum",
        (0..8).map(|i| (i % 2 == 0).then_some(1_000_000 + i)),
    );
}

fn make_event_record(i: u32) -> EventRecord {
    EventRecord {
        id: format!("id_{i}"),
        group: ["characterDeath", "spikePlanted"][(i % 2) as usize].into(),
        metadata: String::new(),
        time1: i * 1000,
        time2: i * 1000,
        payload_size: 4,
        raw_payload: i.to_le_bytes().to_vec(),
        word0: None,
        word1: None,
        payload_tag: None,
        payload_name: None,
        payload_seconds: None,
    }
}

#[test]
fn an_oversized_event_occupies_its_own_row_group_with_all_payload_bytes() {
    let size = 8 * 1024 * 1024 + 1;
    let mut big = make_event_record(1);
    big.payload_size = size as i32;
    big.raw_payload = vec![0xa5; size];
    let rows = [make_event_record(0), big, make_event_record(2)];
    let path = write_rows::<EventsTable>("large_event", 8192, rows, false);
    assert_eq!(row_groups(&path), [1, 1, 1]);
    let batches = read_all_batches(&path);
    let payload = batches
        .iter()
        .flat_map(|batch| col(batch, "raw_payload").as_binary::<i32>().iter())
        .nth(1)
        .flatten()
        .unwrap();
    assert_eq!(payload.len(), size);
    assert!(payload.iter().all(|&b| b == 0xa5));
}

fn row_groups(path: &Path) -> Vec<i64> {
    let reader = SerializedFileReader::new(fs::File::open(path).unwrap()).unwrap();
    let counts: Vec<i64> = reader
        .metadata()
        .row_groups()
        .iter()
        .map(|group| group.num_rows())
        .collect();
    let read_back: usize = read_all_batches(path)
        .iter()
        .map(RecordBatch::num_rows)
        .sum();
    assert_eq!(
        read_back as i64,
        counts.iter().sum::<i64>(),
        "{}",
        path.display()
    );
    counts
}

#[test]
fn row_groups_close_at_the_row_group_size_not_at_each_batch() {
    const ROWS: u32 = 200_000;
    const _: () = assert!(vrf_export::writer::MAX_BUFFERED_ROWS < 65_536);
    let expected = vec![65_536, 65_536, 65_536, 3_392];

    let rows = (0..ROWS).map(make_field_record);
    let path = write_rows::<FieldsTable>("row_groups_fields", 65_536, rows, false);
    assert_eq!(row_groups(&path), expected, "fields");
    let rows = (0..ROWS).map(make_movement_record);
    let path = write_rows::<MovementTable>("row_groups_movement", 65_536, rows, false);
    assert_eq!(row_groups(&path), expected, "movement");
    let rows = (0..ROWS).map(make_event_record);
    let path = write_rows::<EventsTable>("row_groups_events", 65_536, rows, false);
    assert_eq!(row_groups(&path), expected, "events");
}

#[test]
fn a_writer_finished_with_no_rows_writes_a_readable_empty_file() {
    fn rows_in_empty_file<T: Table>(name: &str) -> i64 {
        let path = write_rows::<T>(name, T::DEFAULT_ROW_GROUP_SIZE, [], false);
        row_groups(&path).iter().sum()
    }
    assert_eq!(rows_in_empty_file::<FieldsTable>("empty_fields"), 0);
    assert_eq!(rows_in_empty_file::<MovementTable>("empty_movement"), 0);
    assert_eq!(rows_in_empty_file::<ActorsTable>("empty_actors"), 0);
    assert_eq!(rows_in_empty_file::<NetGuidsTable>("empty_net_guids"), 0);
    assert_eq!(rows_in_empty_file::<EventsTable>("empty_events"), 0);
}

fn push_batch_against_push<T: Table>(name: &str, count: u32, make: fn(u32) -> T::Row) -> Vec<i64> {
    let batched = write_rows::<T>(&format!("{name}_batched"), 128, (0..count).map(make), true);
    let pushed = write_rows::<T>(&format!("{name}_pushed"), 128, (0..count).map(make), false);
    assert!(
        fs::read(&batched).unwrap() == fs::read(pushed).unwrap(),
        "{name}: push_batch wrote a different file"
    );
    row_groups(&batched)
}

#[test]
fn push_batch_writes_the_same_file_as_one_push_per_row() {
    assert_eq!(
        push_batch_against_push::<FieldsTable>("push_batch_fields", 300, make_field_record),
        vec![128, 128, 44]
    );
    assert_eq!(
        push_batch_against_push::<MovementTable>("push_batch_movement", 500, make_movement_record),
        vec![128, 128, 128, 116]
    );
}

/// Each table's file has a dictionary for exactly its
/// `Table::DICTIONARY_COLUMNS`, read from the footer. Gated on the two features
/// the file-level gate lacks.
#[cfg(all(feature = "partials", feature = "checkpoint-context"))]
mod dictionary_encoding {
    use super::*;

    use std::collections::HashSet;
    use std::sync::Arc;

    use parquet::basic::Type as PhysicalType;
    use vrf_export::{
        CheckpointActorRecord, CheckpointActorsTable, CheckpointBlockRecord, CheckpointBlocksTable,
        CheckpointExportFieldRecord, CheckpointExportFieldsTable, CheckpointExportGroupRecord,
        CheckpointExportGroupsTable, CheckpointFieldRecord, CheckpointFieldsTable,
        CheckpointGuidEntriesTable, CheckpointGuidEntryRecord, CheckpointIdentity,
        CheckpointNetGuidRecord, CheckpointNetGuidsTable, PartialRecord, PartialsTable,
    };

    const ROWS: u32 = 8;

    // parquet-rs silently ignores unknown names and Boolean columns.
    fn list_problems<T: Table>(table: &str) -> Vec<String> {
        let schema = T::schema();
        let mut problems = Vec::new();
        let mut seen = HashSet::new();
        for &name in T::DICTIONARY_COLUMNS {
            if !seen.insert(name) {
                problems.push(format!("{table}.{name}: listed twice"));
            }
            match schema.field_with_name(name) {
                Err(_) => problems.push(format!(
                    "{table}.{name}: no such column; parquet-rs ignores the name without an error"
                )),
                Ok(field) if field.data_type() == &DataType::Boolean => problems.push(format!(
                    "{table}.{name}: BOOLEAN, which parquet-rs never dictionary-encodes"
                )),
                Ok(_) => {}
            }
        }
        for field in schema.fields() {
            let is_string = match field.data_type() {
                DataType::Utf8 => true,
                DataType::Dictionary(_, value) => value.as_ref() == &DataType::Utf8,
                _ => false,
            };
            if is_string && !T::DICTIONARY_COLUMNS.contains(&field.name().as_str()) {
                problems.push(format!(
                    "{table}.{}: a string column missing from DICTIONARY_COLUMNS",
                    field.name()
                ));
            }
        }
        problems
    }

    // All-null chunks cannot establish whether dictionary pages were written.
    fn footer_disagreements<T: Table>(table: &str, rows: Vec<T::Row>) -> Vec<String> {
        let name = format!("dictionary_encoding_{table}");
        let path = write_rows::<T>(&name, T::DEFAULT_ROW_GROUP_SIZE, rows, true);
        let reader = SerializedFileReader::new(fs::File::open(&path).unwrap()).unwrap();
        let metadata = reader.metadata();
        assert_eq!(
            metadata.num_row_groups(),
            1,
            "{table}: one row group expected"
        );

        // A 32-bit Rust reader can accept a misaligned dictionary ID that
        // PyArrow rejects. Check each multi-dictionary footer against the
        // portable IPC message recorded from its public schema on x86_64.
        let schema = T::schema();
        let mut problems = Vec::new();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("src/ipc/{table}.b64"));
        let dictionaries = schema
            .fields()
            .iter()
            .filter(|f| matches!(f.data_type(), DataType::Dictionary(..)))
            .count();
        assert_eq!(
            fixture.is_file(),
            dictionaries > 1,
            "{table}: check IPC fixture coverage"
        );
        if dictionaries > 1 {
            let expected = fs::read_to_string(fixture).unwrap();
            let ipc = metadata
                .file_metadata()
                .key_value_metadata()
                .into_iter()
                .flatten()
                .find(|kv| kv.key == parquet::arrow::ARROW_SCHEMA_META_KEY)
                .and_then(|kv| kv.value.as_deref());
            if ipc != Some(expected.trim_end()) {
                problems.push(format!("{table}: nonportable Arrow schema"));
            }
        }

        let expected_checked = schema
            .fields()
            .iter()
            .filter(|field| field.data_type() != &DataType::Boolean)
            .count();
        let mut checked = 0;
        for column in metadata.row_group(0).columns() {
            let name = column.column_descr().name();
            if column.column_type() == PhysicalType::BOOLEAN {
                continue;
            }
            let nulls = column
                .statistics()
                .and_then(|stats| stats.null_count_opt())
                .unwrap_or_else(|| panic!("{table}.{name}: the writer stopped writing statistics"));
            if nulls >= column.num_values() as u64 {
                problems.push(format!("{table}.{name}: the fixture has no non-null value"));
                continue;
            }
            checked += 1;
            let listed = T::DICTIONARY_COLUMNS.contains(&name);
            let has_dictionary = column.dictionary_page_offset().is_some();
            if listed != has_dictionary {
                problems.push(format!(
                    "{table}.{name}: DICTIONARY_COLUMNS {} it, but the file has {} dictionary page",
                    if listed { "lists" } else { "omits" },
                    if has_dictionary { "a" } else { "no" },
                ));
            }
        }
        if checked != expected_checked {
            problems.push(format!(
                "{table}: checked {checked} columns, the schema has {expected_checked} non-boolean"
            ));
        }
        problems
    }

    fn check<T: Table>(table: &str, rows: Vec<T::Row>) -> Vec<String> {
        [
            list_problems::<T>(table),
            footer_disagreements::<T>(table, rows),
        ]
        .concat()
    }

    fn identity(i: u32) -> CheckpointIdentity {
        CheckpointIdentity::new(i / 4, format!("checkpoint-{}", i / 4))
    }

    fn field_rows() -> Vec<FieldRecord> {
        (0..ROWS)
            .map(|i| FieldRecord {
                // make_field_record never sets a checksum.
                compatible_checksum: (i % 2 == 0).then_some(1_000 + i),
                ..make_field_record(i)
            })
            .collect()
    }

    fn actor_rows() -> Vec<ActorRecord> {
        (0..ROWS)
            .map(|i| make_actor_record(i, i % 2 == 0))
            .collect()
    }

    fn net_guid_rows() -> Vec<NetGuidRecord> {
        (0..ROWS)
            .map(|i| NetGuidRecord {
                net_guid: 100 + i,
                path: format!("Path_{}", i % 3).into(),
                outer_net_guid: (i % 2 == 0).then_some(i),
            })
            .collect()
    }

    fn event_rows() -> Vec<EventRecord> {
        (0..ROWS)
            .map(|i| EventRecord {
                id: format!("event-{i}"),
                group: format!("group{}", i % 2),
                metadata: format!("meta{}", i % 3),
                time1: 1_000 * i,
                time2: 1_000 * i + 7,
                payload_size: 4 * i as i32,
                raw_payload: vec![i as u8; 4 * i as usize],
                word0: (i % 2 == 0).then_some(i),
                word1: (i % 3 == 0).then_some(i + 1),
                payload_tag: (i % 2 == 1).then_some(2),
                payload_name: (i % 2 == 1).then(|| format!("name{i}")),
                payload_seconds: (i % 2 == 1).then_some(i as f32 * 0.5),
            })
            .collect()
    }

    fn partial_rows() -> Vec<PartialRecord> {
        (0..ROWS)
            .map(|i| PartialRecord {
                source: if i % 2 == 0 { "main" } else { "checkpoint" },
                checkpoint_id: (i % 2 == 1).then(|| format!("checkpoint-{i}").into()),
                payload_kind: "current_fragment",
                reason: "missing_initial",
                source_packet_id: i as i32,
                source_payload_bit_offset: 64 * i64::from(i),
                rejection_packet_id: (i % 2 == 0).then_some(i as i32 + 1),
                channel_index: i % 3,
                channel_sequence: i as i32,
                open: i % 2 == 0,
                close: false,
                dormant: false,
                replication_paused: false,
                reliable: true,
                partial: true,
                partial_initial: i == 0,
                partial_final: i == ROWS - 1,
                has_package_map_exports: false,
                has_must_be_mapped_guids: false,
                close_reason: (i % 2) as u8,
                source_payload_bit_count: 8 * i as i32,
                bit_count: 8 * u64::from(i),
                raw_bits: vec![i as u8; i as usize + 1],
            })
            .collect()
    }

    fn checkpoint_block_rows() -> Vec<CheckpointBlockRecord> {
        (0..ROWS)
            .map(|i| CheckpointBlockRecord {
                checkpoint: identity(i),
                block_index: i,
                time_ms: 7 * i,
                packet_id: i,
                channel_index: i % 3,
                actor_net_guid: 200 + i,
                object_net_guid: (i % 2 == 0).then_some(300 + i),
                class_net_guid: (i % 2 == 1).then_some(400 + i),
                outer_net_guid: (i % 3 == 0).then_some(500 + i),
                has_rep_layout: i % 2 == 0,
                is_actor: i % 3 == 0,
                is_deleted: false,
                is_stably_named: i % 2 == 1,
                delete_flags: (i % 2) as u8,
                resolved_group_path: Arc::from(format!("Group_{}", i % 2)),
                group_resolution_source: "replay_declared_group",
                group_declared: true,
                resolution_memo_hit: i % 2 == 0,
                function_count: i % 4,
                function_count_source: "rep_layout_not_applicable",
                actor_archetype_path: Some(format!("Archetype_{}", i % 2).into()),
                actor_archetype_outer_path: Some("ArchetypeOuter".into()),
                actor_guid_path: Some(format!("Actor_{i}").into()),
                class_guid_path: Some("Class".into()),
                object_guid_path: (i % 2 == 0).then(|| format!("Object_{i}").into()),
                object_outer_path: (i % 2 == 1).then(|| format!("Outer_{i}").into()),
                field_row_start: 16 * u64::from(i),
                field_row_count: i % 5,
            })
            .collect()
    }

    fn checkpoint_guid_entry_rows() -> Vec<CheckpointGuidEntryRecord> {
        (0..ROWS)
            .map(|i| CheckpointGuidEntryRecord {
                checkpoint: identity(i),
                ordinal: i,
                net_guid: 600 + i,
                outer_net_guid: 600 + i / 2,
                path_is_string: i % 2 == 0,
                literal_path: (i % 2 == 0).then(|| format!("Literal_{i}")),
                name_index: (i % 2 == 1).then_some(i),
                flags: (i % 4) as u8,
            })
            .collect()
    }

    fn checkpoint_export_group_rows() -> Vec<CheckpointExportGroupRecord> {
        (0..ROWS)
            .map(|i| CheckpointExportGroupRecord {
                checkpoint: identity(i),
                ordinal: i,
                path_name_index: 10 + i,
                group_path: format!("ExportGroup_{i}"),
                declared_slots: i % 3,
            })
            .collect()
    }

    fn checkpoint_export_field_rows() -> Vec<CheckpointExportFieldRecord> {
        (0..ROWS)
            .map(|i| CheckpointExportFieldRecord {
                checkpoint: identity(i),
                group_ordinal: i / 2,
                path_name_index: 10 + i,
                slot: i,
                handle: i + 1,
                compatible_checksum: 7_000 + i,
                rendered_name: format!("Rendered_{i}"),
                exported_flag: (i % 2) as u8,
                fname_kind: (i % 3) as u8,
                fname_base: (i % 2 == 0).then(|| format!("Base_{i}")),
                fname_index: (i % 2 == 1).then_some(i),
                fname_number: (i % 3 == 0).then_some(i as i32),
            })
            .collect()
    }

    fn snapshots<T, U>(rows: Vec<T>, wrap: fn(CheckpointIdentity, T) -> U) -> Vec<U> {
        rows.into_iter()
            .zip(0..)
            .map(|(row, i)| wrap(identity(i), row))
            .collect()
    }

    #[test]
    fn every_table_lists_real_columns_and_writes_a_dictionary_for_exactly_them() {
        let fields = field_rows();
        let actors = actor_rows();
        let net_guids = net_guid_rows();
        let problems = [
            check::<FieldsTable>("fields", fields.clone()),
            check::<MovementTable>("movement", (0..ROWS).map(make_movement_record).collect()),
            check::<ActorsTable>("actors", actors.clone()),
            check::<NetGuidsTable>("net_guids", net_guids.clone()),
            check::<EventsTable>("events", event_rows()),
            check::<PartialsTable>("partials", partial_rows()),
            check::<CheckpointFieldsTable>(
                "checkpoint_fields",
                snapshots(fields, |checkpoint, field| CheckpointFieldRecord {
                    checkpoint,
                    field,
                }),
            ),
            check::<CheckpointActorsTable>(
                "checkpoint_actors",
                snapshots(actors, |checkpoint, actor| CheckpointActorRecord {
                    checkpoint,
                    actor,
                }),
            ),
            check::<CheckpointNetGuidsTable>(
                "checkpoint_net_guids",
                snapshots(net_guids, |checkpoint, net_guid| CheckpointNetGuidRecord {
                    checkpoint,
                    net_guid,
                }),
            ),
            check::<CheckpointBlocksTable>("checkpoint_blocks", checkpoint_block_rows()),
            check::<CheckpointGuidEntriesTable>(
                "checkpoint_guid_entries",
                checkpoint_guid_entry_rows(),
            ),
            check::<CheckpointExportGroupsTable>(
                "checkpoint_export_groups",
                checkpoint_export_group_rows(),
            ),
            check::<CheckpointExportFieldsTable>(
                "checkpoint_export_fields",
                checkpoint_export_field_rows(),
            ),
        ]
        .concat();
        assert!(
            problems.is_empty(),
            "{} dictionary problem(s):\n  {}",
            problems.len(),
            problems.join("\n  ")
        );
    }
}
