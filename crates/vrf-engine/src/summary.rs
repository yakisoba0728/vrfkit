#![forbid(unsafe_code)]

use crate::stream::Completed;
use crate::{DecodeStats, FailureAggregate, PlayerIdentity, SchemaStats};
use std::collections::BTreeMap;
use vrf_container::Preamble;
use vrf_decode::{Counts, OverlayErrorRow};
use vrf_net::{FrameSkips, FrameTimeRange, NetStats};
use vrf_records::{CheckpointIdentity, CheckpointTables, NetGuidRecord};

/// Verdict for framed main-stream content. Classification takes precedence
/// over all losses. A preserved unresolved payload is outside the loss total.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Passed,
    ValidationFailed,
    NoContentBlocks,
}

impl Verdict {
    pub const fn decide(classified: u64, failures: u64) -> Self {
        match (classified, failures) {
            (0, _) => Self::NoContentBlocks,
            (_, 0) => Self::Passed,
            _ => Self::ValidationFailed,
        }
    }

    pub const fn exit_code(self) -> u8 {
        match self {
            Self::Passed => 0,
            Self::ValidationFailed => 1,
            Self::NoContentBlocks => 2,
        }
    }
}

/// Completed reassembly rejections and typed overlay failures do not affect
/// the block score. In-flight chains remaining at EOF do affect it.
pub fn verdict_from_stats(net: &NetStats, replay_data_trailing_bytes: u64) -> Verdict {
    let loss = net.lost_content_blocks()
        | net.malformed_packets
        | net.unfinished_partials
        | net.channel_state_limit_failures
        | net.partial_resource_limit_failures
        | net.bunch_header_failures
        | net.bunches_on_unopened_channel
        | net.package_map_exports
        | replay_data_trailing_bytes;
    Verdict::decide(net.classified_content_blocks(), loss)
}

#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct CheckpointMetadata {
    pub identity: CheckpointIdentity,
    pub group: String,
    pub metadata: String,
    pub time1: u32,
    pub time2: u32,
    pub archive_size_bytes: u64,
    /// Includes both the envelope trailer and unused encoded archive bytes.
    pub trailing_bytes: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct CheckpointTotals {
    pub chunks: u64,
    pub trailing_bytes: u64,
    pub packets: u64,
    pub frames: u64,
    pub field_rows: u64,
    pub movement_rows: u64,
    pub actor_rows: u64,
    pub partial_rows: u64,
    pub block_rows: u64,
}

impl CheckpointTotals {
    pub(crate) fn add(&mut self, meta: &CheckpointMetadata, stream: &Completed) {
        self.chunks += 1;
        self.trailing_bytes += meta.trailing_bytes;
        self.packets += u64::from(stream.packets);
        self.frames += u64::from(stream.frames);
        self.field_rows += stream.decode.fields_emitted;
        self.actor_rows += stream.decode.actor_opens + stream.decode.actor_closes;
        self.movement_rows += stream.moves;
        self.partial_rows += stream.partials;
        self.block_rows += stream.decode.content_blocks;
    }
}

// The two summaries expose the same flat, movable stream fields. Keeping the
// construction together enforces the same count and truncation policy in both.
macro_rules! summary {
    ($(#[$attr:meta])* $name:ident, $context:ident { $($extra:ident: $ty:ty),+ $(,)? }) => {
        pub(crate) struct $context {
            $(pub $extra: $ty,)+
        }
        $(#[$attr])*
        #[derive(Debug, Clone)]
        #[non_exhaustive]
        pub struct $name {
            $(pub $extra: $ty,)+
            pub packets: u32,
            pub frames: u32,
            /// Bounds of finite frame clocks, including packetless frames.
            pub frame_times: Option<FrameTimeRange>,
            pub frame_skips: FrameSkips,
            pub non_finite_frame_times: u64,
            pub network: NetStats,
            pub schema: SchemaStats,
            pub field_rows: u64,
            /// Includes omitted moves and valid prefixes of failed RPCs.
            pub movement_rows: u64,
            pub actor_rows: u64,
            /// Includes unfinished partials rejected by the final drain.
            pub partial_rows: u64,
            pub wire_counts: Option<Counts>,
            pub decode_counters: BTreeMap<&'static str, u64>,
            pub decode_error_count: u64,
            /// Most frequent 32 overlay identities. The total includes overflow.
            pub decode_errors: Vec<OverlayErrorRow>,
            pub stream_failures: Vec<String>,
            pub first_movement_error: Option<String>,
            pub first_struct_error: Option<String>,
            /// Final GUID map in numeric order, independent of earlier batches.
            pub net_guids: Vec<NetGuidRecord>,
            /// Ordered counters and full bounded error buckets for report writers.
            pub decode: DecodeStats,
        }

        impl $name {
            pub(crate) fn assemble(mut stream: Completed, context: $context) -> Self {
                let schema = SchemaStats::from(&stream.registry);
                stream.registry.release_group_lookup_tables();
                let decode = stream.decode;
                Self {
                    $($extra: context.$extra,)+
                    packets: stream.packets,
                    frames: stream.frames,
                    frame_times: stream.times,
                    frame_skips: stream.skips,
                    non_finite_frame_times: stream.non_finite,
                    network: stream.network,
                    schema,
                    field_rows: decode.fields_emitted,
                    movement_rows: stream.moves,
                    actor_rows: decode.actor_opens + decode.actor_closes,
                    partial_rows: stream.partials,
                    wire_counts: stream.wire,
                    decode_counters: decode.counters().into_iter().collect(),
                    decode_error_count: decode.overlay.error_report.total_errors(),
                    decode_errors: decode.overlay.error_report.top_n(32),
                    stream_failures: stream.lines,
                    first_movement_error: decode.movement_first_error.clone(),
                    first_struct_error: decode.struct_blob_first_error.clone(),
                    net_guids: stream.registry.net_guid_rows(),
                    decode,
                }
            }
        }
    }
}

summary! {
    /// All row counts are main-only. Snapshot counts are in `checkpoints`.
    /// The metadata, players, diagnostics and final GUIDs can be sensitive.
    ReplaySummary, ReplayDetails {
        metadata: Preamble,
        replay_data_chunks: u64,
        skipped_checkpoint_chunks: u64,
        checkpoints: CheckpointTotals,
        unknown_chunks: u64,
        replay_data_trailing_bytes: u64,
        event_chunks: u64,
        event_trailing_bytes: u64,
        players: Vec<(u32, PlayerIdentity)>,
    }
}

summary! {
    /// A single independent snapshot, after final partial delivery.
    CheckpointSummary, CheckpointDetails {
        metadata: CheckpointMetadata,
        tables: CheckpointTables,
        block_rows: u64,
    }
}

impl ReplaySummary {
    pub fn block_verdict(&self) -> Verdict {
        verdict_from_stats(&self.network, self.replay_data_trailing_bytes)
    }
}

impl CheckpointSummary {
    /// A single common frame time exists only if all clocks are finite and equal.
    pub fn frame_time_ms(&self) -> Option<u32> {
        self.frame_times
            .filter(|_| self.non_finite_frame_times == 0)?
            .single_ms()
    }
}

/// Lightweight framing pass used by the CLI. For the additional decode and
/// partial evidence in a binding, use a normal [crate::ReplayReader::read].
#[derive(Debug)]
#[non_exhaustive]
pub struct ValidationSummary {
    pub metadata: Preamble,
    pub replay_data_chunks: u64,
    pub replay_data_trailing_bytes: u64,
    pub skipped_checkpoint_chunks: u64,
    pub unknown_chunks: u64,
    pub frames: u32,
    pub frame_skips: FrameSkips,
    pub non_finite_frame_times: u64,
    pub network: NetStats,
    pub stream_failures: Vec<String>,
}

impl ValidationSummary {
    pub fn block_verdict(&self) -> Verdict {
        verdict_from_stats(&self.network, self.replay_data_trailing_bytes)
    }
}

/// Aggregate counts from fresh snapshot streams. No per-snapshot row storage.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct CheckpointStats {
    pub chunks: u64,
    pub frames: u64,
    pub packets: u64,
    pub frame_skips: FrameSkips,
    pub non_finite_frame_times: u64,
    pub trailing_bytes: u64,
    pub guid_entries: u64,
    pub literal_paths: u64,
    pub indexed_paths: u64,
    pub resolved_path_indices: u64,
    pub group_records: u64,
    pub exported_fields: u64,
    pub field_rows: u64,
    pub actor_rows: u64,
    pub movement_rows: u64,
    pub partial_rows: u64,
    pub block_rows: u64,
    pub net_guid_rows: u64,
    pub dropped_field_exports: u64,
    pub replaced_export_groups: u64,
    pub renamed_field_exports: u64,
    pub net: NetStats,
    pub sink: DecodeStats,
    pub failures: FailureAggregate,
}

impl CheckpointStats {
    pub(crate) fn add(
        &mut self,
        meta: &CheckpointMetadata,
        tables: CheckpointTables,
        mut stream: Completed,
    ) {
        self.chunks += 1;
        self.frames += u64::from(stream.frames);
        self.packets += u64::from(stream.packets);
        self.frame_skips.absorb(stream.skips);
        self.non_finite_frame_times += stream.non_finite;
        self.trailing_bytes += meta.trailing_bytes;
        self.guid_entries += u64::from(tables.guid_count);
        self.literal_paths += u64::from(tables.literal_paths);
        self.indexed_paths += u64::from(tables.indexed_paths);
        self.resolved_path_indices += u64::from(tables.resolved_path_indices);
        self.group_records += u64::from(tables.group_count);
        self.exported_fields += u64::from(tables.exported_fields);
        self.field_rows += stream.decode.fields_emitted;
        self.actor_rows += stream.decode.actor_opens + stream.decode.actor_closes;
        self.movement_rows += stream.moves;
        self.partial_rows += stream.partials;
        self.block_rows += stream.decode.content_blocks;
        self.net_guid_rows += stream.registry.iter_net_guids().len() as u64;
        self.dropped_field_exports += stream.registry.dropped_field_exports();
        self.replaced_export_groups += stream.registry.replaced_export_groups();
        self.renamed_field_exports += stream.registry.renamed_field_exports();
        self.net.absorb(&mut stream.network);
        self.failures.absorb(stream.failures);
        // SnapshotPass lends this report to each successive stream.
        self.sink.overlay.error_report = std::mem::take(&mut stream.decode.overlay.error_report);
        self.sink.merge_from(&stream.decode);
    }
}

/// Diagnostic counters for both namespaces. Native event bodies are counted
/// without semantic interpretation. Snapshot tables are always walked.
#[derive(Debug)]
#[non_exhaustive]
pub struct DiagnosticSummary {
    pub metadata: Preamble,
    pub file_size: u64,
    pub include_payloads: bool,
    pub replay_data_chunks: u64,
    pub replay_data_frames: u32,
    pub replay_data_trailing_bytes: u64,
    pub frame_skips: FrameSkips,
    pub non_finite_frame_times: u64,
    pub event_chunks: u64,
    pub unknown_chunks: u64,
    pub net_main: NetStats,
    pub sink_main: DecodeStats,
    pub main_failures: FailureAggregate,
    pub checkpoint: CheckpointStats,
}
