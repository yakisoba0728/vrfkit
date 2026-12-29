#![forbid(unsafe_code)]

//! The human-readable export receipt is also read by the Python counter
//! checks. Preserve each namespace's labels, order and alignment.

mod decode;

use super::{Written, dropped_actors};
use crate::{CheckpointStats, DecodeStats, NetStats, command::safe, report};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use vrf_decode::{MAX_OVERLAY_ERROR_BUCKETS, OverlayErrorReport};
use vrf_export::{CHECKPOINT_TABLES, CheckpointFileStats, MAIN_TABLES, MANIFEST};

pub(super) fn print(
    out: &mut dyn Write,
    dest: &Path,
    result: &Written,
    dropped: &[PathBuf],
) -> io::Result<()> {
    main_stream(out, result)?;
    decode::main(out, &result.main.sink, &result.tables.event_stats)?;
    writeln!(out, "  Elapsed:          {:.2?}", result.elapsed)?;
    if let (Some(cp), Some(files)) = (&result.saved, &result.tables.checkpoints) {
        checkpoints(out, cp, files)?;
        checkpoint_net(out, &cp.net)?;
        writeln!(
            out,
            "  Dropped:          {} actor / {} movement rows (checkpoint snapshot)",
            dropped_actors(cp),
            cp.movement_rows
        )?;
        decode::saved(out, &cp.sink)?;
    }
    files(out, dest, result.saved.is_some(), dropped)?;
    overlay(out, &result.main.sink)?;
    errors(out, &result.errors)
}

fn main_stream(out: &mut dyn Write, result: &Written) -> io::Result<()> {
    let input = &result.main;
    let n = &input.net;
    let files = &result.tables;
    writeln!(out, "\n=== Export complete ===")?;
    writeln!(out, "  Chunks:           {}", input.replay_data_chunks)?;
    writeln!(out, "  Unknown chunks:   {}", input.unknown_chunks)?;
    writeln!(out, "  ReplayData frames: {}", input.frames)?;
    writeln!(
        out,
        "  Frame skips:      {}",
        report::skips(&input.frame_skips)
    )?;
    writeln!(
        out,
        "  Frame times:      {} non-finite",
        input.non_finite_frame_times
    )?;
    for (label, value) in [
        ("Packets:", u64::from(input.packets)),
        ("Export groups:", input.registry.group_count() as u64),
        ("Content blocks:", n.content_blocks),
        ("RepLayout blocks:", n.rep_layout_blocks),
        ("ClassNetCache:", n.class_net_cache_blocks),
        ("Fields:", n.fields),
        ("RPCs:", n.rpcs),
        ("Actor opens:", n.actor_opens),
        ("Actor closes:", n.actor_closes),
    ] {
        writeln!(out, "  {label:<18}{value}")?;
    }
    writeln!(
        out,
        "  Partial raw rows: {} ({} bits)",
        files.main_partials.rows, files.main_partials.bits
    )?;
    writeln!(out, "  Sink tally:       {}", decode::tally(&input.sink))?;
    writeln!(out, "  Bunches:          {}", n.bunches)?;
    writeln!(out, "  Malformed pkts:   {}", n.malformed_packets)?;
    writeln!(out, "  Partial bunches:  {}", report::partials(n))?;
    writeln!(out, "  Partial causes:   {}", report::causes(n))?;
    writeln!(out, "  Bunch header fails: {}", n.bunch_header_failures)?;
    writeln!(
        out,
        "  Content failures: {} malformed / {} transform / {} field / {} RPC loss / {} unresolved RPC raw",
        n.malformed_content_blocks,
        n.transform_failures,
        n.field_stream_failures,
        report::lost_rpc(n),
        n.unresolved_rpc_payloads_preserved
    )?;
    writeln!(
        out,
        "  Content framing fails: {}",
        n.content_block_framing_failures
    )?;
    writeln!(out, "  Skipped bits:     {}", n.skipped_bits)?;
    writeln!(
        out,
        "  Unfinished partials: {} ({} bits)",
        n.unfinished_partials, n.unfinished_partial_bits
    )?;
    writeln!(out, "  Channel reopens:  {}", n.channel_reopens_while_open)?;
    writeln!(out, "  Opens w/o spawn:  {}", n.actor_opens_missing_spawn)?;
    writeln!(out, "  Failed reopens:   {}", n.failed_reopens_while_open)?;
    writeln!(
        out,
        "  Unopened channel: {} bunches / {} bits",
        n.bunches_on_unopened_channel, n.unopened_channel_bits
    )?;
    writeln!(out, "  Resource limits:  {}", report::limits(n))?;
    writeln!(out, "  RepLayout exports: {}", n.rep_layout_export_bunches)?;
    writeln!(
        out,
        "  GUID mapping:     {} package maps / {} exported / {} required",
        n.package_map_exports, n.exported_guids, n.must_be_mapped_guids
    )?;
    writeln!(out, "  Diagnostics:      {}", diagnostics(n))?;
    writeln!(
        out,
        "  ReplayData unread: {} bytes",
        input.replay_data_trailing_bytes
    )?;
    writeln!(out, "  Movement rows:    {}", files.movement.rows)?;
    writeln!(out, "  NetGUID rows:     {}", files.net_guids.rows)?;
    writeln!(out, "  Event rows:       {}", files.events.rows)?;
    writeln!(
        out,
        "  Event unread:     {} payload bytes",
        input.event_trailing_bytes
    )
}

fn diagnostics(n: &NetStats) -> String {
    format!(
        "{} retained / {} dropped",
        n.diagnostics.len(),
        n.diagnostics_dropped
    )
}

fn checkpoints(
    out: &mut dyn Write,
    cp: &CheckpointStats,
    files: &CheckpointFileStats,
) -> io::Result<()> {
    writeln!(out, "\n=== Checkpoints ===")?;
    writeln!(out, "  Checkpoints:      {}", cp.chunks)?;
    writeln!(
        out,
        "  Checkpoint partial raw: {} rows / {} bits",
        files.partials.rows, files.partials.bits
    )?;
    writeln!(out, "  Trailing bytes:   {}", cp.trailing_bytes)?;
    writeln!(out, "  GUID entries:     {}", cp.guid_entries)?;
    writeln!(
        out,
        "  GUID paths: {} literals / {} indices / {} resolved",
        cp.literal_paths, cp.indexed_paths, cp.resolved_path_indices
    )?;
    writeln!(out, "  Group records:    {}", cp.group_records)?;
    writeln!(out, "  Exported fields:  {}", cp.exported_fields)?;
    writeln!(out, "  Frames:           {}", cp.frames)?;
    writeln!(out, "  Frame packets:    {}", cp.packets)?;
    writeln!(
        out,
        "  Checkpoint frame skips: {}",
        report::skips(&cp.frame_skips)
    )?;
    writeln!(
        out,
        "  Checkpoint frame times: {} non-finite",
        cp.non_finite_frame_times
    )?;
    writeln!(out, "  Checkpoint rows:  {}", files.fields.rows)?;
    writeln!(out, "  Checkpoint actors:{} rows", files.actors.rows)?;
    writeln!(out, "  Checkpoint GUID rows: {}", files.net_guids.rows)?;
    writeln!(out, "  Checkpoint blocks:{} rows", files.blocks.rows)?;
    writeln!(
        out,
        "  Checkpoint GUID entries: {} rows",
        files.guid_entries.rows
    )?;
    writeln!(
        out,
        "  Checkpoint export groups: {} rows",
        files.export_groups.rows
    )?;
    writeln!(
        out,
        "  Checkpoint export fields: {} rows",
        files.export_fields.rows
    )
}

fn checkpoint_net(out: &mut dyn Write, n: &NetStats) -> io::Result<()> {
    writeln!(
        out,
        "  Checkpoint net:   {} bunches / {} blocks / {} fields / {} RPCs",
        n.bunches, n.content_blocks, n.fields, n.rpcs
    )?;
    writeln!(out, "  Checkpoint partial:{}", report::partials(n))?;
    writeln!(out, "  Checkpoint causes: {}", report::causes(n))?;
    writeln!(
        out,
        "  Checkpoint loss:  {} malformed packets / {} bunch headers / {} malformed blocks / \
        {} transform / {} field / {} RPC / {} unfinished partials ({} bits) / {} skipped bits",
        n.malformed_packets,
        n.bunch_header_failures,
        n.malformed_content_blocks,
        n.transform_failures,
        n.field_stream_failures,
        report::lost_rpc(n),
        n.unfinished_partials,
        n.unfinished_partial_bits,
        n.skipped_bits
    )?;
    writeln!(
        out,
        "  Checkpoint framing fails: {}",
        n.content_block_framing_failures
    )?;
    writeln!(
        out,
        "  Checkpoint raw:   {} unresolved RPC payloads preserved whole",
        n.unresolved_rpc_payloads_preserved
    )?;
    writeln!(
        out,
        "  Checkpoint life:  {} deleted / {} opens / {} closes / {} live reopens / {} opens without spawn",
        n.deleted_blocks,
        n.actor_opens,
        n.actor_closes,
        n.channel_reopens_while_open,
        n.actor_opens_missing_spawn
    )?;
    writeln!(
        out,
        "  Checkpoint unopened: {} bunches / {} bits / {} failed reopens",
        n.bunches_on_unopened_channel, n.unopened_channel_bits, n.failed_reopens_while_open
    )?;
    writeln!(out, "  Checkpoint limits: {}", report::limits(n))?;
    writeln!(
        out,
        "  Checkpoint GUIDs: {} package maps / {} RepLayout exports / {} exported / {} required",
        n.package_map_exports,
        n.rep_layout_export_bunches,
        n.exported_guids,
        n.must_be_mapped_guids
    )?;
    writeln!(out, "  Checkpoint diag:  {}", diagnostics(n))
}

fn files(out: &mut dyn Write, dest: &Path, saved: bool, dropped: &[PathBuf]) -> io::Result<()> {
    let size = |name| {
        fs::metadata(dest.join(name)).map_or_else(|_| "?".to_string(), |m| m.len().to_string())
    };
    writeln!(out)?;
    for name in MAIN_TABLES {
        writeln!(out, "  {:<18}{} bytes", format!("{name}:"), size(name))?;
    }
    if saved {
        for name in CHECKPOINT_TABLES {
            writeln!(out, "  {name}: {} bytes", size(name))?;
        }
    }
    writeln!(
        out,
        "  manifest.json:    {}",
        safe(&dest.join(MANIFEST).to_string_lossy())
    )?;
    if !dropped.is_empty() {
        let paths = dropped
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        writeln!(
            out,
            "  DROPPED TABLE:    {} from a previous export to this destination are being dropped: \
            this run has no --checkpoints, and publishing replaces the whole destination directory rather than \
            merging into it",
            safe(&paths)
        )?;
    }
    Ok(())
}

fn overlay(out: &mut dyn Write, stats: &DecodeStats) -> io::Result<()> {
    let o = &stats.overlay;
    let total = o.decoded_ok + o.decoded_err + o.raw_or_skip + o.not_in_table + o.no_field_name;
    writeln!(out, "\n=== Type overlay ===")?;
    for (label, value) in [
        ("Decoded OK:", o.decoded_ok),
        ("Decode errors:", o.decoded_err),
        ("Raw/Skip:", o.raw_or_skip),
        ("Not in table:", o.not_in_table),
        ("No field name:", o.no_field_name),
        ("Rows offered:", total),
    ] {
        writeln!(out, "  {label:<18}{value}")?;
    }
    let share = if total == 0 {
        "?".into()
    } else {
        format!("{:.1}%", o.decoded_ok as f64 / total as f64 * 100.0)
    };
    writeln!(
        out,
        "  Typed:            {share} (properties + RPC parameters)"
    )?;
    writeln!(
        out,
        "  Handle conflicts: {} refused",
        o.handle_conflicts_refused
    )?;
    writeln!(out, "  Effect blobs:     {}", stats.effect_blobs_decoded)
}

fn errors(out: &mut dyn Write, errors: &OverlayErrorReport) -> io::Result<()> {
    if errors.total_errors() == 0 {
        return Ok(());
    }
    writeln!(
        out,
        "\n=== Decode error report ({} distinct buckets, {} total) ===",
        errors.bucket_count(),
        errors.total_errors()
    )?;
    writeln!(
        out,
        "  {:>7}  {:<12}  {:>5}  {:<20}  {:<30}  group_path",
        "count", "kind", "bits", "type", "field_name"
    )?;
    for row in errors.top_n(15) {
        let chars = row.group_path.chars().count();
        let group = if chars > 60 {
            format!(
                "...{}",
                row.group_path.chars().skip(chars - 57).collect::<String>()
            )
        } else {
            row.group_path
        };
        writeln!(
            out,
            "  {:>7}  {:<12}  {:>5}  {:<20}  {:<30}  {}",
            row.count,
            row.error_kind,
            row.bit_count,
            safe(&row.declared_type),
            safe(&row.field_name),
            safe(&group)
        )?;
    }
    writeln!(
        out,
        "  {:>7}  errors past the {MAX_OVERLAY_ERROR_BUCKETS}-bucket cap, not attributed to a field",
        errors.overflow_errors()
    )
}
