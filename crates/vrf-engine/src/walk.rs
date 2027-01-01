#![forbid(unsafe_code)]

//! One physical chunk loop for slices, seekable handles, browser windows
//! and prefetched files. A prefetched failure is observed only at its turn.

use crate::packet::{Buffers, Mode};
use crate::source::{Source, at_checkpoint};
use crate::stream::{Completed, Stream};
use crate::summary::{CheckpointDetails, ReplayDetails};
use crate::{
    CheckpointEvent, CheckpointMetadata, CheckpointMode, CheckpointStats, CheckpointSummary,
    CheckpointTotals, DiagnosticSummary, FailureAggregate, Fault, Preamble, ReadError, ReadOptions,
    ReplayEvent, ReplaySummary, ReplayVisitor, ValidationSummary,
};
use std::convert::Infallible;
use std::io;
use std::sync::Arc;
use vrf_container::{ChunkType, InflateContext, parse_event_chunk};
use vrf_decode::OverlayErrorReport;
use vrf_net::Transform;
use vrf_records::{
    CheckpointDeclaration, CheckpointReadError, Registry, read_checkpoint_declarations,
    read_checkpoint_tables,
};

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
use crate::native::{TableBatch, TableEvent};

pub(crate) type Progress<'a, E> = &'a mut dyn FnMut(u64, u64) -> Result<(), E>;
pub(crate) struct Prefetch<'a> {
    pub data: &'a dyn Fn(&mut Vec<u8>) -> Result<usize, Fault>,
    /// A diagnostic pass can also finish snapshots on the inflate thread.
    /// Their failures are observed only at the corresponding physical header.
    pub checkpoint: Option<&'a dyn Fn() -> Result<(), Fault>>,
    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    pub movements: Option<crate::native::movement::Queue>,
}

pub(crate) enum Target<'a, E> {
    Reader(&'a mut dyn ReplayVisitor<Error = E>),
    Validation,
    Diagnostics(bool),
    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    Indexed(&'a mut dyn FnMut(CheckpointEvent<'_>) -> Result<(), E>),
    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    Writer {
        snapshots: bool,
        send: &'a mut dyn FnMut(TableEvent<'_>) -> Result<(), E>,
    },
}

impl<E> Target<'_, E> {
    pub fn mode(&self) -> Mode {
        match self {
            Self::Validation => Mode::Framing,
            Self::Diagnostics(payloads) => Mode::Diagnostics(*payloads),
            #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
            Self::Writer { .. } => Mode::Tables,
            _ => Mode::Records,
        }
    }

    pub fn snapshots_only(&self) -> bool {
        #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
        if matches!(
            self,
            Self::Writer {
                snapshots: true,
                ..
            }
        ) {
            return true;
        }
        false
    }

    fn includes(&self, options: ReadOptions) -> bool {
        match self {
            Self::Reader(_) => options.checkpoints() == CheckpointMode::Include,
            Self::Validation => false,
            #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
            Self::Writer { snapshots, .. } => *snapshots,
            _ => true,
        }
    }

    pub fn deferred(&self) -> bool {
        self.mode() == Mode::Tables
    }

    fn checkpoint(&mut self, event: CheckpointEvent<'_>) -> Result<(), E> {
        match self {
            Self::Reader(visitor) => visitor.visit(ReplayEvent::Checkpoint(event)),
            #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
            Self::Indexed(callback) => callback(event),
            _ => Ok(()),
        }
    }

    fn declaration(&mut self, row: CheckpointDeclaration) -> Result<(), E> {
        #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
        if let Self::Writer { send, .. } = self {
            return send(TableEvent::Declaration(row));
        }
        self.checkpoint(match &row {
            CheckpointDeclaration::GuidEntry(r) => CheckpointEvent::GuidEntry(r),
            CheckpointDeclaration::ExportGroup(r) => CheckpointEvent::ExportGroup(r),
            CheckpointDeclaration::ExportField(r) => CheckpointEvent::ExportField(r),
        })
    }

    pub fn packet(
        &mut self,
        buffers: &mut Buffers,
        registry: &Registry,
        cp: Option<&CheckpointMetadata>,
    ) -> Result<(), E> {
        #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
        if let Self::Writer { send, .. } = self {
            return send(TableEvent::Records(TableBatch::new(buffers, cp)));
        }
        let records = buffers.records(registry);
        if records.is_empty() && buffers.blocks.is_empty() {
            return Ok(());
        }
        if let Some(checkpoint) = cp {
            self.checkpoint(CheckpointEvent::Records {
                checkpoint,
                records,
                blocks: &buffers.blocks,
            })
        } else if let Self::Reader(visitor) = self {
            visitor.visit(ReplayEvent::Records(records))
        } else {
            Ok(())
        }
    }

    fn event(&mut self, body: &[u8]) -> Result<u64, ReadError<E>> {
        let event = parse_event_chunk(body).map_err(Fault::from)?;
        let trailing = event.trailing_bytes as u64;
        match self {
            Self::Reader(visitor) => visitor.visit(ReplayEvent::ContainerEvent(event)),
            #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
            Self::Writer { send, .. } => send(TableEvent::ContainerEvent(event)),
            _ => Ok(()),
        }
        .map_err(ReadError::Consumer)?;
        Ok(trailing)
    }
}

pub(crate) struct Job<'a> {
    pub metadata: Arc<Preamble>,
    pub source: Source<'a>,
    pub options: ReadOptions,
    #[cfg(all(feature = "native", not(target_arch = "wasm32"), not(unix)))]
    pub origin: Option<crate::native::Origin>,
}

pub(crate) struct Outcome {
    pub metadata: Arc<Preamble>,
    pub len: u64,
    pub main: Completed,
    pub chunks: u64,
    pub trailing: u64,
    pub events: u64,
    pub event_trailing: u64,
    pub skipped: u64,
    pub unknown: u64,
    pub totals: CheckpointTotals,
    pub aggregate: CheckpointStats,
}

impl Outcome {
    pub fn summary(mut self) -> ReplaySummary {
        let players = std::mem::take(&mut self.main.players);
        ReplaySummary::assemble(
            self.main,
            ReplayDetails {
                metadata: Arc::unwrap_or_clone(self.metadata),
                replay_data_chunks: self.chunks,
                skipped_checkpoint_chunks: self.skipped,
                checkpoints: self.totals,
                unknown_chunks: self.unknown,
                replay_data_trailing_bytes: self.trailing,
                event_chunks: self.events,
                event_trailing_bytes: self.event_trailing,
                players,
            },
        )
    }
}

pub(crate) fn structural(error: ReadError<Infallible>) -> Fault {
    match error {
        ReadError::Replay(fault) => fault,
        ReadError::Consumer(never) => match never {},
        ReadError::InputLimit { .. } => unreachable!("no bounded buffering during a walk"),
    }
}

impl<'a> Job<'a> {
    pub fn new(
        metadata: impl Into<Arc<Preamble>>,
        source: Source<'a>,
        options: ReadOptions,
    ) -> Self {
        Self {
            metadata: metadata.into(),
            source,
            options,
            #[cfg(all(feature = "native", not(target_arch = "wasm32"), not(unix)))]
            origin: None,
        }
    }

    pub fn validate(self) -> Result<ValidationSummary, Fault> {
        let out = self
            .run(Target::Validation, &mut |_, _| Ok(()))
            .map_err(structural)?;
        Ok(ValidationSummary {
            metadata: Arc::unwrap_or_clone(out.metadata),
            replay_data_chunks: out.chunks,
            replay_data_trailing_bytes: out.trailing,
            skipped_checkpoint_chunks: out.skipped,
            unknown_chunks: out.unknown,
            frames: out.main.frames,
            frame_skips: out.main.skips,
            non_finite_frame_times: out.main.non_finite,
            network: out.main.network,
            stream_failures: out.main.lines,
        })
    }

    pub fn diagnose(self, include_payloads: bool) -> Result<DiagnosticSummary, Fault> {
        let out = self
            .run(Target::Diagnostics(include_payloads), &mut |_, _| Ok(()))
            .map_err(structural)?;
        Ok(DiagnosticSummary {
            metadata: Arc::unwrap_or_clone(out.metadata),
            file_size: out.len,
            include_payloads,
            replay_data_chunks: out.chunks,
            replay_data_frames: out.main.frames,
            replay_data_trailing_bytes: out.trailing,
            frame_skips: out.main.skips,
            non_finite_frame_times: out.main.non_finite,
            event_chunks: out.events,
            unknown_chunks: out.unknown,
            net_main: out.main.network,
            sink_main: out.main.decode,
            main_failures: out.main.failures,
            checkpoint: out.aggregate,
        })
    }

    pub fn run<E>(
        self,
        mut target: Target<'_, E>,
        progress: Progress<'_, E>,
    ) -> Result<Outcome, ReadError<E>> {
        let transform =
            Transform::require(&self.metadata.header.replay_version.branch).map_err(Fault::from)?;
        if let Target::Reader(visitor) = &mut target {
            visitor
                .visit(ReplayEvent::Metadata(&self.metadata))
                .map_err(ReadError::Consumer)?;
        }
        #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
        if !self.options.serial() && !target.snapshots_only() {
            return crate::native::schedule(self, transform, target, progress);
        }
        self.walk(transform, target, progress, None)
    }

    pub fn walk<E>(
        self,
        transform: Transform,
        mut target: Target<'_, E>,
        progress: Progress<'_, E>,
        next: Option<Prefetch<'_>>,
    ) -> Result<Outcome, ReadError<E>> {
        let mut source = self.source;
        let options = self.options;
        let metadata = self.metadata;
        let flags = metadata.header.flags;
        let info = &metadata.info;
        let data_context = InflateContext::replay_data(info.compressed, info.encrypted);
        let mode = target.mode();
        let mut main = Stream::new(
            transform,
            flags,
            options,
            mode,
            Registry::with_limits(options.schema_limits()),
            None,
            0,
        );
        #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
        let next = next.map(|mut prefetch| {
            main.defer_movements(prefetch.movements.take());
            prefetch
        });
        let mut snapshots = SnapshotPass::new(&metadata, transform, options, mode);
        let (mut chunks, mut trailing, mut skipped, mut unknown) = (0, 0, 0, 0);
        let (mut events, mut event_trailing) = (0, 0);
        let mut scratch = Vec::new();
        let snapshots_only = target.snapshots_only();
        let include = target.includes(options);
        #[cfg(feature = "browser")]
        let initial = source.pos;
        while let Some((kind, size)) = source.next()? {
            match kind {
                ChunkType::ReplayData if !snapshots_only => {
                    let unread = if let Some(receive) = &next {
                        source.skip()?;
                        (receive.data)(&mut scratch)?
                    } else {
                        source.data(size, data_context, &mut scratch)?
                    };
                    main.walk(&scratch, &mut target)?;
                    chunks += 1;
                    trailing += unread as u64;
                }
                ChunkType::Event if !snapshots_only => {
                    if mode.rows() {
                        event_trailing += target.event(source.event(size, &mut scratch)?)?;
                    } else {
                        source.discard_event(size, &mut scratch)?;
                    }
                    events += 1;
                }
                ChunkType::Checkpoint if include => {
                    if let Some(receive) = next.as_ref().and_then(|p| p.checkpoint) {
                        source.skip()?;
                        receive()?;
                    } else {
                        snapshots.read(&mut source, size, &mut scratch, &mut target)?;
                    }
                }
                _ => {
                    source.skip()?;
                    skipped += u64::from(kind == ChunkType::Checkpoint);
                    unknown += u64::from(matches!(kind, ChunkType::Unknown(_)));
                }
            }
            progress(source.pos, source.len).map_err(ReadError::Consumer)?;
        }
        #[cfg(feature = "browser")]
        if source.budget.is_some() && initial == source.pos {
            progress(source.len, source.len).map_err(ReadError::Consumer)?;
        }
        drop(scratch);
        let main = main.finish(&mut target)?;
        Ok(Outcome {
            metadata,
            len: source.len,
            main,
            chunks,
            trailing,
            events,
            event_trailing,
            skipped,
            unknown,
            totals: snapshots.totals,
            aggregate: snapshots.aggregate,
        })
    }
}

/// The snapshot namespace has a single owner in either schedule. This keeps
/// ordinal, offset, failure ordering and resource accounting identical.
pub(crate) struct SnapshotPass {
    transform: Transform,
    flags: u32,
    options: ReadOptions,
    context: InflateContext,
    pub totals: CheckpointTotals,
    pub aggregate: CheckpointStats,
}

impl SnapshotPass {
    pub fn new(meta: &Preamble, transform: Transform, options: ReadOptions, mode: Mode) -> Self {
        Self {
            transform,
            flags: meta.header.flags,
            options,
            context: InflateContext::checkpoint(meta.info.compressed, meta.info.encrypted),
            totals: CheckpointTotals::default(),
            aggregate: CheckpointStats {
                failures: FailureAggregate::new(mode == Mode::Diagnostics(true)),
                ..CheckpointStats::default()
            },
        }
    }

    pub fn read<E>(
        &mut self,
        source: &mut Source<'_>,
        size: usize,
        scratch: &mut Vec<u8>,
        target: &mut Target<'_, E>,
    ) -> Result<(), ReadError<E>> {
        let index = u32::try_from(self.totals.chunks)
            .map_err(|_| io::Error::other("too many checkpoint chunks to index"))?;
        let (metadata, archive) = source.checkpoint(size, index, self.context, scratch)?;
        let mut snapshot = Snapshot {
            transform: self.transform,
            flags: self.flags,
            options: self.options,
            metadata,
            field_offset: self.totals.field_rows,
        };
        // Aggregate passes admit overlay keys in wire order. Folding a set
        // of independent hash maps could change which keys survive the cap.
        // The reader never fills aggregate, so each visible summary starts
        // with an empty report.
        let errors = std::mem::take(&mut self.aggregate.sink.overlay.error_report);
        let (tables, stream) = snapshot.decode(archive, target, errors)?;
        self.totals.add(&snapshot.metadata, &stream);
        if target.mode() == Mode::Records {
            snapshot.complete(tables, stream, target)?;
        } else {
            #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
            if let Target::Writer { send, .. } = target {
                send(TableEvent::CheckpointEnd {
                    checkpoint: &snapshot.metadata,
                    registry: &stream.registry,
                })
                .map_err(ReadError::Consumer)?;
            }
            self.aggregate.add(&snapshot.metadata, tables, stream);
        }
        Ok(())
    }
}

pub(crate) struct Snapshot {
    pub transform: Transform,
    pub flags: u32,
    pub options: ReadOptions,
    pub metadata: CheckpointMetadata,
    pub field_offset: u64,
}

impl Snapshot {
    pub fn decode<E>(
        &mut self,
        body: &[u8],
        target: &mut Target<'_, E>,
        errors: OverlayErrorReport,
    ) -> Result<(vrf_records::CheckpointTables, Completed), ReadError<E>> {
        let limits = self.options.schema_limits();
        let identity = &self.metadata.identity;
        let label = |fault| {
            at_checkpoint(
                identity.checkpoint_index,
                Some(&identity.checkpoint_id),
                fault,
            )
        };
        let (registry, tables) = if target.mode().rows() {
            target
                .checkpoint(CheckpointEvent::Metadata(&self.metadata))
                .map_err(ReadError::Consumer)?;
            read_checkpoint_declarations(body, limits, identity, |row| target.declaration(row))
                .map_err(|error| match error {
                    CheckpointReadError::Schema(e) => ReadError::Replay(label(Fault::from(e))),
                    CheckpointReadError::Sink(e) => ReadError::Consumer(e),
                })?
        } else {
            let mut registry = Registry::with_limits(limits);
            let tables =
                read_checkpoint_tables(body, &mut registry).map_err(|e| label(Fault::from(e)))?;
            (registry, tables)
        };
        let mut stream = Stream::new(
            self.transform,
            self.flags,
            self.options,
            target.mode(),
            registry,
            Some(&self.metadata),
            self.field_offset,
        );
        stream.seed_overlay_errors(errors);
        let decoded = stream
            .walk(&body[tables.frame_offset..], target)
            .and_then(|()| stream.finish(target))
            .map_err(|e| match e {
                ReadError::Replay(fault) => ReadError::Replay(label(fault)),
                other => other,
            })?;
        Ok((tables, decoded))
    }

    pub fn complete<E>(
        self,
        tables: vrf_records::CheckpointTables,
        stream: Completed,
        target: &mut Target<'_, E>,
    ) -> Result<CheckpointSummary, ReadError<E>> {
        let blocks = stream.decode.content_blocks;
        let summary = CheckpointSummary::assemble(
            stream,
            CheckpointDetails {
                metadata: self.metadata,
                tables,
                block_rows: blocks,
            },
        );
        target
            .checkpoint(CheckpointEvent::Summary(&summary))
            .map_err(ReadError::Consumer)?;
        Ok(summary)
    }
}
