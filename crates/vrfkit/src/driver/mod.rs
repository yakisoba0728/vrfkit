//! `export` subcommand driver -- full pipeline from .vrf to Parquet.
//!
//! One wire-order pass: the frame walk applies a frame's ExportData, then
//! lends that exact cache state to its packets, so packet-side export
//! mutations precede the next packet and a later frame's schema cannot leak
//! backward. [`writers`] runs the large tables off the packet loop,
//! [`checkpoints`] is the optional snapshot pass on its own thread,
//! [`publish`] stages and publishes the directory, and [`summary`] prints the
//! stderr report whose labels the Python harnesses parse.

/// Best effort, where std's panics: a closed or full stderr must not fail an
/// export, least of all one already published.
macro_rules! eprintln {
    ($($line:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($line)*);
    }};
}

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
use crate::terminal::safe;
use publish::OutputTransaction;
pub(crate) use summary::RunTotals;
use writers::TableSink;

/// The six tables every export writes. With [`CHECKPOINT_TABLES`] and
/// [`MANIFEST`], every name `run` creates: `publish` refuses a destination
/// holding anything else, so a table missing here makes the next export to
/// that directory refuse it.
const MAIN_TABLES: [&str; 6] = [
    "fields.parquet",
    "movement.parquet",
    "actors.parquet",
    "net_guids.parquet",
    "events.parquet",
    "partials.parquet",
];
/// The tables written only when `--checkpoints` asks for them.
const CHECKPOINT_TABLES: [&str; 7] = [
    "checkpoint_fields.parquet",
    "checkpoint_actors.parquet",
    "checkpoint_net_guids.parquet",
    "checkpoint_blocks.parquet",
    "checkpoint_guid_entries.parquet",
    "checkpoint_export_groups.parquet",
    "checkpoint_export_fields.parquet",
];
/// Written after every table is complete.
const MANIFEST: &str = "manifest.json";

pub struct Options<'a> {
    pub checkpoints: bool,
    pub serial: bool,
    pub progress: bool,
    pub cancel: Option<&'a Path>,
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
            eprintln!("export: {message}");
        }
    }

    /// The main walk's progress callback: fails once cancelled and, with
    /// `progress`, reports at the end and at most every 500 ms before it.
    fn main_progress(&self, start: Instant) -> impl FnMut(u64, u64) -> Result<(), CliError> + '_ {
        let mut last = start;
        move |position, len| {
            self.check()?;
            if self.progress && (position == len || last.elapsed().as_millis() >= 500) {
                eprintln!(
                    "export: main {}% ({position}/{len} bytes)",
                    position.saturating_mul(100) / len.max(1)
                );
                last = Instant::now();
            }
            Ok(())
        }
    }
}

/// The tables the main pass writes as it walks. `net_guids` is not one: it is
/// written from the cache once the walk is over.
struct MainTables<W: Write + Send> {
    fields: TableSink<FieldsTable, W>,
    movement: TableSink<MovementTable, W>,
    actors: TableSink<ActorsTable, W>,
    events: TableSink<EventsTable, W>,
    partials: TableSink<PartialsTable, W>,
}

impl<W: Write + Send + 'static> MainTables<W> {
    /// Every table's writer, over `create(file name)`. Unless `serial`,
    /// `fields` and `movement` encode on their own threads; the others are a
    /// couple of hundred rows, far below a thread's worth of encoding.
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

    /// Decode one chunk of the main stream into the tables.
    fn write_chunk(
        &mut self,
        chunk: Chunk<'_>,
        pass: &mut Pass<'_>,
        totals: &mut RunTotals,
    ) -> Result<(), CliError> {
        match chunk {
            Chunk::Event(payload) => write_event(payload, &mut self.events, totals)?,
            Chunk::ReplayData(frames, unread) => {
                pass.walk(frames, &mut totals.sink, |buffers| {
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

    /// End the pass, write its last partial rows and release its decode state,
    /// so the writers' final row groups do not run beside the reader, channel
    /// state and record buffers. Then close every table but `partials`, which
    /// still takes the snapshot pass's rows. The writers are joined here, so
    /// their files are complete and their results checked before the elapsed
    /// time is taken and any size is read.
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

/// Write `net_guids.parquet`. After the pass: a GUID's outer may be declared in
/// a later chunk than the one that first referenced it.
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

/// Fold what the snapshot pass left for this thread into the main pass's and
/// close `partials.parquet`, which is ordered by pass, then stream position.
/// Returns both passes' decode errors: the only place a checkpoint-only one
/// surfaces.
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

/// The abort the main pass raises against a concurrent snapshot pass.
fn check_not_aborted(abort: &AtomicBool) -> Result<(), CliError> {
    if abort.load(Ordering::Acquire) {
        return Err(CliError::Usage(
            "checkpoint pass stopped: the main pass failed".to_owned(),
        ));
    }
    Ok(())
}

/// Raises `abort` on drop so an error or panic in the main pass stops a
/// concurrent snapshot pass at its next chunk instead of waiting for it to
/// finish an export that will never be published.
struct AbortOnDrop<'a>(&'a AtomicBool);

impl Drop for AbortOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Run the main pass on this thread and the snapshot `task` beside it. A
/// failed or panicking main pass raises `abort` before the worker is joined,
/// so the worker can stop at its next chunk. `after_main` sees the main result
/// before the worker is awaited. Returns the main result and the task's,
/// `None` when there was none.
fn run_passes<M, C: Send>(
    abort: &AtomicBool,
    main: impl FnOnce() -> Result<M, CliError>,
    task: Option<impl FnOnce() -> Result<C, CliError> + Send>,
    after_main: impl FnOnce(&Result<M, CliError>),
) -> Result<(M, Option<C>), CliError> {
    thread::scope(|scope| {
        let worker = task
            .map(|run| {
                thread::Builder::new()
                    .name("checkpoints".into())
                    .spawn_scoped(scope, run)
            })
            .transpose()
            .map_err(|error| {
                std::io::Error::new(error.kind(), format!("starting checkpoint worker: {error}"))
            })?;
        let abort_guard = AbortOnDrop(abort);
        let main = main();
        if main.is_ok() {
            std::mem::forget(abort_guard);
        } else {
            drop(abort_guard);
        }
        after_main(&main);
        let checkpoints = worker.map(|worker| {
            (worker.join())
                .unwrap_or_else(|_| Err(CliError::Usage("checkpoint pass panicked".to_owned())))
        });
        // Join even on main failure, then give the main error priority.
        Ok((main?, checkpoints.transpose()?))
    })
}

pub fn run(vrf_path: &str, out_dir: &str, options: Options<'_>) -> Result<(), CliError> {
    options.check()?;
    let with_checkpoints = options.checkpoints;
    let start = Instant::now();

    eprintln!("reading {}...", safe(vrf_path));
    let (preamble, input) = FileInput::open(Path::new(vrf_path))?;
    let file_size = input.len();
    let checkpoint_input = with_checkpoints.then(|| input.checkpoints()).transpose()?;
    let replay = Replay::new(&preamble);
    eprintln!(
        "branch: {}, flags: 0x{:04X}, compressed: {}, duration: {} ms",
        safe(replay.branch),
        replay.flags,
        replay.compressed,
        preamble.info.length_in_ms
    );

    let destination = PathBuf::from(out_dir);
    let output = OutputTransaction::begin(&destination, Path::new(vrf_path))?;
    // A linked --out is published at its target; name that directory from here on.
    let destination = output.link_target().map_or(destination, Path::to_path_buf);
    let out_path = output.path();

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
    // A serial run opens the snapshot tables only after the main pass is
    // done and released, so the two passes' encoders and decode state never
    // coexist; a concurrent one needs them up front.
    let checkpoint_writers = (with_checkpoints && !options.serial)
        .then(|| checkpoints::CheckpointWriters::new(&mut create, false))
        .transpose()?;

    let mut pass = Pass::new(&replay)?;
    let mut totals = RunTotals::default();

    let mut progress = options.main_progress(start);
    options.stage("main");
    // Raised when the main pass fails, so a concurrent snapshot pass stops at
    // its next chunk instead of decoding the rest of a replay whose export
    // is already lost.
    let abort = AtomicBool::new(false);
    let main = || {
        input.walk(
            &replay,
            false,
            options.serial,
            &mut progress,
            &mut |chunk| tables.write_chunk(chunk, &mut pass, &mut totals),
        )
    };
    let run_checkpoints = |input: CheckpointInput, writers| {
        checkpoints::run(&replay, writers, |on_checkpoint| {
            input.for_each_chunk(&mut |payload| {
                options.check()?;
                check_not_aborted(&abort)?;
                on_checkpoint(payload)
            })
        })
    };

    // A main error takes precedence over any concurrent checkpoint error.
    // Serial mode defers the snapshot walk until the main writers close.
    let (unknown_chunks, mut checkpoints, serial_input) = if options.serial {
        (main()?, None, checkpoint_input)
    } else {
        let task = checkpoint_writers
            .zip(checkpoint_input)
            .map(|(writers, input)| move || run_checkpoints(input, writers));
        let (main, checkpoints) = run_passes(&abort, main, task, |main| {
            if with_checkpoints && main.is_ok() {
                options.stage("checkpoints");
            }
        })?;
        (main, checkpoints, None)
    };

    totals.unknown_chunks = unknown_chunks;
    options.check()?;
    options.stage("finishing tables");

    let (mut summary, partials) = tables.finish_main_pass(pass, &mut totals)?;
    write_net_guids(&mut create, &mut summary.cache, &mut totals)?;

    if let Some(input) = serial_input {
        options.stage("checkpoints");
        let writers = checkpoints::CheckpointWriters::new(create, true)?;
        checkpoints = Some(run_checkpoints(input, writers)?);
    }
    options.check()?;
    let error_report = absorb_checkpoint_pass(checkpoints.as_mut(), partials, &mut totals)?;

    // Even partials and the last checkpoint footer have now been flushed.
    for (path, file) in files {
        file.sync_all().map_err(|error| io_at(&path, error))?;
    }

    let net_stats = &summary.net;
    totals.export_groups = summary.cache.group_count();
    totals.total_packets = summary.packets;
    totals.frames = summary.frames;
    totals.frame_skips = summary.frame_skips;
    totals.non_finite_frame_times = summary.non_finite_frame_times;
    totals.elapsed = start.elapsed();

    // Before the summary, so the path it prints names a file that exists.
    let staged_manifest_path = out_path.join(MANIFEST);
    let players: Vec<_> = summary
        .players
        .iter()
        .map(|(guid, id)| (*guid, id))
        .collect();
    manifest::write_manifest(
        &staged_manifest_path,
        vrf_path,
        file_size,
        &preamble,
        &summary.cache,
        &players,
        &ManifestQuality {
            run: &totals,
            net: net_stats,
            error_report: &error_report,
            checkpoints: checkpoints.as_ref().map(|cp| &cp.stats),
        },
    )?;

    // Before `publish`: see `summary::stale_checkpoint_note`.
    totals.stale_checkpoint_note = summary::stale_checkpoint_note(&destination, with_checkpoints);

    // Every table and the manifest are complete and closed. A run that failed
    // before here dropped the guard, removing staging only.
    options.check()?;
    output.publish()?;
    options.stage("complete");
    let manifest_path = destination.join(MANIFEST);

    summary::print(
        &mut std::io::stderr().lock(),
        &destination,
        net_stats,
        &totals,
        &error_report,
        checkpoints.as_ref().map(|cp| &cp.stats),
        &manifest_path,
    );

    Ok(())
}

/// The server's own labelled timeline: uncompressed and independent of
/// replication, so written straight out. Layout [u32 tag][N x u32
/// words][FString][f32] for groups whose word count, tag and public name are
/// established; the parse must consume it exactly and its seconds must match
/// Time1. A mismatch is counted, never guessed at; `raw_payload` keeps every
/// byte.
fn write_event<W: Write + Send>(
    payload: &[u8],
    table: &mut TableSink<EventsTable, W>,
    totals: &mut RunTotals,
) -> Result<(), CliError> {
    let event = parse_event_chunk(payload)?;
    totals.event_trailing_bytes += event.trailing_bytes as u64;
    // The layout checks only: the row keeps every byte either way, and the
    // framing checks `Strict` adds are the gameplay projection's.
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

/// Write `records`, counting each into `rows` and `bits` as it reaches the
/// writer. The checkpoint pass labels its own rows; the rest are the main
/// pass's.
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
    fn event_writer_interop() {
        use vrf_testkit::{add_f32, add_fstring, add_i32, add_u32};

        // Capture the exact records passed to the events table, in order.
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

    /// A snapshot pass over `CHUNKS` chunks, gated like the real one. Before
    /// its second chunk it waits up to `wait` for the abort, so the outcome
    /// does not depend on how fast the main pass fails.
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
            Some(snapshot_pass(&abort, &processed, Duration::from_secs(5))),
            |_| {},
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
        let (main, checkpoints) = run_passes(
            &abort,
            || {
                // The worker may be waiting on an abort that never comes; the
                // bounded wait in `snapshot_pass` ends it.
                Ok(7)
            },
            Some(snapshot_pass(&abort, &processed, Duration::ZERO)),
            |_| {},
        )
        .unwrap();
        assert_eq!(main, 7);
        assert_eq!(checkpoints, Some(()));
        assert_eq!(processed.load(Ordering::Relaxed), CHUNKS);
        assert!(!abort.load(Ordering::Acquire));
    }

    #[test]
    fn a_checkpoint_panic_is_an_error_after_a_successful_main_pass() {
        let error = run_passes(
            &AtomicBool::new(false),
            || Ok(()),
            Some(|| -> Result<(), CliError> { panic!("checkpoint failed") }),
            |_| {},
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
                Some(snapshot_pass(&abort, &processed, Duration::from_secs(5))),
                |_| {},
            )
        }));
        assert!(caught.is_err());
        assert!(abort.load(Ordering::Acquire));
        assert!(processed.load(Ordering::Relaxed) <= 1);
    }
}
