//! `export` subcommand driver -- full pipeline from .vrf to Parquet.
//!
//! One wire-order pass: the frame walk applies a frame's ExportData, then
//! lends that exact cache state to its packets, so packet-side export
//! mutations precede the next packet and a later frame's schema cannot leak
//! backward. [`writers`] runs the large tables off the packet loop,
//! [`checkpoints`] is the optional snapshot pass on its own thread,
//! [`publish`] stages and publishes the directory, and [`summary`] prints the
//! stderr report whose labels the Python harnesses parse.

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
use vrf_export::{
    ActorWriter, EventRecord, EventWriter, FieldWriter, MovementWriter, NetGuidWriter,
    PartialRecord, PartialWriter,
};

use crate::error::{CliError, io_at};
use crate::manifest::{self, ManifestQuality};
use crate::pass::{Chunk, Pass, Replay, net_guid_record, sorted_net_guid_entries};
use crate::reader_input::FileInput;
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
            if path.try_exists()? {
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
) -> (Result<M, CliError>, Result<Option<C>, CliError>) {
    thread::scope(|scope| {
        let worker = task.map(|run| scope.spawn(run));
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
        (main, checkpoints.transpose())
    })
}

pub fn run(vrf_path: &str, out_dir: &str, options: Options<'_>) -> Result<(), CliError> {
    options.check()?;
    let with_checkpoints = options.checkpoints;
    let start = Instant::now();

    eprintln!("reading {vrf_path}...");
    let (preamble, input) = FileInput::open(Path::new(vrf_path))?;
    let file_size = usize::try_from(input.len())
        .map_err(|_| std::io::Error::other("replay size exceeds address space"))?;
    let checkpoint_input = with_checkpoints.then(|| input.checkpoints()).transpose()?;
    let replay = Replay::new(&preamble);
    eprintln!(
        "branch: {}, flags: 0x{:04X}, compressed: {}, duration: {} ms",
        replay.branch, replay.flags, replay.compressed, preamble.info.length_in_ms
    );

    let destination = PathBuf::from(out_dir);
    let output = OutputTransaction::begin(&destination, Path::new(vrf_path))?;
    let out_path = output.path();

    let create = |name: &str| -> Result<BufWriter<fs::File>, CliError> {
        let path = out_path.join(name);
        let file = fs::File::create(&path).map_err(|error| io_at(&path, error))?;
        Ok(BufWriter::new(file))
    };

    let mut actor_writer = ActorWriter::new(create("actors.parquet")?)?;
    // A couple of hundred rows, so inline like `actors`: far below a thread's
    // worth of encoding.
    let mut event_writer = EventWriter::new(create("events.parquet")?)?;
    let mut partial_writer = PartialWriter::new(create("partials.parquet")?)?;
    // A serial run opens the snapshot tables only after the main pass is
    // done and released, so the two passes' encoders and decode state never
    // coexist; a concurrent one needs them up front.
    let checkpoint_writers = (with_checkpoints && !options.serial)
        .then(|| checkpoints::CheckpointWriters::new(create, false))
        .transpose()?;

    let mut fields = TableSink::new(
        "fields",
        FieldWriter::new(create("fields.parquet")?)?,
        options.serial,
    );
    let mut movement = TableSink::new(
        "movement",
        MovementWriter::new(create("movement.parquet")?)?,
        options.serial,
    );

    let mut pass = Pass::new(&replay)?;
    let mut totals = RunTotals::default();

    let mut last = start;
    let mut progress = |position: u64, len: u64| {
        options.check()?;
        if options.progress && (position == len || last.elapsed().as_millis() >= 500) {
            eprintln!(
                "export: main {}% ({position}/{len} bytes)",
                position.saturating_mul(100) / len.max(1)
            );
            last = Instant::now();
        }
        Ok(())
    };
    options.stage("main");
    // Serial mode starts the snapshot pass only after a successful main pass.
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
            &mut |chunk| {
                match chunk {
                    Chunk::Event(payload) => write_event(payload, &mut event_writer, &mut totals)?,
                    Chunk::ReplayData(frames, unread) => {
                        totals.replay_data_trailing_bytes += unread as u64;
                        pass.walk(frames, &mut totals.sink, |buffers| {
                            fields.append(&mut buffers.fields)?;
                            totals.movement_rows += buffers.movement.len() as u64;
                            movement.append(&mut buffers.movement)?;
                            if !buffers.actors.is_empty() {
                                actor_writer.push_batch(buffers.actors.drain(..))?;
                            }
                            if !buffers.partials.is_empty() {
                                push_partials(
                                    &mut partial_writer,
                                    buffers.partials.drain(..),
                                    &mut totals.partial_rows,
                                    &mut totals.partial_bits,
                                )?;
                            }
                            Ok(())
                        })?;
                        totals.chunks_processed += 1;
                    }
                    Chunk::Checkpoint(_) => {}
                }
                Ok(())
            },
        )
    };
    // Everything the main pass owes once it has walked the file: its tables
    // closed, its decode state dropped, its schema and totals kept.
    // A macro rather than a closure: it borrows the writers the walk closure
    // above still holds until it has been called.
    macro_rules! finish_main {
        ($unknown_chunks:expr) => {{
            totals.unknown_chunks = $unknown_chunks;
            options.check()?;
            options.stage("finishing tables");

            // End the pass and release its decode state before joining the
            // table writers, so their final row groups do not run beside the
            // reader, channel state and record buffers.
            pass.finish();
            push_partials(
                &mut partial_writer,
                pass.buffers.partials.drain(..),
                &mut totals.partial_rows,
                &mut totals.partial_bits,
            )?;
            let mut summary = pass.into_summary();
            summary.cache.release_group_lookup_tables();

            // Joined before the elapsed time is taken and any file size is read,
            // so both files are complete and both results are checked.
            fields.finish()?;
            movement.finish()?;
            actor_writer.finish()?;
            event_writer.finish()?;

            // After the pass: a GUID's outer may be declared in a later chunk
            // than the one that first referenced it.
            let net_guids = sorted_net_guid_entries(&summary.cache);
            totals.net_guid_rows = net_guids.len();
            let mut net_guid_writer = NetGuidWriter::new(create("net_guids.parquet")?)?;
            net_guid_writer.push_batch(net_guids.iter().map(net_guid_record))?;
            drop(net_guids);
            net_guid_writer.finish()?;
            summary.cache.release_guid_lookup_tables();
            summary
        }};
    }

    let (summary, mut checkpoints) = if options.serial {
        // The snapshot pass starts only after a successful main pass.
        let unknown_chunks = main()?;
        let summary = finish_main!(unknown_chunks);
        let checkpoints = checkpoint_input
            .map(|checkpoint_input| -> Result<_, CliError> {
                options.stage("checkpoints");
                let writers = checkpoints::CheckpointWriters::new(create, true)?;
                checkpoints::run(&replay, writers, |on_checkpoint| {
                    checkpoint_input.for_each_chunk(&mut |payload| {
                        options.check()?;
                        on_checkpoint(payload)
                    })
                })
            })
            .transpose()?;
        (summary, checkpoints)
    } else {
        let task = checkpoint_writers
            .zip(checkpoint_input)
            .map(|(writers, checkpoint_input)| {
                let replay = &replay;
                let control = &options;
                let abort = &abort;
                move || {
                    checkpoints::run(replay, writers, |on_checkpoint| {
                        checkpoint_input.for_each_chunk(&mut |payload| {
                            control.check()?;
                            check_not_aborted(abort)?;
                            on_checkpoint(payload)
                        })
                    })
                }
            });
        let (main, checkpoints) = run_passes(&abort, main, task, |main| {
            if with_checkpoints && main.is_ok() {
                options.stage("checkpoints");
            }
        });
        let unknown_chunks = main?;
        let checkpoints = checkpoints?;
        (finish_main!(unknown_chunks), checkpoints)
    };
    options.check()?;

    // Both passes' decode errors: the only place a checkpoint-only one surfaces.
    let mut error_report = std::mem::take(&mut totals.sink.overlay.error_report);
    // After every main-pass row: partials.parquet is ordered by pass, then
    // stream position.
    if let Some(cp) = checkpoints.as_mut() {
        error_report.merge_from(&cp.stats.sink.overlay.error_report);
        push_partials(
            &mut partial_writer,
            cp.partials.drain(..),
            &mut cp.stats.partial_rows,
            &mut cp.stats.partial_bits,
        )?;
    }
    partial_writer.finish()?;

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
    writer: &mut EventWriter<W>,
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
    writer.push(EventRecord {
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
    writer: &mut PartialWriter<W>,
    records: impl IntoIterator<Item = PartialRecord>,
    rows: &mut u64,
    bits: &mut u64,
) -> Result<(), CliError> {
    writer.push_batch(records.into_iter().map(|mut record| {
        *rows += 1;
        *bits += record.bit_count;
        if record.checkpoint_id.is_none() {
            record.source = "main";
        }
        record
    }))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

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
        let (main, checkpoints) = run_passes(
            &abort,
            || Err::<(), _>(CliError::Usage("main pass failed".to_owned())),
            Some(snapshot_pass(&abort, &processed, Duration::from_secs(5))),
            |_| {},
        );
        assert!(main.is_err());
        assert!(checkpoints.is_err(), "the worker saw the abort");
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
        );
        assert_eq!(main.unwrap(), 7);
        assert_eq!(checkpoints.unwrap(), Some(()));
        assert_eq!(processed.load(Ordering::Relaxed), CHUNKS);
        assert!(!abort.load(Ordering::Acquire));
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
