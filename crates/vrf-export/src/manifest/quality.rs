#![forbid(unsafe_code)]

//! The published counters form a closed, ordered list. Only use the
//! explicit fields below, never an unrestricted decoder summary.

use std::collections::BTreeMap;
use std::io;
use std::time::Duration;

use vrf_base::json::{Optional, verbatim};
use vrf_net::{FrameSkips, NetStats};
use vrf_records::{CheckpointTables, Registry};

use super::{Manifest, Object};
use crate::CheckpointFileStats;

#[derive(Default)]
pub struct RunStats {
    pub elapsed: Duration,
    pub packets: u64,
    pub chunks_processed: u64,
    pub unknown_chunks: u64,
    pub replay_data_trailing_bytes: u64,
    pub frame_skips: FrameSkips,
    pub non_finite_frame_times: u64,
    /// Merged overlay report across the selected passes.
    pub overlay_error_buckets: u64,
    pub overlay_errors_reported: u64,
    pub overlay_errors_unattributed: u64,
    pub sink: SinkStats,
}

/// Counters from an independent saved pass. File row counts come from
/// the closed writers, while declaration counts come from the decoder.
#[derive(Default)]
pub struct CheckpointStats {
    pub chunks: u64,
    pub trailing_bytes: u64,
    pub literal_paths: u64,
    pub indexed_paths: u64,
    pub resolved_path_indices: u64,
    pub guid_entries: u64,
    pub group_records: u64,
    pub exported_fields: u64,
    pub frames: u64,
    pub frame_skips: FrameSkips,
    pub non_finite_frame_times: u64,
    pub packets: u64,
    pub actor_rows_dropped: u64,
    pub movement_rows_dropped: u64,
    pub dropped_field_exports: u64,
    pub replaced_export_groups: u64,
    pub renamed_field_exports: u64,
    pub net: NetStats,
    pub sink: SinkStats,
}

impl CheckpointStats {
    /// Count declarations from one snapshot, including overwritten entries.
    pub fn absorb_tables(&mut self, tables: &CheckpointTables) {
        self.literal_paths += u64::from(tables.literal_paths);
        self.indexed_paths += u64::from(tables.indexed_paths);
        self.resolved_path_indices += u64::from(tables.resolved_path_indices);
        self.guid_entries += u64::from(tables.guid_count);
        self.group_records += u64::from(tables.group_count);
        self.exported_fields += u64::from(tables.exported_fields);
    }

    pub fn absorb_registry(&mut self, registry: &Registry) {
        self.dropped_field_exports += registry.dropped_field_exports();
        self.replaced_export_groups += registry.replaced_export_groups();
        self.renamed_field_exports += registry.renamed_field_exports();
    }

    /// Charge missing actor rows within each snapshot before summing.
    /// Diagnostic samples are moved into the bounded aggregate.
    pub fn absorb_network(&mut self, network: &mut NetStats, actor_rows: u64) {
        let expected = network.actor_opens.saturating_add(network.actor_closes);
        self.actor_rows_dropped += expected.saturating_sub(actor_rows);
        self.net.absorb(network);
    }
}

/// Supply the engine's original, unprefixed sink names. Four of them
/// acquire a sink_ prefix when written, to distinguish network counters.
#[derive(Default)]
pub struct SinkStats {
    pub counters: BTreeMap<&'static str, u64>,
    pub struct_blob_first_error: Option<String>,
    pub movement_first_error: Option<String>,
}

impl SinkStats {
    pub fn absorb(&mut self, other: &Self) {
        for (&name, &count) in &other.counters {
            let total = self.counters.entry(name).or_default();
            *total = total.saturating_add(count);
        }
        if self.struct_blob_first_error.is_none() {
            self.struct_blob_first_error
                .clone_from(&other.struct_blob_first_error);
        }
        if self.movement_first_error.is_none() {
            self.movement_first_error
                .clone_from(&other.movement_first_error);
        }
    }
}

/// Names in wire order, before the four presentation prefixes.
pub const SINK_COUNTERS: [&str; 78] = [
    "fields_emitted",
    "rpcs_emitted",
    "actor_opens",
    "actor_closes",
    "content_blocks",
    "tracked_rewards_opaque_empty_variants",
    "active_blinds_empty_trailers",
    "visible_character_overrides_empty_trailers",
    "focus_projectiles_empty_trailers",
    "focus_projectiles_declaration_refusals",
    "actor_list_actors_empty_trailers",
    "actor_list_actors_declaration_refusals",
    "playspace_auth_playspaces_empty_trailers",
    "playspace_auth_playspaces_declaration_refusals",
    "attach_children_empty_trailers",
    "attach_children_declaration_refusals",
    "attachment_data_assets_empty_trailers",
    "attachment_data_assets_declaration_refusals",
    "ability_effect_locations_empty_trailers",
    "effect_blobs_decoded",
    "struct_blobs_decoded",
    "multi_contents_items_emitted",
    "cnc_rpcs_emitted",
    "cnc_bruteforce_payloads_attempted",
    "cnc_bruteforce_payloads_unwalked",
    "rep_layout_cnc_tails_decoded",
    "rep_layout_cnc_tails_preserved",
    "struct_blobs_failed",
    "movement_rpc_errors",
    "movement_skipped_properties",
    "movement_skipped_property_bits",
    "movement_fast_forward_flags",
    "movement_component_streams",
    "movement_component_complete",
    "movement_component_errors",
    "movement_component_empty",
    "movement_component_envelopes",
    "movement_component_payload_bytes",
    "movement_component_unused_bits",
    "movement_component_input_headers",
    "movement_component_discrepancy_headers",
    "truncated_rpcs",
    "rpc_param_walks",
    "rpc_suffix_bits_dropped",
    "array_leaf_decode_errors",
    "array_leaf_refusals",
    "targeting_world_locations_decoded",
    "route_children_player_information",
    "route_children_tracked_rewards",
    "route_children_selected_v2",
    "route_children_kill_data",
    "route_children_server_active_effects",
    "route_children_requested_ignore_actors",
    "route_children_active_blinds",
    "route_children_projectile_path",
    "route_children_focus_projectiles",
    "route_children_visible_character_overrides",
    "route_children_auth_using_characters",
    "route_children_spawned_attributes",
    "route_children_spotted_characters",
    "route_children_ability_effect_locations",
    "route_children_actor_list_actors",
    "route_children_playspace_auth_playspaces",
    "route_children_attach_children",
    "route_children_attachment_data_assets",
    "overlay_decoded_ok",
    "overlay_decoded_err",
    "overlay_raw_or_skip",
    "overlay_not_in_table",
    "overlay_no_field_name",
    "overlay_handle_conflicts_refused",
    "array_elements_decoded",
    "array_fields_emitted",
    "array_truncations",
    "array_errors",
    "array_unconsumed_nested_bits",
    "array_unconsumed_root_bits",
    "array_implicit_terminations",
];

fn stream(out: &mut Object<'_>, network: &NetStats, sink: &SinkStats) -> io::Result<()> {
    out.nested("net", |doc| {
        for (name, value) in network.counters() {
            doc.put(name, value)?;
        }
        doc.put("diagnostics_retained", network.diagnostics.len())
    })?;
    out.nested("sink", |doc| {
        for key in SINK_COUNTERS {
            let name = match key {
                "rpcs_emitted" => "sink_rpcs_emitted",
                "actor_opens" => "sink_actor_opens",
                "actor_closes" => "sink_actor_closes",
                "content_blocks" => "sink_content_blocks",
                _ => key,
            };
            doc.put(name, sink.counters.get(key).copied().unwrap_or_default())?;
        }
        doc.put(
            "struct_blob_first_error",
            Optional(sink.struct_blob_first_error.as_deref().map(verbatim)),
        )?;
        doc.put(
            "movement_first_error",
            Optional(sink.movement_first_error.as_deref().map(verbatim)),
        )
    })
}

fn frames(
    out: &mut Object<'_>,
    prefix: &str,
    skips: FrameSkips,
    non_finite: u64,
) -> io::Result<()> {
    for (key, value) in [
        ("external_data_blobs", skips.external_data_blobs),
        ("external_data_bytes", skips.external_data_bytes),
        ("game_specific_bytes", skips.game_specific_bytes),
        ("non_finite_times", non_finite),
    ] {
        out.put(format_args!("{prefix}frame_{key}"), value)?;
    }
    Ok(())
}

impl Manifest<'_> {
    pub(super) fn counts(&self, doc: &mut Object<'_>) -> io::Result<()> {
        let net = self.network;
        doc.nested("stats", |out| {
            out.put("packet_count", self.run.packets)?;
            out.put("bunch_count", net.bunches)?;
            out.put("malformed_packet_count", net.malformed_packets)?;
            out.put("partial_error_count", net.partial_errors)?;
            out.put("partial_fragments", net.partial_fragments)?;
            out.put("partial_completed", net.partial_completed)
        })?;
        doc.nested("counts", |out| {
            for (key, count) in [
                ("content_blocks", net.content_blocks),
                ("rep_layout_blocks", net.rep_layout_blocks),
                ("class_net_cache_blocks", net.class_net_cache_blocks),
                ("deleted_blocks", net.deleted_blocks),
                ("fields", net.fields),
                ("rpcs", net.rpcs),
                ("actor_opens", net.actor_opens),
                ("actor_closes", net.actor_closes),
                ("exported_guids", net.exported_guids),
                ("skipped_bits", net.skipped_bits),
                ("malformed_content_blocks", net.malformed_content_blocks),
            ] {
                out.put(key, count)?;
            }
            Ok(())
        })
    }

    pub(super) fn quality(&self, out: &mut Object<'_>) -> io::Result<()> {
        let run = &self.run;
        let files = self.tables;
        let events = &files.event_stats;
        out.put("content_blocks_lost", self.network.lost_content_blocks())?;
        out.put("chunks_processed", run.chunks_processed)?;
        out.put("unknown_chunks", run.unknown_chunks)?;
        out.put("export_groups", self.registry.group_count())?;
        out.put("movement_rows", files.movement.rows)?;
        out.put("net_guid_rows", files.net_guids.rows)?;
        out.put("event_rows", files.events.rows)?;
        out.put("partial_rows", files.main_partials.rows)?;
        out.put("partial_bits", files.main_partials.bits)?;
        out.put("event_trailing_bytes", events.trailing_bytes)?;
        out.put("replay_data_trailing_bytes", run.replay_data_trailing_bytes)?;
        frames(out, "", run.frame_skips, run.non_finite_frame_times)?;
        out.put("event_layout_mismatches", events.layout_mismatches)?;
        out.put(
            "event_first_layout_mismatch",
            Optional(events.first_layout_mismatch.as_deref().map(verbatim)),
        )?;
        out.put("event_payloads_decoded", events.payloads_decoded)?;
        out.put(
            "event_payload_unknown_groups",
            events.payload_unknown_groups,
        )?;
        out.put("overlay_error_buckets", run.overlay_error_buckets)?;
        out.put("overlay_errors_reported", run.overlay_errors_reported)?;
        out.put(
            "overlay_errors_unattributed",
            run.overlay_errors_unattributed,
        )?;
        out.put("checkpoints_enabled", files.checkpoints.is_some())?;
        stream(out, self.network, &run.sink)?;
        if let Some(saved) = &files.checkpoints {
            out.nested("checkpoints", |doc| self.checkpoints.write(doc, saved))
        } else {
            out.put("checkpoints", "null")
        }
    }
}

impl CheckpointStats {
    fn write(&self, out: &mut Object<'_>, files: &CheckpointFileStats) -> io::Result<()> {
        out.put(
            "checkpoint_path_resolution_mode",
            verbatim("preceding_literal_zero_based"),
        )?;
        for (name, value) in [
            ("literal_paths", self.literal_paths),
            ("indexed_paths", self.indexed_paths),
            ("resolved_path_indices", self.resolved_path_indices),
            ("chunks", self.chunks),
            ("trailing_bytes", self.trailing_bytes),
            ("guid_entries", self.guid_entries),
            ("group_records", self.group_records),
            ("exported_fields", self.exported_fields),
            ("frames", self.frames),
        ] {
            out.put(format_args!("checkpoint_{name}"), value)?;
        }
        frames(
            out,
            "checkpoint_",
            self.frame_skips,
            self.non_finite_frame_times,
        )?;
        for (name, value) in [
            ("packets", self.packets),
            ("field_rows", files.fields.rows),
            ("actor_rows_written", files.actors.rows),
            ("net_guid_rows_written", files.net_guids.rows),
            ("block_rows_written", files.blocks.rows),
            ("guid_entry_rows_written", files.guid_entries.rows),
            ("export_group_rows_written", files.export_groups.rows),
            ("export_field_rows_written", files.export_fields.rows),
            ("partial_rows", files.partials.rows),
            ("partial_bits", files.partials.bits),
            ("actor_rows_dropped", self.actor_rows_dropped),
            ("movement_rows_dropped", self.movement_rows_dropped),
            ("dropped_field_exports", self.dropped_field_exports),
            ("replaced_export_groups", self.replaced_export_groups),
            ("renamed_field_exports", self.renamed_field_exports),
        ] {
            out.put(format_args!("checkpoint_{name}"), value)?;
        }
        stream(out, &self.net, &self.sink)
    }
}
