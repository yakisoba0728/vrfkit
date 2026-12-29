#![forbid(unsafe_code)]

use std::fs::File;

use arrow_array::cast::AsArray;
use arrow_array::types::{
    Float32Type, Float64Type, Int32Type, Int64Type, UInt8Type, UInt32Type, UInt64Type,
};
use arrow_array::{Array, ArrayAccessor, RecordBatch, StringArray};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::basic::Compression;
use vrf_export::*;
use vrf_testkit::TestDir;

use super::fixtures::*;

fn read<T: Table>(rows: &[T::Row]) -> RecordBatch {
    let root = TestDir::temp();
    let path = root.join(T::FILE_NAME);
    let mut writer = TableWriter::<T, _>::new(File::create_new(&path).unwrap()).unwrap();
    writer.push_slice(rows).unwrap();
    let stats = writer.finish().unwrap();
    let file = File::open(&path).unwrap();
    assert_eq!(stats.bytes, file.metadata().unwrap().len());
    assert_eq!(stats.rows, rows.len() as u64);
    assert_eq!(stats.row_groups, 1);
    let reader = ParquetRecordBatchReaderBuilder::try_new(file).unwrap();
    assert_eq!(reader.schema(), &T::schema());
    let group = reader.metadata().row_group(0);
    assert_eq!(group.num_rows(), rows.len() as i64);
    for column in group.columns() {
        let name = column.column_descr().name();
        let context = format!("{} {name}", T::FILE_NAME);
        assert!(
            matches!(column.compression(), Compression::ZSTD(_)),
            "{context}"
        );
        assert!(column.statistics().is_some(), "{context}");
        assert!(column.column_index_offset().is_some(), "{context}");
        assert!(column.offset_index_offset().is_some(), "{context}");
        assert_eq!(
            column.dictionary_page_offset().is_some(),
            T::DICTIONARY_COLUMNS.contains(&name),
            "{context}",
        );
    }
    let mut reader = reader.build().unwrap();
    let batch = reader.next().unwrap().unwrap();
    assert!(reader.next().is_none());
    assert_eq!(batch, T::build_batch(rows).unwrap());
    batch
}

fn strings(batch: &RecordBatch, col: usize) -> Vec<Option<&str>> {
    let column = batch.column(col);
    if let Some(text) = column.as_string_opt::<i32>() {
        text.iter().collect()
    } else {
        let dictionary = column.as_dictionary::<Int32Type>();
        let labels = dictionary.downcast_dict::<StringArray>().unwrap();
        (0..batch.num_rows())
            .map(|i| dictionary.is_valid(i).then(|| labels.value(i)))
            .collect()
    }
}

macro_rules! values {
    ($batch:ident, $i:expr, $kind:ty) => {
        $batch
            .column($i)
            .as_primitive::<$kind>()
            .iter()
            .collect::<Vec<_>>()
    };
}

#[test]
fn field_value_discriminants_and_raw_nullability_survive() {
    let mut rows: Vec<_> = (0..10).map(field).collect();
    rows[9].raw_bits = Some((0..=u8::MAX).collect());
    rows[9].bit_count = 2048;
    let b = read::<FieldsTable>(&rows);
    for (i, row) in rows.iter().enumerate() {
        for (col, expected) in [
            (0, row.time_ms),
            (1, row.packet_id),
            (2, 12),
            (3, 33),
            (6, row.handle),
            (9, row.bit_count),
        ] {
            assert_eq!(
                b.column(col).as_primitive::<UInt32Type>().value(i),
                expected
            );
        }
        assert_eq!(values!(b, 4, UInt32Type)[i], row.object_net_guid);
        assert_eq!(strings(&b, 5)[i], Some(row.group_path.as_ref()));
        assert_eq!(strings(&b, 7)[i], row.field_name.as_deref());
        assert_eq!(values!(b, 8, UInt32Type)[i], row.compatible_checksum);
        assert_eq!(
            b.column(10).as_binary::<i32>().iter().nth(i).unwrap(),
            row.raw_bits.as_deref()
        );
        assert_eq!(values!(b, 11, Int64Type)[i], row.value_i64());
        assert_eq!(values!(b, 12, Float64Type)[i], row.value_f64());
        assert_eq!(
            b.column(13).as_boolean().iter().nth(i).unwrap(),
            row.value_bool()
        );
        assert_eq!(strings(&b, 14)[i], row.value_str());
    }
    let saved: Vec<_> = rows
        .into_iter()
        .enumerate()
        .map(|(i, field)| CheckpointFieldRecord {
            checkpoint: id(i as u32),
            field,
        })
        .collect();
    assert_prefix(&b, &read::<CheckpointFieldsTable>(&saved));
}

fn assert_prefix(plain: &RecordBatch, saved: &RecordBatch) {
    assert_eq!(saved.num_rows(), plain.num_rows());
    let ordinals: Vec<_> = (0..plain.num_rows() as u32).map(Some).collect();
    assert_eq!(values!(saved, 0, UInt32Type), ordinals);
    assert_eq!(strings(saved, 1), vec![Some("same-id"); plain.num_rows()]);
    assert_eq!(&saved.columns()[2..], plain.columns());
}

#[test]
fn movement_and_spawn_coordinates_stay_in_wire_units() {
    let b = read::<MovementTable>(&[movement(1), movement(2)]);
    assert_eq!(values!(b, 0, UInt32Type), [Some(124), Some(125)]);
    assert_eq!(values!(b, 1, UInt32Type), [Some(0), Some(0)]);
    assert_eq!(values!(b, 2, UInt32Type), [Some(11), Some(12)]);
    for (index, value) in [
        1.25,
        -12.5,
        f32::MIN_POSITIVE,
        92.0,
        359.875,
        -0.0,
        6.5,
        -9.25,
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            b.column(index + 3)
                .as_primitive::<Float32Type>()
                .value(0)
                .to_bits(),
            value.to_bits()
        );
    }
    assert_eq!(
        values!(b, 11, UInt32Type),
        [Some(u32::MAX - 1), Some(u32::MAX - 2)]
    );
    assert_eq!(values!(b, 12, UInt8Type), [Some(254), Some(253)]);
    assert_eq!(values!(b, 13, UInt8Type), [Some(1), Some(0)]);

    let b = read::<ActorsTable>(&[actor(0), actor(1)]);
    assert_eq!(strings(&b, 4), [Some("open"), Some("dormant")]);
    assert_eq!(strings(&b, 5), [Some("Class"), None]);
    assert_eq!(strings(&b, 6), [Some("Archetype"), None]);
    for (index, value) in [-1., 2.5, 3., 4., 5., 6.25, 7., -8., 9.5]
        .into_iter()
        .enumerate()
    {
        assert_eq!(values!(b, index + 7, Float32Type), [Some(value), None]);
    }
    let saved = [0, 1].map(|i| CheckpointActorRecord {
        checkpoint: id(i),
        actor: actor(i),
    });
    assert_prefix(&b, &read::<CheckpointActorsTable>(&saved));
}

#[test]
fn guids_keep_the_outer_mapping_and_independent_snapshot_identity() {
    let b = read::<NetGuidsTable>(&[guid(0), guid(1)]);
    assert_eq!(values!(b, 0, UInt32Type), [Some(17), Some(18)]);
    assert_eq!(strings(&b, 1), [Some("Object0"), Some("Object1")]);
    assert_eq!(values!(b, 2, UInt32Type), [None, Some(17)]);
    let saved = [0, 1].map(|i| CheckpointNetGuidRecord {
        checkpoint: id(i),
        net_guid: guid(i),
    });
    assert_prefix(&b, &read::<CheckpointNetGuidsTable>(&saved));
}

#[test]
fn event_payloads_and_partial_flags_survive() {
    let payload = vrf_testkit::event::event_payload(8, &[10, 11], "CharacterDeath", 1.5);
    let events = ["characterDeath", "unknown"].map(|group| {
        let bytes = vrf_testkit::event::event_body("a", group, "b", 1500, 1502, &payload);
        EventStats::default().project(vrf_container::parse_event_chunk(&bytes).unwrap())
    });
    let b = read::<EventsTable>(&events);
    assert_eq!(strings(&b, 0), [Some("a"); 2]);
    assert_eq!(strings(&b, 1), [Some("characterDeath"), Some("unknown")]);
    assert_eq!(strings(&b, 2), [Some("b"); 2]);
    assert_eq!(values!(b, 3, UInt32Type), [Some(1500); 2]);
    assert_eq!(values!(b, 4, UInt32Type), [Some(1502); 2]);
    assert_eq!(values!(b, 5, Int32Type), [Some(payload.len() as i32); 2]);
    for i in 0..2 {
        assert_eq!(b.column(6).as_binary::<i32>().value(i), payload);
    }
    for (col, word) in [(7, 10), (8, 11), (9, 8)] {
        assert_eq!(values!(b, col, UInt32Type), [Some(word), None]);
    }
    assert_eq!(
        strings(&b, 10),
        [Some("EReplayEventGroup::CharacterDeath"), None]
    );
    assert_eq!(values!(b, 11, Float32Type), [Some(1.5), None]);

    let mut second = partial(1);
    second.source = "checkpoint";
    second.checkpoint_id = Some("saved".into());
    let b = read::<PartialsTable>(&[partial(0), second]);
    assert_eq!(strings(&b, 0), [Some("main"), Some("checkpoint")]);
    assert_eq!(strings(&b, 1), [None, Some("saved")]);
    assert_eq!(values!(b, 5, Int64Type), [Some(-32), Some(-31)]);
    assert_eq!(values!(b, 6, Int32Type), [None, Some(6)]);
    assert_eq!(values!(b, 8, Int32Type), [Some(-111); 2]);
    let flags = [
        false, true, false, true, true, true, false, true, false, true,
    ];
    for (index, value) in flags.into_iter().enumerate() {
        assert_eq!(b.column(index + 9).as_boolean().value(0), value);
    }
    assert_eq!(values!(b, 19, UInt8Type), [Some(5); 2]);
    assert_eq!(values!(b, 20, Int32Type), [Some(11); 2]);
    assert_eq!(values!(b, 21, UInt64Type), [Some(11); 2]);
    assert_eq!(b.column(22).as_binary::<i32>().value(1), &[1, 7]);
}

#[test]
fn checkpoint_declarations_and_empty_intervals_are_lossless() {
    let b = read::<CheckpointBlocksTable>(&[block(0), block(1)]);
    assert_eq!(values!(b, 2, UInt32Type), [Some(3), Some(4)]);
    assert_eq!(values!(b, 7, UInt32Type), [Some(0); 2]);
    assert_eq!(values!(b, 8, UInt32Type), [Some(6); 2]);
    assert_eq!(values!(b, 9, UInt32Type), [Some(8), None]);
    assert_eq!(values!(b, 14, UInt8Type), [Some(0x83); 2]);
    assert_eq!(strings(&b, 15), [Some("Test.Group"); 2]);
    assert_eq!(strings(&b, 16), [Some("replay_declared_group"); 2]);
    assert_eq!(values!(b, 19, UInt32Type), [Some(31); 2]);
    for (index, path) in ["a", "ao", "b", "c", "d", "do"].into_iter().enumerate() {
        assert_eq!(strings(&b, index + 21)[0], Some(path));
    }
    assert_eq!(
        values!(b, 27, UInt64Type),
        [Some(u64::from(u32::MAX) + 10); 2]
    );
    assert_eq!(values!(b, 28, UInt32Type), [Some(0), Some(1)]);

    let b = read::<CheckpointGuidEntriesTable>(&[entry(0), entry(1)]);
    assert_eq!(values!(b, 2, UInt32Type), [Some(0), Some(1)]);
    assert_eq!(strings(&b, 6), [Some("0"), None]);
    assert_eq!(values!(b, 7, UInt32Type), [None, Some(0)]);
    assert_eq!(values!(b, 8, UInt8Type), [Some(250); 2]);

    let b = read::<CheckpointExportGroupsTable>(&[group(0), group(1)]);
    assert_eq!(values!(b, 3, UInt32Type), [Some(300), Some(301)]);
    assert_eq!(strings(&b, 4), [Some("Test.Item"); 2]);
    assert_eq!(values!(b, 5, UInt32Type), [Some(0), Some(20)]);

    let b = read::<CheckpointExportFieldsTable>(&[slot(0), slot(1)]);
    assert_eq!(values!(b, 4, UInt32Type), [Some(3), Some(4)]);
    assert_eq!(values!(b, 5, UInt32Type), [Some(6), Some(7)]);
    assert_eq!(values!(b, 6, UInt32Type), [Some(720); 2]);
    assert_eq!(strings(&b, 7), [Some("10"); 2]);
    assert_eq!(values!(b, 8, UInt8Type), [Some(2); 2]);
    assert_eq!(values!(b, 9, UInt8Type), [Some(0), Some(13)]);
    assert_eq!(strings(&b, 10), [Some("10"), None]);
    assert_eq!(values!(b, 11, UInt32Type), [None, Some(10)]);
    assert_eq!(values!(b, 12, Int32Type), [Some(-3), None]);
}
