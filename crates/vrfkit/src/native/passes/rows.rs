#![forbid(unsafe_code)]

//! A single outstanding conversion lets the engine decode the next packet
//! while the previous rows become Arrow columns. Move the writer borrow
//! with the batch. The decoder can get it back for a borrowed event or a
//! large packet without sharing any mutable state between threads.

use super::{
    CommandError, MainStats, MainWriters, ReadError, ReadOptions, ReplayFile, Sink, TableEvent,
    from_read, unexpected,
};
use crate::{ActorRecord, FieldRecord, FieldValue, MovementRecord, PartialRecord};
use std::io;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;
use vrf_engine::TableBatch;
use vrf_export::ExportError;

// Leave room for the compact list of payload allocations in each batch.
const ROWS: usize = 3072;
const PAYLOAD: usize = 1 << 20;
type Job<'a> = (&'a mut MainWriters<Sink>, Batch);

#[derive(Default)]
struct Batch {
    fields: Vec<FieldRecord>,
    movement: Vec<MovementRecord>,
    actors: Vec<ActorRecord>,
    partials: Vec<PartialRecord>,
    allocations: Vec<Vec<u8>>,
    count: usize,
    bytes: usize,
}

impl Batch {
    fn recycle(&mut self) {
        // Drop shared paths here. Return only the backing allocations to
        // their original thread to avoid contention with packet allocation.
        // Both conversions transfer ownership without copying the bytes.
        for row in self.fields.drain(..) {
            if let FieldValue::Str(text) = row.value {
                self.allocations.push(text.into_bytes());
            }
            if let Some(raw) = row.raw_bits {
                if raw.spilled() {
                    self.allocations.push(raw.into_vec());
                }
            }
        }
        self.movement.clear();
        self.actors.clear();
        self.partials.clear();
        self.count = 0;
        self.bytes = 0;
    }
}

fn convert<'a>(jobs: Receiver<Job<'a>>, ready: SyncSender<Job<'a>>) -> Result<(), ExportError> {
    for (tables, mut rows) in jobs {
        tables.records(&rows.fields, &rows.movement, &rows.actors, &rows.partials)?;
        rows.recycle();
        if ready.send((tables, rows)).is_err() {
            break;
        }
    }
    Ok(())
}

struct Queue<'a> {
    send: SyncSender<Job<'a>>,
    ready: Receiver<Job<'a>>,
    idle: Option<Job<'a>>,
    pending: Batch,
}

fn stopped() -> CommandError {
    io::Error::other("table conversion worker stopped").into()
}

impl<'a> Queue<'a> {
    fn take_writer(&mut self) -> Result<Job<'a>, CommandError> {
        match self.idle.take() {
            Some(job) => Ok(job),
            None => self.ready.recv().map_err(|_| stopped()),
        }
    }

    fn writer(&mut self) -> Result<&mut MainWriters<Sink>, CommandError> {
        if self.idle.is_none() {
            self.idle = Some(self.take_writer()?);
        }
        Ok(self.idle.as_mut().expect("writer has returned").0)
    }

    fn submit(&mut self) -> Result<(), CommandError> {
        if self.pending.count != 0 {
            let (writer, spare) = self.take_writer()?;
            let batch = std::mem::replace(&mut self.pending, spare);
            self.send.send((writer, batch)).map_err(|_| stopped())?;
            // Free the previous payloads while the worker converts this batch.
            self.pending.allocations.clear();
        }
        Ok(())
    }

    fn packet(&mut self, rows: TableBatch<'_>) -> Result<(), CommandError> {
        let count =
            rows.fields.len() + rows.movement.len() + rows.actors.len() + rows.partials.len();
        if count == 0 {
            return Ok(());
        }
        let bytes = rows
            .fields
            .iter()
            .map(FieldRecord::variable_bytes)
            .chain(rows.actors.iter().map(ActorRecord::variable_bytes))
            .chain(rows.partials.iter().map(|p| p.raw_bits.len()))
            .fold(0, usize::saturating_add);
        if count > ROWS - self.pending.count || bytes > PAYLOAD - self.pending.bytes {
            self.submit()?;
        }
        // An oversized packet never enlarges a queued or recycled batch.
        if count > ROWS || bytes > PAYLOAD {
            self.writer()?
                .records(rows.fields, rows.movement, rows.actors, rows.partials)?;
        } else {
            let batch = &mut self.pending;
            // Inline the single-field move and skip empty table copies.
            if rows.fields.len() == 1 {
                batch.fields.push(rows.fields.pop().expect("one field"));
            } else {
                batch.fields.append(rows.fields);
            }
            if !rows.movement.is_empty() {
                batch.movement.append(rows.movement);
            }
            if !rows.actors.is_empty() {
                batch.actors.append(rows.actors);
            }
            if !rows.partials.is_empty() {
                batch.partials.append(rows.partials);
            }
            batch.count += count;
            batch.bytes += bytes;
        }
        Ok(())
    }

    fn push(&mut self, event: TableEvent<'_>) -> Result<(), CommandError> {
        match event {
            TableEvent::Records(rows) if rows.checkpoint.is_none() => self.packet(rows),
            TableEvent::ContainerEvent(event) => self.writer()?.event(event).map_err(Into::into),
            _ => Err(unexpected()),
        }
    }
}

pub(super) fn run(
    file: ReplayFile,
    options: ReadOptions,
    tables: &mut MainWriters<Sink>,
    progress: impl FnMut(u64, u64) -> Result<(), CommandError>,
) -> Result<MainStats, CommandError> {
    thread::scope(|scope| {
        let (send, jobs) = sync_channel(1);
        let (return_to, ready) = sync_channel(1);
        let worker = thread::Builder::new()
            .name("table rows".into())
            .spawn_scoped(scope, move || convert(jobs, return_to))
            .map_err(|e| {
                io::Error::new(e.kind(), format!("starting table conversion worker: {e}"))
            })?;
        let mut queue = Queue {
            send,
            ready,
            idle: Some((tables, Batch::default())),
            pending: Batch::default(),
        };
        let decoded = file.write_main(options, |event| queue.push(event), progress);
        let last = if decoded.is_ok() {
            queue.submit()
        } else {
            Ok(())
        };
        drop(queue);
        let result = worker.join();
        // Preserve structural errors from the same frame ahead of writer
        // errors, then surface an encoder failure ahead of a closed channel.
        if let Err(ReadError::Replay(cause)) = decoded {
            return Err(cause.into());
        }
        result.map_err(|_| io::Error::other("table conversion worker panicked"))??;
        last?;
        decoded.map_err(from_read)
    })
}
