//! The streaming writer every table shares: buffer rows, convert a batch to
//! Arrow when the buffer fills, finalise on `finish`. What differs per table
//! is the [`Table`] trait.
//!
//! Two independent thresholds: [`MAX_BUFFERED_ROWS`] records are held before
//! conversion, which bounds memory; the row-group size is where `ArrowWriter`
//! cuts row groups, which shapes the file. Tables with large heap payloads add
//! a byte budget ([`Table::MAX_BUFFERED_BYTES`]), the only other thing that
//! closes a row group; filling a batch never does.

use std::io::Write;
use std::marker::PhantomData;
use std::sync::Arc;

use arrow_array::RecordBatch;
use arrow_schema::Schema;
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::{EnabledStatistics, WriterProperties};
use parquet::schema::types::ColumnPath;

use crate::error::ExportError;

/// The mini-batch after which a Parquet column writer checks whether a data
/// page is full; pinned, since [`MAX_BUFFERED_ROWS`] must be a multiple of it.
pub const PARQUET_WRITE_BATCH_SIZE: usize = 1_024;

/// Rows held as records before conversion to one Arrow batch; not the
/// row-group size, which `ArrowWriter` cuts across batches. A multiple of
/// [`PARQUET_WRITE_BATCH_SIZE`], or a batch ending inside a mini-batch moves a
/// page boundary. Alignment alone does not pin bytes: even 4,096 changed
/// the field tables. Smaller than a row group, so a whole group (~20 MB
/// of `FieldRecord`) is never held as records while its arrays are built.
pub const MAX_BUFFERED_ROWS: usize = 8_192;

const _: () = assert!(
    MAX_BUFFERED_ROWS % PARQUET_WRITE_BATCH_SIZE == 0,
    "MAX_BUFFERED_ROWS must be a multiple of PARQUET_WRITE_BATCH_SIZE or the \
     Parquet output moves"
);

/// Everything the generic writer needs to know about one table, implemented
/// by a zero-sized marker per table (e.g. `FieldsTable`); the public writer
/// names are type aliases over [`TableWriter`].
pub trait Table {
    /// The record one row of this table is written from.
    type Row;

    /// Rows per row group when the caller does not choose: peak memory
    /// against how large a column chunk ZSTD gets to work on.
    const DEFAULT_ROW_GROUP_SIZE: usize;

    /// The only columns written with a Parquet dictionary, the rest PLAIN:
    /// every string column, as the docs promise, and any other only where a
    /// dictionary measured smaller over a 45-replay sample. Most tables give
    /// their listed/unlisted dictionary/plain byte ratio ranges (below 1 when
    /// the dictionary is smaller); the declaration tables and partials say why
    /// they have none: docs/PERFORMANCE_NOTES.md#dictionary-encoding-is-chosen-per-column.
    /// parquet-rs ignores a name matching no column and never gives BOOLEAN a
    /// dictionary; the roundtrip tests reject both and check every file's pages.
    const DICTIONARY_COLUMNS: &'static [&'static str];

    /// Optional byte budget (zero: none) over [`Self::retained_bytes`] of every
    /// row not yet in a closed row group, buffered or held encoded by the
    /// `ArrowWriter`. The row that would pass it starts a new group (a lone
    /// oversized row gets its own). Only the budget closes a group early:
    /// closing one per batch splits `checkpoint_guid_entries` into ten groups
    /// at 2.3x the bytes. Encoder state is not counted; the row limit bounds it.
    const MAX_BUFFERED_BYTES: usize = 0;

    /// Bytes retained outside the row struct itself for budgeted tables.
    fn retained_bytes(_row: &Self::Row) -> usize {
        0
    }

    /// The Arrow schema, in [`Self::build_batch`]'s column order:
    /// `RecordBatch::try_new` checks only types, not names.
    fn schema() -> Arc<Schema>;

    /// Rows to reserve up front. Small tables (actors, net_guids, events)
    /// never fill one batch, so they reserve less.
    fn initial_capacity(batch_rows: usize) -> usize {
        batch_rows
    }

    /// Convert a full buffer into one Arrow record batch.
    fn build_batch(rows: &[Self::Row]) -> Result<RecordBatch, ExportError>;
}

/// Streaming Parquet writer for one table.
///
/// # Usage
///
/// ```no_run
/// use vrf_export::{ExportError, Table, TableWriter};
///
/// fn write_table<T: Table>(
///     file: std::fs::File,
///     rows: impl IntoIterator<Item = T::Row>,
/// ) -> Result<(), ExportError> {
///     let mut writer = TableWriter::<T, _>::new(file)?;
///     writer.push_batch(rows)?;
///     writer.finish()
/// }
/// ```
///
/// The table type selects the row type and the default writer settings.
/// For one record at a time, call [`Self::push`] for each row. Check the
/// result of [`Self::finish`] so a failure writing the footer reaches the
/// caller.
pub struct TableWriter<T: Table, W: Write + Send> {
    writer: ArrowWriter<W>,
    buffer: Vec<T::Row>,
    /// Rows per Arrow batch: [`MAX_BUFFERED_ROWS`], or the row-group size if
    /// smaller, so tiny row groups stay possible.
    batch_rows: usize,
    row_group_size: usize,
    /// [`Table::retained_bytes`] over every row not yet in a closed row group,
    /// in `buffer` or in `writer`; zeroed only when that group closes. Used
    /// only with a byte budget ([`Table::MAX_BUFFERED_BYTES`]).
    pending_bytes: usize,
    _table: PhantomData<fn() -> T>,
}

impl<T: Table, W: Write + Send> TableWriter<T, W> {
    /// A writer with the table's defaults: ZSTD, page statistics, and a
    /// dictionary for exactly [`Table::DICTIONARY_COLUMNS`].
    pub fn new(sink: W) -> Result<Self, ExportError> {
        Self::with_row_group_size(sink, T::DEFAULT_ROW_GROUP_SIZE)
    }

    /// A writer with a custom row-group size. Smaller groups cost compression;
    /// below [`MAX_BUFFERED_ROWS`] one batch is one row group, so no batch ends
    /// inside a group and that constant's alignment rule does not apply.
    pub fn with_row_group_size(sink: W, row_group_size: usize) -> Result<Self, ExportError> {
        if row_group_size == 0 {
            return Err(ExportError::Usage(
                "row group size must be greater than zero".into(),
            ));
        }
        let schema = T::schema();
        let props = Self::writer_properties(row_group_size);
        let writer = if align_of::<i64>() < 8 {
            open_writer_with_aligned_ids(sink, schema, props)
        } else {
            ArrowWriter::try_new(sink, schema, Some(props))
        }?;
        let batch_rows = row_group_size.min(MAX_BUFFERED_ROWS);
        Ok(Self {
            writer,
            buffer: Vec::with_capacity(T::initial_capacity(batch_rows)),
            batch_rows,
            row_group_size,
            pending_bytes: 0,
            _table: PhantomData,
        })
    }

    /// Push a single record, handing a full buffer over as a batch. The
    /// `ArrowWriter` closes the row group at its row limit; this closes one
    /// only for the byte budget ([`Table::MAX_BUFFERED_BYTES`]).
    pub fn push(&mut self, record: T::Row) -> Result<(), ExportError> {
        self.push_batch(std::iter::once(record))
    }

    /// Push every record in `records`, each exactly as [`Self::push`] would.
    pub fn push_batch(
        &mut self,
        records: impl IntoIterator<Item = T::Row>,
    ) -> Result<(), ExportError> {
        for record in records {
            let incoming = if T::MAX_BUFFERED_BYTES != 0 {
                T::retained_bytes(&record)
            } else {
                0
            };
            self.flush_for_byte_budget(incoming)?;
            if T::MAX_BUFFERED_BYTES != 0 {
                self.pending_bytes = self.pending_bytes.saturating_add(incoming);
            }
            self.buffer.push(record);
            self.flush_if_full_or_oversized()?;
        }
        Ok(())
    }

    /// Drain a recyclable row buffer in stream order. An aligned full batch
    /// can be converted in place, without copying rows into another buffer.
    /// Smaller packets that fit the current batch can move together. A
    /// possible row-group or byte-budget cut falls back to individual pushes.
    pub fn push_buffer(&mut self, rows: &mut Vec<T::Row>) -> Result<(), ExportError> {
        if self.buffer.len() >= self.batch_rows || rows.len() > self.batch_rows - self.buffer.len()
        {
            return self.push_batch(rows.drain(..));
        }
        if T::MAX_BUFFERED_BYTES != 0 {
            // A group boundary inside the batch resets the byte charge
            // before the next row. Let the ordinary path track that cut.
            if self.row_group_size - self.writer.in_progress_rows() < self.buffer.len() + rows.len()
            {
                return self.push_batch(rows.drain(..));
            }
            // Move together only if the packet fits strictly below the budget.
            // At equality, trailing empty rows belong to the next group.
            let mut total = self.pending_bytes;
            for row in rows.iter() {
                total = total.saturating_add(T::retained_bytes(row));
                if total >= T::MAX_BUFFERED_BYTES {
                    return self.push_batch(rows.drain(..));
                }
            }
            self.pending_bytes = total;
        }
        if rows.len() < self.batch_rows {
            self.buffer.append(rows);
            return self.flush_if_full_or_oversized();
        }
        std::mem::swap(rows, &mut self.buffer);
        let result = self.flush_buffer();
        // On a budgeted table, keep a batch that failed conversion with
        // its pending byte charge, just as push_batch does. Unbudgeted
        // tables have always returned such a batch to the caller.
        if T::MAX_BUFFERED_BYTES == 0 || self.buffer.is_empty() {
            std::mem::swap(rows, &mut self.buffer);
        }
        result
    }

    /// Flush any remaining buffered rows and finalise the Parquet file. This
    /// **must** be called: a writer dropped without it leaves a truncated,
    /// unreadable file. This includes the final `Write::flush` after the
    /// footer. For durable file output, keep a cloned file handle and call
    /// `File::sync_all` on it after this returns successfully.
    pub fn finish(mut self) -> Result<(), ExportError> {
        if !self.buffer.is_empty() {
            self.flush_buffer()?;
        }
        // The buffer is cleared but still owns its rows' capacity; release it
        // before the final row group is encoded.
        self.buffer = Vec::new();
        self.writer.close()?;
        Ok(())
    }

    /// Number of rows currently buffered (not yet flushed).
    pub fn buffered_rows(&self) -> usize {
        self.buffer.len()
    }

    /// Close the open row group before `record` if adding it would pass the
    /// budget. "Open" includes rows the `ArrowWriter` already holds: straight
    /// after a batch flush the buffer is empty but the row group is not.
    fn flush_for_byte_budget(&mut self, incoming: usize) -> Result<(), ExportError> {
        if T::MAX_BUFFERED_BYTES == 0 {
            return Ok(());
        }
        // Arrow splits a batch at a custom row limit. Leave the batch
        // intact, but charge only the suffix to the new group.
        let rows = self.writer.in_progress_rows() + self.buffer.len();
        if rows != 0 && self.pending_bytes.saturating_add(incoming) > T::MAX_BUFFERED_BYTES {
            self.close_row_group()?;
        } else if rows == self.row_group_size {
            self.pending_bytes = 0;
        }
        Ok(())
    }

    fn flush_if_full_or_oversized(&mut self) -> Result<(), ExportError> {
        if T::MAX_BUFFERED_BYTES != 0 && self.pending_bytes >= T::MAX_BUFFERED_BYTES {
            // The budget: the ArrowWriter must let go of these bytes too.
            self.close_row_group()
        } else if self.buffer.len() >= self.batch_rows {
            // The row count alone: the group stays open to its row limit.
            self.flush_buffer()
        } else {
            Ok(())
        }
    }

    /// Flush the buffer and close the open row group, releasing every byte
    /// `pending_bytes` counts.
    fn close_row_group(&mut self) -> Result<(), ExportError> {
        if !self.buffer.is_empty() {
            self.flush_buffer()?;
        }
        self.writer.flush()?;
        self.pending_bytes = 0;
        Ok(())
    }

    fn writer_properties(row_group_size: usize) -> WriterProperties {
        let mut builder = WriterProperties::builder()
            .set_max_row_group_row_count(Some(row_group_size))
            .set_compression(Compression::ZSTD(Default::default()))
            // Statistics on every column, for predicate pushdown.
            .set_statistics_enabled(EnabledStatistics::Page)
            // The library default, pinned: see PARQUET_WRITE_BATCH_SIZE.
            .set_write_batch_size(PARQUET_WRITE_BATCH_SIZE)
            // Off unless listed: parquet-rs defaults it on for every column
            // (`Table::DICTIONARY_COLUMNS`).
            .set_dictionary_enabled(false);
        for column in T::DICTIONARY_COLUMNS {
            builder = builder
                .set_column_dictionary_enabled(ColumnPath::new(vec![(*column).to_owned()]), true);
        }
        builder.build()
    }

    fn flush_buffer(&mut self) -> Result<(), ExportError> {
        let batch = T::build_batch(&self.buffer)?;
        // Cleared (one allocation for the run) before `write`, so the rows are
        // freed before the encoder runs.
        self.buffer.clear();
        self.writer.write(&batch)?;
        // The batch ended exactly at a row-group boundary.
        if self.writer.in_progress_rows() == 0 {
            self.pending_bytes = 0;
        }
        Ok(())
    }
}

// Flatbuffers 25 uses the target's i64 alignment for Arrow dictionary IDs.
// On i686 this can put the second ID four bytes off its required eight-byte
// boundary. Rust on i686 reads its own files, but PyArrow rejects them.
// The first ID is zero and omitted. Only these four built-in schemas have
// additional IDs. The dictionary roundtrip test checks the actual footers
// against parquet::arrow::encode_arrow_schema output recorded on x86_64.
fn portable_ipc(schema: &Schema) -> Option<&'static str> {
    use crate::schema::*;

    let messages = [
        (actors_schema_ref(), include_str!("ipc/actors.b64")),
        (fields_schema_ref(), include_str!("ipc/fields.b64")),
        (
            checkpoint_actors_schema_ref(),
            include_str!("ipc/checkpoint_actors.b64"),
        ),
        (
            checkpoint_fields_schema_ref(),
            include_str!("ipc/checkpoint_fields.b64"),
        ),
    ];
    messages.into_iter().find_map(|(known, encoded)| {
        // Arrow equality ignores dictionary ordering. Keep a custom table's
        // own metadata if its ordering differs from the built-in schema.
        (schema == known.as_ref() && schema.contains(&known)).then(|| encoded.trim_end())
    })
}

fn open_writer_with_aligned_ids<W: Write + Send>(
    sink: W,
    schema: Arc<Schema>,
    props: WriterProperties,
) -> parquet::errors::Result<ArrowWriter<W>> {
    use parquet::arrow::ARROW_SCHEMA_META_KEY;
    use parquet::arrow::arrow_writer::ArrowWriterOptions;
    use parquet::file::metadata::KeyValue;

    let Some(ipc) = portable_ipc(&schema) else {
        return ArrowWriter::try_new(sink, schema, Some(props));
    };
    let options = ArrowWriterOptions::new()
        .with_properties(props)
        .with_skip_arrow_metadata(true);
    let mut writer = ArrowWriter::try_new_with_options(sink, schema, options)?;
    writer.append_key_value_metadata(KeyValue::new(ARROW_SCHEMA_META_KEY.into(), ipc.to_owned()));
    Ok(writer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow_array::BinaryArray;
    use arrow_schema::{DataType, Field};
    use parquet::file::reader::{FileReader, SerializedFileReader};

    #[test]
    fn aligned_footers_only_substitute_exact_builtin_schemas() {
        use crate::schema::*;
        use parquet::arrow::{ARROW_SCHEMA_META_KEY, encode_arrow_schema};

        // Exercise the i686 path on every host, including x86_64 CI.
        fn check(schema: Schema, builtin: bool) {
            let ipc = portable_ipc(&schema);
            assert_eq!(ipc.is_some(), builtin);
            let expected = if builtin && align_of::<i64>() < 8 {
                ipc.unwrap().to_owned()
            } else {
                encode_arrow_schema(&schema)
            };
            let props = WriterProperties::builder().build();
            let writer =
                open_writer_with_aligned_ids(std::io::sink(), schema.into(), props).unwrap();
            let footer = writer.close().unwrap();
            let metadata = footer.file_metadata().key_value_metadata().unwrap();
            assert_eq!(metadata.len(), 1);
            assert_eq!(metadata[0].key, ARROW_SCHEMA_META_KEY);
            assert_eq!(metadata[0].value.as_deref(), Some(expected.as_str()));
        }

        for schema in [
            actors_schema(),
            fields_schema(),
            checkpoint_actors_schema(),
            checkpoint_fields_schema(),
        ] {
            check(schema.clone(), true);
            let mut ordered = schema.fields.to_vec();
            let field = ordered
                .iter_mut()
                .find(|f| f.dict_is_ordered().is_some())
                .unwrap();
            *field = Arc::new(field.as_ref().clone().with_dict_is_ordered(true));
            check(Schema::new(ordered), false);
            check(
                schema.with_metadata([("custom".into(), "value".into())].into()),
                false,
            );
        }
    }

    /// The byte budget for partials and checkpoint declarations.
    const BUDGET: usize = 8 * 1024 * 1024;

    /// A budgeted table whose retained bytes are its payload length, so a test
    /// can compute the row that crosses the budget. Budget and row-group size
    /// match partials and the three checkpoint declaration tables.
    struct Payload<const BYTES: usize, const REJECT: bool = false>;
    type Budgeted = Payload<BUDGET>;

    impl<const BYTES: usize, const REJECT: bool> Table for Payload<BYTES, REJECT> {
        type Row = Vec<u8>;
        const DEFAULT_ROW_GROUP_SIZE: usize = 131_072;
        const DICTIONARY_COLUMNS: &'static [&'static str] = &[];
        const MAX_BUFFERED_BYTES: usize = BYTES;

        fn retained_bytes(row: &Self::Row) -> usize {
            row.len()
        }

        fn schema() -> Arc<Schema> {
            Arc::new(Schema::new(vec![Field::new(
                "payload",
                DataType::Binary,
                false,
            )]))
        }

        fn build_batch(rows: &[Self::Row]) -> Result<RecordBatch, ExportError> {
            if REJECT {
                return Err(ExportError::Usage("rejected test batch".into()));
            }
            RecordBatch::try_new(
                Self::schema(),
                vec![Arc::new(BinaryArray::from_iter_values(
                    rows.iter().map(Vec::as_slice),
                ))],
            )
            .map_err(|e| ExportError::Parquet(e.into()))
        }
    }

    #[test]
    fn finish_propagates_a_flush_failure_after_the_footer() {
        #[derive(Default)]
        struct RefuseFooter(Vec<u8>);
        impl Write for RefuseFooter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.write(bytes)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                if self.0.len() > 4 && self.0.ends_with(b"PAR1") {
                    return Err(std::io::Error::other("footer flush failed"));
                }
                Ok(())
            }
        }
        let writer = TableWriter::<Budgeted, _>::new(RefuseFooter::default()).unwrap();
        let error = writer.finish().unwrap_err();
        assert!(error.to_string().contains("footer flush failed"), "{error}");
    }

    #[test]
    fn a_rejected_budgeted_batch_stays_with_the_writer_and_its_byte_count() {
        for aligned in [false, true] {
            let mut writer =
                TableWriter::<Payload<5, true>, _>::with_row_group_size(Vec::new(), 4).unwrap();
            let mut rows = vec![vec![1]; 4];
            let result = if aligned {
                writer.push_buffer(&mut rows)
            } else {
                writer.push_batch(rows.drain(..))
            };
            assert!(matches!(result, Err(ExportError::Usage(_))));
            assert!(rows.is_empty());
            assert_eq!(writer.buffered_rows(), 4);
            assert_eq!(writer.pending_bytes, 4);
            assert!(matches!(writer.finish(), Err(ExportError::Usage(_))));
        }
    }

    #[test]
    fn an_aligned_buffer_is_returned_empty_without_growing_another_row_vector() {
        fn check<const BYTES: usize>() {
            let mut writer =
                TableWriter::<Payload<BYTES>, _>::with_row_group_size(Vec::new(), 4).unwrap();
            writer.buffer = Vec::new();
            let mut rows = vec![vec![1], vec![2], vec![3], vec![4]];
            let allocation = rows.as_ptr();
            writer.push_buffer(&mut rows).unwrap();
            assert!(rows.is_empty());
            assert_eq!(rows.as_ptr(), allocation);
            assert_eq!(writer.buffered_rows(), 0);
            assert_eq!(writer.buffer.capacity(), 0);
            writer.finish().unwrap();
        }

        check::<0>();
        check::<5>();
    }

    #[test]
    fn mixed_buffers_preserve_row_order_group_cuts_and_bytes() {
        fn encode<const BYTES: usize>(buffers: bool, group: usize) -> Vec<u8> {
            let mut file = Vec::new();
            let mut writer =
                TableWriter::<Payload<BYTES>, _>::with_row_group_size(&mut file, group).unwrap();
            // A small batch lets the byte budget span several batches.
            writer.batch_rows = 4;
            // Reaching the budget closes the group before trailing empty
            // rows, even inside an aligned batch. Then mix packets crossing
            // multiple cuts with a six-byte row over the small budget.
            let mut next = 0_u8;
            let packets = [4, 1, 2, 1, 3, 0, 1, 4, 11, 3].into_iter().map(|count| {
                let rows = (next..next + count)
                    .map(|i| vec![i; usize::from(i % 6 + 1)])
                    .collect();
                next += count;
                rows
            });
            let exact = vec![vec![1; 5], Vec::new(), Vec::new(), Vec::new()];
            let small = vec![vec![1], vec![2], vec![3], vec![4]];
            // A second aligned batch fits even with four bytes pending.
            let empty = vec![Vec::new(); 4];
            for mut rows in [small.clone(), empty, small, exact]
                .into_iter()
                .chain(packets)
            {
                if buffers {
                    writer.push_buffer(&mut rows).unwrap();
                    assert!(rows.is_empty());
                } else {
                    for row in rows {
                        writer.push(row).unwrap();
                    }
                }
            }
            writer.finish().unwrap();
            file
        }
        for group in [4, 5, 7, 12] {
            assert_eq!(encode::<0>(true, group), encode::<0>(false, group));
            assert_eq!(encode::<5>(true, group), encode::<5>(false, group));
        }
    }

    /// Every row group's row count in file order, after pushing `rows`: only
    /// the exact vector tells the candidate flush policies apart.
    fn row_group_rows(
        test: &str,
        row_group_size: usize,
        rows: impl IntoIterator<Item = Vec<u8>>,
    ) -> Vec<i64> {
        let path = std::env::temp_dir().join(format!(
            "vrfkit-writer-{test}-{}.parquet",
            std::process::id()
        ));
        let file = std::fs::File::create(&path).unwrap();
        let mut writer =
            TableWriter::<Budgeted, _>::with_row_group_size(file, row_group_size).unwrap();
        for row in rows {
            writer.push(row).unwrap();
        }
        writer.finish().unwrap();
        let counts = {
            let reader = SerializedFileReader::new(std::fs::File::open(&path).unwrap()).unwrap();
            reader
                .metadata()
                .row_groups()
                .iter()
                .map(|group| group.num_rows())
                .collect()
        };
        std::fs::remove_file(&path).unwrap();
        counts
    }

    #[test]
    fn row_count_flushes_leave_a_budgeted_row_group_open() {
        // ~0.5 MB against 8 MiB: nothing closes a group before the row limit.
        const ROWS: usize = 4 * MAX_BUFFERED_ROWS + 5;
        const _: () = assert!(ROWS * 16 < BUDGET / 10, "must stay far below the budget");
        assert_eq!(
            row_group_rows(
                "row-count",
                Budgeted::DEFAULT_ROW_GROUP_SIZE,
                (0..ROWS).map(|_| vec![7; 16]),
            ),
            vec![ROWS as i64]
        );
    }

    #[test]
    fn the_byte_budget_counts_rows_already_in_the_open_row_group() {
        // No single batch reaches the budget, but the open row group does: a
        // batch the ArrowWriter holds still counts until its group closes.
        const ROW: usize = 700;
        const _: () = assert!(
            MAX_BUFFERED_ROWS * ROW < BUDGET,
            "no single batch may do it"
        );
        // The first group holds the most rows whose total still fits.
        const FIRST: usize = BUDGET / ROW;
        const _: () = assert!(FIRST > MAX_BUFFERED_ROWS, "the cut must span a batch flush");
        const ROWS: usize = 20_000;
        assert_eq!(
            row_group_rows(
                "across-batches",
                Budgeted::DEFAULT_ROW_GROUP_SIZE,
                (0..ROWS).map(|_| vec![7; ROW]),
            ),
            vec![FIRST as i64, (ROWS - FIRST) as i64]
        );
    }

    #[test]
    fn a_row_group_closed_at_its_row_limit_resets_the_byte_budget() {
        // Two 16,384-row groups of ~4.9 MB each. Bytes of the first, closed at
        // its row limit, must stop counting, or they force a third group.
        const ROW: usize = 300;
        const GROUP: usize = 2 * MAX_BUFFERED_ROWS;
        const _: () = assert!(GROUP * ROW < BUDGET && 2 * GROUP * ROW > BUDGET);
        assert_eq!(
            row_group_rows("row-limit", GROUP, (0..2 * GROUP).map(|_| vec![7; ROW])),
            vec![GROUP as i64, GROUP as i64]
        );
    }

    #[test]
    fn a_row_limit_inside_a_batch_releases_only_the_closed_groups_bytes() {
        // The second group starts one row into the next batch. Both
        // groups fit separately, their combined payload exceeds the cap.
        const GROUP: usize = MAX_BUFFERED_ROWS + 1;
        const ROW: usize = 600;
        const _: () = assert!(GROUP * ROW < BUDGET && 2 * GROUP * ROW > BUDGET);
        assert_eq!(
            row_group_rows("unaligned", GROUP, (0..2 * GROUP).map(|_| vec![7; ROW])),
            vec![GROUP as i64, GROUP as i64]
        );
    }

    #[test]
    fn packets_charge_only_the_suffix_after_a_row_limit() {
        for prefix in 0..=4 {
            let mut writer =
                TableWriter::<Payload<10>, _>::with_row_group_size(Vec::new(), 5).unwrap();
            writer.batch_rows = 4;
            writer.push_buffer(&mut vec![vec![1]; 4]).unwrap();
            writer.push_buffer(&mut vec![vec![1]; prefix]).unwrap();
            writer.push_buffer(&mut vec![vec![1]; 4 - prefix]).unwrap();
            // Five bytes went to the first group. The three remaining bytes
            // allow the next five-byte row, but not the three-byte one too.
            assert_eq!(writer.pending_bytes, 3);
            writer.push_batch([vec![2; 5], vec![3; 3]]).unwrap();
            writer.close_row_group().unwrap();
            let counts: Vec<_> = writer
                .writer
                .flushed_row_groups()
                .iter()
                .map(|g| g.num_rows())
                .collect();
            assert_eq!(counts, [5, 4, 1]);
        }
    }

    #[test]
    fn a_row_that_would_overflow_the_open_row_group_starts_a_new_one() {
        // One full batch (8,192,000 bytes, under 8,388,608) leaves the buffer
        // empty, but the next row would take the open group past the budget,
        // so the group closes first. Consulting only the buffer gives [8193].
        const ROW: usize = 1_000;
        const BIG: usize = 200_000;
        const _: () =
            assert!(MAX_BUFFERED_ROWS * ROW < BUDGET && MAX_BUFFERED_ROWS * ROW + BIG > BUDGET);
        let rows = (0..MAX_BUFFERED_ROWS)
            .map(|_| vec![7; ROW])
            .chain(std::iter::once(vec![7; BIG]));
        assert_eq!(
            row_group_rows("empty-buffer", Budgeted::DEFAULT_ROW_GROUP_SIZE, rows),
            vec![MAX_BUFFERED_ROWS as i64, 1]
        );
    }
}
