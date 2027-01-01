#![forbid(unsafe_code)]

//! Stable read-only files and bounded native decompression. The caller's
//! visitor always runs on the calling thread and need not be Send.

pub(crate) mod movement;

use crate::packet::{Buffers, Mode};
use crate::source::Source;
use crate::walk::{Job, Outcome, Prefetch, Progress, SnapshotPass, Target, structural};
use crate::{
    CheckpointMetadata, CheckpointStats, DecodeStats, Decoded, DiagnosticSummary, Fault,
    FrameSkips, NetStats, PlayerIdentity, Preamble, ReadError, ReadOptions, RecordSink,
    ReplayReader, ReplaySummary, ReplayVisitor, ValidationSummary,
};
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::thread;
use vrf_container::{ChunkType, EventChunk, InflateContext, read_preamble_seek};
use vrf_net::Transform;
use vrf_records::{
    ActorRecord, CheckpointBlockRecord, CheckpointDeclaration, FieldRecord, MovementRecord,
    PartialRecord, Registry,
};

impl ReplayReader {
    pub fn read_path<V: ReplayVisitor>(
        &self,
        path: impl AsRef<Path>,
        visitor: &mut V,
    ) -> Result<ReplaySummary, ReadError<V::Error>> {
        ReplayFile::open(path)?.read(self.options, visitor, |_, _| Ok(()))
    }

    pub fn project_path<S: RecordSink>(
        &self,
        path: impl AsRef<Path>,
        mut sink: S,
    ) -> Result<Decoded<S::Output>, ReadError<S::Error>> {
        let summary = self.read_path(path, &mut sink)?;
        crate::reader::finish(sink, summary)
    }

    pub fn validate_path(&self, path: impl AsRef<Path>) -> Result<ValidationSummary, Fault> {
        ReplayFile::open(path)?.validate(self.options)
    }

    pub fn diagnose_path(
        &self,
        path: impl AsRef<Path>,
        include_payloads: bool,
    ) -> Result<DiagnosticSummary, Fault> {
        ReplayFile::open(path)?.diagnose(self.options, include_payloads)
    }
}

/// A fixed extent with the cursor immediately after the preamble. Keep the
/// file unchanged until all walks, including reopened cursors, complete.
pub struct ReplayFile {
    // Reopened cursors share immutable header extensions until a summary
    // needs ownership. A checkpoint-only pass never materializes a copy.
    pub(crate) metadata: Arc<Preamble>,
    pub(crate) file: File,
    pub(crate) len: u64,
    #[cfg(not(unix))]
    origin: Origin,
}

fn open_file(path: &Path) -> io::Result<(File, std::fs::Metadata)> {
    let file = match File::open(path) {
        Err(_) if path.is_dir() => return Err(io::ErrorKind::IsADirectory.into()),
        result => result?,
    };
    let info = file.metadata()?;
    if info.is_dir() {
        return Err(io::ErrorKind::IsADirectory.into());
    }
    Ok((file, info))
}

// Each clone shares the kernel offset. All subsequent cursors use read_at
// with their own logical offset, never seek or read on the raw handle.
#[cfg(unix)]
fn reopen(original: &File, len: u64) -> io::Result<File> {
    let file = original.try_clone()?;
    if file.metadata()?.len() != len {
        return Err(io::Error::other("replay length changed while opening"));
    }
    Ok(file)
}

// Seek-based platforms need separate handles. Resolve links and the working
// directory before the first open. Windows file indexes are not available
// through stable Rust on MSRV, so compare both available file timestamps.
#[cfg(not(unix))]
#[derive(Clone)]
pub(crate) struct Origin {
    path: std::path::PathBuf,
    created: Option<std::time::SystemTime>,
    modified: Option<std::time::SystemTime>,
}

#[cfg(not(unix))]
impl Origin {
    fn reopen(&self, len: u64, pos: u64) -> io::Result<File> {
        let (mut file, info) = open_file(&self.path)?;
        if info.len() != len {
            return Err(io::Error::other("replay length changed while opening"));
        }
        if self.created != info.created().ok() || self.modified != info.modified().ok() {
            return Err(io::Error::other("replay changed while opening"));
        }
        crate::source::seek_to(&mut file, pos)?;
        Ok(file)
    }
}

impl ReplayFile {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Fault> {
        #[cfg(not(unix))]
        let path = std::fs::canonicalize(path)?;
        let (mut file, info) = open_file(path.as_ref())?;
        let len = info.len();
        #[cfg(not(unix))]
        let origin = Origin {
            path,
            created: info.created().ok(),
            modified: info.modified().ok(),
        };
        let metadata = read_preamble_seek(&mut file)?;
        Ok(Self {
            metadata: Arc::new(metadata),
            file,
            len,
            #[cfg(not(unix))]
            origin,
        })
    }

    pub fn metadata(&self) -> &Preamble {
        &self.metadata
    }
    pub fn len(&self) -> u64 {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Obtain an independent cursor for an optional parallel snapshot pass.
    pub fn reopen(&self) -> Result<Self, Fault> {
        #[cfg(unix)]
        let file = reopen(&self.file, self.len)?;
        #[cfg(not(unix))]
        let file = self
            .origin
            .reopen(self.len, self.metadata.remaining_offset as u64)?;
        Ok(Self {
            metadata: self.metadata.clone(),
            file,
            len: self.len,
            #[cfg(not(unix))]
            origin: self.origin.clone(),
        })
    }

    /// Inspect the headers following the first Header chunk. Unknown and
    /// repeated Header chunks are included. No payload is buffered.
    pub fn for_each_header(self, mut visit: impl FnMut(ChunkType, usize)) -> Result<(), Fault> {
        let mut file = self.file;
        let mut input = Source::file(&mut file, self.len, self.metadata.remaining_offset as u64);
        while let Some((kind, size)) = input.next()? {
            visit(kind, size);
            input.skip()?;
        }
        Ok(())
    }

    fn with_job<T>(self, options: ReadOptions, action: impl FnOnce(Job<'_>) -> T) -> T {
        let mut file = self.file;
        let source = Source::file(&mut file, self.len, self.metadata.remaining_offset as u64);
        let job = Job::new(self.metadata, source, options);
        #[cfg(not(unix))]
        let job = Job {
            origin: Some(self.origin),
            ..job
        };
        action(job)
    }

    /// The progress callback receives the absolute byte offset and file size
    /// after every physical body, including bodies skipped by policy.
    pub fn read<V: ReplayVisitor>(
        self,
        options: ReadOptions,
        visitor: &mut V,
        mut progress: impl FnMut(u64, u64) -> Result<(), V::Error>,
    ) -> Result<ReplaySummary, ReadError<V::Error>> {
        self.with_job(options, |job| {
            job.run(Target::Reader(visitor), &mut progress)
                .map(Outcome::summary)
        })
    }

    pub fn validate(self, options: ReadOptions) -> Result<ValidationSummary, Fault> {
        self.with_job(options, |job| job.validate())
    }

    pub fn diagnose(
        self,
        options: ReadOptions,
        include_payloads: bool,
    ) -> Result<DiagnosticSummary, Fault> {
        self.with_job(options, |job| job.diagnose(include_payloads))
    }

    /// Main tables only. A writer may drain each vector before returning.
    /// A structural fault from the same frame walk outranks a writer failure.
    pub fn write_main<E>(
        self,
        options: ReadOptions,
        send: impl FnMut(TableEvent<'_>) -> Result<(), E>,
        progress: impl FnMut(u64, u64) -> Result<(), E>,
    ) -> Result<MainStats, ReadError<E>> {
        let outcome = self.main_outcome(options, send, progress)?;
        Ok(MainStats::from_outcome(outcome, Arc::unwrap_or_clone))
    }

    /// Like [Self::write_main], retaining shared ownership of the immutable
    /// preamble when a reopened checkpoint cursor is still live.
    pub fn write_main_shared<E>(
        self,
        options: ReadOptions,
        send: impl FnMut(TableEvent<'_>) -> Result<(), E>,
        progress: impl FnMut(u64, u64) -> Result<(), E>,
    ) -> Result<MainStats<Arc<Preamble>>, ReadError<E>> {
        let outcome = self.main_outcome(options, send, progress)?;
        Ok(MainStats::from_outcome(outcome, std::convert::identity))
    }

    fn main_outcome<E>(
        self,
        options: ReadOptions,
        mut send: impl FnMut(TableEvent<'_>) -> Result<(), E>,
        mut progress: impl FnMut(u64, u64) -> Result<(), E>,
    ) -> Result<Outcome, ReadError<E>> {
        let target = Target::Writer {
            snapshots: false,
            send: &mut send,
        };
        self.with_job(options, |job| job.run(target, &mut progress))
    }

    /// Independent snapshot tables only. No ReplayData prefetch, even when
    /// running on a worker beside [Self::write_main]. Block offsets accumulate.
    pub fn write_checkpoints<E>(
        self,
        options: ReadOptions,
        mut send: impl FnMut(TableEvent<'_>) -> Result<(), E>,
        mut progress: impl FnMut(u64, u64) -> Result<(), E>,
    ) -> Result<CheckpointStats, ReadError<E>> {
        let target = Target::Writer {
            snapshots: true,
            send: &mut send,
        };
        let outcome = self.with_job(options, |job| job.run(target, &mut progress))?;
        Ok(outcome.aggregate)
    }
}

/// Main export results. The final registry is available for manifest
/// declarations and GUID output. Writers can release its lookup tables.
#[derive(Debug)]
#[non_exhaustive]
pub struct MainStats<M = Preamble> {
    pub metadata: M,
    pub file_size: u64,
    pub packets: u32,
    pub frames: u32,
    pub frame_skips: FrameSkips,
    pub non_finite_frame_times: u64,
    pub replay_data_chunks: u64,
    pub replay_data_trailing_bytes: u64,
    pub unknown_chunks: u64,
    pub event_chunks: u64,
    pub event_trailing_bytes: u64,
    pub movement_rows: u64,
    pub partial_rows: u64,
    pub registry: Registry,
    pub net: NetStats,
    pub sink: DecodeStats,
    pub players: Vec<(u32, PlayerIdentity)>,
}

impl<M> MainStats<M> {
    fn from_outcome(out: Outcome, metadata: impl FnOnce(Arc<Preamble>) -> M) -> Self {
        let main = out.main;
        Self {
            metadata: metadata(out.metadata),
            file_size: out.len,
            packets: main.packets,
            frames: main.frames,
            frame_skips: main.skips,
            non_finite_frame_times: main.non_finite,
            replay_data_chunks: out.chunks,
            replay_data_trailing_bytes: out.trailing,
            unknown_chunks: out.unknown,
            event_chunks: out.events,
            event_trailing_bytes: out.event_trailing,
            movement_rows: main.moves,
            partial_rows: main.partials,
            registry: main.registry,
            net: main.network,
            sink: main.decode,
            players: main.players,
        }
    }
}

/// Low-copy delivery for table writers. A snapshot ends with the final
/// registry, whose GUIDs are sorted by [Registry::net_guid_rows].
pub enum TableEvent<'a> {
    ContainerEvent(EventChunk<'a>),
    Declaration(CheckpointDeclaration),
    Records(TableBatch<'a>),
    CheckpointEnd {
        checkpoint: &'a CheckpointMetadata,
        registry: &'a Registry,
    },
}

/// Drain these buffers in wire order. The engine clears undrained rows
/// before the next packet. Movement is counted but omitted for snapshots.
pub struct TableBatch<'a> {
    pub checkpoint: Option<&'a CheckpointMetadata>,
    pub fields: &'a mut Vec<FieldRecord>,
    pub movement: &'a mut Vec<MovementRecord>,
    pub actors: &'a mut Vec<ActorRecord>,
    pub partials: &'a mut Vec<PartialRecord>,
    pub blocks: &'a mut Vec<CheckpointBlockRecord>,
}

impl<'a> TableBatch<'a> {
    pub(crate) fn new(b: &'a mut Buffers, checkpoint: Option<&'a CheckpointMetadata>) -> Self {
        Self {
            checkpoint,
            fields: &mut b.fields,
            movement: &mut b.movement,
            actors: &mut b.actors,
            partials: &mut b.partials,
            blocks: &mut b.blocks,
        }
    }
}

enum Ahead<'a> {
    Slice(&'a [u8]),
    File(File),
}

impl Ahead<'_> {
    fn source(&mut self, len: u64, pos: u64) -> Source<'_> {
        match self {
            Self::Slice(data) => Source::slice(data, pos),
            Self::File(file) => Source::file(file, len, pos),
        }
    }
}

struct Cancel<'a>(&'a AtomicBool);
impl Drop for Cancel<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

enum Ready {
    Frames(Vec<u8>, usize),
    Checkpoint,
}

/// A checkpoint completion carries no body and can wait in the queue while
/// inflation starts. A frame transfer returns the caller's previous scratch.
/// Each side can own at most one buffer. Closing either end wakes the worker.
pub(crate) fn schedule<E>(
    job: Job<'_>,
    transform: Transform,
    target: Target<'_, E>,
    progress: Progress<'_, E>,
) -> Result<Outcome, ReadError<E>> {
    let (len, pos) = (job.source.len, job.source.pos);
    #[cfg(unix)]
    let file = job.source.file_handle().map(|file| reopen(file, len));
    #[cfg(not(unix))]
    let file = job.origin.as_ref().map(|origin| origin.reopen(len, pos));
    let mut ahead = if let Some(file) = file {
        Ahead::File(file?)
    } else if let Some(data) = job.source.slice_bytes() {
        Ahead::Slice(data)
    } else {
        return job.walk(transform, target, progress, None);
    };
    let info = &job.metadata.info;
    let context = InflateContext::replay_data(info.compressed, info.encrypted);
    let samples = match target.mode() {
        Mode::Diagnostics(samples) => Some(samples),
        _ => None,
    };
    let mut snapshots =
        samples.map(|_| SnapshotPass::new(&job.metadata, transform, job.options, target.mode()));
    let cancelled = AtomicBool::new(false);
    thread::scope(|scope| {
        let (tx, rx) = sync_channel(1);
        let (resume, taken) = sync_channel(1);
        let stop = &cancelled;
        let worker = thread::Builder::new()
            .name("vrf-inflate".into())
            .spawn_scoped(scope, move || {
                let mut source = ahead.source(len, pos);
                let mut scratch = Vec::new();
                let mut run = || -> Result<(), Fault> {
                    while !stop.load(Ordering::Acquire) {
                        let Some((kind, size)) = source.next()? else {
                            break;
                        };
                        let ready = match (kind, &mut snapshots, samples) {
                            (ChunkType::ReplayData, _, _) => {
                                let trailing = source.data(size, context, &mut scratch)?;
                                // A large chunk followed by smaller chunks should
                                // not pin both high-water marks for the whole walk.
                                // Keep some slack for normal size fluctuations.
                                if scratch.capacity() - scratch.len() > 1 << 20 {
                                    scratch.shrink_to(scratch.len() + (256 << 10));
                                }
                                Ready::Frames(std::mem::take(&mut scratch), trailing)
                            }
                            (ChunkType::Checkpoint, Some(pass), Some(retain)) => {
                                // Snapshot declarations and channels live only
                                // for this call. The next read reuses the bytes.
                                pass.read(
                                    &mut source,
                                    size,
                                    &mut scratch,
                                    &mut Target::Diagnostics(retain),
                                )
                                .map_err(structural)?;
                                Ready::Checkpoint
                            }
                            _ => {
                                source.skip()?;
                                continue;
                            }
                        };
                        let wait = matches!(ready, Ready::Frames(..));
                        if tx.send(Ok(ready)).is_err() {
                            break;
                        }
                        if wait {
                            let Ok(previous) = taken.recv() else { break };
                            scratch = previous;
                        }
                    }
                    Ok(())
                };
                if let Err(error) = run() {
                    let _ = tx.send(Err(error));
                }
                snapshots
            })?;
        let guard = Cancel(&cancelled);
        // Counting moves inline is always available if the OS cannot
        // provision another worker. The inflate thread takes priority.
        let (movements, counter) = if samples.is_some() && len.saturating_sub(pos) > 1 << 20 {
            movement::Queue::start(scope).ok().unzip()
        } else {
            (None, None)
        };
        let receive = || {
            rx.recv()
                .map_err(|_| io::Error::other("the decompression thread stopped"))?
        };
        let changed = || Fault::from(io::Error::other("replay changed during prefetch"));
        let data = |scratch: &mut Vec<u8>| match receive()? {
            Ready::Frames(bytes, trailing) => {
                resume
                    .send(std::mem::replace(scratch, bytes))
                    .map_err(|_| io::Error::other("the decompression thread stopped"))?;
                Ok(trailing)
            }
            Ready::Checkpoint => Err(changed()),
        };
        let checkpoint = || match receive()? {
            Ready::Checkpoint => Ok(()),
            Ready::Frames(..) => Err(changed()),
        };
        let result = job.walk(
            transform,
            target,
            progress,
            Some(Prefetch {
                data: &data,
                checkpoint: samples.map(|_| &checkpoint as &dyn Fn() -> Result<(), Fault>),
                movements,
            }),
        );
        drop(guard);
        drop(resume);
        drop(rx);
        let joined = worker.join();
        let counted = counter.map(thread::ScopedJoinHandle::join);
        let mut outcome = result?;
        if let Some(totals) = counted {
            let totals = totals.map_err(|_| io::Error::other("the movement thread stopped"))?;
            outcome.main.moves += totals.moves;
            outcome.main.decode.merge_from(&totals.stats);
        }
        if let Some(pass) =
            joined.map_err(|_| io::Error::other("the decompression thread stopped"))?
        {
            outcome.totals = pass.totals;
            outcome.aggregate = pass.aggregate;
        }
        Ok(outcome)
    })
}
