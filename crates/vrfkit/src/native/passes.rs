#![forbid(unsafe_code)]

//! One main cursor and, optionally, one entirely independent checkpoint
//! cursor. The checkpoint thread never touches the terminal or main writers.

mod rows;

use super::transaction::Sink;
use super::{CommandError, ExportRequest, MainStats, Transaction, Written};
use crate::{CheckpointStats, Fault, MovementMode, ReadError, ReadOptions, ReplayFile};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use vrf_engine::TableEvent;
use vrf_export::{CheckpointWriters, CompletedCheckpoints, MainWriters, PendingPartials};

type Saved = (CheckpointStats, CompletedCheckpoints);
type Main = (MainStats, PendingPartials<Sink>);

pub(super) fn write(
    request: ExportRequest<'_>,
    input: ReplayFile,
    snapshots: Option<ReplayFile>,
    txn: &mut Transaction,
    start: Instant,
    err: &mut dyn Write,
) -> Result<Written, CommandError> {
    let serial = request.low_resource;
    txn.check_stage()?;
    let mut tables = MainWriters::new(|name| txn.table(name), serial)?;
    vrf_net::Transform::require(&input.metadata().header.replay_version.branch)
        .map_err(Fault::from)?;
    request.stage(err, "main");
    let concurrent = snapshots.is_some() && !serial;
    let main = |status: &mut dyn Write| -> Result<Main, CommandError> {
        let mut main = main_pass(request, input, &mut tables, start, status)?;
        request.check()?;
        if concurrent {
            request.stage(status, "checkpoints");
        }
        request.stage(status, "finishing tables");
        main.registry.release_group_lookup_tables();
        let partials = tables.finish_registry(&main.registry)?;
        main.registry.release_guid_lookup_tables();
        Ok((main, partials))
    };
    let ((mut main, partials), saved) = match snapshots {
        Some(cursor) if !serial => {
            txn.check_stage()?;
            // Even a checkpoint writer setup error is secondary to a main
            // stream or footer failure, just as in low-resource mode.
            let writers = CheckpointWriters::new(|name| txn.table(name), false);
            let (main, saved) = together(
                || main(err),
                |abort| saved_pass(request, cursor, writers?, abort),
            )?;
            (main, Some(saved))
        }
        Some(cursor) => {
            // Only the unfinished partials table spans the two serial passes.
            let result = main(err)?;
            request.stage(err, "checkpoints");
            txn.check_stage()?;
            let writers = CheckpointWriters::new(|name| txn.table(name), true)?;
            let saved = saved_pass(request, cursor, writers, &AtomicBool::new(false))?;
            (result, Some(saved))
        }
        None => (main(err)?, None),
    };
    request.check()?;
    let mut errors = std::mem::take(&mut main.sink.overlay.error_report);
    let (stats, tail) = match saved {
        Some((stats, completed)) => {
            errors.merge_from(&stats.sink.overlay.error_report);
            (Some(stats), Some(completed))
        }
        None => (None, None),
    };
    let tables = partials.finish(tail)?;
    Ok(Written {
        main,
        saved: stats,
        tables,
        errors,
        elapsed: start.elapsed(),
    })
}

fn main_pass(
    request: ExportRequest<'_>,
    input: ReplayFile,
    writers: &mut MainWriters<Sink>,
    mut last: Instant,
    err: &mut dyn Write,
) -> Result<MainStats, CommandError> {
    let options = ReadOptions::default().with_serial(request.low_resource);
    let mut progress = |pos, len| {
        request.check()?;
        if request.progress && (pos == len || last.elapsed() >= Duration::from_millis(500)) {
            let pct = u128::from(pos) * 100 / u128::from(u64::max(len, 1));
            let _ = writeln!(err, "export: main {pct}% ({pos}/{len} bytes)");
            last = Instant::now();
        }
        Ok(())
    };
    if !request.low_resource {
        return rows::run(input, options, writers, &mut progress);
    }
    input
        .write_main_shared(
            options,
            |event| match event {
                TableEvent::Records(b) if b.checkpoint.is_none() => writers
                    .records(b.fields, b.movement, b.actors, b.partials)
                    .map_err(Into::into),
                TableEvent::ContainerEvent(event) => writers.event(event).map_err(Into::into),
                _ => Err(unexpected()),
            },
            progress,
        )
        .map_err(from_read)
}

fn saved_pass(
    request: ExportRequest<'_>,
    cursor: ReplayFile,
    mut writers: CheckpointWriters<Sink>,
    abort: &AtomicBool,
) -> Result<Saved, CommandError> {
    let options = ReadOptions::default()
        .with_serial(true)
        .with_movement(MovementMode::Counts);
    let stats = cursor
        .write_checkpoints(
            options,
            |event| {
                match event {
                    TableEvent::Declaration(decl) => writers.declaration(&decl)?,
                    TableEvent::Records(b) => {
                        let snapshot = b.checkpoint.ok_or_else(unexpected)?;
                        writers.records_draining_partials(
                            &snapshot.identity,
                            b.fields,
                            b.actors,
                            b.blocks,
                            b.partials,
                        )?;
                    }
                    TableEvent::CheckpointEnd {
                        checkpoint,
                        registry,
                    } => {
                        writers.registry(&checkpoint.identity, registry)?;
                    }
                    TableEvent::ContainerEvent(_) => return Err(unexpected()),
                }
                Ok(())
            },
            |_, _| {
                if abort.load(Ordering::Acquire) {
                    return Err(CommandError::Usage(
                        "checkpoint pass stopped: the main pass failed".into(),
                    ));
                }
                request.check()
            },
        )
        .map_err(from_read)?;
    Ok((stats, writers.finish()?))
}

// Signal the snapshot pass on either a returned error or unwinding.
struct Cancel<'a> {
    worker: &'a AtomicBool,
    armed: bool,
}

impl Drop for Cancel<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.worker.store(true, Ordering::Release);
        }
    }
}

fn together(
    main: impl FnOnce() -> Result<Main, CommandError>,
    saved: impl FnOnce(&AtomicBool) -> Result<Saved, CommandError> + Send,
) -> Result<(Main, Saved), CommandError> {
    let abort = AtomicBool::new(false);
    thread::scope(|scope| {
        let worker = thread::Builder::new()
            .name("checkpoints".into())
            .spawn_scoped(scope, || saved(&abort))
            .map_err(|e| io::Error::new(e.kind(), format!("starting checkpoint worker: {e}")))?;
        let mut guard = Cancel {
            worker: &abort,
            armed: true,
        };
        let result = main();
        guard.armed = result.is_err();
        drop(guard);
        // Join unconditionally. The main stream determines error precedence.
        let joined = worker.join();
        let stats = result?;
        let saved =
            joined.map_err(|_| CommandError::Usage("checkpoint pass panicked".into()))??;
        Ok((stats, saved))
    })
}

fn unexpected() -> CommandError {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "table event in the wrong replay stream",
    )
    .into()
}

fn from_read(error: ReadError<CommandError>) -> CommandError {
    match error {
        ReadError::Consumer(cause) => cause,
        ReadError::Replay(fault) => fault.into(),
        ReadError::InputLimit { .. } => io::Error::other(error).into(),
    }
}
