//! The snapshot decoder shared by the optional Reader and CLI adapters.

mod compare;
mod lists;
mod sequence;
pub use compare::{CheckpointComparator, CheckpointComparison, ComparisonError};
pub use lists::{ActorListComparator, ActorListComparison, ActorListHistory, ActorListState};

use std::collections::BTreeMap;

use vrf_container::{decompress_checkpoint_into, parse_checkpoint_chunk_with_id};
use vrf_decode::OverlayErrorRow;
use vrf_export::{
    CheckpointBlockRecord, CheckpointExportFieldRecord, CheckpointExportGroupRecord,
    CheckpointGuidEntryRecord, CheckpointIdentity, NetGuidRecord,
};
use vrf_frame::FrameSkips;
use vrf_net::stats::NetStats;
use vrf_schema::{
    CheckpointReadError, CheckpointTableSink, CheckpointTables, NetGuidCache, SchemaLimits,
    read_checkpoint_tables, read_checkpoint_tables_with_sink,
};

use crate::error::CliError;
use crate::pass::{Pass, Replay, net_guid_rows};
use crate::reader::ReplayRecords;
use crate::sink::{ExportStats, MovementCapture, RecordBuffers};

/// The wire identity and times of one independent snapshot.
///
/// Packet, channel and GUID namespaces restart for every checkpoint. The
/// index is its zero-based position among checkpoint chunks, even when wire
/// IDs repeat. Neither time is a conversion of the enclosed frame times.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CheckpointMetadata {
    pub identity: CheckpointIdentity,
    pub group: String,
    pub metadata: String,
    pub time1: u32,
    pub time2: u32,
    pub archive_size_bytes: u64,
    /// Outer chunk bytes and compressed-archive bytes the decoder did not use.
    pub trailing_bytes: u64,
}

/// One checkpoint notification within [`crate::ReplayEvent::Checkpoint`].
///
/// Metadata comes first, followed by declarations in wire order, packet
/// batches and final rejected partials, then one summary. All remain
/// provisional until the enclosing Reader call returns successfully. Borrowed
/// rows and summaries must be cloned to retain them past the callback.
#[derive(Debug)]
#[non_exhaustive]
pub enum CheckpointEvent<'a> {
    Metadata(&'a CheckpointMetadata),
    GuidEntry(&'a CheckpointGuidEntryRecord),
    ExportGroup(&'a CheckpointExportGroupRecord),
    ExportField(&'a CheckpointExportFieldRecord),
    Records {
        checkpoint: &'a CheckpointMetadata,
        records: ReplayRecords<'a>,
        /// Exact content-block boundaries, including empty blocks. Field-row
        /// offsets count checkpoint fields across all snapshots for a stream
        /// read, as in the CLI. An explicit [`crate::CheckpointReader`] read
        /// starts at field row zero for the requested snapshot.
        blocks: &'a [CheckpointBlockRecord],
    },
    /// This snapshot completed, but a later main or checkpoint chunk may fail.
    Summary(&'a CheckpointSummary),
}

/// Detached results for one snapshot, never mixed with main-stream state.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CheckpointSummary {
    pub metadata: CheckpointMetadata,
    pub tables: CheckpointTables,
    pub packets: u32,
    pub frames: u32,
    /// Bounds of the actual finite frame times, independent of the chunk header.
    pub frame_times: Option<crate::FrameTimeRange>,
    pub field_rows: u64,
    /// Decoded moves, including prefixes and rows intentionally omitted by the caller.
    pub movement_rows: u64,
    pub actor_rows: u64,
    pub partial_rows: u64,
    pub block_rows: u64,
    pub frame_skips: FrameSkips,
    pub non_finite_frame_times: u64,
    pub network: NetStats,
    /// Independent counts for this snapshot only, when enabled.
    pub wire_counts: Option<crate::wire::Counts>,
    pub decode_counters: BTreeMap<&'static str, u64>,
    pub decode_error_count: u64,
    pub decode_errors: Vec<OverlayErrorRow>,
    pub stream_failures: Vec<String>,
    pub first_movement_error: Option<String>,
    pub first_struct_error: Option<String>,
    /// Sorted final GUID paths for this snapshot only; not an earlier-time map.
    pub net_guids: Vec<NetGuidRecord>,
}

impl CheckpointSummary {
    /// The common millisecond of all decoded frames, if present and finite.
    /// For a snapshot spanning multiple times, use each row's `time_ms`.
    #[must_use]
    pub fn frame_time_ms(&self) -> Option<u32> {
        let range = self.frame_times?;
        (self.non_finite_frame_times == 0 && range.min_ms == range.max_ms).then_some(range.min_ms)
    }
}

/// Counts of completed optional snapshots. Main-stream summary fields exclude
/// these rows. Detailed counters are lent in each checkpoint's summary.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct CheckpointTotals {
    pub chunks: u64,
    pub trailing_bytes: u64,
    pub packets: u64,
    pub frames: u64,
    pub field_rows: u64,
    /// Decoded moves, including prefixes and rows intentionally omitted by the caller.
    pub movement_rows: u64,
    pub actor_rows: u64,
    pub partial_rows: u64,
    pub block_rows: u64,
}

impl CheckpointTotals {
    pub(crate) fn absorb(&mut self, summary: &CheckpointSummary) {
        self.chunks += 1;
        self.trailing_bytes += summary.metadata.trailing_bytes;
        self.packets += u64::from(summary.packets);
        self.frames += u64::from(summary.frames);
        self.field_rows += summary.field_rows;
        self.movement_rows += summary.movement_rows;
        self.actor_rows += summary.actor_rows;
        self.partial_rows += summary.partial_rows;
        self.block_rows += summary.block_rows;
    }
}

pub(crate) enum CheckpointOutput<'a> {
    Metadata(&'a CheckpointMetadata),
    GuidEntry(CheckpointGuidEntryRecord),
    ExportGroup(CheckpointExportGroupRecord),
    ExportField(CheckpointExportFieldRecord),
    Records(
        &'a CheckpointMetadata,
        &'a mut RecordBuffers,
        &'a NetGuidCache,
    ),
}

#[derive(Default)]
pub(crate) struct CheckpointRows {
    pub fields: u64,
    pub movement: u64,
    pub actors: u64,
    pub partials: u64,
    pub blocks: u64,
}

pub(crate) struct DecodedCheckpoint<'a> {
    pub metadata: CheckpointMetadata,
    pub tables: CheckpointTables,
    pub pass: Pass<'a>,
    pub rows: CheckpointRows,
}

impl DecodedCheckpoint<'_> {
    pub(crate) fn into_summary(self, stats: ExportStats) -> CheckpointSummary {
        CheckpointSummary {
            metadata: self.metadata,
            tables: self.tables,
            packets: self.pass.packets,
            frames: self.pass.frames,
            frame_times: self.pass.frame_times,
            field_rows: self.rows.fields,
            movement_rows: self.rows.movement,
            actor_rows: self.rows.actors,
            partial_rows: self.rows.partials,
            block_rows: self.rows.blocks,
            frame_skips: self.pass.frame_skips,
            non_finite_frame_times: self.pass.non_finite_frame_times,
            network: self.pass.reader.into_stats(),
            wire_counts: self.pass.buffers.wire.map(|wire| wire.counts),
            decode_counters: stats.counters().into_iter().collect(),
            decode_error_count: stats.overlay.error_report.total_errors(),
            decode_errors: stats.overlay.error_report.top_n(32),
            stream_failures: self.pass.channels.stream_failures().to_vec(),
            first_movement_error: stats.movement_first_error,
            first_struct_error: stats.struct_blob_first_error,
            net_guids: net_guid_rows(&self.pass.cache),
        }
    }
}

struct Declarations<'a, F> {
    identity: CheckpointIdentity,
    output: &'a mut F,
    guid_rows: u64,
    group_rows: u64,
    field_rows: u64,
}

impl<F: FnMut(CheckpointOutput<'_>) -> Result<(), CliError>> CheckpointTableSink
    for Declarations<'_, F>
{
    type Error = CliError;

    fn on_guid_entry(
        &mut self,
        ordinal: u32,
        guid: u32,
        outer: u32,
        path_is_string: bool,
        literal_path: Option<&str>,
        name_index: Option<u32>,
        flags: u8,
    ) -> Result<(), Self::Error> {
        (self.output)(CheckpointOutput::GuidEntry(CheckpointGuidEntryRecord {
            checkpoint: self.identity.clone(),
            ordinal,
            net_guid: guid,
            outer_net_guid: outer,
            path_is_string,
            literal_path: literal_path.map(Into::into),
            name_index,
            flags,
        }))?;
        self.guid_rows += 1;
        Ok(())
    }

    fn on_export_group(
        &mut self,
        ordinal: u32,
        path_name_index: u32,
        group_path: &str,
        declared_slots: u32,
    ) -> Result<(), Self::Error> {
        (self.output)(CheckpointOutput::ExportGroup(CheckpointExportGroupRecord {
            checkpoint: self.identity.clone(),
            ordinal,
            path_name_index,
            group_path: group_path.into(),
            declared_slots,
        }))?;
        self.group_rows += 1;
        Ok(())
    }

    fn on_export_field(
        &mut self,
        group_ordinal: u32,
        path_name_index: u32,
        slot: u32,
        handle: u32,
        checksum: u32,
        rendered_name: &str,
        exported_flag: u8,
        fname_kind: u8,
        base: Option<&str>,
        index: Option<u32>,
        number: Option<i32>,
    ) -> Result<(), Self::Error> {
        (self.output)(CheckpointOutput::ExportField(CheckpointExportFieldRecord {
            checkpoint: self.identity.clone(),
            group_ordinal,
            path_name_index,
            slot,
            handle,
            compatible_checksum: checksum,
            rendered_name: rendered_name.into(),
            exported_flag,
            fname_kind,
            fname_base: base.map(Into::into),
            fname_index: index,
            fname_number: number,
        }))?;
        self.field_rows += 1;
        Ok(())
    }
}

/// How [`decode_checkpoint`] builds the snapshot's pass, beyond the chunk.
pub(crate) struct CheckpointDecode<'s> {
    pub schema_limits: SchemaLimits,
    pub mode: CheckpointMode,
    /// The decompressed snapshot's buffer, reused from one checkpoint to the
    /// next; its contents on entry are irrelevant.
    pub scratch: &'s mut Vec<u8>,
}

pub(crate) enum CheckpointMode {
    Records {
        movement_capture: MovementCapture,
        wire_routes: crate::wire::Routes,
        field_row_offset: u64,
    },
    Diagnostics {
        include_payloads: bool,
    },
}

/// Shared framing, table ingestion, fresh stream state and packet traversal.
/// Adapters only route the borrowed/owned records; they cannot choose a
/// different checkpoint parser or reuse a previous snapshot's cache.
pub(crate) fn decode_checkpoint<'a, 'p>(
    payload: impl FnOnce() -> Result<&'p [u8], CliError>,
    replay: &Replay<'a>,
    completed: u64,
    options: CheckpointDecode<'_>,
    stats: &mut ExportStats,
    mut output: impl FnMut(CheckpointOutput<'_>) -> Result<(), CliError>,
) -> Result<DecodedCheckpoint<'a>, CliError> {
    // Every failure stops the walk, so the number already completed is this
    // snapshot's zero-based ordinal, even if its wire id is a duplicate.
    let index = u32::try_from(completed)
        .map_err(|_| CliError::Usage("too many checkpoint chunks to index".to_owned()))?;
    let CheckpointDecode {
        schema_limits,
        mode,
        scratch: plain,
    } = options;
    // An index can cover an unsupported branch. Refuse it here just as the
    // main pass does, before fetching or inflating any selected body.
    let mut pass = Pass::with_schema_limits(replay, schema_limits)?;
    let cp = parse_checkpoint_chunk_with_id(payload()?)
        .map_err(|(id, error)| CliError::from(error).in_checkpoint(index, id))?;
    let unread = decompress_checkpoint_into(cp.archive, replay.compressed, replay.encrypted, plain)
        .map_err(|error| CliError::from(error).in_checkpoint(index, Some(&cp.id)))?;
    let metadata = CheckpointMetadata {
        identity: CheckpointIdentity::new(index, cp.id),
        group: cp.group,
        metadata: cp.metadata,
        time1: cp.time1,
        time2: cp.time2,
        archive_size_bytes: cp.size_in_bytes as u64,
        trailing_bytes: (cp.trailing_bytes + unread) as u64,
    };
    let (tables, rows) = match mode {
        CheckpointMode::Diagnostics { include_payloads } => {
            // Use the same table parser with its no-op observer. No declaration
            // strings, checkpoint blocks or packet records leave this pass.
            pass.channels.enable_failure_aggregate(include_payloads);
            let tables = read_checkpoint_tables(plain, &mut pass.cache)
                .map_err(|error| metadata.schema_error(error))?;
            let fields = stats.fields_emitted;
            let actors = stats.actor_opens + stats.actor_closes;
            let movement = pass
                .walk_for_stats(&plain[tables.frame_offset..], stats)
                .map_err(|error| metadata.frame_error(error))?;
            pass.reader.finish();
            let rows = CheckpointRows {
                fields: stats.fields_emitted - fields,
                actors: stats.actor_opens + stats.actor_closes - actors,
                movement,
                ..CheckpointRows::default()
            };
            (tables, rows)
        }
        CheckpointMode::Records {
            movement_capture,
            wire_routes,
            field_row_offset,
        } => {
            pass.buffers.movement_capture = movement_capture;
            pass.buffers.set_wire_capture(wire_routes, replay.branch);
            decode_records(
                plain,
                &metadata,
                &mut pass,
                field_row_offset,
                stats,
                &mut output,
            )?
        }
    };
    Ok(DecodedCheckpoint {
        metadata,
        tables,
        pass,
        rows,
    })
}

impl CheckpointMetadata {
    fn schema_error(&self, error: vrf_schema::SchemaError) -> CliError {
        CliError::CheckpointSchema {
            checkpoint: self.identity.checkpoint_id.to_string(),
            error,
        }
    }

    fn frame_error(&self, error: CliError) -> CliError {
        error.in_checkpoint(
            self.identity.checkpoint_index,
            Some(self.identity.checkpoint_id.as_ref()),
        )
    }
}

fn decode_records(
    plain: &[u8],
    metadata: &CheckpointMetadata,
    pass: &mut Pass<'_>,
    field_row_offset: u64,
    stats: &mut ExportStats,
    output: &mut impl FnMut(CheckpointOutput<'_>) -> Result<(), CliError>,
) -> Result<(CheckpointTables, CheckpointRows), CliError> {
    output(CheckpointOutput::Metadata(metadata))?;
    let mut declarations = Declarations {
        identity: metadata.identity.clone(),
        output,
        guid_rows: 0,
        group_rows: 0,
        field_rows: 0,
    };
    let tables = read_checkpoint_tables_with_sink(plain, &mut pass.cache, &mut declarations)
        .map_err(|error| match error {
            CheckpointReadError::Schema(error) => metadata.schema_error(error),
            CheckpointReadError::Sink(error) => error,
        })?;
    if declarations.guid_rows != u64::from(tables.guid_count)
        || declarations.group_rows != u64::from(tables.group_count)
        || declarations.field_rows != u64::from(tables.exported_fields)
    {
        return Err(CliError::Usage(format!(
            "checkpoint {} declaration row counts disagree with parsed tables",
            crate::terminal::safe(&metadata.identity.checkpoint_id)
        )));
    }
    pass.block_scope = Some((metadata.identity.clone(), field_row_offset, 0));
    let mut rows = CheckpointRows::default();
    let mut emit = |buffers: &mut RecordBuffers, cache: &NetGuidCache| {
        for partial in &mut buffers.partials {
            partial.source = "checkpoint";
            partial.checkpoint_id = Some(metadata.identity.checkpoint_id.clone());
        }
        rows.fields += buffers.fields.len() as u64;
        rows.movement += buffers.movement_count();
        rows.actors += buffers.actors.len() as u64;
        rows.partials += buffers.partials.len() as u64;
        rows.blocks += buffers.checkpoint_blocks.len() as u64;
        output(CheckpointOutput::Records(metadata, buffers, cache))
    };
    pass.walk(&plain[tables.frame_offset..], stats, &mut emit)
        .map_err(|error| metadata.frame_error(error))?;
    pass.finish();
    emit(&mut pass.buffers, &pass.cache)?;
    Ok((tables, rows))
}
