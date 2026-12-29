#![forbid(unsafe_code)]

use super::{CommandError, Mode, files::ReportFile, json::Document, open_report};
use crate::{DiagnosticSummary, NetStats, ReadOptions};
use std::fmt::Write as _;
use std::io::Write;
use vrf_base::json::{Optional, ascii};
use vrf_engine::{FailureAggregate, FailureCell, MAX_FAILURE_CELLS};

pub(super) fn run(
    file: &str,
    mode: Mode,
    json: Option<&str>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), CommandError> {
    let destination = json
        .map(|name| ReportFile::prepare(file, name))
        .transpose()?;
    let input = open_report(file, mode, err)?;
    let _ = writeln!(
        err,
        "diag: walking ReplayData and Checkpoint chunks, writing no table..."
    );
    let stats = input.diagnose(ReadOptions::default(), mode == Mode::Detailed)?;
    let document = render(file, mode, &stats);
    match destination {
        Some(report) => report.write(document.as_bytes())?,
        // The command adds a line ending to the already terminated document.
        None => writeln!(out, "{document}")?,
    }
    let _ = writeln!(
        err,
        "diag: main failures {} | checkpoint failures {}",
        receipt(&stats.main_failures, &stats.net_main),
        receipt(&stats.checkpoint.failures, &stats.checkpoint.net)
    );
    Ok(())
}

fn receipt(agg: &FailureAggregate, network: &NetStats) -> String {
    format!(
        "{} (payloads preserved {}, real loss {}, reconciled {})",
        agg.total_failures(),
        agg.preserved_unresolved(),
        agg.real_loss(),
        agg.reconciles(network),
    )
}

fn render(file: &str, mode: Mode, data: &DiagnosticSummary) -> String {
    let branch = &data.metadata.header.replay_version.branch;
    let build = branch
        .rsplit_once("release-")
        .map(|(_, label)| label)
        .filter(|label| !label.is_empty())
        .unwrap_or("unknown");
    let cp = &data.checkpoint;
    let mut doc = Document::new(16 * 1024);
    doc.add("schema_version", 4);
    doc.add("tool", ascii("vrfkit diag"));
    doc.add("file", ascii(mode.label(file)));
    doc.add("file_size", data.file_size);
    doc.add("branch", ascii(mode.label(branch)));
    doc.add("build", ascii(build));
    doc.add(
        "options",
        format_args!(
            "{{\"write_tables\": false, \"walks_checkpoints\": true, \"include_payloads\": {}}}",
            data.include_payloads
        ),
    );
    doc.object("chunks", |d| {
        d.add("replay_data", data.replay_data_chunks);
        d.add("replay_data_frames", data.replay_data_frames);
        d.add("event", data.event_chunks);
        d.add("unknown", data.unknown_chunks);
        d.add(
            "replay_data_trailing_bytes",
            data.replay_data_trailing_bytes,
        );
        d.add(
            "replay_data_external_data_blobs",
            data.frame_skips.external_data_blobs,
        );
        d.add(
            "replay_data_external_data_bytes",
            data.frame_skips.external_data_bytes,
        );
        d.add(
            "replay_data_game_specific_bytes",
            data.frame_skips.game_specific_bytes,
        );
        d.add(
            "replay_data_non_finite_frame_times",
            data.non_finite_frame_times,
        );
    });
    doc.object("net_main", |d| network(d, &data.net_main));
    doc.object("sink_main", |d| counters(d, data.sink_main.counters()));
    doc.object("checkpoint_meta", |d| {
        d.add("chunks", cp.chunks);
        d.add("frames", cp.frames);
        d.add("packets", cp.packets);
        d.add("trailing_bytes", cp.trailing_bytes);
        d.add("external_data_blobs", cp.frame_skips.external_data_blobs);
        d.add("external_data_bytes", cp.frame_skips.external_data_bytes);
        d.add("game_specific_bytes", cp.frame_skips.game_specific_bytes);
        d.add("non_finite_frame_times", cp.non_finite_frame_times);
        d.add("guid_entries", cp.guid_entries);
        d.add("group_records", cp.group_records);
        d.add("exported_fields", cp.exported_fields);
        d.add("field_rows_dropped", cp.field_rows);
        d.add("actor_rows_dropped", cp.actor_rows);
        d.add("movement_rows_dropped", cp.movement_rows);
    });
    doc.object("net_checkpoint", |d| network(d, &cp.net));
    doc.object("sink_checkpoint", |d| counters(d, cp.sink.counters()));
    doc.object("failures", |d| {
        failures(d.key("main"), &data.main_failures, &data.net_main, mode);
        failures(d.key("checkpoint"), &cp.failures, &cp.net, mode);
    });
    doc.finish()
}

fn counters(doc: &mut Document, counts: Vec<(&'static str, u64)>) {
    for (key, count) in counts {
        doc.add(key, count);
    }
}

fn network(doc: &mut Document, net: &NetStats) {
    counters(doc, net.counters());
    doc.add(
        "partial_unclassified_errors",
        net.partial_unclassified_errors(),
    );
    doc.add(
        "partial_overclassified_errors",
        net.partial_overclassified_errors(),
    );
    doc.add("content_blocks_lost", net.lost_content_blocks());
    let r = &net.framing_residuals;
    doc.add("malformed_packet_bits", r.malformed_packet_bits);
    doc.add("rep_layout_export_bits", r.rep_layout_export_bits);
    doc.add("package_map_tails", r.package_map_tails);
    doc.add("package_map_tail_bits", r.package_map_tail_bits);
}

fn totals(text: &mut String, cell: &FailureCell) {
    write!(text,
        "\"count\": {}, \"bit_count_total\": {}, \"consumed_bits_total\": {}, \"abandoned_bits_total\": {}",
        cell.count, cell.bit_count_total, cell.consumed_bits_total, cell.abandoned_bits_total,
    ).unwrap();
}

fn failures(text: &mut String, agg: &FailureAggregate, network: &NetStats, mode: Mode) {
    let payloads = mode == Mode::Detailed && agg.retains_payloads();
    write!(
        text,
        "{{\"total_failures\": {}, \"preserved_unresolved\": {}, \"real_loss\": {}, \
         \"reconciled\": {}, \"cell_limit\": {MAX_FAILURE_CELLS}, \"overflow\": {{",
        agg.total_failures(),
        agg.preserved_unresolved(),
        agg.real_loss(),
        agg.reconciles(network),
    )
    .unwrap();
    totals(text, agg.overflow());
    write!(text, "}}, \"payloads_included\": {payloads}, \"cells\": [").unwrap();
    for (i, (key, cell)) in agg.cells_sorted().into_iter().enumerate() {
        if i > 0 {
            text.push_str(", ");
        }
        write!(
            text,
            "{{\"kind\": \"{:?}\", \"cause\": \"{:?}\", \"group_path\": {}, \
             \"function_count\": {}, \"record_handle\": {}, \"consumed_bits\": {}, \
             \"payload_preserved\": {}, ",
            key.kind,
            key.cause,
            ascii(mode.label(&key.group_path)),
            key.function_count,
            Optional(key.record_handle),
            key.consumed_bits,
            key.payload_preserved,
        )
        .unwrap();
        totals(text, cell);
        text.push_str(", \"samples\": [");
        if payloads {
            samples(text, cell);
        }
        text.push_str("]}");
    }
    text.push_str("]}");
}

fn samples(text: &mut String, cell: &FailureCell) {
    for (index, sample) in cell.samples.iter().enumerate() {
        if index != 0 {
            text.push_str(", ");
        }
        write!(
            text,
            "{{\"actor_net_guid\": {}, \"bit_count\": {}, \"abandoned_bits\": {}, \
             \"record_offset\": {}, \"payload_hex\": {}, \"payload_truncated\": {}}}",
            sample.actor_net_guid,
            sample.bit_count,
            sample.abandoned_bits,
            Optional(sample.record_offset),
            ascii(&sample.payload_hex),
            sample.payload_truncated,
        )
        .unwrap();
    }
}
