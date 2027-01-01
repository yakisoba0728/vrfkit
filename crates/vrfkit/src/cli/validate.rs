#![forbid(unsafe_code)]

use super::{CommandError, Mode, open_report};
use crate::{NetStats, ReadOptions, ValidationSummary, ValidationVerdict, command::safe, report};
use std::io::{self, Write};
use std::time::Instant;
use vrf_net::stats::{DiagnosticEvent, SkipReason};

// JSON is a public, deterministic report. Never include elapsed time, paths,
// replay metadata, or raw diagnostics. Score only classified content blocks,
// exactly as in the text report. Other framing failures can still fail a file.
#[inline(never)]
pub(super) fn json(file: &str, out: &mut dyn Write) -> Result<u8, CommandError> {
    let input = crate::command::open(std::path::Path::new(file))?;
    let summary = input.validate(ReadOptions::default())?;
    let verdict = summary.block_verdict();
    let label = match verdict {
        ValidationVerdict::Passed => "passed",
        ValidationVerdict::ValidationFailed => "failed",
        ValidationVerdict::NoContentBlocks => "no_content_blocks",
    };
    let net = &summary.network;
    let total = net.classified_content_blocks();
    let lost = net.lost_content_blocks();
    writeln!(
        out,
        concat!(
            r#"{{"schema_version":1,"verdict":"{}","passed":{},"exit_code":{},"#,
            r#""passed_blocks":{},"total_blocks":{},"lost_content_blocks":{},"#,
            r#""content_blocks":{},"rep_layout_blocks":{},"class_net_cache_blocks":{},"#,
            r#""replay_data_chunks":{},"replay_data_trailing_bytes":{},"#,
            r#""skipped_checkpoints":{},"unknown_chunks":{},"frames":{},"packets":{},"#,
            r#""malformed_packets":{},"unfinished_partials":{},"partial_errors":{},"#,
            r#""channel_state_limit_failures":{},"partial_resource_limit_failures":{},"#,
            r#""bunch_header_failures":{},"bunches_on_unopened_channel":{},"package_map_exports":{}}}"#,
        ),
        label,
        verdict == ValidationVerdict::Passed,
        verdict.exit_code(),
        total.saturating_sub(lost),
        total,
        lost,
        net.content_blocks,
        net.rep_layout_blocks,
        net.class_net_cache_blocks,
        summary.replay_data_chunks,
        summary.replay_data_trailing_bytes,
        summary.skipped_checkpoint_chunks,
        summary.unknown_chunks,
        summary.frames,
        net.packets,
        net.malformed_packets,
        net.unfinished_partials,
        net.partial_errors,
        net.channel_state_limit_failures,
        net.partial_resource_limit_failures,
        net.bunch_header_failures,
        net.bunches_on_unopened_channel,
        net.package_map_exports,
    )?;
    out.flush()?;
    Ok(verdict.exit_code())
}

#[inline(never)]
pub(super) fn run(
    file: &str,
    mode: Mode,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<u8, CommandError> {
    let start = Instant::now();
    let input = open_report(file, mode, err)?;
    let _ = writeln!(
        err,
        "validating RepLayout grammar on framed ReplayData content blocks..."
    );
    let stats = input.validate(ReadOptions::default())?;
    let elapsed = start.elapsed();
    let verdict = stats.block_verdict();
    writeln!(out, "\n=== Validation Oracle ===")?;
    if mode != Mode::Redacted {
        writeln!(
            out,
            "  Branch:               {}",
            safe(&stats.metadata.header.replay_version.branch)
        )?;
    }
    blocks(out, &stats.network)?;
    streams(out, &stats)?;
    rate(out, &stats.network)?;
    diagnostics(out, &stats, mode)?;
    let label = match verdict {
        ValidationVerdict::Passed => "PASS - ReplayData block validation passed (exit 0)",
        ValidationVerdict::ValidationFailed => "FAIL - ReplayData validation found loss (exit 1)",
        ValidationVerdict::NoContentBlocks => "CANNOT VALIDATE - no content blocks found (exit 2)",
    };
    writeln!(out, "\n  Elapsed: {elapsed:.2?}\n  VERDICT: {label}")?;
    Ok(verdict.exit_code())
}

fn blocks(out: &mut dyn Write, n: &NetStats) -> io::Result<()> {
    writeln!(out, "  Total content blocks: {}", n.content_blocks)?;
    for (key, value) in [
        ("RepLayout:", n.rep_layout_blocks),
        ("ClassNetCache:", n.class_net_cache_blocks),
        ("Deleted:", n.deleted_blocks),
        ("Malformed packets:", n.malformed_packets),
    ] {
        writeln!(out, "    {key:<20}{value}")?;
    }
    writeln!(out, "    Partial bunches:    {}", report::partials(n))?;
    writeln!(out, "    Partial causes:     {}", report::causes(n))?;
    writeln!(out, "    Bunch header failed:{}", n.bunch_header_failures)?;
    writeln!(
        out,
        "    Failed reopens:     {}",
        n.failed_reopens_while_open
    )?;
    writeln!(
        out,
        "    Unopened channel:   {} bunches / {} bits",
        n.bunches_on_unopened_channel, n.unopened_channel_bits
    )?;
    writeln!(
        out,
        "    Package map exports: {} ({} with RepLayout export)",
        n.package_map_exports, n.rep_layout_export_bunches
    )?;
    writeln!(
        out,
        "    Malformed framing:  {}",
        n.malformed_content_blocks
    )?;
    writeln!(
        out,
        "    Content framing fails: {}",
        n.content_block_framing_failures
    )?;
    writeln!(out, "    Transform failed:   {}", n.transform_failures)?;
    writeln!(out, "    Field stream failed:{}", n.field_stream_failures)?;
    writeln!(out, "    RPC payload lost:   {}", report::lost_rpc(n))?;
    writeln!(
        out,
        "    RPC unresolved/raw:{}",
        n.unresolved_rpc_payloads_preserved
    )
}

fn streams(out: &mut dyn Write, data: &ValidationSummary) -> io::Result<()> {
    let n = &data.network;
    writeln!(out, "  Fields emitted:       {}", n.fields)?;
    writeln!(out, "  RPCs emitted:         {}", n.rpcs)?;
    writeln!(out, "  Skipped bits:         {}", n.skipped_bits)?;
    writeln!(
        out,
        "  Unfinished partials:  {} ({} bits)",
        n.unfinished_partials, n.unfinished_partial_bits
    )?;
    writeln!(out, "  State resource limits: {}", report::limits(n))?;
    writeln!(
        out,
        "  ReplayData unread:    {} bytes",
        data.replay_data_trailing_bytes
    )?;
    writeln!(out, "  ReplayData frames:    {}", data.frames)?;
    writeln!(out, "  Unknown chunks:       {}", data.unknown_chunks)?;
    writeln!(
        out,
        "  Frame skips:          {}",
        report::skips(&data.frame_skips)
    )?;
    writeln!(
        out,
        "  Frame times:          {} non-finite",
        data.non_finite_frame_times
    )?;
    for (key, value) in [
        ("Packets:", n.packets),
        ("Bunches:", n.bunches),
        ("Actor opens:", n.actor_opens),
        ("Actor closes:", n.actor_closes),
    ] {
        writeln!(out, "  {key:<22}{value}")?;
    }
    if data.skipped_checkpoint_chunks > 0 {
        writeln!(
            out,
            "  NOT COVERED:          {} Checkpoint chunk(s) were NOT walked - \
            this verdict covers the ReplayData stream only (use `export --checkpoints` to decode them)",
            data.skipped_checkpoint_chunks
        )?;
    }
    if n.partial_errors > 0 {
        let noun = if n.partial_errors == 1 {
            "rejection was"
        } else {
            "rejections were"
        };
        writeln!(
            out,
            "  NOT COVERED:          {} partial reassembly {noun} discarded before \
            content-block framing - excluded from the block score and verdict",
            n.partial_errors
        )?;
    }
    Ok(())
}

fn rate(out: &mut dyn Write, net: &NetStats) -> io::Result<()> {
    let total = net.classified_content_blocks();
    writeln!(out)?;
    if total == 0 {
        return writeln!(out, "  No content blocks found - cannot validate.");
    }
    let failed = net.lost_content_blocks().min(total);
    let pct = (1.0 - failed as f64 / total as f64) * 100.0;
    writeln!(
        out,
        "  ORACLE PASS RATE:     {pct:.6}% ({} / {total} blocks passed)",
        total - failed
    )
}

fn diagnostics(out: &mut dyn Write, data: &ValidationSummary, mode: Mode) -> io::Result<()> {
    let events = &data.network.diagnostics;
    if mode == Mode::Redacted {
        return breakdown(out, events);
    }
    writeln!(
        out,
        "\n=== Stream failures ({} shown) ===",
        data.stream_failures.len()
    )?;
    for line in &data.stream_failures {
        writeln!(out, "  {}", safe(line))?;
    }
    let shown = events.len();
    let dropped = data.network.diagnostics_dropped;
    let total = shown as u128 + u128::from(dropped);
    write!(out, "\n=== Diagnostic Events ({total} total")?;
    if dropped != 0 {
        write!(out, ", {shown} shown, {dropped} dropped at the cap")?;
    }
    writeln!(out, ") ===")?;
    breakdown(out, events)?;
    if mode == Mode::Detailed {
        writeln!(out)?;
        for (index, entry) in events.iter().enumerate() {
            dump(out, index, entry)?;
        }
    } else if !events.is_empty() {
        writeln!(out, "\n  (use --diagnostics to see full event dumps)")?;
    }
    Ok(())
}

fn breakdown(out: &mut dyn Write, events: &[DiagnosticEvent]) -> io::Result<()> {
    let mut totals = [
        ("ContentBitsOverrun:", 0usize, 0u128),
        ("HeaderReadError:", 0, 0),
        ("ContentBitsReadError:", 0, 0),
        ("ParseFailure:", 0, 0),
        ("Unclassified:", 0, 0),
    ];
    for event in events {
        let row = match event.reason {
            SkipReason::ContentBitsOverrun { .. } => 0,
            SkipReason::HeaderReadError => 1,
            SkipReason::ContentBitsReadError => 2,
            SkipReason::ParseFailure => 3,
            _ => 4,
        };
        totals[row].1 += 1;
        totals[row].2 += u128::from(event.bits_skipped);
    }
    writeln!(out, "  Skip breakdown:")?;
    for (name, count, bits) in totals {
        writeln!(out, "    {name:<22}{count} events, {bits} bits")?;
    }
    Ok(())
}

fn dump(out: &mut dyn Write, index: usize, e: &DiagnosticEvent) -> io::Result<()> {
    writeln!(out, "  +-- Diagnostic #{index} --")?;
    writeln!(out, "  | Reason:              {:?}", e.reason)?;
    writeln!(out, "  | packet_id:           {}", e.packet_id)?;
    writeln!(out, "  | bunch_in_packet:     {}", e.bunch_index_in_packet)?;
    writeln!(out, "  | global_bunch_index:  {}", e.global_bunch_index)?;
    writeln!(out, "  | channel_bunch_index: {}", e.channel_bunch_index)?;
    writeln!(out, "  | channel_index:       {}", e.channel_index)?;
    writeln!(out, "  | actor_net_guid:      {}", e.actor_net_guid)?;
    if let Some(name) = &e.actor_path {
        writeln!(out, "  | actor_path:          {}", safe(name))?;
    }
    writeln!(out, "  | archetype_net_guid:  {}", e.archetype_net_guid)?;
    if let Some(name) = &e.class_path {
        writeln!(out, "  | archetype_path:      {}", safe(name))?;
    }
    let f = &e.bunch_flags;
    writeln!(out, "  | bunch_flags:")?;
    writeln!(
        out,
        "  |   open={} close={} reliable={} partial={} partial_init={} partial_final={} \
            pkg_map={} must_mapped={} dormant={}",
        f.b_open,
        f.b_close,
        f.b_reliable,
        f.b_partial,
        f.b_partial_initial,
        f.b_partial_final,
        f.b_has_package_map_exports,
        f.b_has_must_be_mapped_guids,
        f.b_dormant
    )?;
    writeln!(out, "  | payload_bit_count:   {}", e.payload_bit_count)?;
    writeln!(out, "  | consumed_bits:       {}", e.consumed_bits)?;
    writeln!(out, "  | remaining_bits:      {}", e.remaining_bits)?;
    if let Some(h) = &e.content_block_header {
        writeln!(out, "  | content_block_header:")?;
        writeln!(
            out,
            "  |   has_rep_layout={} is_actor={} object_net_guid={} is_stably_named={} \
            is_deleted={} class_net_guid={} outer_net_guid={} delete_flags={}",
            h.has_rep_layout,
            h.is_actor,
            h.object_net_guid,
            h.is_stably_named,
            h.is_deleted,
            h.class_net_guid,
            h.outer_net_guid,
            h.delete_flags
        )?;
    }
    if let Some(bits) = e.content_bits {
        writeln!(out, "  | content_bits:        {bits}")?;
    }
    writeln!(out, "  | block_in_bunch:      {}", e.block_index_in_bunch)?;
    writeln!(out, "  | bits_skipped:        {}", e.bits_skipped)?;
    writeln!(out, "  +--------------------")
}
