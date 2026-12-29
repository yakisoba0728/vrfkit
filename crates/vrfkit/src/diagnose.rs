//! `diag` counts stream failures separately for ReplayData and checkpoints.
//! It writes an aggregate without tables or a validation verdict.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use vrf_frame::FrameSkips;
use vrf_net::stats::NetStats;
use vrf_schema::SchemaLimits;

use crate::checkpoints::{CheckpointDecode, CheckpointMode, decode_checkpoint};
use crate::cli::ReportMode;
use crate::error::{CliError, io_at};
use crate::json::{Object, Optional, ascii};
use crate::pass::{Chunk, Pass, Replay};
use crate::reader_input::FileInput;
use crate::sink::{ExportStats, FailureAggregate, MAX_FAILURE_CELLS};
use crate::terminal::{safe, status};

/// The checkpoint pass's counters and per-chunk metadata.
#[derive(Debug, Default)]
struct DiagCheckpointStats {
    chunks: u64,
    frames: u64,
    frame_skips: FrameSkips,
    non_finite_frame_times: u64,
    packets: u64,
    /// Framing residual after each archive plus archive bytes the codec never
    /// read.
    trailing_bytes: u64,
    guid_entries: u64,
    group_records: u64,
    exported_fields: u64,
    /// Field rows the snapshot produced: counted, never written (`export
    /// --checkpoints` writes them to `checkpoint_fields.parquet`).
    field_rows_dropped: u64,
    actor_rows_dropped: u64,
    movement_rows_dropped: u64,
    net: NetStats,
    sink: ExportStats,
    failures: FailureAggregate,
}

/// Everything one diag walk counted, ready to render.
struct DiagRun {
    file_size: u64,
    include_payloads: bool,
    replay_data_chunks: u64,
    replay_data_frames: u32,
    replay_data_trailing_bytes: u64,
    frame_skips: FrameSkips,
    non_finite_frame_times: u64,
    event_chunks: u64,
    unknown_chunks: u64,
    net_main: NetStats,
    sink_main: ExportStats,
    main_failures: FailureAggregate,
    checkpoint: DiagCheckpointStats,
}

/// Run the diag pass over one replay, writing the aggregate JSON to
/// `json_path` when given, to stdout otherwise.
pub fn run(path: &str, json_path: Option<&str>, mode: ReportMode) -> Result<(), CliError> {
    let destination = json_path.map(|p| json_destination(path, p)).transpose()?;
    status!("reading {}...", safe(mode.label(path)));
    let (preamble, input) = FileInput::open(Path::new(path))?;
    let replay = Replay::new(&preamble);
    let branch = replay.branch;
    if mode != ReportMode::Redacted {
        status!("branch: {}", safe(branch));
    }
    status!("diag: walking ReplayData and Checkpoint chunks, writing no table...");

    let run = walk_replay(input, &replay, mode == ReportMode::Detailed)?;
    let json = render_document(path, branch, &run, mode);
    match destination {
        Some(out) => write_json_file(out, &json)?,
        None => writeln!(std::io::stdout().lock(), "{json}")?,
    }
    print_receipt(&run);
    Ok(())
}

/// Walk ReplayData and every Checkpoint chunk, keeping the two apart.
fn walk_replay(
    input: FileInput,
    replay: &Replay<'_>,
    include_payloads: bool,
) -> Result<DiagRun, CliError> {
    let file_size = input.len();
    let mut main = Pass::new(replay)?;
    main.channels.enable_failure_aggregate(include_payloads);
    let mut replay_data_chunks: u64 = 0;
    let mut event_chunks: u64 = 0;
    let mut replay_data_trailing_bytes: u64 = 0;
    let mut sink_main = ExportStats::default();
    let mut checkpoint = DiagCheckpointStats {
        failures: FailureAggregate::new(include_payloads),
        ..DiagCheckpointStats::default()
    };

    let unknown_chunks = input.for_each_chunk_with_checkpoints(replay, true, &mut |chunk| {
        match chunk {
            // Independent of replication, with no stream-failure signal.
            Chunk::Event(_) => event_chunks += 1,
            Chunk::Checkpoint(payload) => {
                process_checkpoint_chunk(payload, replay, include_payloads, &mut checkpoint)?;
            }
            Chunk::ReplayData(frames, unread) => {
                replay_data_trailing_bytes += unread as u64;
                replay_data_chunks += 1;
                main.walk_for_stats(frames, &mut sink_main)?;
            }
        }
        Ok(())
    })?;

    main.reader.finish();
    Ok(DiagRun {
        file_size,
        include_payloads,
        replay_data_chunks,
        replay_data_frames: main.frames,
        replay_data_trailing_bytes,
        frame_skips: main.frame_skips,
        non_finite_frame_times: main.non_finite_frame_times,
        event_chunks,
        unknown_chunks,
        net_main: main.reader.into_stats(),
        sink_main,
        main_failures: main.channels.take_failure_aggregate(),
        checkpoint,
    })
}

/// The one JSON document, newline terminated. Its key order is part of the
/// output, so a new member belongs beside its group.
fn render_document(path: &str, branch: &str, run: &DiagRun, mode: ReportMode) -> String {
    let include_payloads = run.include_payloads;
    let checkpoint = &run.checkpoint;
    let mut json = String::with_capacity(1 << 16);
    let mut doc = Object::begin(&mut json, 0);
    doc.add("schema_version", 4)
        .add("tool", ascii("vrfkit diag"))
        .add("file", ascii(mode.label(path)))
        .add("file_size", run.file_size)
        .add("branch", ascii(mode.label(branch)))
        .add("build", ascii(build_label(branch)))
        .add(
            "options",
            format_args!(
                "{{\"write_tables\": false, \"walks_checkpoints\": true, \
                 \"include_payloads\": {include_payloads}}}"
            ),
        );
    for (name, members) in [
        ("chunks", chunk_members(run)),
        ("net_main", net_members(&run.net_main)),
        ("sink_main", run.sink_main.counters()),
        ("checkpoint_meta", checkpoint_members(checkpoint)),
        ("net_checkpoint", net_members(&checkpoint.net)),
        ("sink_checkpoint", checkpoint.sink.counters()),
    ] {
        doc.object(name, |object| {
            for (key, value) in members {
                object.add(key, value);
            }
        });
    }
    doc.object("failures", |failures| {
        push_failure_aggregate(
            failures.key("main"),
            &run.main_failures,
            &run.net_main,
            mode,
        );
        push_failure_aggregate(
            failures.key("checkpoint"),
            &checkpoint.failures,
            &checkpoint.net,
            mode,
        );
    });
    doc.finish();
    json.push('\n');
    json
}

/// The `chunks` object: the chunk counts and what ReplayData's frames skipped.
fn chunk_members(run: &DiagRun) -> Vec<(&'static str, u64)> {
    let skips = &run.frame_skips;
    vec![
        ("replay_data", run.replay_data_chunks),
        ("replay_data_frames", u64::from(run.replay_data_frames)),
        ("event", run.event_chunks),
        ("unknown", run.unknown_chunks),
        ("replay_data_trailing_bytes", run.replay_data_trailing_bytes),
        ("replay_data_external_data_blobs", skips.external_data_blobs),
        ("replay_data_external_data_bytes", skips.external_data_bytes),
        ("replay_data_game_specific_bytes", skips.game_specific_bytes),
        (
            "replay_data_non_finite_frame_times",
            run.non_finite_frame_times,
        ),
    ]
}

/// The `checkpoint_meta` object.
fn checkpoint_members(cp: &DiagCheckpointStats) -> Vec<(&'static str, u64)> {
    let skips = &cp.frame_skips;
    vec![
        ("chunks", cp.chunks),
        ("frames", cp.frames),
        ("packets", cp.packets),
        ("trailing_bytes", cp.trailing_bytes),
        ("external_data_blobs", skips.external_data_blobs),
        ("external_data_bytes", skips.external_data_bytes),
        ("game_specific_bytes", skips.game_specific_bytes),
        ("non_finite_frame_times", cp.non_finite_frame_times),
        ("guid_entries", cp.guid_entries),
        ("group_records", cp.group_records),
        ("exported_fields", cp.exported_fields),
        ("field_rows_dropped", cp.field_rows_dropped),
        ("actor_rows_dropped", cp.actor_rows_dropped),
        ("movement_rows_dropped", cp.movement_rows_dropped),
    ]
}

/// A one-line stderr receipt wherever the JSON went, so a caller sees the
/// reconciliation without parsing JSON.
fn print_receipt(run: &DiagRun) {
    let (main, cp) = (&run.main_failures, &run.checkpoint.failures);
    status!(
        "diag: main failures {} (payloads preserved {}, real loss {}, reconciled {}) | \
         checkpoint failures {} (payloads preserved {}, real loss {}, reconciled {})",
        main.total_failures(),
        main.preserved_unresolved(),
        main.real_loss(),
        main.reconciles(&run.net_main),
        cp.total_failures(),
        cp.preserved_unresolved(),
        cp.real_loss(),
        cp.reconciles(&run.checkpoint.net),
    );
}

/// Resolve a link to an existing report once. Check both names and the
/// destination contents before decoding, then check again at publication.
fn json_destination(input: &str, output: &str) -> Result<PathBuf, CliError> {
    let input = fs::canonicalize(input).map_err(|e| io_at(Path::new(input), e))?;
    let path = Path::new(output);
    let destination = match fs::canonicalize(path) {
        Ok(p) => p,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            if fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()) {
                return Err(CliError::Usage(
                    "--json points to a symbolic link to nothing".into(),
                ));
            }
            let (parent, name) = json_parent_and_name(path)?;
            fs::canonicalize(parent)
                .map_err(|e| io_at(parent, e))?
                .join(name)
        }
        Err(error) => return Err(io_at(path, error).into()),
    };
    if input == destination {
        return Err(CliError::Usage(
            "--json output must differ from the input replay".into(),
        ));
    }
    check_json_name(path)
        .and_then(|()| check_json_target(&destination))
        .map_err(|e| io_at(path, e))?;
    Ok(destination)
}

fn check_json_name(path: &Path) -> io::Result<()> {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let name = name.trim_end_matches([' ', '.']);
    if name.ends_with(".vrf") || name.ends_with(".replay") {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "--json output must not be a replay path",
        ));
    }
    Ok(())
}

fn check_json_target(path: &Path) -> io::Result<()> {
    check_json_name(path)?;
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !meta.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "--json destination is not a regular file",
        ));
    }
    if meta.len() >= 4 {
        let mut prefix = [0; 4];
        fs::File::open(path)?.read_exact(&mut prefix)?;
        if u32::from_le_bytes(prefix) == vrf_container::FILE_MAGIC {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "--json destination contains a replay header",
            ));
        }
    }
    Ok(())
}

/// The directory `--json` goes in (`.` for a bare name) and its file name.
fn json_parent_and_name(path: &Path) -> Result<(&Path, &OsStr), CliError> {
    let name = path.file_name().ok_or_else(|| {
        CliError::Usage("--json requires a file path, not a directory".to_string())
    })?;
    Ok((usable_parent(path), name))
}

/// `path`'s directory, `.` for a bare name.
pub(crate) fn usable_parent(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// Stage beside the destination so existing reports are never opened for truncation.
fn write_json_file(path: impl AsRef<Path>, json: &str) -> Result<(), CliError> {
    let path = path.as_ref();
    let (parent, name) = json_parent_and_name(path)?;

    let mut created = None;
    for attempt in 0..64u32 {
        // The requested name can already fill its filesystem component.
        // A caller can also choose a staging name as the final destination.
        let candidate = format!(".vrfkit-diag-{}-{attempt}.tmp", std::process::id());
        if name.eq_ignore_ascii_case(OsStr::new(&candidate)) {
            continue;
        }
        let temp = parent.join(candidate);
        match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(file) => {
                created = Some((file, temp));
                break;
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(io_at(path, error).into()),
        }
    }
    let Some((file, temp)) = created else {
        return Err(std::io::Error::new(
            ErrorKind::AlreadyExists,
            "could not reserve a temporary diagnostic output file",
        )
        .into());
    };

    // Close the handle before either publishing or removing the staged file.
    let staged = {
        let mut file = file;
        file.write_all(json.as_bytes())
            .and_then(|()| file.sync_all())
    };
    if let Err(error) = staged.and_then(|()| publish_json_file(&temp, path)) {
        let _ = fs::remove_file(&temp);
        return Err(io_at(path, error).into());
    }
    Ok(())
}

/// Keep the prior report intact if the staged file cannot be published.
fn publish_json_file(staged: &Path, destination: &Path) -> std::io::Result<()> {
    check_json_target(destination)?;
    fs::rename(staged, destination)
}

/// Walk one Checkpoint chunk as `export --checkpoints` does, minus the
/// writers: a fresh GUID cache, export map, reader and channel state per
/// archive.
///
/// Failures are labelled as `checkpoints.rs` labels them: a container or frame
/// error carries the snapshot's zero-based index and, once read, its wire id
/// ([`CliError::Checkpoint`]), and a table error names the id
/// ([`CliError::CheckpointSchema`]). Anything else, such as an unsupported
/// branch, stays bare.
fn process_checkpoint_chunk(
    payload: &[u8],
    replay: &Replay<'_>,
    include_payloads: bool,
    cp: &mut DiagCheckpointStats,
) -> Result<(), CliError> {
    // The one checkpoint decoder `export --checkpoints` and the reader run:
    // framing, decompression, table ingestion, a fresh pass and the error
    // labels are not restated here. Its rows are counted in place.
    let mut scratch = Vec::new();
    let mut decoded = decode_checkpoint(
        || Ok(payload),
        replay,
        cp.chunks,
        CheckpointDecode {
            schema_limits: SchemaLimits::default(),
            mode: CheckpointMode::Diagnostics { include_payloads },
            scratch: &mut scratch,
        },
        &mut cp.sink,
        |_| Ok(()),
    )?;
    cp.trailing_bytes += decoded.metadata.trailing_bytes;
    cp.net.absorb(&mut decoded.pass.reader.into_stats());
    cp.failures
        .absorb(decoded.pass.channels.take_failure_aggregate());

    cp.chunks += 1;
    cp.frames += u64::from(decoded.pass.frames);
    cp.frame_skips.absorb(decoded.pass.frame_skips);
    cp.non_finite_frame_times += decoded.pass.non_finite_frame_times;
    cp.packets += u64::from(decoded.pass.packets);
    cp.guid_entries += u64::from(decoded.tables.guid_count);
    cp.group_records += u64::from(decoded.tables.group_count);
    cp.exported_fields += u64::from(decoded.tables.exported_fields);
    cp.field_rows_dropped += decoded.rows.fields;
    cp.actor_rows_dropped += decoded.rows.actors;
    cp.movement_rows_dropped += decoded.rows.movement;
    Ok(())
}

/// `++Ares-Core+release-13.04` -> `13.04`, the corpus label downstream; a
/// branch without the marker stays `unknown` rather than guessed.
fn build_label(branch: &str) -> &str {
    branch
        .rsplit("release-")
        .next()
        .filter(|rest| !rest.is_empty() && *rest != branch)
        .unwrap_or("unknown")
}

/// Export counters and the three derived totals, then the additional
/// packet and package-map measurements specific to diagnostics.
fn net_members(s: &NetStats) -> Vec<(&'static str, u64)> {
    let mut members = s.counters();
    let extra = s.framing_residuals;
    members.extend([
        (
            "partial_unclassified_errors",
            s.partial_unclassified_errors(),
        ),
        (
            "partial_overclassified_errors",
            s.partial_overclassified_errors(),
        ),
        ("content_blocks_lost", s.lost_content_blocks()),
        ("malformed_packet_bits", extra.malformed_packet_bits),
        ("rep_layout_export_bits", extra.rep_layout_export_bits),
        ("package_map_tails", extra.package_map_tails),
        ("package_map_tail_bits", extra.package_map_tail_bits),
    ]);
    members
}

fn push_failure_aggregate(
    out: &mut String,
    agg: &FailureAggregate,
    net: &NetStats,
    mode: ReportMode,
) {
    let overflow = agg.overflow();
    let _ = write!(
        out,
        "{{\"total_failures\": {}, \"preserved_unresolved\": {}, \"real_loss\": {}, \
         \"reconciled\": {}, \"cell_limit\": {}, \"overflow\": {{\"count\": {}, \
         \"bit_count_total\": {}, \"consumed_bits_total\": {}, \"abandoned_bits_total\": {}}}, \
         \"payloads_included\": {}, \"cells\": [",
        agg.total_failures(),
        agg.preserved_unresolved(),
        agg.real_loss(),
        agg.reconciles(net),
        MAX_FAILURE_CELLS,
        overflow.count,
        overflow.bit_count_total,
        overflow.consumed_bits_total,
        overflow.abandoned_bits_total,
        agg.retains_payloads(),
    );
    for (i, (key, cell)) in agg.cells_sorted().iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        // Both debug labels are fieldless enum variants. Only the path is wire text.
        let _ = write!(
            out,
            "{{\"kind\": \"{:?}\", \"cause\": \"{:?}\", \"group_path\": {}, \
             \"function_count\": {}, \"record_handle\": {}, \"consumed_bits\": {}, \
             \"payload_preserved\": {}, \"count\": {}, \"bit_count_total\": {}, \
             \"consumed_bits_total\": {}, \"abandoned_bits_total\": {}, \"samples\": [",
            key.kind,
            key.cause,
            ascii(mode.label(&key.group_path)),
            key.function_count,
            Optional(key.record_handle),
            key.consumed_bits,
            key.payload_preserved,
            cell.count,
            cell.bit_count_total,
            cell.consumed_bits_total,
            cell.abandoned_bits_total,
        );
        for (j, sample) in cell.samples.iter().enumerate() {
            if j > 0 {
                out.push_str(", ");
            }
            let _ = write!(
                out,
                "{{\"actor_net_guid\": {}, \"bit_count\": {}, \"abandoned_bits\": {}, \
                 \"record_offset\": {}, \"payload_hex\": {}, \"payload_truncated\": {}}}",
                sample.actor_net_guid,
                sample.bit_count,
                sample.abandoned_bits,
                Optional(sample.record_offset),
                ascii(&sample.payload_hex),
                sample.payload_truncated,
            );
        }
        out.push_str("]}");
    }
    out.push_str("]}");
}

#[cfg(test)]
mod tests {
    use super::{
        NetStats, Optional, ReportMode, build_label, json_destination, net_members,
        publish_json_file, write_json_file,
    };

    /// Ensure the diagnostics append their own counts without changing
    /// the export keys or the meaning of skipped bits.
    #[test]
    fn net_members_include_each_framing_counter_after_the_derived_totals() {
        let mut stats = NetStats::default();
        for (i, (_, value)) in stats.counters_mut().into_iter().enumerate() {
            *value = 3 * i as u64 + 1;
        }
        stats.framing_residuals.malformed_packet_bits = 401;
        stats.framing_residuals.rep_layout_export_bits = 402;
        stats.framing_residuals.package_map_tails = 403;
        stats.framing_residuals.package_map_tail_bits = 404;
        let mut expected = stats.counters();
        expected.extend([
            (
                "partial_unclassified_errors",
                stats.partial_unclassified_errors(),
            ),
            (
                "partial_overclassified_errors",
                stats.partial_overclassified_errors(),
            ),
            ("content_blocks_lost", stats.lost_content_blocks()),
            ("malformed_packet_bits", 401),
            ("rep_layout_export_bits", 402),
            ("package_map_tails", 403),
            ("package_map_tail_bits", 404),
        ]);
        assert_eq!(net_members(&stats), expected);
        assert_eq!(expected.len(), 53);
    }

    #[test]
    fn build_labels_come_from_the_release_marker() {
        assert_eq!(build_label("++Ares-Core+release-13.01"), "13.01");
        assert_eq!(build_label("++Ares-Core+release-13.05"), "13.05");
        assert_eq!(build_label("++Ares-Core+dev"), "unknown");
    }

    /// No replay has produced a failure cell with a record handle, so the
    /// present branch is pinned here rather than by any real output.
    #[test]
    fn optional_numbers_render_as_the_number_or_null() {
        assert_eq!(Optional(Some(7u32)).to_string(), "7");
        assert_eq!(Optional(None::<u64>).to_string(), "null");
    }

    #[test]
    fn json_output_cannot_alias_the_input() {
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/diagnose.rs");
        let source = source.to_str().unwrap();
        let error = json_destination(source, source).unwrap_err();
        assert!(error.to_string().contains("must differ"));
    }

    #[test]
    fn json_output_replaces_a_hardlink_without_truncating_its_source() {
        let dir = vrf_testkit::TestDir::temp();
        let source = dir.join("source.vrf");
        let output = dir.join("report.json");
        std::fs::write(&source, b"original replay bytes").unwrap();
        std::fs::hard_link(&source, &output).unwrap();

        write_json_file(output.to_str().unwrap(), "{\"ok\":true}\n").unwrap();

        assert_eq!(std::fs::read(&source).unwrap(), b"original replay bytes");
        assert_eq!(std::fs::read(&output).unwrap(), b"{\"ok\":true}\n");
    }

    #[cfg(unix)]
    #[test]
    fn staging_does_not_need_space_in_the_destination_component() {
        let dir = vrf_testkit::TestDir::temp();
        let output = dir.join(format!("{}.json", "a".repeat(250)));
        std::fs::write(&output, b"old").unwrap();
        write_json_file(&output, "new").unwrap();
        assert_eq!(std::fs::read(output).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn diagnostic_staging_leaves_prior_temporary_names_alone() {
        let dir = vrf_testkit::TestDir::temp();
        let pid = std::process::id();
        let sibling = dir.join(format!(".vrfkit-diag-{pid}-0.tmp"));
        let output = dir.join(format!(".vrfkit-diag-{pid}-1.tmp"));
        std::fs::write(&sibling, b"prior").unwrap();
        write_json_file(&output, "new").unwrap();
        assert_eq!(std::fs::read(&sibling).unwrap(), b"prior");
        assert_eq!(std::fs::read(&output).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    }

    #[test]
    fn failed_json_publication_preserves_the_prior_report() {
        let dir = vrf_testkit::TestDir::temp();
        let output = dir.join("report.json");
        let staged = dir.join("staged.tmp");
        std::fs::write(&output, b"previous complete report").unwrap();
        std::fs::write(&staged, b"new complete report").unwrap();
        // Fault injection at the publication boundary, without a timing race.
        std::fs::remove_file(&staged).unwrap();

        let error = publish_json_file(&staged, &output).unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(
            std::fs::read(&output).ok().as_deref(),
            Some(b"previous complete report".as_slice())
        );
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    fn chunkless_replay(dir: &vrf_testkit::TestDir) -> std::path::PathBuf {
        let source = dir.join("source.vrf");
        std::fs::write(&source, vrf_testkit::replay_preamble()).unwrap();
        source
    }

    #[test]
    fn a_second_replay_and_its_aliases_survive_diagnostics() {
        use std::fs;
        let dir = vrf_testkit::TestDir::temp();
        let input = chunkless_replay(&dir);
        let replay = vrf_testkit::replay_preamble();
        let second = dir.join("other.VrF");
        let hidden = dir.join("other.json");
        let hard = dir.join("hard.json");
        fs::write(&second, &replay).unwrap();
        fs::write(&hidden, &replay).unwrap();
        fs::hard_link(&second, &hard).unwrap();
        let refuse = |target: &std::path::Path, reason: &str| {
            let e = super::run(
                input.to_str().unwrap(),
                target.to_str(),
                ReportMode::Standard,
            )
            .unwrap_err();
            assert!(e.to_string().contains(reason), "{e}");
        };
        refuse(&second, "replay path");
        refuse(&hidden, "replay header");
        refuse(&hard, "replay header");
        for name in ["new.vrf", ".vrf", "new.Replay", "new.vrf. "] {
            let target = dir.join(name);
            refuse(&target, "replay path");
            assert!(!target.exists());
        }
        #[cfg(unix)]
        for (alias, target, why) in [
            ("second.json", &second, "replay path"),
            ("renamed.json", &hidden, "replay header"),
            ("link.vrf", &hidden, "replay path"),
        ] {
            let link = dir.join(alias);
            std::os::unix::fs::symlink(target, &link).unwrap();
            refuse(&link, why);
            assert_eq!(fs::read_link(link).unwrap(), *target);
        }
        for path in [input, second, hidden, hard] {
            assert_eq!(fs::read(path).unwrap(), replay);
        }
    }

    #[test]
    fn replay_guard_rechecks_just_before_rename_and_cleans_the_stage() {
        let dir = vrf_testkit::TestDir::temp();
        let input = chunkless_replay(&dir);
        let out = dir.join("result.json");
        let dest = json_destination(input.to_str().unwrap(), out.to_str().unwrap()).unwrap();
        let replay = vrf_testkit::replay_preamble();
        std::fs::write(&out, &replay).unwrap();
        let err = write_json_file(dest, "report").unwrap_err();
        assert!(err.to_string().contains("replay header"));
        assert_eq!(std::fs::read(&out).unwrap(), replay);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn json_output_publishes_through_a_symlink() {
        let dir = vrf_testkit::TestDir::temp();
        let source = chunkless_replay(&dir);
        let target = dir.join("target.json");
        let link = dir.join("link.json");
        std::fs::write(&target, b"previous report").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        super::run(
            source.to_str().unwrap(),
            link.to_str(),
            ReportMode::Standard,
        )
        .unwrap();

        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::read_link(&link).unwrap(), target);
        let published = std::fs::read(&target).unwrap();
        assert!(
            published.starts_with(b"{"),
            "the target kept the old report"
        );
    }

    /// The input is no replay, so any decode attempt would report that instead.
    #[cfg(unix)]
    #[test]
    fn a_non_regular_json_destination_is_refused_before_decoding() {
        use std::os::unix::fs::{FileTypeExt, symlink};
        let dir = vrf_testkit::TestDir::temp();
        let source = dir.join("source.vrf");
        std::fs::write(&source, b"not a replay").unwrap();
        let directory = dir.join("directory");
        std::fs::create_dir(&directory).unwrap();
        let fifo = dir.join("fifo");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        assert!(made.unwrap().success());
        let to_directory = dir.join("to-directory");
        symlink(&directory, &to_directory).unwrap();
        let to_fifo = dir.join("to-fifo");
        symlink(&fifo, &to_fifo).unwrap();

        for destination in [&directory, &fifo, &to_directory, &to_fifo] {
            let error = super::run(
                source.to_str().unwrap(),
                destination.to_str(),
                ReportMode::Standard,
            )
            .unwrap_err()
            .to_string();
            assert!(
                error.contains("not a regular file"),
                "{destination:?}: {error}"
            );
        }
        assert!(std::fs::metadata(&fifo).unwrap().file_type().is_fifo());
        assert!(std::fs::symlink_metadata(&to_fifo).unwrap().is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_json_link_is_refused_before_decoding() {
        let dir = vrf_testkit::TestDir::temp();
        let source = dir.join("source.vrf");
        std::fs::write(&source, b"not a replay").unwrap();
        let missing = dir.join("missing.json");
        let link = dir.join("link.json");
        std::os::unix::fs::symlink(&missing, &link).unwrap();

        let error = super::run(
            source.to_str().unwrap(),
            link.to_str(),
            ReportMode::Standard,
        )
        .unwrap_err()
        .to_string();

        assert!(error.contains("link to nothing"), "{error}");
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert!(!missing.exists());
    }
}
