//! The driver's table writers. Inline, encoding `fields` and `movement` was
//! 37% of an export. Each table is an independent file, so those (and
//! `checkpoint_fields`) run on their own threads behind bounded channels
//! (backpressure); one consumer sees every record once, in stream order, and
//! row groups close on the same counts, so the bytes are unchanged. The other
//! tables are written inline; `actors`, `net_guids` and `events` are under 1%
//! of the write cost.
//!
//! No error is dropped. A failed writer drops its receiver, so the next send
//! fails and `ship` joins the thread and returns the writer's own error: the
//! packet loop returns from there without reaching `finish`, and `Drop`
//! discards what it joins. A panic is an error, and a writer that failed never
//! finishes `Ok`.

use std::io::{self, Write};
use std::path::Path;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;

use vrf_export::{ExportError, Table, TableWriter};

use crate::error::{CliError, io_at};

/// At most one Arrow batch per message. Even packets with many fields are split
/// at that boundary, so the writer can use the received buffer in place.
const WRITER_BATCH_ROWS: usize = vrf_export::writer::MAX_BUFFERED_ROWS;

/// The producer can fill one batch while the writer converts another. One
/// queued batch absorbs brief stalls without piling up multi-MB messages.
const WRITER_QUEUE_DEPTH: usize = 1;

/// `error` from the writer of `table`, naming its file. It stays
/// [`CliError::Export`], and an I/O failure keeps its kind.
fn in_table(table: &str, error: ExportError) -> CliError {
    let file = format!("{table}.parquet");
    let file = Path::new(&file);
    CliError::Export(match error {
        ExportError::Usage(message) => ExportError::Usage(format!("{}: {message}", file.display())),
        ExportError::Io(error) => ExportError::Io(io_at(file, error)),
        other => ExportError::Io(io_at(file, io::Error::other(other))),
    })
}

/// Use the same table encoder in both modes. Inline writing needs neither
/// the worker nor a queue of pending record batches. Each carries its table's
/// name, the file name without `.parquet`.
pub(super) enum TableSink<T: Table, W: Write + Send> {
    Inline(&'static str, Box<TableWriter<T, W>>),
    Worker(WriterThread<T::Row>),
}

impl<T: Table, W: Write + Send> TableSink<T, W>
where
    T::Row: Send + 'static,
{
    /// The table `name` over the file `create` makes for `{name}.parquet`.
    pub(super) fn open(
        create: impl FnOnce(&str) -> Result<W, CliError>,
        name: &'static str,
        serial: bool,
    ) -> Result<Self, CliError>
    where
        T: 'static,
        W: 'static,
    {
        let file = create(&format!("{name}.parquet"))?;
        let writer = TableWriter::new(file).map_err(|error| in_table(name, error))?;
        Ok(if serial {
            Self::Inline(name, Box::new(writer))
        } else {
            Self::Worker(WriterThread::spawn_table(name, writer)?)
        })
    }

    pub(super) fn append(&mut self, rows: &mut Vec<T::Row>) -> Result<(), CliError> {
        if rows.is_empty() {
            return Ok(());
        }
        match self {
            Self::Inline(name, writer) => writer
                .push_buffer(rows)
                .map_err(|error| in_table(name, error)),
            Self::Worker(worker) => worker.append(rows, T::MAX_BUFFERED_BYTES, T::retained_bytes),
        }
    }

    /// Write a stream of derived rows without first collecting a staging buffer.
    pub(super) fn extend(&mut self, rows: impl Iterator<Item = T::Row>) -> Result<(), CliError> {
        match self {
            Self::Inline(name, writer) => writer
                .push_batch(rows)
                .map_err(|error| in_table(name, error)),
            Self::Worker(worker) => worker.extend(rows, T::MAX_BUFFERED_BYTES, T::retained_bytes),
        }
    }

    pub(super) fn push(&mut self, row: T::Row) -> Result<(), CliError> {
        self.extend(std::iter::once(row))
    }

    pub(super) fn finish(self) -> Result<(), CliError> {
        match self {
            Self::Inline(name, writer) => writer.finish().map_err(|error| in_table(name, error)),
            Self::Worker(worker) => worker.finish(),
        }
    }
}

/// A writer running on its own thread, plus the handle needed to collect its
/// result. `T` is the record type of the table it owns.
pub(super) struct WriterThread<T> {
    tx: Option<SyncSender<Vec<T>>>,
    recycled: Option<Receiver<Vec<T>>>,
    handle: Option<thread::JoinHandle<Result<(), ExportError>>>,
    batch: Vec<T>,
    // Apply the table's byte cap before records can accumulate in the
    // producer or the queue. The consumer enforces it across messages.
    batch_bytes: usize,
    /// Names the failing table in an error message.
    table: &'static str,
    /// Why the writer stopped, once `ship` joined it. The error went to that
    /// caller (it is not `Clone`); a later `finish` names the same cause.
    failure: Option<String>,
}

impl<T: Send + 'static> WriterThread<T> {
    /// Spawn `run`, which consumes every batch in stream order, may hand each
    /// emptied batch back for reuse, and then finalises the file.
    pub(super) fn spawn<F>(table: &'static str, run: F) -> Result<Self, CliError>
    where
        F: FnOnce(Receiver<Vec<T>>, SyncSender<Vec<T>>) -> Result<(), ExportError> + Send + 'static,
    {
        let (tx, rx) = sync_channel(WRITER_QUEUE_DEPTH);
        // One emptied batch waits for reuse, so shipping rarely allocates a
        // fresh multi-MB Vec the OS must zero; a deeper pool only keeps more
        // idle pages resident.
        let (give_back, recycled) = sync_channel(1);
        let handle = thread::Builder::new()
            .name(table.to_owned())
            .spawn(move || run(rx, give_back))
            .map_err(|error| in_table(table, ExportError::Io(error)))?;
        Ok(Self {
            tx: Some(tx),
            recycled: Some(recycled),
            handle: Some(handle),
            batch: Vec::with_capacity(WRITER_BATCH_ROWS),
            batch_bytes: 0,
            table,
            failure: None,
        })
    }

    /// A thread pushing every batch into `writer`.
    fn spawn_table<Tb, W>(
        table: &'static str,
        mut writer: TableWriter<Tb, W>,
    ) -> Result<Self, CliError>
    where
        Tb: Table<Row = T> + 'static,
        W: Write + Send + 'static,
    {
        Self::spawn(table, move |batches, give_back| {
            for mut batch in batches {
                writer.push_buffer(&mut batch)?;
                let _ = give_back.try_send(batch);
            }
            writer.finish()
        })
    }

    /// Move `records` into the pending batch, shipping it once it is full.
    /// Never grows the batch past [`WRITER_BATCH_ROWS`].
    fn append(
        &mut self,
        records: &mut Vec<T>,
        limit: usize,
        bytes: impl Fn(&T) -> usize,
    ) -> Result<(), CliError> {
        // Keep the table's byte calculation visible to the compiler. Move
        // the packet once if it fits. Equality can require an earlier split
        // when the budget is followed by zero-byte rows.
        if records.len() < WRITER_BATCH_ROWS - self.batch.len() {
            let total = if limit == 0 {
                0
            } else {
                records
                    .iter()
                    .map(&bytes)
                    .fold(self.batch_bytes, usize::saturating_add)
            };
            if limit == 0 || total < limit {
                self.batch_bytes = total;
                self.batch.append(records);
                return Ok(());
            }
        }
        // Split only packets crossing a boundary. A single extra row would
        // otherwise double the allocation of a nearly full message.
        self.extend(records.drain(..), limit, bytes)
    }

    fn extend(
        &mut self,
        mut rows: impl Iterator<Item = T>,
        limit: usize,
        bytes: impl Fn(&T) -> usize,
    ) -> Result<(), CliError> {
        if limit != 0 {
            for row in rows {
                let charge = bytes(&row);
                if !self.batch.is_empty() && self.batch_bytes.saturating_add(charge) > limit {
                    self.ship_and_recycle()?;
                }
                self.batch_bytes = self.batch_bytes.saturating_add(charge);
                self.batch.push(row);
                if self.batch_bytes >= limit || self.batch.len() == WRITER_BATCH_ROWS {
                    self.ship_and_recycle()?;
                }
            }
            return Ok(());
        }
        loop {
            let space = WRITER_BATCH_ROWS - self.batch.len();
            self.batch.extend(rows.by_ref().take(space));
            if self.batch.len() < WRITER_BATCH_ROWS {
                return Ok(());
            }
            self.ship_and_recycle()?;
        }
    }

    fn ship_and_recycle(&mut self) -> Result<(), CliError> {
        self.ship()?;
        self.batch_bytes = 0;
        // A blocked send gives the worker time to return a buffer.
        self.batch = self
            .recycled
            .as_ref()
            .and_then(|recycled| recycled.try_recv().ok())
            .unwrap_or_else(|| Vec::with_capacity(WRITER_BATCH_ROWS));
        Ok(())
    }

    fn ship(&mut self) -> Result<(), CliError> {
        let full = std::mem::take(&mut self.batch);
        let tx = self
            .tx
            .as_ref()
            .ok_or_else(|| CliError::Usage(format!("{} writer already closed", self.table)))?;
        if tx.send(full).is_ok() {
            return Ok(());
        }
        // A stopped worker can still have its own more specific failure.
        // Even an early Ok cannot mean that this batch reached the file.
        let error = self
            .join()
            .err()
            .unwrap_or_else(|| CliError::Usage(format!("{} writer stopped early", self.table)));
        self.failure = Some(error.to_string());
        Err(error)
    }

    /// Ship the trailing partial batch, close the channel and return the
    /// writer's own result; a panic is an error, never a completed file.
    pub(super) fn finish(mut self) -> Result<(), CliError> {
        let table = self.table;
        // An earlier `ship` joined the stopped writer and returned its error;
        // the file is incomplete, so finishing can only fail.
        if let Some(cause) = self.failure.take() {
            return Err(CliError::Usage(format!(
                "{table} writer had already failed: {cause}"
            )));
        }
        // A failing `ship` has joined the writer and returns its own error.
        if !self.batch.is_empty() {
            self.ship()?;
        }
        self.join()
    }
}

impl<T> WriterThread<T> {
    /// End the producer side before joining. Release any queued reuse
    /// storage while the writer closes its final row group.
    fn join(&mut self) -> Result<(), CliError> {
        self.tx = None;
        self.batch = Vec::new();
        self.recycled = None;
        let table = self.table;
        let handle = self.handle.take().ok_or_else(|| {
            CliError::Usage(format!("{table} writer was joined before finishing"))
        })?;
        handle
            .join()
            .map_err(|_| CliError::Usage(format!("{table} writer thread panicked")))?
            .map_err(|error| in_table(table, error))
    }
}

impl<T> Drop for WriterThread<T> {
    fn drop(&mut self) {
        // A detached writer could still be using the staging directory.
        if self.handle.is_some() {
            let _ = self.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::sync::{Arc, Barrier, mpsc};
    use std::time::Duration;
    use vrf_export::FieldsTable;

    #[test]
    fn large_packets_and_derived_rows_are_split_in_order_with_one_partial_tail() {
        let (tx, rx) = mpsc::channel();
        let mut writer = WriterThread::spawn("test", move |batches, recycle| {
            let mut sizes = Vec::new();
            let mut rows = Vec::new();
            for mut batch in batches {
                sizes.push(batch.len());
                rows.append(&mut batch);
                let _ = recycle.try_send(batch);
            }
            tx.send((sizes, rows)).unwrap();
            Ok(())
        })
        .unwrap();
        let n = WRITER_BATCH_ROWS;
        let mut head: Vec<_> = (0..n - 1).collect();
        writer.append(&mut head, 0, |_| 0).unwrap();
        assert!(head.is_empty());
        let mut packet: Vec<_> = (n - 1..3 * n + 4).collect();
        let capacity = packet.capacity();
        writer.append(&mut packet, 0, |_| 0).unwrap();
        assert!(packet.is_empty());
        assert_eq!(packet.capacity(), capacity);
        writer
            .extend((4..n + 5).map(|i| 3 * n + i), 0, |_| 0)
            .unwrap();
        writer.finish().unwrap();
        let (sizes, rows) = rx.recv().unwrap();
        assert_eq!(sizes, [n, n, n, n, 5]);
        assert!(rows.into_iter().eq(0..4 * n + 5));
    }

    #[test]
    fn byte_budget_applies_across_packets_and_before_queueing() {
        let (tx, rx) = mpsc::channel();
        let mut writer = WriterThread::spawn("test", move |batches, _| {
            tx.send(batches.into_iter().collect::<Vec<_>>()).unwrap();
            Ok(())
        })
        .unwrap();
        writer.append(&mut vec![2, 3], 10, |n| *n).unwrap();
        assert_eq!(writer.batch_bytes, 5);
        writer.append(&mut vec![5, 0], 10, |n| *n).unwrap();
        assert_eq!(writer.batch, [0]);
        assert_eq!(writer.batch_bytes, 0);
        writer.append(&mut vec![9, 2], 10, |n| *n).unwrap();
        writer.extend([11, 1].into_iter(), 10, |n| *n).unwrap();
        assert_eq!(writer.batch_bytes, 1);
        writer.finish().unwrap();
        assert_eq!(
            rx.recv().unwrap(),
            [vec![2, 3, 5], vec![0, 9], vec![2], vec![11], vec![1]]
        );
    }

    #[test]
    fn dropping_a_writer_closes_and_joins_its_thread() {
        let gate = Arc::new(Barrier::new(2));
        let writer_gate = Arc::clone(&gate);
        let writer = WriterThread::<u8>::spawn("test", move |rx, _| {
            for _ in rx {}
            writer_gate.wait();
            Ok(())
        })
        .unwrap();
        let (drop_done, dropped) = mpsc::channel();
        let dropper = thread::spawn(move || {
            drop(writer);
            drop_done.send(()).unwrap();
        });

        assert!(
            dropped.recv_timeout(Duration::from_millis(50)).is_err(),
            "drop returned while its writer thread was still running"
        );
        gate.wait();
        dropped.recv_timeout(Duration::from_secs(1)).unwrap();
        dropper.join().unwrap();
    }

    /// Accepts nothing, like a disk that filled up.
    struct FullDisk;

    impl Write for FullDisk {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::StorageFull, "disk full"))
        }

        fn flush(&mut self) -> io::Result<()> {
            self.write(&[]).map(drop)
        }
    }

    /// Which of the fourteen tables failed is the first thing to know.
    #[test]
    fn a_writers_own_error_names_its_table() {
        let failing = |rx: Receiver<Vec<u8>>, _| {
            for _ in rx {}
            Err(ExportError::Io(io::Error::new(
                io::ErrorKind::StorageFull,
                "disk full",
            )))
        };
        let finished = WriterThread::<u8>::spawn("movement", failing)
            .unwrap()
            .finish()
            .expect_err("the writer failed");
        let mut writer = WriterThread::<u8>::spawn("fields", |rx, _| {
            let _ = rx.recv();
            Err(ExportError::Usage("writer failed".into()))
        })
        .unwrap();
        let appended = append_until_refused(&mut writer);
        // Inline writing has no thread to name the table after.
        let inline = |serial| {
            TableSink::<FieldsTable, _>::open(|_| Ok(FullDisk), "actors", serial)
                .and_then(TableSink::finish)
                .expect_err("a full disk cannot finish a table")
        };

        for (error, table) in [
            (finished, "movement.parquet"),
            (appended, "fields.parquet"),
            (inline(true), "actors.parquet"),
            (inline(false), "actors.parquet"),
        ] {
            assert!(matches!(error, CliError::Export(_)), "{error:?}");
            assert!(error.to_string().contains(table), "{table}: {error}");
        }
    }

    /// The case only `finish` can catch: a writer that drained its channel and
    /// then failed (a disk full on the footer), so no send fails and the error
    /// exists only in the join. A mid-stream failure cannot test this arm: a
    /// send always sees it first.
    #[test]
    fn a_writer_that_fails_after_draining_its_channel_fails_finish() {
        let mut writer = WriterThread::<u8>::spawn("test", |rx, _| {
            for _ in rx {}
            Err(ExportError::Usage("footer failed".into()))
        })
        .unwrap();
        writer.append(&mut vec![0u8; 3], 0, |_| 0).unwrap();
        let error = writer
            .finish()
            .expect_err("a writer whose footer failed must not finish");
        assert!(error.to_string().contains("footer failed"), "got: {error}");
    }

    /// Append full batches until one is refused. The channel holds
    /// `WRITER_QUEUE_DEPTH` batches, so once the writer has stopped reading,
    /// a send fails within that many more plus the one it took: bounded, not
    /// a race.
    fn append_until_refused(writer: &mut WriterThread<u8>) -> CliError {
        for _ in 0..(WRITER_QUEUE_DEPTH + 2) {
            let mut batch = vec![0u8; WRITER_BATCH_ROWS];
            if let Err(error) = writer.append(&mut batch, 0, |_| 0) {
                return error;
            }
        }
        panic!("the writer stopped reading, so a send must have failed by now");
    }

    /// `append`'s error is the one the export reports (see the module doc).
    #[test]
    fn append_reports_the_writer_threads_own_error() {
        let mut writer = WriterThread::<u8>::spawn("test", |rx, _| {
            let _ = rx.recv();
            Err(ExportError::Usage("writer failed".into()))
        })
        .unwrap();
        let error = append_until_refused(&mut writer);
        assert!(
            matches!(error, CliError::Export(_)),
            "the writer's error keeps its class: {error:?}"
        );
        assert!(
            error.to_string().contains("writer failed"),
            "append must surface the writer's own error, got: {error}"
        );
        // Already reported and joined: `finish` must neither panic on the
        // missing handle nor report a finished file.
        let error = writer
            .finish()
            .expect_err("a writer that failed must not finish successfully");
        assert!(
            error.to_string().contains("writer failed"),
            "finish must name the same cause, got: {error}"
        );
    }

    /// The panic message `cargo test` prints here is expected.
    #[test]
    fn append_reports_a_panicking_writer_as_a_panic() {
        let mut writer = WriterThread::<u8>::spawn("test", |rx, _| {
            let _ = rx.recv();
            panic!("writer died")
        })
        .unwrap();
        let error = append_until_refused(&mut writer);
        assert!(error.to_string().contains("panicked"), "got: {error}");
        assert!(writer.finish().is_err());
    }

    #[test]
    fn append_reports_a_writer_that_returned_ok_early_as_stopped() {
        let mut writer = WriterThread::<u8>::spawn("test", |rx, _| {
            let _ = rx.recv();
            Ok(())
        })
        .unwrap();
        let error = append_until_refused(&mut writer);
        assert!(error.to_string().contains("stopped early"), "got: {error}");
        assert!(writer.finish().is_err());
    }

    /// The panic message `cargo test` prints here is expected.
    #[test]
    fn a_panicking_writer_thread_is_reported_not_swallowed() {
        let writer = WriterThread::<u8>::spawn("test", |_, _| panic!("writer died")).unwrap();
        let err = writer
            .finish()
            .expect_err("a panicking writer must not report success");
        assert!(
            err.to_string().contains("panicked"),
            "finish must name the panic, got: {err}"
        );
    }
}
