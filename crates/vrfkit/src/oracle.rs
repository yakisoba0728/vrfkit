//! ReplayData block validation. Checkpoints are counted and skipped.
//! A RepLayout prefix may end before a separate ClassNetCache tail.
//!
//! ```text
//! checksum_bit : 1 bit
//! loop:
//!   handle = IntPacked   (0 -> end)
//!   payload_bits = IntPacked
//!   consume payload_bits
//! property prefix + decoded or preserved tail == declared bit_count
//! ```
//!
//! Only blocks that reached framing contribute to this grammar check.
//! A preserved unresolved payload counts separately from a lost block.

use std::io::{self, Write};
use std::path::Path;
use std::time::Instant;

use vrf_net::stats::{DiagnosticEvent, NetStats, SkipReason};

use crate::cli::ReportMode;
use crate::error::CliError;
use crate::pass::{Chunk, Pass, Replay};
use crate::reader_input::FileInput;
use crate::report;
use crate::terminal::{safe, status};

/// Result of the ReplayData validation pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Verdict {
    /// Content blocks were found and every one of them framed.
    Passed,
    /// At least one failure covered by ReplayData block validation.
    ValidationFailed,
    /// No classified RepLayout or ClassNetCache blocks.
    NoContentBlocks,
}

impl Verdict {
    /// An empty population takes precedence over the failure count.
    #[must_use]
    pub fn decide(total_with_content: u64, validation_failures: u64) -> Self {
        if total_with_content == 0 {
            Self::NoContentBlocks
        } else if validation_failures > 0 {
            Self::ValidationFailed
        } else {
            Self::Passed
        }
    }

    #[must_use]
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Passed => 0,
            Self::ValidationFailed => 1,
            Self::NoContentBlocks => 2,
        }
    }
}

/// Rejected partials before framing are outside the verdict. Unfinished
/// chains at EOF and unread content after package-map exports count as loss.
/// Use the same block-loss total as the manifest.
pub(crate) fn verdict_from_stats(stats: &NetStats, replay_data_trailing_bytes: u64) -> Verdict {
    let failed = [
        stats.malformed_packets,
        stats.unfinished_partials,
        stats.channel_state_limit_failures,
        stats.partial_resource_limit_failures,
        stats.bunch_header_failures,
        stats.bunches_on_unopened_channel,
        stats.package_map_exports,
        stats.lost_content_blocks(),
        replay_data_trailing_bytes,
    ]
    .into_iter()
    .any(|count| count != 0);
    Verdict::decide(stats.classified_content_blocks(), u64::from(failed))
}

/// Print the verdict and optionally the retained diagnostics.
pub fn run(path: &str, mode: ReportMode) -> Result<Verdict, CliError> {
    let start = Instant::now();

    status!("reading {}...", safe(mode.label(path)));
    let (preamble, input) = FileInput::open(Path::new(path))?;
    let replay = Replay::new(&preamble);
    let branch = (mode != ReportMode::Redacted).then_some(replay.branch);
    if let Some(branch) = branch {
        status!("branch: {}", safe(branch));
    }
    status!("validating RepLayout grammar on framed ReplayData content blocks...");

    let walk = walk_replay_data(input, &replay)?;
    let elapsed = start.elapsed();
    let stats = walk.pass.reader.stats();

    let out = &mut io::stdout().lock();
    print_block_counts(out, branch, stats)?;
    print_stream_counts(out, &walk, stats)?;
    writeln!(out)?;
    let verdict = verdict_from_stats(stats, walk.trailing_bytes);
    print_pass_rate(out, stats)?;
    if mode == ReportMode::Redacted {
        print_skip_breakdown(out, &stats.diagnostics)?;
    } else {
        print_failures(
            out,
            walk.pass.channels.stream_failures(),
            stats,
            mode == ReportMode::Detailed,
        )?;
    }

    writeln!(out)?;
    writeln!(out, "  Elapsed: {:.2?}", elapsed)?;
    writeln!(out, "  VERDICT: {}", verdict_line(verdict))?;

    Ok(verdict)
}

/// The finished ReplayData walk, and what it passed over.
struct Walk<'a> {
    pass: Pass<'a>,
    checkpoint_chunks: u64,
    /// Decompressed ReplayData bytes no reader consumed.
    trailing_bytes: u64,
    unknown_chunks: u64,
}

/// Walk every ReplayData chunk, counting only, then close the stream.
fn walk_replay_data<'a>(input: FileInput, replay: &Replay<'a>) -> Result<Walk<'a>, CliError> {
    let mut pass = Pass::new(replay)?;
    let mut checkpoint_chunks: u64 = 0;
    let mut trailing_bytes = 0u64;
    let unknown_chunks = input.for_each_chunk(replay, &mut |chunk| {
        match chunk {
            Chunk::Checkpoint(_) => checkpoint_chunks += 1,
            Chunk::ReplayData(frames, unread) => {
                trailing_bytes += unread as u64;
                pass.validate(frames)?;
            }
            Chunk::Event(_) => {}
        }
        Ok(())
    })?;
    pass.reader.finish();
    Ok(Walk {
        pass,
        checkpoint_chunks,
        trailing_bytes,
        unknown_chunks,
    })
}

fn print_block_counts(
    out: &mut dyn Write,
    branch: Option<&str>,
    stats: &NetStats,
) -> io::Result<()> {
    writeln!(out)?;
    writeln!(out, "=== Validation Oracle ===")?;
    if let Some(branch) = branch {
        writeln!(out, "  Branch:               {}", safe(branch))?;
    }
    writeln!(out, "  Total content blocks: {}", stats.content_blocks)?;
    writeln!(out, "    RepLayout:          {}", stats.rep_layout_blocks)?;
    writeln!(
        out,
        "    ClassNetCache:      {}",
        stats.class_net_cache_blocks
    )?;
    writeln!(out, "    Deleted:            {}", stats.deleted_blocks)?;
    writeln!(out, "    Malformed packets:  {}", stats.malformed_packets)?;
    writeln!(
        out,
        "    Partial bunches:    {}",
        report::partial_bunches(stats)
    )?;
    writeln!(
        out,
        "    Partial causes:     {}",
        report::partial_causes(stats)
    )?;
    writeln!(
        out,
        "    Bunch header failed:{}",
        stats.bunch_header_failures
    )?;
    writeln!(
        out,
        "    Failed reopens:     {}",
        stats.failed_reopens_while_open
    )?;
    writeln!(
        out,
        "    Unopened channel:   {} bunches / {} bits",
        stats.bunches_on_unopened_channel, stats.unopened_channel_bits
    )?;
    writeln!(
        out,
        "    Package map exports: {} ({} with RepLayout export)",
        stats.package_map_exports, stats.rep_layout_export_bunches
    )?;
    writeln!(
        out,
        "    Malformed framing:  {}",
        stats.malformed_content_blocks
    )?;
    writeln!(
        out,
        "    Content framing fails: {}",
        stats.content_block_framing_failures
    )?;
    writeln!(out, "    Transform failed:   {}", stats.transform_failures)?;
    writeln!(
        out,
        "    Field stream failed:{}",
        stats.field_stream_failures
    )?;
    writeln!(
        out,
        "    RPC payload lost:   {}",
        report::count_or_unknown(stats.rpc_payloads_lost())
    )?;
    writeln!(
        out,
        "    RPC unresolved/raw:{}",
        stats.unresolved_rpc_payloads_preserved
    )?;
    Ok(())
}

fn print_stream_counts(out: &mut dyn Write, walk: &Walk<'_>, stats: &NetStats) -> io::Result<()> {
    writeln!(out, "  Fields emitted:       {}", stats.fields)?;
    writeln!(out, "  RPCs emitted:         {}", stats.rpcs)?;
    writeln!(out, "  Skipped bits:         {}", stats.skipped_bits)?;
    writeln!(
        out,
        "  Unfinished partials:  {} ({} bits)",
        stats.unfinished_partials, stats.unfinished_partial_bits
    )?;
    writeln!(
        out,
        "  State resource limits: {} channel / {} partial reassembly",
        stats.channel_state_limit_failures, stats.partial_resource_limit_failures
    )?;
    writeln!(out, "  ReplayData unread:    {} bytes", walk.trailing_bytes)?;
    writeln!(out, "  ReplayData frames:    {}", walk.pass.frames)?;
    writeln!(out, "  Unknown chunks:       {}", walk.unknown_chunks)?;
    writeln!(
        out,
        "  Frame skips:          {}",
        report::frame_skips(&walk.pass.frame_skips)
    )?;
    writeln!(
        out,
        "  Frame times:          {} non-finite",
        walk.pass.non_finite_frame_times
    )?;
    writeln!(out, "  Packets:              {}", stats.packets)?;
    writeln!(out, "  Bunches:              {}", stats.bunches)?;
    writeln!(out, "  Actor opens:          {}", stats.actor_opens)?;
    writeln!(out, "  Actor closes:         {}", stats.actor_closes)?;
    if let Some(note) = checkpoint_scope_note(walk.checkpoint_chunks) {
        writeln!(out, "  NOT COVERED:          {note}")?;
    }
    if let Some(note) = partial_reassembly_scope_note(stats.partial_errors) {
        writeln!(out, "  NOT COVERED:          {note}")?;
    }
    Ok(())
}

/// The rate over classified blocks (RepLayout + ClassNetCache).
fn print_pass_rate(out: &mut dyn Write, stats: &NetStats) -> io::Result<()> {
    let total_with_content = stats.classified_content_blocks();
    if total_with_content == 0 {
        writeln!(out, "  No content blocks found - cannot validate.")?;
    } else {
        writeln!(
            out,
            "{}",
            pass_rate_line(total_with_content, stats.lost_content_blocks())
        )?;
    }
    Ok(())
}

/// Keep both headings visible even when no diagnostic was retained.
fn print_failures(
    out: &mut dyn Write,
    stream_failures: &[String],
    stats: &NetStats,
    diagnostics: bool,
) -> io::Result<()> {
    writeln!(out)?;
    writeln!(
        out,
        "=== Stream failures ({} shown) ===",
        stream_failures.len()
    )?;
    for line in stream_failures {
        writeln!(out, "  {}", safe(line))?;
    }

    writeln!(out)?;
    // Capped (uncapped, ~100 MB on a wrong transform), so past the cap
    // `len()` alone under-reports.
    if stats.diagnostics_dropped == 0 {
        writeln!(
            out,
            "=== Diagnostic Events ({} total) ===",
            stats.diagnostics.len()
        )?;
    } else {
        let shown = stats.diagnostics.len();
        let dropped = stats.diagnostics_dropped;
        let total = diagnostic_total(shown, dropped);
        writeln!(
            out,
            "=== Diagnostic Events ({total} total, {shown} shown, {dropped} dropped at the cap) ==="
        )?;
    }

    print_skip_breakdown(out, &stats.diagnostics)?;

    if diagnostics {
        writeln!(out)?;
        for (i, event) in stats.diagnostics.iter().enumerate() {
            print_diagnostic_event(out, i, event)?;
        }
    } else if !stats.diagnostics.is_empty() {
        writeln!(out)?;
        writeln!(out, "  (use --diagnostics to see full event dumps)")?;
    }
    Ok(())
}

/// Checkpoint validation belongs to the separate checkpoint pass.
fn checkpoint_scope_note(checkpoint_chunks: u64) -> Option<String> {
    (checkpoint_chunks > 0).then(|| {
        format!(
            "{checkpoint_chunks} Checkpoint chunk(s) were NOT walked - this verdict covers the ReplayData stream only (use `export --checkpoints` to decode them)"
        )
    })
}

fn partial_reassembly_scope_note(partial_errors: u64) -> Option<String> {
    (partial_errors > 0).then(|| {
        let rejection = if partial_errors == 1 {
            "rejection was"
        } else {
            "rejections were"
        };
        format!(
            "{partial_errors} partial reassembly {rejection} discarded before content-block framing - excluded from the block score and verdict"
        )
    })
}

/// Unclassified losses can exceed the denominator. Clamp at zero and
/// preserve the report's floating-point order of operations.
fn pass_rate_line(total_with_content: u64, failed: u64) -> String {
    let passed = total_with_content.saturating_sub(failed);
    let pass_rate = 1.0 - (failed.min(total_with_content) as f64 / total_with_content as f64);
    format!(
        "  ORACLE PASS RATE:     {:.6}% ({} / {} blocks passed)",
        pass_rate * 100.0,
        passed,
        total_with_content
    )
}

fn verdict_line(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Passed => "PASS - ReplayData block validation passed (exit 0)",
        Verdict::ValidationFailed => "FAIL - ReplayData validation found loss (exit 1)",
        Verdict::NoContentBlocks => "CANNOT VALIDATE - no content blocks found (exit 2)",
    }
}

// Only the retained prefix has to fit in memory. Keep the full counter
// even on 32-bit hosts and allow for the carry from adding the prefix.
fn diagnostic_total(shown: usize, dropped: u64) -> u128 {
    shown as u128 + u128::from(dropped)
}

/// Tally retained skip events, grouping future variants under Unclassified.
fn print_skip_breakdown(out: &mut dyn Write, events: &[DiagnosticEvent]) -> io::Result<()> {
    let mut tally = [(0usize, 0u128); 5];
    for ev in events {
        let row = &mut tally[skip_reason_row(&ev.reason)];
        row.0 += 1;
        row.1 += u128::from(ev.bits_skipped);
    }
    writeln!(out, "  Skip breakdown:")?;
    let labels = [
        "ContentBitsOverrun:",
        "HeaderReadError:",
        "ContentBitsReadError:",
        "ParseFailure:",
        "Unclassified:",
    ];
    for (label, (count, bits)) in labels.into_iter().zip(tally) {
        writeln!(out, "    {label:<22}{count} events, {bits} bits")?;
    }
    Ok(())
}

fn skip_reason_row(reason: &SkipReason) -> usize {
    match reason {
        SkipReason::ContentBitsOverrun { .. } => 0,
        SkipReason::HeaderReadError => 1,
        SkipReason::ContentBitsReadError => 2,
        SkipReason::ParseFailure => 3,
        _ => 4,
    }
}

fn print_diagnostic_event(
    out: &mut dyn Write,
    index: usize,
    ev: &DiagnosticEvent,
) -> io::Result<()> {
    writeln!(out, "  +-- Diagnostic #{index} --")?;
    writeln!(out, "  | Reason:              {:?}", ev.reason)?;
    writeln!(out, "  | packet_id:           {}", ev.packet_id)?;
    writeln!(out, "  | bunch_in_packet:     {}", ev.bunch_index_in_packet)?;
    writeln!(out, "  | global_bunch_index:  {}", ev.global_bunch_index)?;
    writeln!(out, "  | channel_bunch_index: {}", ev.channel_bunch_index)?;
    writeln!(out, "  | channel_index:       {}", ev.channel_index)?;
    writeln!(out, "  | actor_net_guid:      {}", ev.actor_net_guid)?;
    if let Some(ref path) = ev.actor_path {
        writeln!(out, "  | actor_path:          {}", safe(path))?;
    }
    writeln!(out, "  | archetype_net_guid:  {}", ev.archetype_net_guid)?;
    if let Some(ref path) = ev.class_path {
        writeln!(out, "  | archetype_path:      {}", safe(path))?;
    }
    writeln!(out, "  | bunch_flags:")?;
    let f = &ev.bunch_flags;
    writeln!(
        out,
        "  |   open={} close={} reliable={} partial={} partial_init={} partial_final={} pkg_map={} must_mapped={} dormant={}",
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
    writeln!(out, "  | payload_bit_count:   {}", ev.payload_bit_count)?;
    writeln!(out, "  | consumed_bits:       {}", ev.consumed_bits)?;
    writeln!(out, "  | remaining_bits:      {}", ev.remaining_bits)?;
    if let Some(ref hdr) = ev.content_block_header {
        writeln!(out, "  | content_block_header:")?;
        writeln!(
            out,
            "  |   has_rep_layout={} is_actor={} object_net_guid={} is_stably_named={} is_deleted={} class_net_guid={} outer_net_guid={} delete_flags={}",
            hdr.has_rep_layout,
            hdr.is_actor,
            hdr.object_net_guid,
            hdr.is_stably_named,
            hdr.is_deleted,
            hdr.class_net_guid,
            hdr.outer_net_guid,
            hdr.delete_flags
        )?;
    }
    if let Some(bits) = ev.content_bits {
        writeln!(out, "  | content_bits:        {bits}")?;
    }
    writeln!(out, "  | block_in_bunch:      {}", ev.block_index_in_bunch)?;
    writeln!(out, "  | bits_skipped:        {}", ev.bits_skipped)?;
    writeln!(out, "  +--------------------")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        Verdict, checkpoint_scope_note, partial_reassembly_scope_note, pass_rate_line,
        skip_reason_row, verdict_from_stats,
    };
    use vrf_net::stats::{NetStats, SkipReason};

    #[test]
    fn capped_diagnostics_keep_the_full_count() {
        assert_eq!(super::diagnostic_total(1, u64::from(u32::MAX)), 1 << 32);
        assert_eq!(super::diagnostic_total(1, u64::MAX), 1 << 64);
    }

    #[test]
    fn every_known_skip_reason_has_its_own_row() {
        let rows: Vec<usize> = [
            SkipReason::ContentBitsOverrun {
                declared_content_bits: 9,
                available_bits: 8,
            },
            SkipReason::HeaderReadError,
            SkipReason::ContentBitsReadError,
            SkipReason::ParseFailure,
        ]
        .iter()
        .map(skip_reason_row)
        .collect();
        assert_eq!(rows, [0, 1, 2, 3]);
    }

    #[test]
    fn skipped_checkpoint_chunks_are_named_rather_than_implied() {
        assert_eq!(
            checkpoint_scope_note(0),
            None,
            "a replay with no checkpoints has no gap to declare"
        );
        let note = checkpoint_scope_note(37).expect("37 skipped chunks must be reported");
        assert!(note.contains("37"), "the note must carry the count: {note}");
    }

    #[test]
    fn partial_reassembly_rejections_are_named_as_unscored_input() {
        assert_eq!(partial_reassembly_scope_note(0), None);
        let note = partial_reassembly_scope_note(125_037)
            .expect("a non-zero rejected population must be disclosed");
        assert!(
            note.contains("125037"),
            "the note must carry the count: {note}"
        );
        assert!(
            note.contains("before content-block framing"),
            "the note must identify the scope boundary: {note}"
        );
        assert!(
            note.contains("excluded from the block score and verdict"),
            "the note must state the scoring consequence: {note}"
        );
    }

    #[test]
    fn the_pass_rate_saturates_like_the_passed_count() {
        assert_eq!(
            pass_rate_line(2, 3),
            "  ORACLE PASS RATE:     0.000000% (0 / 2 blocks passed)"
        );
        assert_eq!(
            pass_rate_line(4, 1),
            "  ORACLE PASS RATE:     75.000000% (3 / 4 blocks passed)"
        );
        assert_eq!(
            pass_rate_line(4, 0),
            "  ORACLE PASS RATE:     100.000000% (4 / 4 blocks passed)"
        );
    }

    #[test]
    fn the_verdict_separates_clean_from_failed_from_unvalidatable() {
        assert_eq!(Verdict::decide(1_000, 0), Verdict::Passed);
        assert_eq!(Verdict::decide(1_000, 1), Verdict::ValidationFailed);
        assert_eq!(Verdict::decide(0, 0), Verdict::NoContentBlocks);
    }

    #[test]
    fn every_unfinished_or_payload_failure_prevents_a_pass() {
        let failures: [fn(&mut NetStats); 11] = [
            |s| s.malformed_packets = 1,
            |s| s.bunch_header_failures = 1,
            |s| s.transform_failures = 1,
            |s| s.field_stream_failures = 1,
            |s| (s.class_net_cache_blocks, s.rpc_stream_failures) = (1, 1),
            |s| s.unfinished_partials = 1,
            |s| s.partial_resource_limit_failures = 1,
            |s| s.channel_state_limit_failures = 1,
            |s| s.content_block_framing_failures = 1,
            |s| (s.bunches_on_unopened_channel, s.unopened_channel_bits) = (1, 10),
            |s| s.package_map_exports = 1,
        ];
        let passes: [fn(&mut NetStats); 3] = [
            |_| {},
            |s| (s.rpc_stream_failures, s.unresolved_rpc_payloads_preserved) = (1, 1),
            |s| s.partial_errors = 1,
        ];
        let clean = || {
            let mut stats = NetStats::default();
            stats.rep_layout_blocks = 1;
            stats
        };
        let verdict = |set: fn(&mut NetStats)| {
            let mut stats = clean();
            set(&mut stats);
            verdict_from_stats(&stats, 0)
        };
        for (i, set) in failures.into_iter().enumerate() {
            assert_eq!(verdict(set), Verdict::ValidationFailed, "failure {i}");
        }
        for (i, set) in passes.into_iter().enumerate() {
            assert_eq!(verdict(set), Verdict::Passed, "pass {i}");
        }
        assert_eq!(
            verdict_from_stats(&clean(), 1),
            Verdict::ValidationFailed,
            "unconsumed decompressed ReplayData bytes must fail validation"
        );
    }

    #[test]
    fn full_counters_cannot_clear_a_verdict_or_hide_the_classified_stream() {
        let mut stats = NetStats::default();
        stats.rep_layout_blocks = u64::MAX;
        stats.class_net_cache_blocks = 1;
        assert_eq!(verdict_from_stats(&stats, 0), Verdict::Passed);
        stats.malformed_packets = u64::MAX;
        assert_eq!(verdict_from_stats(&stats, 1), Verdict::ValidationFailed);
    }

    #[test]
    fn each_verdict_earns_its_own_exit_code() {
        assert_eq!(Verdict::Passed.exit_code(), 0);
        assert_eq!(Verdict::ValidationFailed.exit_code(), 1);
        assert_eq!(Verdict::NoContentBlocks.exit_code(), 2);
    }
}
