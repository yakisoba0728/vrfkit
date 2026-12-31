#![forbid(unsafe_code)]

//! Batches bound producer memory. Row groups independently control Parquet
//! encoding, statistics and the maximum retained payload of variable tables.

use std::io::Write;

use arrow_array::RecordBatch;
use arrow_schema::SchemaRef;

use crate::columns::Layout;
use crate::encode::Encoder;
use crate::{ExportError, record::*, tables::*};

/// Page-size checks run on this many rows in parquet-rs.
pub const PARQUET_WRITE_BATCH_SIZE: usize = 1_024;
/// Maximum number of rows accumulated by a producer between encoder calls.
pub const MAX_BUFFERED_ROWS: usize = 8_192;
const _: () = assert!(MAX_BUFFERED_ROWS % PARQUET_WRITE_BATCH_SIZE == 0);

/// A table's public schema, input row and encoding policy.
pub trait Table: Layout<Self::Row> {
    type Row;
    const FILE_NAME: &'static str;
    const DEFAULT_ROW_GROUP_SIZE: usize;
    const MAX_BUFFERED_BYTES: usize;
    const DICTIONARY_COLUMNS: &'static [&'static str];

    fn schema() -> SchemaRef;
    fn initial_capacity(batch_rows: usize) -> usize;
    /// Variable payload counted once per occurrence. Zero for tables
    /// governed exclusively by the row limit.
    fn retained_bytes(row: &Self::Row) -> usize;

    /// Convert a slice to a single Arrow batch, with no file I/O.
    fn build_batch(rows: &[Self::Row]) -> Result<RecordBatch, ExportError> {
        Self::check(rows.iter())?;
        let mut batch = Self::allocate(rows.len());
        for row in rows {
            batch.append(row)?;
        }
        take_batch(&mut batch)
    }
}

fn take_batch<T: Table>(columns: &mut T) -> Result<RecordBatch, ExportError> {
    let schema = T::schema();
    let mut arrays = Vec::with_capacity(schema.fields.len());
    columns.drain(&mut arrays)?;
    Ok(RecordBatch::try_new(schema, arrays)?)
}

/// Physical file statistics, available only after a complete footer and flush.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FileStats {
    pub rows: u64,
    pub row_groups: usize,
    /// Includes the Parquet header, indexes and footer.
    pub bytes: u64,
}

/// One ordered Parquet output. [Self::finish] reports encoder and footer
/// failures. Dropping without finishing aborts and joins any writer thread.
/// The owner of the sink is responsible for staging and discarding its bytes.
pub struct TableWriter<T: Table, W: Write + Send> {
    columns: Box<T>,
    encoder: Encoder<W>,
    batch_limit: usize,
    group_limit: usize,
    buffered: usize,
    batch_budget: usize,
    group_rows: usize,
    group_bytes: usize,
    failed: Option<String>,
}

impl<T: Table, W: Write + Send> TableWriter<T, W> {
    /// Write on the calling thread using this table's default group size.
    pub fn new(sink: W) -> Result<Self, ExportError> {
        Self::with_row_group_size(sink, T::DEFAULT_ROW_GROUP_SIZE)
    }

    /// Encode on a dedicated thread with at most one batch queued.
    pub fn threaded(sink: W) -> Result<Self, ExportError>
    where
        W: 'static,
    {
        Self::with_queue(sink, 1)
    }

    pub(crate) fn with_queue(sink: W, capacity: usize) -> Result<Self, ExportError>
    where
        W: 'static,
    {
        let mut writer = Self::new(sink)?;
        writer.encoder = writer
            .encoder
            .threaded(T::FILE_NAME, capacity)
            .map_err(|e| e.at(T::FILE_NAME))?;
        Ok(writer)
    }

    /// Custom group limit for callers preferring smaller row groups.
    pub fn with_row_group_size(sink: W, group_rows: usize) -> Result<Self, ExportError> {
        if group_rows == 0 {
            return Err(ExportError::Usage(
                "row group size must be greater than zero".into(),
            ));
        }
        let batch_limit = MAX_BUFFERED_ROWS.min(group_rows);
        let encoder = Encoder::open::<T>(sink, group_rows).map_err(|e| e.at(T::FILE_NAME))?;
        Ok(Self {
            columns: Box::new(T::allocate(T::initial_capacity(batch_limit))),
            encoder,
            batch_limit,
            group_limit: group_rows,
            buffered: 0,
            batch_budget: T::MAX_BUFFERED_BYTES,
            group_rows: 0,
            group_bytes: 0,
            failed: None,
        })
    }

    #[inline]
    pub fn push(&mut self, row: T::Row) -> Result<(), ExportError> {
        self.push_ref(&row)
    }

    /// Copy only column values, without cloning the input row or borrowing
    /// the containing packet after returning.
    #[inline]
    pub fn push_ref(&mut self, row: &T::Row) -> Result<(), ExportError> {
        self.add(T::retained_bytes(row), |columns| columns.append(row))
    }

    pub fn push_slice(&mut self, rows: &[T::Row]) -> Result<(), ExportError> {
        self.ready()?;
        for row in rows {
            self.push_ref(row)?;
        }
        Ok(())
    }

    pub fn push_batch(
        &mut self,
        rows: impl IntoIterator<Item = T::Row>,
    ) -> Result<(), ExportError> {
        self.ready()?;
        for row in rows {
            self.push(row)?;
        }
        Ok(())
    }

    /// Empty the caller's buffer on success, preserving its allocation.
    pub fn push_buffer(&mut self, rows: &mut Vec<T::Row>) -> Result<(), ExportError> {
        self.push_slice(rows)?;
        rows.clear();
        Ok(())
    }

    /// Rows still being collected into the next Arrow batch.
    #[must_use]
    pub fn buffered_rows(&self) -> usize {
        self.buffered
    }

    /// Logical byte charge including batches submitted to the current group.
    #[must_use]
    pub fn pending_bytes(&self) -> usize {
        self.group_bytes
    }

    #[inline]
    fn ready(&self) -> Result<(), ExportError> {
        match &self.failed {
            None => Ok(()),
            Some(cause) => Err(ExportError::Usage(format!(
                "writer had already failed: {cause}"
            ))),
        }
    }

    #[cold]
    fn fail(&mut self, error: ExportError) -> ExportError {
        let error = error.at(T::FILE_NAME);
        self.failed = Some(error.to_string());
        error
    }

    #[inline]
    fn add(
        &mut self,
        bytes: usize,
        append: impl FnOnce(&mut T) -> Result<(), ExportError>,
    ) -> Result<(), ExportError> {
        self.ready()?;
        let limit = T::MAX_BUFFERED_BYTES;
        let incoming = self.group_bytes.saturating_add(bytes);
        if limit != 0 && incoming > self.batch_budget {
            if self.group_rows != 0 && incoming > limit {
                self.end_group()?;
            } else if self.buffered != 0 {
                // A prior group's tail still occupies these columns.
                // Submit it without closing the new group prematurely.
                self.submit()?;
            }
        }

        if let Err(error) = append(&mut self.columns) {
            return Err(self.fail(error));
        }
        self.buffered += 1;
        self.group_rows += 1;
        self.group_bytes = self.group_bytes.saturating_add(bytes);
        if limit != 0 && self.group_bytes >= limit {
            // An exact hit closes before even a zero-byte row. An oversized
            // row reaches this point alone and is immediately released.
            return self.end_group();
        }
        if self.group_rows == self.group_limit {
            // Arrow splits an unaligned batch at this row. Until the
            // batch is submitted, both groups must share one budget.
            self.batch_budget = limit.saturating_sub(self.group_bytes);
            self.group_rows = 0;
            self.group_bytes = 0;
        }
        if self.buffered == self.batch_limit {
            self.submit()?;
        }
        Ok(())
    }

    fn submit(&mut self) -> Result<(), ExportError> {
        if self.buffered != 0 {
            let batch = take_batch(&mut *self.columns).map_err(|e| self.fail(e))?;
            let spare = self.encoder.write(batch).map_err(|e| self.fail(e))?;
            if let Some(batch) = spare {
                self.columns.reuse(batch);
            }
            self.buffered = 0;
            self.batch_budget = T::MAX_BUFFERED_BYTES;
        }
        Ok(())
    }

    fn end_group(&mut self) -> Result<(), ExportError> {
        self.submit()?;
        self.encoder.flush().map_err(|e| self.fail(e))?;
        self.group_bytes = 0;
        self.group_rows = 0;
        Ok(())
    }

    /// Complete the final batch and close the file, including the sink flush.
    pub fn finish(self) -> Result<FileStats, ExportError> {
        self.finish_while(|| Ok(())).map(|(stats, ())| stats)
    }

    pub(crate) fn finish_while<R>(
        mut self,
        next: impl FnOnce() -> Result<R, ExportError>,
    ) -> Result<(FileStats, R), ExportError> {
        self.ready()?;
        self.submit()?;
        drop(self.columns);
        let (stats, rest) = self
            .encoder
            .finish_while(next)
            .map_err(|e| e.at(T::FILE_NAME))?;
        Ok((stats, rest?))
    }

    /// Alias for [Self::finish].
    pub fn close(self) -> Result<FileStats, ExportError> {
        self.finish()
    }

    /// Join any background encoder without publishing a footer.
    pub fn abort(self) {}
}

const _: () = assert!(MovementTable::MAX_BUFFERED_BYTES == 0);

impl<W: Write + Send> MovementWriter<W> {
    /// Dense movement has no variable payload. Arrow handles row-group cuts,
    /// so reserve and copy each column once for every contiguous input span.
    pub(crate) fn push_moves(&mut self, mut rows: &[MovementRecord]) -> Result<(), ExportError> {
        self.ready()?;
        while !rows.is_empty() {
            let n = rows.len().min(self.batch_limit - self.buffered);
            self.columns.extend(&rows[..n]);
            self.buffered += n;
            if self.buffered == self.batch_limit {
                self.submit()?;
            }
            rows = &rows[n..];
        }
        Ok(())
    }
}

impl<W: Write + Send> EventWriter<W> {
    /// Hand the borrowed payload straight to Arrow. The metadata record
    /// holds the parsed overlay and no owned copy of the original bytes.
    pub(crate) fn push_event(
        &mut self,
        metadata: &EventRecord,
        bytes: &[u8],
    ) -> Result<(), ExportError> {
        debug_assert!(metadata.raw_payload.is_empty());
        let charge = EventsTable::retained_bytes(metadata).saturating_add(bytes.len());
        self.add(charge, |columns| columns.append_view(metadata, bytes))
    }
}

impl<W: Write + Send> PartialWriter<W> {
    pub(crate) fn push_main(&mut self, row: &PartialRecord) -> Result<(), ExportError> {
        self.add(PartialsTable::retained_bytes(row), |columns| {
            columns.append_view(row, "main")
        })
    }
}

// Avoid allocating and cloning checkpoint wrappers for borrowed packet rows.
macro_rules! checkpoint_rows {
    ($table:ident, $row:ty, |$r:ident| $bytes:expr) => {
        impl<W: Write + Send> TableWriter<$table, W> {
            /// Prefix borrowed rows with the same checkpoint identity.
            pub fn push_checkpoint(
                &mut self,
                id: &CheckpointIdentity,
                rows: &[$row],
            ) -> Result<(), ExportError> {
                self.ready()?;
                for $r in rows {
                    self.add(saved_size(id, $bytes), |columns| {
                        columns.append_parts(id, $r)
                    })?;
                }
                Ok(())
            }
        }
    };
}

checkpoint_rows!(CheckpointFieldsTable, FieldRecord, |r| r.variable_bytes());
checkpoint_rows!(CheckpointActorsTable, ActorRecord, |r| r.variable_bytes());
checkpoint_rows!(CheckpointNetGuidsTable, NetGuidRecord, |r| r.path.len());
