#![forbid(unsafe_code)]

//! A serial and a threaded implementation of the same encoder. Only a
//! successful Finish message writes a footer. Closing the channel aborts.

use std::io::Write;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::{Builder, JoinHandle};

use arrow_array::RecordBatch;
use parquet::arrow::ARROW_SCHEMA_META_KEY;
use parquet::arrow::ArrowWriter;
use parquet::arrow::arrow_writer::ArrowWriterOptions;
use parquet::basic::Compression;
use parquet::file::metadata::KeyValue;
use parquet::file::properties::{EnabledStatistics, WriterProperties};
use parquet::schema::types::ColumnPath;

use crate::ExportError;
use crate::writer::{FileStats, PARQUET_WRITE_BATCH_SIZE, Table};

type Result<T> = std::result::Result<T, ExportError>;

pub(crate) enum Encoder<W: Write + Send> {
    Local(Box<ArrowWriter<W>>),
    Background(Worker),
}

fn properties<T: Table>(group_size: usize) -> WriterProperties {
    let settings = WriterProperties::builder()
        .set_compression(Compression::ZSTD(Default::default()))
        .set_max_row_group_row_count(Some(group_size))
        .set_write_batch_size(PARQUET_WRITE_BATCH_SIZE)
        .set_statistics_enabled(EnabledStatistics::Page)
        .set_dictionary_enabled(false);
    T::DICTIONARY_COLUMNS
        .iter()
        .fold(settings, |settings, name| {
            settings.set_column_dictionary_enabled(ColumnPath::from(*name), true)
        })
        .build()
}

fn complete<W: Write + Send>(mut writer: ArrowWriter<W>) -> Result<FileStats> {
    let footer = writer.finish()?;
    Ok(FileStats {
        rows: footer.file_metadata().num_rows() as u64,
        row_groups: footer.num_row_groups(),
        bytes: writer.bytes_written() as u64,
    })
}

// FlatBuffers can misalign the second dictionary ID on i686. These IPC
// messages are encode_arrow_schema outputs from our layouts on a host
// with eight-byte i64 alignment. All other layouts have at most one ID.
fn portable_schema(file: &str) -> Option<&'static str> {
    use crate::tables::*;
    let message = match file {
        FieldsTable::FILE_NAME => include_str!("ipc/fields.b64"),
        ActorsTable::FILE_NAME => include_str!("ipc/actors.b64"),
        CheckpointFieldsTable::FILE_NAME => include_str!("ipc/checkpoint_fields.b64"),
        CheckpointActorsTable::FILE_NAME => include_str!("ipc/checkpoint_actors.b64"),
        _ => return None,
    };
    Some(message.trim_end())
}

fn parquet_writer<T: Table, W: Write + Send>(
    sink: W,
    group_size: usize,
    align_ids: bool,
) -> Result<ArrowWriter<W>> {
    let mut options = ArrowWriterOptions::new().with_properties(properties::<T>(group_size));
    let ipc = align_ids.then(|| portable_schema(T::FILE_NAME)).flatten();
    if ipc.is_some() {
        options = options.with_skip_arrow_metadata(true);
    }
    let mut writer = ArrowWriter::try_new_with_options(sink, T::schema(), options)?;
    if let Some(message) = ipc {
        writer.append_key_value_metadata(KeyValue::new(
            ARROW_SCHEMA_META_KEY.into(),
            message.to_owned(),
        ));
    }
    Ok(writer)
}

impl<W: Write + Send> Encoder<W> {
    pub(crate) fn open<T: Table>(sink: W, group_size: usize) -> Result<Self> {
        let writer = parquet_writer::<T, _>(sink, group_size, align_of::<i64>() < 8)?;
        Ok(Self::Local(Box::new(writer)))
    }

    pub(crate) fn threaded(self, name: &'static str, capacity: usize) -> Result<Self>
    where
        W: 'static,
    {
        match self {
            Self::Local(writer) => Worker::start(name, writer, capacity).map(Self::Background),
            other => Ok(other),
        }
    }

    /// Return at most one already-encoded batch for buffer recycling.
    pub(crate) fn write(&mut self, batch: RecordBatch) -> Result<Option<RecordBatch>> {
        match self {
            Self::Local(writer) => {
                writer.write(&batch)?;
                Ok(Some(batch))
            }
            Self::Background(worker) => {
                worker.write(batch)?;
                Ok(worker.returned.try_recv().ok())
            }
        }
    }

    pub(crate) fn flush(&mut self) -> Result<()> {
        match self {
            Self::Local(writer) => Ok(writer.flush()?),
            Self::Background(worker) => worker.send(Command::Flush),
        }
    }

    /// Run independent work while a background writer drains and syncs its
    /// sink. A local writer still completes before the next table starts.
    pub(crate) fn finish_while<R>(self, next: impl FnOnce() -> R) -> Result<(FileStats, R)> {
        match self {
            Self::Local(writer) => Ok((complete(*writer)?, next())),
            Self::Background(mut worker) => {
                worker.send(Command::Finish)?;
                let rest = next();
                Ok((worker.join()?, rest))
            }
        }
    }
}

enum Command {
    Write(RecordBatch),
    Oversized(RecordBatch, SyncSender<()>),
    Flush,
    Finish,
}

// Limit both queued work and the idle spare. An oversized batch blocks
// the producer until the encoder releases it.
const MAX_QUEUED_BATCH_BYTES: usize = 2 << 20;

pub(crate) struct Worker {
    input: Option<SyncSender<Command>>,
    returned: Receiver<RecordBatch>,
    handle: Option<JoinHandle<Result<FileStats>>>,
}

impl Worker {
    fn start<W: Write + Send + 'static>(
        name: &str,
        mut writer: Box<ArrowWriter<W>>,
        capacity: usize,
    ) -> Result<Self> {
        // A single spare can come back without blocking the encoder.
        let (tx, rx) = sync_channel(capacity);
        let (recycle, returned) = sync_channel(1);
        let handle = Builder::new().name(name.into()).spawn(move || {
            for command in rx {
                match command {
                    Command::Write(batch) => {
                        writer.write(&batch)?;
                        let _ = recycle.try_send(batch);
                    }
                    Command::Oversized(batch, done) => {
                        writer.write(&batch)?;
                        drop(batch);
                        let _ = done.send(());
                    }
                    Command::Flush => writer.flush()?,
                    Command::Finish => return complete(*writer),
                }
            }
            Err(ExportError::Usage("writer aborted".into()))
        })?;
        Ok(Self {
            input: Some(tx),
            returned,
            handle: Some(handle),
        })
    }

    fn write(&mut self, batch: RecordBatch) -> Result<()> {
        if batch.get_array_memory_size() <= MAX_QUEUED_BATCH_BYTES {
            return self.send(Command::Write(batch));
        }
        let (done, ack) = sync_channel(0);
        self.send(Command::Oversized(batch, done))?;
        if ack.recv().is_err() {
            return self.stopped();
        }
        Ok(())
    }

    fn send(&mut self, command: Command) -> Result<()> {
        if self
            .input
            .as_ref()
            .is_some_and(|tx| tx.send(command).is_ok())
        {
            return Ok(());
        }
        self.stopped()
    }

    fn stopped(&mut self) -> Result<()> {
        // The encoder's failure or panic is more informative than a
        // disconnected channel. Joining also releases the file handle.
        self.join()?;
        Err(ExportError::Usage("writer stopped early".into()))
    }

    fn join(&mut self) -> Result<FileStats> {
        self.input.take();
        self.handle
            .take()
            .ok_or_else(|| ExportError::Usage("writer already closed".into()))?
            .join()
            .map_err(|_| ExportError::Usage("writer thread panicked".into()))?
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if self.handle.is_some() {
            let _ = self.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables::*;
    use arrow_schema::DataType;
    use parquet::arrow::encode_arrow_schema;

    fn event_batch(payload: Vec<u8>) -> RecordBatch {
        let record = crate::EventRecord {
            id: "sample".into(),
            group: "group".into(),
            metadata: String::new(),
            time1: 0,
            time2: 0,
            payload_size: payload.len() as i32,
            raw_payload: payload,
            word0: None,
            word1: None,
            payload_tag: None,
            payload_name: None,
            payload_seconds: None,
        };
        EventsTable::build_batch(&[record]).unwrap()
    }

    #[test]
    fn the_recycle_slot_does_not_retain_an_oversized_payload() {
        for size in [32, MAX_QUEUED_BATCH_BYTES + 1] {
            let batch = event_batch(vec![5; size]);
            let sample = std::sync::Arc::downgrade(batch.column_by_name("raw_payload").unwrap());
            let writer = parquet_writer::<EventsTable, _>(std::io::sink(), 20, false).unwrap();
            let mut worker = Worker::start("recycle", Box::new(writer), 4).unwrap();
            worker.write(batch).unwrap();
            if size > MAX_QUEUED_BATCH_BYTES {
                assert!(sample.upgrade().is_none());
            }
            worker.send(Command::Finish).unwrap();
            assert_eq!(worker.join().unwrap().rows, 1);
            assert_eq!(
                worker.returned.try_recv().is_ok(),
                size < MAX_QUEUED_BATCH_BYTES
            );
        }
    }

    #[test]
    fn oversized_batch_reports_the_encoder_failure_before_returning() {
        struct Reject;

        impl Write for Reject {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("payload rejected"))
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        // A single-row group forces the encoded payload into the failing
        // sink during write. Use distinct words to exceed its I/O buffer.
        let words = 0..(MAX_QUEUED_BATCH_BYTES / 4 + 1) as u32;
        let batch = event_batch(words.flat_map(u32::to_le_bytes).collect());
        let writer = parquet_writer::<EventsTable, _>(Reject, 1, false).unwrap();
        let mut worker = Worker::start("reject", Box::new(writer), 4).unwrap();
        let error = worker.write(batch).unwrap_err();
        assert!(error.to_string().contains("payload rejected"), "{error}");
        assert!(worker.handle.is_none());
    }

    #[test]
    fn settings_and_portable_metadata_cover_each_builtin() {
        fn check<T: Table>() {
            let schema = T::schema();
            let props = properties::<T>(T::DEFAULT_ROW_GROUP_SIZE);
            assert_eq!(props.write_batch_size(), 1024);
            assert_eq!(
                props.max_row_group_row_count(),
                Some(T::DEFAULT_ROW_GROUP_SIZE)
            );
            let mut dictionaries = 0;
            for field in schema.fields() {
                let path = ColumnPath::from(field.name().as_str());
                let dict = matches!(field.data_type(), DataType::Dictionary(..));
                dictionaries += usize::from(dict);
                assert_eq!(props.statistics_enabled(&path), EnabledStatistics::Page);
                assert_eq!(
                    props.compression(&path),
                    Compression::ZSTD(Default::default())
                );
                assert_eq!(
                    props.dictionary_enabled(&path),
                    T::DICTIONARY_COLUMNS.contains(&field.name().as_str())
                );
            }
            let frozen = portable_schema(T::FILE_NAME);
            assert_eq!(frozen.is_some(), dictionaries > 1);
            let native = encode_arrow_schema(&schema);
            if align_of::<i64>() >= 8 {
                if let Some(ipc) = frozen {
                    assert_eq!(ipc, native);
                }
            }
            let writer = parquet_writer::<T, _>(std::io::sink(), 10, true).unwrap();
            let footer = writer.close().unwrap();
            let metadata = footer.file_metadata().key_value_metadata().unwrap();
            assert_eq!(metadata.len(), 1);
            assert_eq!(metadata[0].key, ARROW_SCHEMA_META_KEY);
            assert_eq!(
                metadata[0].value.as_deref(),
                Some(frozen.unwrap_or(&native))
            );
        }
        check::<FieldsTable>();
        check::<MovementTable>();
        check::<ActorsTable>();
        check::<NetGuidsTable>();
        check::<EventsTable>();
        check::<PartialsTable>();
        check::<CheckpointFieldsTable>();
        check::<CheckpointActorsTable>();
        check::<CheckpointNetGuidsTable>();
        check::<CheckpointBlocksTable>();
        check::<CheckpointGuidEntriesTable>();
        check::<CheckpointExportGroupsTable>();
        check::<CheckpointExportFieldsTable>();
    }
}
