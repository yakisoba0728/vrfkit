#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use arrow_array::{cast::AsArray, types::UInt32Type};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use vrf_export::{writer::MAX_BUFFERED_ROWS as BATCH, *};
use vrf_testkit::TestDir;

use super::fixtures::*;

fn group_lengths(path: &Path) -> Vec<i64> {
    let source = ParquetRecordBatchReaderBuilder::try_new(File::open(path).unwrap()).unwrap();
    source
        .metadata()
        .row_groups()
        .iter()
        .map(|g| g.num_rows())
        .collect()
}

#[test]
fn large_packet_buffers_recycle_and_match_the_threaded_path() {
    assert_eq!(BATCH, 8192);
    let root = TestDir::temp();
    let path = root.join("inline");
    let background = root.join("threaded");
    let mut a = FieldWriter::new(File::create_new(&path).unwrap()).unwrap();
    let mut b = FieldWriter::threaded(File::create_new(&background).unwrap()).unwrap();
    let total = DEFAULT_ROW_GROUP_SIZE + BATCH * 2 + 3;
    let mut rows = Vec::with_capacity(2 * BATCH + 77);
    let allocation = rows.as_ptr();
    let mut i = 0;
    for size in [1, 17, 2 * BATCH + 77, 8, 0, 111].into_iter().cycle() {
        let end = total.min(i + size);
        rows.extend((i..end).map(|r| field(r as u32)));
        b.push_slice(&rows).unwrap();
        a.push_buffer(&mut rows).unwrap();
        assert!(rows.is_empty());
        assert_eq!(rows.as_ptr(), allocation);
        assert_eq!(a.buffered_rows(), end % BATCH);
        assert_eq!(b.buffered_rows(), end % BATCH);
        assert!(a.pending_bytes() < FieldsTable::MAX_BUFFERED_BYTES);
        i = end;
        if i == total {
            break;
        }
    }
    let inline = a.close().unwrap();
    let threaded = b.finish().unwrap();
    assert_eq!(inline, threaded);
    assert_eq!(inline.rows, total as u64);
    assert_eq!(inline.row_groups, 2);
    assert!(fs::read(&path).unwrap() == fs::read(background).unwrap());
    assert_eq!(group_lengths(&path), [131_072, 16_387]);
    let reader = ParquetRecordBatchReaderBuilder::try_new(File::open(path).unwrap())
        .unwrap()
        .with_batch_size(65536)
        .build()
        .unwrap();
    let mut next = 0;
    for batch in reader {
        let batch = batch.unwrap();
        for &packet_id in batch.column(1).as_primitive::<UInt32Type>().values() {
            assert_eq!(packet_id, next);
            next += 1;
        }
    }
    assert_eq!(next as usize, total);
}

#[test]
fn dense_movement_keeps_large_groups_and_crosses_batch_boundaries() {
    let root = TestDir::temp();
    let path = root.join("move");
    let count = DEFAULT_MOVEMENT_ROW_GROUP_SIZE as u32 + 31;
    let mut writer = MovementWriter::new(File::create_new(&path).unwrap()).unwrap();
    writer.push_batch((0..count).map(movement)).unwrap();
    assert_eq!(writer.pending_bytes(), 0);
    assert_eq!(writer.buffered_rows(), 31);
    assert_eq!(writer.finish().unwrap().rows, u64::from(count));
    assert_eq!(group_lengths(&path), [262_144, 31]);
    let reader = ParquetRecordBatchReaderBuilder::try_new(File::open(path).unwrap())
        .unwrap()
        .with_batch_size(65536)
        .build()
        .unwrap();
    let mut next = 0;
    for batch in reader {
        let batch = batch.unwrap();
        for &timestamp in batch.column(11).as_primitive::<UInt32Type>().values() {
            assert_eq!(timestamp, u32::MAX - next);
            next += 1;
        }
    }
    assert_eq!(next, count);
}

#[test]
fn byte_limit_counts_payload_across_batches_and_closes_at_exact_equality() {
    let root = TestDir::temp();
    let path = root.join("byte-cuts");
    let mut writer = PartialWriter::new(File::create_new(&path).unwrap()).unwrap();
    let mut row = partial(0);
    row.raw_bits = vec![7; 512];
    for _ in 0..BATCH {
        writer.push_ref(&row).unwrap();
    }
    assert_eq!(writer.buffered_rows(), 0);
    assert_eq!(writer.pending_bytes(), BATCH * 512);
    row.raw_bits.resize(BATCH * 512, 3);
    writer.push_ref(&row).unwrap();
    assert_eq!(writer.pending_bytes(), 0);
    row.raw_bits.clear();
    writer.push_ref(&row).unwrap();
    row.raw_bits
        .resize(PartialsTable::MAX_BUFFERED_BYTES + 1, 4);
    writer.push_ref(&row).unwrap();
    assert_eq!((writer.buffered_rows(), writer.pending_bytes()), (0, 0));
    writer.push(partial(3)).unwrap();
    assert_eq!(writer.finish().unwrap().row_groups, 4);
    assert_eq!(group_lengths(&path), [8193, 1, 1, 1]);
}

#[test]
fn an_unaligned_group_limit_releases_only_that_groups_payload() {
    let root = TestDir::temp();
    let path = root.join("unaligned");
    let limit = BATCH + 7;
    let mut writer =
        PartialWriter::with_row_group_size(File::create_new(&path).unwrap(), limit).unwrap();
    let mut row = partial(0);
    row.raw_bits = vec![3; 700];
    for i in 1..=2 * limit + 1 {
        writer.push_ref(&row).unwrap();
        assert_eq!(writer.pending_bytes(), (i % limit) * 700);
    }
    writer.finish().unwrap();
    assert_eq!(group_lengths(&path), [8199, 8199, 1]);
    assert!(matches!(
        PartialWriter::with_row_group_size(Vec::new(), 0),
        Err(ExportError::Usage(_))
    ));
}

#[test]
fn a_buffered_group_tail_cannot_spend_the_next_groups_byte_budget() {
    let root = TestDir::temp();
    let limit = BATCH + 1;
    for gap in [0, 1] {
        let path = root.join(format!("spanning-{gap}"));
        let mut writer =
            PartialWriter::with_row_group_size(File::create_new(&path).unwrap(), limit).unwrap();
        let mut row = partial(0);
        row.raw_bits.clear();
        for _ in 0..BATCH {
            writer.push_ref(&row).unwrap();
        }
        row.raw_bits
            .resize(PartialsTable::MAX_BUFFERED_BYTES - 1, 1);
        writer.push_ref(&row).unwrap();
        assert_eq!(writer.pending_bytes(), 0);
        row.raw_bits.truncate(1);
        for _ in 0..gap {
            writer.push_ref(&row).unwrap();
        }
        row.raw_bits.push(2);
        writer.push_ref(&row).unwrap();
        // Only the new group is open. Its second row may force a batch
        // submission but must never force an early row-group boundary.
        assert_eq!(writer.pending_bytes(), gap + 2);
        assert_eq!(writer.buffered_rows(), 1);
        writer.finish().unwrap();
        assert_eq!(group_lengths(&path), [limit as i64, 1 + gap as i64]);
    }
}

#[test]
fn repeated_checkpoint_text_is_charged_before_expanding_to_arrow() {
    let root = TestDir::temp();
    let path = root.join("ids");
    let row = CheckpointActorRecord {
        checkpoint: CheckpointIdentity::new(1, "p".repeat(256 * 1024)),
        actor: actor(1),
    };
    assert_eq!(CheckpointActorsTable::retained_bytes(&row), 256 * 1024);
    let rows = vec![row; BATCH];
    let error = CheckpointActorsTable::build_batch(&rows).unwrap_err();
    assert!(error.to_string().contains("signed 32-bit offset limit"));
    let mut writer = CheckpointActorWriter::new(File::create_new(&path).unwrap()).unwrap();
    writer.push_slice(&rows[..33]).unwrap();
    writer.finish().unwrap();
    assert_eq!(group_lengths(&path), [32, 1]);
}

#[test]
fn a_would_overflow_row_starts_a_new_group_after_a_complete_batch() {
    let root = TestDir::temp();
    let path = root.join("across");
    let mut writer = PartialWriter::threaded(File::create_new(&path).unwrap()).unwrap();
    let mut row = partial(1);
    row.raw_bits.resize(1000, 0xab);
    for _ in 0..BATCH {
        writer.push_ref(&row).unwrap();
    }
    row.raw_bits.resize(200_000, 1);
    writer.push_ref(&row).unwrap();
    assert_eq!(writer.pending_bytes(), 200_000);
    writer.finish().unwrap();
    assert_eq!(group_lengths(&path), [8192, 1]);
}

struct Sink {
    drops: Arc<AtomicUsize>,
    fail_write: bool,
}

impl Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.fail_write {
            Err(io::Error::other("injected encoder failure"))
        } else {
            Ok(bytes.len())
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::Error::other("injected footer failure"))
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn drop_abort_and_footer_failure_release_the_sink_before_returning() {
    let drops = Arc::new(AtomicUsize::default());
    for threaded in [false, true] {
        let open = || {
            let sink = Sink {
                drops: drops.clone(),
                fail_write: false,
            };
            if threaded {
                FieldWriter::threaded(sink)
            } else {
                FieldWriter::new(sink)
            }
            .unwrap()
        };
        let mut writer = open();
        writer.push_batch((0..8192).map(field)).unwrap();
        drop(writer);
        assert_eq!(drops.swap(0, Ordering::SeqCst), 1);
        open().abort();
        assert_eq!(drops.swap(0, Ordering::SeqCst), 1);
        let err = open().finish().unwrap_err().to_string();
        assert!(
            err.contains("fields.parquet") && err.contains("injected footer failure"),
            "{err}"
        );
        assert_eq!(drops.swap(0, Ordering::SeqCst), 1);
    }
}

#[test]
fn a_writer_error_is_sticky_and_names_the_table() {
    let sink = Sink {
        drops: Arc::default(),
        fail_write: true,
    };
    let mut writer = FieldWriter::with_row_group_size(sink, 64).unwrap();
    let error = writer.push_batch((0..8192).map(field)).unwrap_err();
    assert!(error.to_string().contains("injected encoder failure"));
    let mut retry = vec![field(0)];
    assert!(writer.push_buffer(&mut retry).is_err());
    assert_eq!(retry.len(), 1);
    let cause = writer.finish().unwrap_err().to_string();
    assert!(cause.contains("fields.parquet") && cause.contains("injected encoder failure"));
}

#[test]
fn disconnected_encoder_reports_the_original_write_error_and_releases_its_sink() {
    let drops = Arc::new(AtomicUsize::default());
    let sink = Sink {
        drops: drops.clone(),
        fail_write: true,
    };
    let mut writer = FieldWriter::threaded(sink).unwrap();
    // Flush a complete row group and submit more than one queued batch.
    // The failed send must surface the worker's error, including its table.
    let rows = (DEFAULT_ROW_GROUP_SIZE + 4 * BATCH) as u32;
    let error = writer
        .push_batch((0..rows).map(field))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("fields.parquet") && error.contains("injected encoder failure"),
        "{error}"
    );
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    assert!(
        writer
            .finish()
            .unwrap_err()
            .to_string()
            .contains("injected encoder failure")
    );
}
