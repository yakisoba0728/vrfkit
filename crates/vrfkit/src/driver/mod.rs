//! Export tables in wire order, then publish the complete directory. The main
//! pass applies each frame and packet export before decoding later rows. An
//! optional checkpoint pass runs concurrently unless serial mode is selected.
//! Python tools also consume the stderr labels emitted by [`summary`].

pub(crate) mod checkpoints;
mod publish;
mod summary;
mod writers;

use std::fs;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Instant;

use vrf_container::{
    EventValidation, EventValidationError, known_event_word_count, parse_event_chunk,
    validate_known_event,
};
use vrf_decode::OverlayErrorReport;
use vrf_export::{
    ActorsTable, EventRecord, EventsTable, FieldsTable, MovementTable, NetGuidsTable,
    PartialRecord, PartialsTable,
};
use vrf_schema::NetGuidCache;

use crate::error::{CliError, io_at};
use crate::manifest::{self, ManifestQuality};
use crate::pass::{Chunk, Pass, PassSummary, Replay, net_guid_record, sorted_net_guid_entries};
use crate::reader_input::{CheckpointInput, FileInput};
use crate::terminal::{safe, status};
use publish::OutputTransaction;
pub(crate) use summary::RunTotals;
use writers::TableSink;

/// Together with [`CHECKPOINT_TABLES`] and [`MANIFEST`], the exact names
/// accepted for a subsequent export into the same directory.
const MAIN_TABLES: [&str; 6] = [
    "fields.parquet",
    "movement.parquet",
    "actors.parquet",
    "net_guids.parquet",
    "events.parquet",
    "partials.parquet",
];
const CHECKPOINT_TABLES: [&str; 7] = [
    "checkpoint_fields.parquet",
    "checkpoint_actors.parquet",
    "checkpoint_net_guids.parquet",
    "checkpoint_blocks.parquet",
    "checkpoint_guid_entries.parquet",
    "checkpoint_export_groups.parquet",
    "checkpoint_export_fields.parquet",
];
const MANIFEST: &str = "manifest.json";

pub struct Options<'a> {
    pub checkpoints: bool,
    pub serial: bool,
    pub progress: bool,
    pub cancel: Option<&'a Path>,
}

fn percent(position: u64, len: u64) -> u128 {
    u128::from(position) * 100 / u128::from(len.max(1))
}

impl Options<'_> {
    fn check(&self) -> Result<(), CliError> {
        if let Some(path) = self.cancel {
            if path.try_exists().map_err(|error| io_at(path, error))? {
                return Err(CliError::Usage(
                    "export cancelled before publication".to_owned(),
                ));
            }
        }
        Ok(())
    }

    fn stage(&self, message: &str) {
        if self.progress {
            status!("export: {message}");
        }
    }

    /// Check cancellation every chunk. Limit progress messages to one per 500 ms plus EOF.
    fn main_progress(&self, start: Instant) -> impl FnMut(u64, u64) -> Result<(), CliError> + '_ {
        let mut last = start;
        move |position, len| {
            self.check()?;
            if self.progress && (position == len || last.elapsed().as_millis() >= 500) {
                status!(
                    "export: main {}% ({position}/{len} bytes)",
                    percent(position, len)
                );
                last = Instant::now();
            }
            Ok(())
        }
    }
}

/// Main-pass tables streamed during decoding. Net GUIDs need the final cache.
struct MainTables<W: Write + Send> {
    fields: TableSink<FieldsTable, W>,
    movement: TableSink<MovementTable, W>,
    actors: TableSink<ActorsTable, W>,
    events: TableSink<EventsTable, W>,
    partials: TableSink<PartialsTable, W>,
}

impl<W: Write + Send + 'static> MainTables<W> {
    /// Unless serial, fields and movement each encode on a separate thread.
    fn open(
        mut create: impl FnMut(&str) -> Result<W, CliError>,
        serial: bool,
    ) -> Result<Self, CliError> {
        Ok(Self {
            fields: TableSink::open(&mut create, "fields", serial)?,
            movement: TableSink::open(&mut create, "movement", serial)?,
            actors: TableSink::open(&mut create, "actors", true)?,
            events: TableSink::open(&mut create, "events", true)?,
            partials: TableSink::open(&mut create, "partials", true)?,
        })
    }

    fn write_chunk(
        &mut self,
        chunk: Chunk<'_>,
        pass: &mut Pass<'_>,
        totals: &mut RunTotals,
    ) -> Result<(), CliError> {
        match chunk {
            Chunk::Event(payload) => write_event(payload, &mut self.events, totals)?,
            Chunk::ReplayData(frames, unread) => {
                pass.walk(frames, &mut totals.sink, |buffers, _| {
                    self.fields.append(&mut buffers.fields)?;
                    totals.movement_rows += buffers.movement.len() as u64;
                    self.movement.append(&mut buffers.movement)?;
                    self.actors.append(&mut buffers.actors)?;
                    if !buffers.partials.is_empty() {
                        push_partials(
                            &mut self.partials,
                            buffers.partials.drain(..),
                            &mut totals.partial_rows,
                            &mut totals.partial_bits,
                        )?;
                    }
                    Ok(())
                })?;
                totals.record_replay_data(unread);
            }
            Chunk::Checkpoint(_) => {}
        }
        Ok(())
    }

    /// Release decode buffers before flushing row groups. Keep the partials
    /// writer open for any checkpoint rows.
    fn finish_main_pass(
        mut self,
        mut pass: Pass<'_>,
        totals: &mut RunTotals,
    ) -> Result<(PassSummary, TableSink<PartialsTable, W>), CliError> {
        pass.finish();
        push_partials(
            &mut self.partials,
            pass.buffers.partials.drain(..),
            &mut totals.partial_rows,
            &mut totals.partial_bits,
        )?;
        let mut summary = pass.into_summary();
        summary.cache.release_group_lookup_tables();

        self.fields.finish()?;
        self.movement.finish()?;
        self.actors.finish()?;
        self.events.finish()?;
        Ok((summary, self.partials))
    }
}

/// A GUID can reference an outer declared in a later chunk.
fn write_net_guids<W: Write + Send + 'static>(
    create: impl FnOnce(&str) -> Result<W, CliError>,
    cache: &mut NetGuidCache,
    totals: &mut RunTotals,
) -> Result<(), CliError> {
    let net_guids = sorted_net_guid_entries(cache);
    totals.net_guid_rows = net_guids.len();
    let mut table = TableSink::<NetGuidsTable, _>::open(create, "net_guids", true)?;
    table.extend(net_guids.iter().map(net_guid_record))?;
    drop(net_guids);
    table.finish()?;
    cache.release_guid_lookup_tables();
    Ok(())
}

/// Merge both error reports and append checkpoint partials after main partials.
fn absorb_checkpoint_pass<W: Write + Send + 'static>(
    checkpoints: Option<&mut checkpoints::CheckpointPass>,
    mut partials: TableSink<PartialsTable, W>,
    totals: &mut RunTotals,
) -> Result<OverlayErrorReport, CliError> {
    let mut error_report = std::mem::take(&mut totals.sink.overlay.error_report);
    if let Some(cp) = checkpoints {
        error_report.merge_from(&cp.stats.sink.overlay.error_report);
        push_partials(
            &mut partials,
            cp.partials.drain(..),
            &mut cp.stats.partial_rows,
            &mut cp.stats.partial_bits,
        )?;
    }
    partials.finish()?;
    Ok(error_report)
}

fn check_not_aborted(abort: &AtomicBool) -> Result<(), CliError> {
    if abort.load(Ordering::Acquire) {
        return Err(CliError::Usage(
            "checkpoint pass stopped: the main pass failed".to_owned(),
        ));
    }
    Ok(())
}

/// Stop the checkpoint pass on main-pass failure, including unwind.
struct AbortOnDrop<'a>(&'a AtomicBool);

impl Drop for AbortOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Join both passes, giving main-pass errors precedence.
fn run_passes<M, C: Send>(
    abort: &AtomicBool,
    main: impl FnOnce() -> Result<M, CliError>,
    task: impl FnOnce() -> Result<C, CliError> + Send,
    after_main: impl FnOnce(),
) -> Result<(M, C), CliError> {
    thread::scope(|scope| {
        let worker = thread::Builder::new()
            .name("checkpoints".into())
            .spawn_scoped(scope, task)
            .map_err(|error| {
                std::io::Error::new(error.kind(), format!("starting checkpoint worker: {error}"))
            })?;
        let abort_guard = AbortOnDrop(abort);
        let main = main();
        if main.is_ok() {
            std::mem::forget(abort_guard);
            after_main();
        } else {
            drop(abort_guard);
        }
        let checkpoints = worker
            .join()
            .map_err(|_| CliError::Usage("checkpoint pass panicked".to_owned()));
        Ok((main?, checkpoints??))
    })
}

struct WrittenTables {
    summary: PassSummary,
    totals: RunTotals,
    checkpoints: Option<checkpoints::CheckpointStats>,
    error_report: OverlayErrorReport,
}

/// Return after all staged tables have been flushed and synced.
fn write_tables(
    replay: &Replay<'_>,
    input: FileInput,
    mut checkpoint_input: Option<CheckpointInput>,
    out_path: &Path,
    options: &Options<'_>,
    start: Instant,
) -> Result<WrittenTables, CliError> {
    // Keep a handle to the very file each writer flushes, even after its
    // thread exits. Opening the name again can miss a delayed write error.
    let mut files = Vec::new();
    let mut create = |name: &str| -> Result<BufWriter<fs::File>, CliError> {
        let path = out_path.join(name);
        let file = fs::File::create_new(&path).map_err(|error| io_at(&path, error))?;
        let handle = file.try_clone().map_err(|error| io_at(&path, error))?;
        files.push((path, handle));
        Ok(BufWriter::new(file))
    };

    let mut tables = MainTables::open(&mut create, options.serial)?;
    let mut pass = Pass::new(replay)?;
    let mut totals = RunTotals::default();

    let mut progress = options.main_progress(start);
    options.stage("main");
    let abort = AtomicBool::new(false);
    let main = || {
        input.walk(replay, false, options.serial, &mut progress, &mut |chunk| {
            tables.write_chunk(chunk, &mut pass, &mut totals)
        })
    };
    let run_checkpoints = |input: CheckpointInput, writers| {
        checkpoints::run(replay, writers, |on_checkpoint| {
            input.for_each_chunk(&mut |payload| {
                options.check()?;
                check_not_aborted(&abort)?;
                on_checkpoint(payload)
            })
        })
    };

    // Serial mode leaves the checkpoint cursor untouched until the main
    // writers close, so the two sets of encoders never coexist.
    let mut checkpoints = None;
    totals.unknown_chunks = if let Some(cursor) = checkpoint_input.take_if(|_| !options.serial) {
        let writers = checkpoints::CheckpointWriters::new(&mut create, false)?;
        let (unknown, snapshots) = run_passes(
            &abort,
            main,
            move || run_checkpoints(cursor, writers),
            || options.stage("checkpoints"),
        )?;
        checkpoints = Some(snapshots);
        unknown
    } else {
        main()?
    };
    options.check()?;
    options.stage("finishing tables");

    let (mut summary, partials) = tables.finish_main_pass(pass, &mut totals)?;
    write_net_guids(&mut create, &mut summary.cache, &mut totals)?;

    if let Some(input) = checkpoint_input {
        options.stage("checkpoints");
        let writers = checkpoints::CheckpointWriters::new(create, true)?;
        checkpoints = Some(run_checkpoints(input, writers)?);
    }
    options.check()?;
    let error_report = absorb_checkpoint_pass(checkpoints.as_mut(), partials, &mut totals)?;

    for (path, file) in files {
        file.sync_all().map_err(|error| io_at(&path, error))?;
    }

    totals.export_groups = summary.cache.group_count();
    totals.total_packets = summary.packets;
    totals.frames = summary.frames;
    totals.frame_skips = summary.frame_skips;
    totals.non_finite_frame_times = summary.non_finite_frame_times;
    totals.elapsed = start.elapsed();

    Ok(WrittenTables {
        summary,
        totals,
        checkpoints: checkpoints.map(|cp| cp.stats),
        error_report,
    })
}

pub fn run(vrf_path: &str, out_dir: &str, options: Options<'_>) -> Result<(), CliError> {
    options.check()?;
    let with_checkpoints = options.checkpoints;
    let start = Instant::now();

    status!("reading {}...", safe(vrf_path));
    let (preamble, input) = FileInput::open(Path::new(vrf_path))?;
    let file_size = input.len();
    let checkpoint_input = with_checkpoints.then(|| input.checkpoints()).transpose()?;
    let replay = Replay::new(&preamble);
    status!(
        "branch: {}, flags: 0x{:04X}, compressed: {}, duration: {} ms",
        safe(replay.branch),
        replay.flags,
        replay.compressed,
        preamble.info.length_in_ms
    );

    let destination = PathBuf::from(out_dir);
    let output = OutputTransaction::begin(&destination, Path::new(vrf_path))?;
    let destination = output.link_target().map_or(destination, Path::to_path_buf);
    let WrittenTables {
        summary,
        mut totals,
        checkpoints,
        error_report,
    } = write_tables(
        &replay,
        input,
        checkpoint_input,
        output.path(),
        &options,
        start,
    )?;

    manifest::write_manifest(
        &output.path().join(MANIFEST),
        vrf_path,
        file_size,
        &preamble,
        &summary.cache,
        &summary.players,
        &ManifestQuality {
            run: &totals,
            net: &summary.net,
            error_report: &error_report,
            checkpoints: checkpoints.as_ref(),
        },
    )?;

    // Read the old table set while the destination still names it.
    totals.stale_checkpoint_note = summary::stale_checkpoint_note(&destination, with_checkpoints);

    options.check()?;
    output.publish(with_checkpoints)?;
    options.stage("complete");
    let manifest_path = destination.join(MANIFEST);

    summary::print(
        &mut std::io::stderr().lock(),
        &destination,
        &summary.net,
        &totals,
        &error_report,
        checkpoints.as_ref(),
        &manifest_path,
    );

    Ok(())
}

/// Preserve each event payload and project only validated layouts.
fn write_event<W: Write + Send>(
    payload: &[u8],
    table: &mut TableSink<EventsTable, W>,
    totals: &mut RunTotals,
) -> Result<(), CliError> {
    let event = parse_event_chunk(payload)?;
    totals.event_trailing_bytes += event.trailing_bytes as u64;
    // Gameplay additionally requires strict event framing.
    let parsed_payload = match validate_known_event(&event, EventValidation::Layout) {
        Ok(payload) => {
            totals.event_payloads_decoded += 1;
            Some(payload)
        }
        Err(EventValidationError::UnknownGroup) => {
            totals.event_payload_unknown_groups += 1;
            None
        }
        Err(_) => {
            totals.event_layout_mismatches += 1;
            totals.event_first_layout_mismatch.get_or_insert_with(|| {
                format!(
                    "{} declared {} word(s), public tag/name and millisecond time but its {}-byte payload does not fit that layout",
                    event.group,
                    known_event_word_count(&event.group).unwrap_or_default(),
                    event.payload.len()
                )
            });
            None
        }
    };
    let (word0, word1, payload_tag, payload_name, payload_seconds) = match parsed_payload {
        Some(parsed) => (
            parsed.words.first().copied(),
            parsed.words.get(1).copied(),
            Some(parsed.tag),
            Some(parsed.name),
            Some(parsed.seconds),
        ),
        None => (None, None, None, None, None),
    };
    table.push(EventRecord {
        id: event.id,
        group: event.group,
        metadata: event.metadata,
        time1: event.time1,
        time2: event.time2,
        payload_size: event.size_in_bytes,
        raw_payload: event.payload.to_vec(),
        word0,
        word1,
        payload_tag,
        payload_name,
        payload_seconds,
    })?;
    totals.event_rows += 1;
    Ok(())
}

/// Count each pass's rows and bits separately in the shared partials table.
fn push_partials<W: Write + Send>(
    table: &mut TableSink<PartialsTable, W>,
    records: impl IntoIterator<Item = PartialRecord>,
    rows: &mut u64,
    bits: &mut u64,
) -> Result<(), CliError> {
    table.extend(records.into_iter().map(|mut record| {
        *rows += 1;
        *bits += record.bit_count;
        if record.checkpoint_id.is_none() {
            record.source = "main";
        }
        record
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    #[test]
    fn progress_is_exact_for_large_file_offsets() {
        assert_eq!(percent(0, 0), 0);
        assert_eq!(percent(2, 3), 66);
        assert_eq!(percent(u64::MAX / 2, u64::MAX), 49);
        assert_eq!(percent(u64::MAX - 1, u64::MAX), 99);
        assert_eq!(percent(u64::MAX, u64::MAX), 100);
    }

    #[test]
    fn event_writer_interop() {
        use vrf_testkit::{add_f32, add_fstring, add_i32, add_u32};

        let (send, receive) = std::sync::mpsc::channel();
        let mut table: TableSink<EventsTable, Vec<u8>> = TableSink::Worker(
            writers::WriterThread::spawn("events", move |batches, _| {
                for row in batches.into_iter().flatten() {
                    send.send(row).unwrap();
                }
                Ok(())
            })
            .unwrap(),
        );
        let mut totals = RunTotals::default();
        let mut raw = Vec::new();
        add_u32(&mut raw, 8);
        add_u32(&mut raw, 17);
        add_u32(&mut raw, 29);
        add_fstring(&mut raw, "EReplayEventGroup::CharacterDeath");
        add_f32(&mut raw, 1.5);
        for group in ["characterDeath", "unknown", "roundStarted"] {
            let mut event = Vec::new();
            add_fstring(&mut event, "synthetic");
            add_fstring(&mut event, group);
            add_fstring(&mut event, "metadata");
            add_u32(&mut event, 1500);
            add_u32(&mut event, 1510);
            add_i32(&mut event, raw.len() as i32);
            event.extend_from_slice(&raw);
            event.extend([1, 2]);
            write_event(&event, &mut table, &mut totals).unwrap();
        }
        table.finish().unwrap();
        let rows: Vec<_> = receive.into_iter().collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(totals.event_rows, 3);
        assert_eq!(totals.event_trailing_bytes, 6);
        assert_eq!(totals.event_payloads_decoded, 1);
        assert_eq!(totals.event_payload_unknown_groups, 1);
        assert_eq!(totals.event_layout_mismatches, 1);
        assert!(
            totals
                .event_first_layout_mismatch
                .unwrap()
                .starts_with("roundStarted ")
        );
        for (row, group) in rows
            .iter()
            .zip(["characterDeath", "unknown", "roundStarted"])
        {
            assert_eq!(row.id, "synthetic");
            assert_eq!(row.metadata, "metadata");
            assert_eq!(row.group, group);
            assert_eq!((row.time1, row.time2), (1500, 1510));
            assert_eq!(row.payload_size, raw.len() as i32);
            assert_eq!(row.raw_payload, raw);
        }
        let first = &rows[0];
        assert_eq!(
            (first.word0, first.word1, first.payload_tag),
            (Some(17), Some(29), Some(8))
        );
        assert_eq!(
            first.payload_name.as_deref(),
            Some("EReplayEventGroup::CharacterDeath")
        );
        assert_eq!(first.payload_seconds, Some(1.5));
        for row in &rows[1..] {
            assert_eq!((row.word0, row.word1, row.payload_tag), (None, None, None));
            assert_eq!(
                (row.payload_name.as_deref(), row.payload_seconds),
                (None, None)
            );
        }
        if let Some(root) = std::env::var_os("VRFKIT_INTEROP_DIR") {
            let dir = PathBuf::from(root).join("interop");
            fs::create_dir_all(&dir).unwrap();
            let file = fs::File::create(dir.join("events_interop.parquet")).unwrap();
            let mut writer = vrf_export::EventWriter::new(file).unwrap();
            writer.push_batch(rows).unwrap();
            writer.finish().unwrap();
        }
    }

    const CHUNKS: usize = 1_000;

    /// Gate the second chunk so the outcome is independent of thread scheduling.
    fn snapshot_pass<'a>(
        abort: &'a AtomicBool,
        processed: &'a AtomicUsize,
        wait: Duration,
    ) -> impl FnOnce() -> Result<(), CliError> + Send + 'a {
        move || {
            for chunk in 0..CHUNKS {
                if chunk == 1 {
                    let deadline = Instant::now() + wait;
                    while !abort.load(Ordering::Acquire) && Instant::now() < deadline {
                        thread::yield_now();
                    }
                }
                check_not_aborted(abort)?;
                processed.fetch_add(1, Ordering::Relaxed);
            }
            Ok(())
        }
    }

    #[test]
    fn a_failed_main_pass_stops_the_concurrent_snapshot_pass_early() {
        let abort = AtomicBool::new(false);
        let processed = AtomicUsize::new(0);
        let result = run_passes(
            &abort,
            || Err::<(), _>(CliError::Usage("main pass failed".to_owned())),
            snapshot_pass(&abort, &processed, Duration::from_secs(5)),
            || {},
        );
        assert!(result.unwrap_err().to_string().contains("main pass failed"));
        assert!(abort.load(Ordering::Acquire));
        // The abort can land before or after its first chunk, never later.
        assert!(processed.load(Ordering::Relaxed) <= 1);
    }

    #[test]
    fn a_successful_main_pass_lets_the_snapshot_pass_finish() {
        let abort = AtomicBool::new(false);
        let processed = AtomicUsize::new(0);
        let (main, ()) = run_passes(
            &abort,
            || Ok(7),
            snapshot_pass(&abort, &processed, Duration::ZERO),
            || {},
        )
        .unwrap();
        assert_eq!(main, 7);
        assert_eq!(processed.load(Ordering::Relaxed), CHUNKS);
        assert!(!abort.load(Ordering::Acquire));
    }

    #[test]
    fn a_checkpoint_panic_is_an_error_after_a_successful_main_pass() {
        let error = run_passes(
            &AtomicBool::new(false),
            || Ok(()),
            || -> Result<(), CliError> { panic!("checkpoint failed") },
            || {},
        )
        .unwrap_err();
        assert!(error.to_string().contains("checkpoint pass panicked"));
    }

    #[test]
    fn a_panicking_main_pass_stops_the_concurrent_snapshot_pass_early() {
        let abort = AtomicBool::new(false);
        let processed = AtomicUsize::new(0);
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_passes(
                &abort,
                || -> Result<(), CliError> { panic!("boom") },
                snapshot_pass(&abort, &processed, Duration::from_secs(5)),
                || {},
            )
        }));
        assert!(caught.is_err());
        assert!(abort.load(Ordering::Acquire));
        assert!(processed.load(Ordering::Relaxed) <= 1);
    }
}
