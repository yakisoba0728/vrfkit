//! Library entry point over the CLI's shared main and checkpoint decode passes.

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::Path;

use thiserror::Error;
use vrf_container::{EventChunk, Preamble, parse_event_chunk, parse_preamble};
use vrf_decode::OverlayErrorRow;
use vrf_export::{
    ActorRecord, FieldRecord, MovementProvenance, MovementRecord, NetGuidRecord, PartialRecord,
};
use vrf_frame::FrameSkips;
use vrf_net::stats::NetStats;
use vrf_schema::{NetGuidCache, SchemaLimits};

use crate::checkpoints::{
    CheckpointDecode, CheckpointEvent, CheckpointMode, CheckpointOutput, CheckpointSummary,
    CheckpointTotals, decode_checkpoint,
};
use crate::error::CliError;
use crate::oracle::{Verdict, verdict_from_stats};
use crate::pass::{Chunk, Pass, Replay, net_guid_rows};
use crate::reader_input::{FileInput, for_each_chunk};
use crate::sink::{ExportStats, MovementCapture, RecordBuffers};

/// An input limit, parser/I/O failure, or original consumer callback error.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ReadError<E> {
    /// The encoded input exceeded the caller's explicit byte limit. No
    /// callbacks were invoked; one byte beyond the limit was consumed.
    #[error("replay input exceeds the {limit}-byte limit")]
    InputLimit { limit: usize },
    /// The replay could not be read under the parser's structural rules.
    #[error(transparent)]
    Replay(#[from] CliError),
    /// A callback stopped the read. No later callback is invoked.
    #[error("replay consumer stopped: {0}")]
    Consumer(E),
}

/// Optional work and independent schema limits for one read.
///
/// Defaults preserve the main-only callback contract. Each enabled checkpoint
/// receives a fresh cache with these same limits, separate from the main cache.
/// Build one from [`Self::default`] and the `with_` methods; new options are
/// added without breaking that path.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct ReadOptions {
    pub schema_limits: SchemaLimits,
    pub checkpoints: bool,
    /// Include the extra per-move fields in [`ReplayRecords::movement_wire`].
    pub movement_wire: bool,
    /// Omit movement rows while preserving counts and field evidence.
    /// An explicit `movement_wire` request takes precedence.
    pub omit_movement_rows: bool,
    /// Identities selected for declaration-checked [`crate::wire`] values and counters.
    pub wire_routes: crate::wire::Routes,
}

impl ReadOptions {
    /// These options with `schema_limits` for the main and checkpoint caches.
    #[must_use]
    pub const fn with_schema_limits(mut self, schema_limits: SchemaLimits) -> Self {
        self.schema_limits = schema_limits;
        self
    }

    /// These options with checkpoint callbacks enabled or disabled.
    #[must_use]
    pub const fn with_checkpoints(mut self, checkpoints: bool) -> Self {
        self.checkpoints = checkpoints;
        self
    }

    /// Retain the six [`crate::MovementWire`] fields in main and enabled
    /// checkpoint callbacks. This is off by default.
    #[must_use]
    pub const fn with_movement_wire(mut self, enabled: bool) -> Self {
        self.movement_wire = enabled;
        if enabled {
            self.omit_movement_rows = false;
        }
        self
    }

    /// Retain decoded movement rows and provenance (the default), or count
    /// them without materializing them. Disabling rows also disables movement
    /// wire values. Requesting [`Self::with_movement_wire`] later enables both.
    /// Failed RPCs retain their raw payload in either mode.
    #[must_use]
    pub const fn with_movement_rows(mut self, enabled: bool) -> Self {
        self.omit_movement_rows = !enabled;
        if !enabled {
            self.movement_wire = false;
        }
        self
    }

    /// Select all or none of the declaration-checked wire identities.
    /// This replaces any previous selection. Off by default.
    #[must_use]
    pub const fn with_wire_values(mut self, enabled: bool) -> Self {
        self.wire_routes = if enabled {
            crate::wire::Routes::ALL
        } else {
            crate::wire::Routes::NONE
        };
        self
    }

    /// Select only these companion values in the main stream and each
    /// enabled checkpoint. An empty selection disables wire capture.
    /// The last call to this method or [`Self::with_wire_values`] wins.
    #[must_use]
    pub const fn with_wire_routes(mut self, routes: &[crate::wire::Route]) -> Self {
        self.wire_routes = crate::wire::Routes::only(routes);
        self
    }

    /// Add companion routes, for example to run two gameplay builders
    /// that require different observations during the same read.
    #[must_use]
    pub const fn with_additional_wire_routes(mut self, routes: &[crate::wire::Route]) -> Self {
        self.wire_routes = self.wire_routes.union(crate::wire::Routes::only(routes));
        self
    }

    fn movement_capture(self) -> MovementCapture {
        if self.movement_wire {
            MovementCapture::Wire
        } else if self.omit_movement_rows {
            MovementCapture::Counts
        } else {
            MovementCapture::Provenance
        }
    }
}

/// Read-only view of this stream's schema at the end of a packet. A
/// checkpoint starts with its own tables. Lookups do not include updates
/// from later packets, and cannot distinguish updates within one packet.
/// The final partial flush sees the state at the end of that stream.
#[derive(Clone, Copy)]
pub struct PacketSchema<'a>(pub(crate) &'a NetGuidCache);

impl std::fmt::Debug for PacketSchema<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PacketSchema")
            .field("groups", &self.0.group_count())
            .finish_non_exhaustive()
    }
}

impl<'a> PacketSchema<'a> {
    /// Rendered field name and compatible checksum at a zero-based handle.
    /// Requires the full case-sensitive group path. No leaf or alias fallback.
    #[must_use]
    pub fn field(self, path: &str, handle: u32) -> Option<(&'a str, u32)> {
        let group = self.0.get_group_by_path(path)?;
        let field = group.get_field(handle)?;
        Some((&field.name, field.compatible_checksum))
    }

    /// Registered path and optional containing GUID. An unknown GUID has no
    /// entry. A registered top-level path has an entry but no outer.
    #[must_use]
    pub fn guid(self, net_guid: u32) -> Option<(&'a str, Option<u32>)> {
        Some((
            self.0.get_path_by_guid(net_guid)?,
            self.0.get_outer_guid(net_guid).map(|g| g.0),
        ))
    }

    /// Gameplay tag name declared for this network index.
    #[must_use]
    pub fn gameplay_tag(self, index: u32) -> Option<&'a str> {
        self.0.get_gameplay_tag_name(index)
    }

    #[cfg(test)]
    pub(crate) fn empty() -> PacketSchema<'static> {
        static EMPTY: std::sync::LazyLock<NetGuidCache> =
            std::sync::LazyLock::new(NetGuidCache::new);
        PacketSchema(&EMPTY)
    }
}

/// Records from one packet, or rejected partials flushed at end of input.
///
/// These are the same rows the CLI sends to its main-stream writers. Typed
/// values remain additive to raw windows. Successful movement decodes do not
/// necessarily emit a duplicate raw RPC. Slices are valid only during the
/// callback; cloning a row explicitly transfers its data to the consumer.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct ReplayRecords<'a> {
    /// Borrowed declarations and GUIDs for this batch, including in checkpoints.
    pub schema: PacketSchema<'a>,
    pub fields: &'a [FieldRecord],
    /// Selected identities, including any absent in this packet.
    pub wire_routes: crate::wire::Routes,
    /// Packet-local source ranges and typed results. When enabled,
    /// a packet with no matching fields carries an empty slice.
    pub wire_values: Option<&'a [crate::wire::Observation]>,
    /// Number of moves decoded in this callback, including any emitted
    /// prefix before an error. Includes moves counted without retaining rows.
    pub movement_count: u64,
    /// Empty when [`ReadOptions::with_movement_rows`] disables row capture.
    pub movement: &'a [MovementRecord],
    /// One source context for each movement row, in exactly the same order.
    /// Empty when movement rows are disabled. CLI Parquet output is unchanged.
    /// Like the rows, these identities remain provisional until success.
    pub movement_provenance: &'a [MovementProvenance],
    /// Exactly one entry per [`Self::movement`] row, in the same order,
    /// when [`ReadOptions::with_movement_wire`] is enabled. An enabled
    /// batch with no moves has an empty slice. This includes any decoded
    /// prefix of a failed component whose full RPC remains in the fields.
    pub movement_wire: Option<&'a [crate::MovementWire]>,
    pub actors: &'a [ActorRecord],
    pub partials: &'a [PartialRecord],
}

impl<'a> ReplayRecords<'a> {
    /// Find the companion observation covering a packet-local field index,
    /// including any refusal. A multi-field call owns its whole source range.
    #[must_use]
    pub fn wire_at(self, field_index: usize) -> Option<&'a crate::wire::Observation> {
        let rows = self.wire_values?;
        let i = rows.partition_point(|row| row.fields.end <= field_index);
        rows.get(i).filter(|row| row.fields.contains(&field_index))
    }

    fn from_buffers(buffers: &'a RecordBuffers, cache: &'a NetGuidCache) -> Self {
        Self {
            schema: PacketSchema(cache),
            fields: &buffers.fields,
            wire_routes: buffers
                .wire
                .as_ref()
                .map_or(crate::wire::Routes::NONE, |w| w.counts.routes),
            wire_values: buffers.wire.as_ref().map(|wire| wire.rows.as_slice()),
            movement_count: buffers.movement_count(),
            movement: &buffers.movement,
            movement_provenance: &buffers.movement_provenance,
            movement_wire: (buffers.movement_capture == MovementCapture::Wire)
                .then_some(buffers.movement_wire.as_slice()),
            actors: &buffers.actors,
            partials: &buffers.partials,
        }
    }

    /// Whether this batch contains no emitted rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
            && self.movement_count == 0
            && self.actors.is_empty()
            && self.partials.is_empty()
    }
}

/// One synchronous notification in file order, not necessarily timestamp order.
///
/// All callbacks are provisional until the read returns successfully. A later
/// parse error cannot roll back rows the consumer already saved. Stage external
/// output if a failed read must leave no partial result.
#[derive(Debug)]
#[non_exhaustive]
pub enum ReplayEvent<'a> {
    /// Parsed metadata, emitted once before any records on a supported branch.
    Metadata(&'a Preamble),
    /// Main-stream rows from a packet, or final rejected partial fragments.
    Records(ReplayRecords<'a>),
    /// A native Event chunk, including its exact borrowed payload. This is not
    /// an inferred gameplay event. `vrf_container` provides measured payload
    /// decoders for known groups.
    ContainerEvent(EventChunk<'a>),
    /// An independent snapshot; emitted only when explicitly requested with
    /// [`ReadOptions::checkpoints`]. Never interpreted as a main-stream record.
    Checkpoint(CheckpointEvent<'a>),
}

/// Detached results after structural traversal and the final callback succeed.
///
/// A returned value is not a guarantee of complete semantic coverage or no
/// transport loss. Inspect [`Self::network`], [`Self::decode_counters`], frame
/// skips and the explicit checkpoint scope. The block verdict uses the same
/// limited acceptance rule as `vrfkit validate`.
#[derive(Debug)]
#[non_exhaustive]
pub struct ReplaySummary {
    pub metadata: Preamble,
    pub packets: u32,
    pub frames: u32,
    /// Bounds of all finite main-stream frame times, including packetless frames.
    pub frame_times: Option<crate::FrameTimeRange>,
    pub replay_data_chunks: u64,
    /// Checkpoint chunks encountered while checkpoint callbacks were disabled.
    /// Zero alone does not imply snapshots were present or validated.
    pub skipped_checkpoint_chunks: u64,
    /// Optional snapshot counts, separate from every main-stream count below.
    pub checkpoints: CheckpointTotals,
    pub unknown_chunks: u64,
    pub replay_data_trailing_bytes: u64,
    pub event_chunks: u64,
    pub event_trailing_bytes: u64,
    pub field_rows: u64,
    /// Decoded moves, including prefixes and rows intentionally omitted by the caller.
    pub movement_rows: u64,
    pub actor_rows: u64,
    pub partial_rows: u64,
    pub frame_skips: FrameSkips,
    pub non_finite_frame_times: u64,
    /// Complete replication counters and the parser's capped diagnostic list.
    pub network: NetStats,
    /// Main-stream totals when at least one wire route is selected.
    pub wire_counts: Option<crate::wire::Counts>,
    /// Every sink counter by its existing published name, including zeros.
    /// Future counters may be added; absence must not be interpreted as zero.
    pub decode_counters: BTreeMap<&'static str, u64>,
    /// Total overlay failures, including failures outside the retained list.
    pub decode_error_count: u64,
    /// Up to 32 most frequent overlay failure identities.
    pub decode_errors: Vec<OverlayErrorRow>,
    /// Up to 32 recorded stream-failure descriptions, as in the CLI.
    pub stream_failures: Vec<String>,
    pub first_movement_error: Option<String>,
    pub first_struct_error: Option<String>,
    /// Final resolved GUID paths, sorted by GUID. A path can become known
    /// after the packet that first referenced it; this is a final snapshot,
    /// not a claim about what was known at each earlier timestamp.
    pub net_guids: Vec<NetGuidRecord>,
}

impl ReplaySummary {
    /// The CLI's ReplayData block verdict. Checkpoints, partial reassembly
    /// rejections and type-overlay correctness are outside this verdict.
    #[must_use]
    pub fn block_verdict(&self) -> Verdict {
        verdict_from_stats(&self.network, self.replay_data_trailing_bytes)
    }
}

/// Stateless reader using the same ordered decode pipeline as the CLI.
///
/// Each call creates independent replay state, so the reader can be reused or
/// shared. [`Self::read`] borrows a complete byte slice; [`Self::read_path`]
/// reads one encoded chunk at a time from a file. At most one additional
/// decompressed ReplayData chunk is prefetched. [`Self::read_bounded`] accepts
/// a nonseekable source by buffering its complete input under an explicit cap.
#[derive(Debug, Clone, Copy, Default)]
pub struct ReplayReader;

impl ReplayReader {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Read metadata without decoding packet payloads or copying `data`.
    ///
    /// Like `inspect`, this can describe a branch the full parser does not
    /// support. [`Self::read`] rejects an unsupported branch before callbacks.
    pub fn read_metadata(&self, data: &[u8]) -> Result<Preamble, CliError> {
        Ok(parse_preamble(data)?)
    }

    /// Decode the main stream and native Event chunks, lending output batches
    /// to `consumer`. No output files or terminal messages are produced.
    ///
    /// Consumer errors retain their original type and outrank a later error
    /// discovered while the current frame chunk unwinds. No further callbacks
    /// occur after the first consumer error. Panics are not intercepted.
    pub fn read<E>(
        &self,
        data: &[u8],
        consumer: impl FnMut(ReplayEvent<'_>) -> Result<(), E>,
    ) -> Result<ReplaySummary, ReadError<E>> {
        self.read_with_schema_limits(data, SchemaLimits::default(), consumer)
    }

    /// Decode with explicit limits for this read's replay-wide schema cache.
    ///
    /// The limits cover groups, declared slots (including empty slots),
    /// path rebuilds, live GUID mappings and retained schema text. Total
    /// memory, input buffers, decompressed chunks and consumer storage
    /// remain independent. Zero groups refuses all group declarations.
    /// Zero slots permits empty groups. Checkpoints are still skipped.
    ///
    /// A refused declaration returns [`ReadError::Replay`]. Its error source
    /// chain retains [`crate::SchemaError::ResourceLimit`] with the requested
    /// amount and limit; no success summary is returned. Earlier callbacks
    /// remain provisional, and consumer errors keep [`Self::read`]'s priority.
    /// Limits and parser state never carry over to a later read.
    pub fn read_with_schema_limits<E>(
        &self,
        data: &[u8],
        schema_limits: SchemaLimits,
        consumer: impl FnMut(ReplayEvent<'_>) -> Result<(), E>,
    ) -> Result<ReplaySummary, ReadError<E>> {
        self.read_with_options(
            data,
            ReadOptions::default().with_schema_limits(schema_limits),
            consumer,
        )
    }

    /// Decode in file order, optionally delivering independent checkpoints.
    ///
    /// The first structural failure encountered in file order stops delivery;
    /// a later prefetched main-stream error cannot replace an earlier snapshot
    /// failure. Consumer errors retain their original value and take precedence
    /// over errors encountered while the current frame walk unwinds. No final
    /// replay summary is returned on failure, even after a snapshot summary.
    pub fn read_with_options<E>(
        &self,
        data: &[u8],
        options: ReadOptions,
        consumer: impl FnMut(ReplayEvent<'_>) -> Result<(), E>,
    ) -> Result<ReplaySummary, ReadError<E>> {
        let metadata = parse_preamble(data).map_err(CliError::from)?;
        read_input(metadata, options, consumer, |replay, on_chunk| {
            for_each_chunk(data, replay, on_chunk)
        })
    }

    /// Buffer a nonseekable source under an explicit encoded-byte limit, then
    /// decode it with [`Self::read_with_options`]. No temporary files are used.
    ///
    /// This is whole-input buffering, not incremental input decoding. No
    /// callbacks run until a nonempty read request returns `Ok(0)` (EOF) and
    /// the input fits within `max_input_bytes`. Short reads are accepted and
    /// [`io::ErrorKind::Interrupted`] is retried. Other I/O errors retain their
    /// original value through [`ReadError::Replay`].
    ///
    /// At the exact limit, a one-byte read distinguishes EOF from excess input.
    /// Excess input returns [`ReadError::InputLimit`] before any callback, after
    /// consuming exactly one byte beyond the limit. A zero limit admits only
    /// empty input, which then fails the replay parser's preamble validation.
    /// The input is never rewound, including after errors or callback rejection.
    ///
    /// The retained input length and requested vector capacity are capped at
    /// `max_input_bytes`, with one additional 8 KiB read buffer. Allocation is
    /// incremental; the limit is not reserved up front. Allocator overhead,
    /// parser state, decompression and consumer storage are separate and are
    /// not bounded by this limit. Allocation refusal becomes an I/O error with
    /// [`io::ErrorKind::OutOfMemory`].
    ///
    /// Calls may block until EOF, including the probe at the exact limit. Set
    /// timeouts or cancellation on the input itself; a callback cannot cancel
    /// the buffering phase. [`ReadOptions`] and all subsequent parser/callback
    /// contracts are unchanged, including provisional delivery until success.
    pub fn read_bounded<R: Read + ?Sized, E>(
        &self,
        input: &mut R,
        max_input_bytes: usize,
        options: ReadOptions,
        consumer: impl FnMut(ReplayEvent<'_>) -> Result<(), E>,
    ) -> Result<ReplaySummary, ReadError<E>> {
        let mut data = Vec::new();
        let mut buffer = [0_u8; 8192];
        loop {
            let remaining = max_input_bytes - data.len();
            // A nonempty probe is necessary at the exact limit: an empty
            // request can return zero even when unread input remains.
            let request = remaining.min(buffer.len()).max(1);
            let count = match input.read(&mut buffer[..request]) {
                Ok(0) => break,
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(CliError::Io(error).into()),
            };
            if count > remaining {
                return Err(ReadError::InputLimit {
                    limit: max_input_bytes,
                });
            }
            if data.capacity() < data.len() + count {
                let capacity = data
                    .capacity()
                    .saturating_mul(2)
                    .max(buffer.len())
                    .min(max_input_bytes);
                data.try_reserve_exact(capacity - data.len())
                    .map_err(|error| {
                        CliError::Io(io::Error::new(io::ErrorKind::OutOfMemory, error))
                    })?;
            }
            data.extend_from_slice(&buffer[..count]);
        }
        self.read_with_options(&data, options, consumer)
    }

    /// Read a file in chunks and stream decoded output with the same decoder
    /// as [`Self::read`]. The input file is only opened for reading and must
    /// remain unchanged until this call returns. It is not snapshotted.
    ///
    /// ReplayData streams directly into the decoder. Memory depends on
    /// buffered events, the current and one prefetched decompressed chunk,
    /// metadata and parser/consumer state. Checkpoint and unknown chunk
    /// payloads are range-checked and skipped without buffering.
    pub fn read_path<E>(
        &self,
        path: impl AsRef<Path>,
        consumer: impl FnMut(ReplayEvent<'_>) -> Result<(), E>,
    ) -> Result<ReplaySummary, ReadError<E>> {
        self.read_path_with_schema_limits(path, SchemaLimits::default(), consumer)
    }

    /// Stream a file with explicit schema limits, as in
    /// [`Self::read_with_schema_limits`].
    ///
    /// Schema limits do not bound encoded or decompressed chunk sizes.
    /// The file is only opened for reading. See [`Self::read_path`] for scope.
    pub fn read_path_with_schema_limits<E>(
        &self,
        path: impl AsRef<Path>,
        schema_limits: SchemaLimits,
        consumer: impl FnMut(ReplayEvent<'_>) -> Result<(), E>,
    ) -> Result<ReplaySummary, ReadError<E>> {
        self.read_path_with_options(
            path,
            ReadOptions::default().with_schema_limits(schema_limits),
            consumer,
        )
    }

    /// File-backed equivalent of [`Self::read_with_options`]. Enabled snapshot
    /// bodies use one reusable encoded buffer and one decoded snapshot; skipped
    /// checkpoint bodies still require no buffering. The input must stay stable.
    pub fn read_path_with_options<E>(
        &self,
        path: impl AsRef<Path>,
        options: ReadOptions,
        consumer: impl FnMut(ReplayEvent<'_>) -> Result<(), E>,
    ) -> Result<ReplaySummary, ReadError<E>> {
        let (metadata, input) = FileInput::open(path.as_ref())?;
        read_input(metadata, options, consumer, |replay, on_chunk| {
            input.for_each_chunk_with_checkpoints(replay, options.checkpoints, on_chunk)
        })
    }
}

fn read_input<E>(
    metadata: Preamble,
    options: ReadOptions,
    mut consumer: impl FnMut(ReplayEvent<'_>) -> Result<(), E>,
    chunks: impl FnOnce(
        &Replay<'_>,
        &mut dyn FnMut(Chunk<'_>) -> Result<(), CliError>,
    ) -> Result<u64, CliError>,
) -> Result<ReplaySummary, ReadError<E>> {
    with_consumer_error(|stop| {
        read_main_stream(
            metadata,
            options,
            |event| consumer(event).map_err(&mut *stop),
            chunks,
        )
    })
}

// The internal walker transports CliError only. Restore the original
// callback error ahead of any later failure encountered while unwinding.
pub(crate) fn with_consumer_error<T, E>(
    read: impl FnOnce(&mut dyn FnMut(E) -> CliError) -> Result<T, CliError>,
) -> Result<T, ReadError<E>> {
    let mut consumer_error = None;
    let result = read(&mut |error| {
        consumer_error = Some(error);
        CliError::Usage("replay consumer stopped".to_owned())
    });
    match consumer_error {
        Some(error) => Err(ReadError::Consumer(error)),
        None => result.map_err(ReadError::Replay),
    }
}

#[derive(Default)]
struct RowCounts {
    fields: u64,
    movement: u64,
    actors: u64,
    partials: u64,
}

impl RowCounts {
    fn emit(
        &mut self,
        buffers: &mut RecordBuffers,
        cache: &NetGuidCache,
        consumer: &mut impl FnMut(ReplayEvent<'_>) -> Result<(), CliError>,
    ) -> Result<(), CliError> {
        // The sink leaves the pass label unset; the CLI writer sets it here
        // too. An end-of-stream partial must keep its original packet id.
        for partial in &mut buffers.partials {
            partial.source = "main";
        }
        let batch = ReplayRecords::from_buffers(buffers, cache);
        if !batch.is_empty() {
            consumer(ReplayEvent::Records(batch))?;
            self.fields += batch.fields.len() as u64;
            self.movement += batch.movement_count;
            self.actors += batch.actors.len() as u64;
            self.partials += batch.partials.len() as u64;
        }
        Ok(())
    }
}

/// Decode one checkpoint chunk after the `seen` ones, handing `consumer` its
/// events in the decoder's order and then its summary, which is returned.
pub(crate) fn read_checkpoint<'p>(
    payload: impl FnOnce() -> Result<&'p [u8], CliError>,
    replay: &Replay<'_>,
    options: ReadOptions,
    seen: &CheckpointTotals,
    snapshot: &mut Vec<u8>,
    mut consumer: impl FnMut(CheckpointEvent<'_>) -> Result<(), CliError>,
) -> Result<CheckpointSummary, CliError> {
    let mut stats = ExportStats::default();
    let decoded = decode_checkpoint(
        payload,
        replay,
        seen.chunks,
        CheckpointDecode {
            schema_limits: options.schema_limits,
            mode: CheckpointMode::Records {
                movement_capture: options.movement_capture(),
                wire_routes: options.wire_routes,
                field_row_offset: seen.field_rows,
            },
            scratch: snapshot,
        },
        &mut stats,
        |output| {
            let event = match &output {
                CheckpointOutput::Metadata(metadata) => CheckpointEvent::Metadata(metadata),
                CheckpointOutput::GuidEntry(row) => CheckpointEvent::GuidEntry(row),
                CheckpointOutput::ExportGroup(row) => CheckpointEvent::ExportGroup(row),
                CheckpointOutput::ExportField(row) => CheckpointEvent::ExportField(row),
                CheckpointOutput::Records(checkpoint, buffers, cache) => {
                    let records = ReplayRecords::from_buffers(buffers, cache);
                    if records.is_empty() && buffers.checkpoint_blocks.is_empty() {
                        return Ok(());
                    }
                    CheckpointEvent::Records {
                        checkpoint,
                        records,
                        blocks: &buffers.checkpoint_blocks,
                    }
                }
            };
            consumer(event)
        },
    )?;
    let summary = decoded.into_summary(stats);
    consumer(CheckpointEvent::Summary(&summary))?;
    Ok(summary)
}

fn read_main_stream(
    metadata: Preamble,
    options: ReadOptions,
    mut consumer: impl FnMut(ReplayEvent<'_>) -> Result<(), CliError>,
    chunks: impl FnOnce(
        &Replay<'_>,
        &mut dyn FnMut(Chunk<'_>) -> Result<(), CliError>,
    ) -> Result<u64, CliError>,
) -> Result<ReplaySummary, CliError> {
    let replay = Replay::new(&metadata);
    let mut pass = Pass::with_schema_limits(&replay, options.schema_limits)?;
    pass.buffers.movement_capture = options.movement_capture();
    pass.buffers
        .set_wire_capture(options.wire_routes, replay.branch);
    consumer(ReplayEvent::Metadata(&metadata))?;

    let mut stats = ExportStats::default();
    let mut counts = RowCounts::default();
    let mut replay_data_chunks = 0;
    let mut skipped_checkpoint_chunks = 0;
    let mut checkpoints = CheckpointTotals::default();
    let mut replay_data_trailing_bytes = 0;
    let mut event_chunks = 0;
    let mut event_trailing_bytes = 0;
    // One decompressed snapshot at a time, in a buffer every snapshot reuses.
    let mut snapshot = Vec::new();
    let unknown_chunks = chunks(&replay, &mut |chunk| {
        match chunk {
            Chunk::ReplayData(frames, unread) => {
                pass.walk(frames, &mut stats, |buffers, cache| {
                    counts.emit(buffers, cache, &mut consumer)
                })?;
                replay_data_chunks += 1;
                replay_data_trailing_bytes += unread as u64;
            }
            Chunk::Checkpoint(payload) if options.checkpoints => {
                let summary = read_checkpoint(
                    || Ok(payload),
                    &replay,
                    options,
                    &checkpoints,
                    &mut snapshot,
                    |event| consumer(ReplayEvent::Checkpoint(event)),
                )?;
                checkpoints.absorb(&summary);
            }
            Chunk::Checkpoint(_) => skipped_checkpoint_chunks += 1,
            Chunk::Event(payload) => {
                let event = parse_event_chunk(payload)?;
                event_trailing_bytes += event.trailing_bytes as u64;
                consumer(ReplayEvent::ContainerEvent(event))?;
                event_chunks += 1;
            }
        }
        Ok(())
    })?;

    pass.finish();
    counts.emit(&mut pass.buffers, &pass.cache, &mut consumer)?;
    let net_guids = net_guid_rows(&pass.cache);

    let summary = ReplaySummary {
        packets: pass.packets,
        frames: pass.frames,
        frame_times: pass.frame_times,
        replay_data_chunks,
        skipped_checkpoint_chunks,
        checkpoints,
        unknown_chunks,
        replay_data_trailing_bytes,
        event_chunks,
        event_trailing_bytes,
        field_rows: counts.fields,
        movement_rows: counts.movement,
        actor_rows: counts.actors,
        partial_rows: counts.partials,
        frame_skips: pass.frame_skips,
        non_finite_frame_times: pass.non_finite_frame_times,
        network: pass.reader.into_stats(),
        wire_counts: pass.buffers.wire.map(|wire| wire.counts),
        decode_counters: stats.counters().into_iter().collect(),
        decode_error_count: stats.overlay.error_report.total_errors(),
        decode_errors: stats.overlay.error_report.top_n(32),
        stream_failures: pass.channels.stream_failures().to_vec(),
        first_movement_error: stats.movement_first_error,
        first_struct_error: stats.struct_blob_first_error,
        net_guids,
        metadata,
    };
    Ok(summary)
}
