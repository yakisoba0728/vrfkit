#![forbid(unsafe_code)]

//! Native directory exports. The two streams own independent replay cursors
//! and registries. Only a complete, closed set of tables can be published.
//! The input must remain stable throughout the operation. Use a parent
//! directory you control and keep the destination private.

mod passes;
mod summary;
mod transaction;

pub use crate::CommandError;
use crate::command::{at, open, safe};
use crate::{CheckpointStats, DecodeStats, ValidationVerdict};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use transaction::Transaction;
use vrf_decode::OverlayErrorReport;
use vrf_export::manifest::{self, Manifest, Player};
use vrf_export::{MANIFEST, TableStats};

/// A replay and its output directory. The default is a parallel, main-only
/// export with no progress output and no cancellation file.
#[derive(Debug, Copy, Clone)]
#[must_use]
pub struct ExportRequest<'a> {
    pub input: &'a Path,
    pub destination: &'a Path,
    pub checkpoints: bool,
    pub low_resource: bool,
    pub progress: bool,
    pub cancel_file: Option<&'a Path>,
}

impl<'a> ExportRequest<'a> {
    pub fn new(
        input: &'a (impl AsRef<Path> + ?Sized),
        destination: &'a (impl AsRef<Path> + ?Sized),
    ) -> Self {
        Self {
            input: input.as_ref(),
            destination: destination.as_ref(),
            checkpoints: false,
            low_resource: false,
            progress: false,
            cancel_file: None,
        }
    }

    /// Include all seven snapshot tables and append saved partials last.
    pub const fn with_checkpoints(self, checkpoints: bool) -> Self {
        Self {
            checkpoints,
            ..self
        }
    }

    /// Disable read-ahead, concurrent snapshots and threaded encoders.
    pub const fn with_low_resource(self, low_resource: bool) -> Self {
        Self {
            low_resource,
            ..self
        }
    }

    /// Enable progress messages on stderr, including the completion report.
    pub const fn with_progress(self, progress: bool) -> Self {
        Self { progress, ..self }
    }

    /// Cancel the operation if this path appears before publication.
    pub const fn with_cancel_file(self, cancel_file: Option<&'a Path>) -> Self {
        Self {
            cancel_file,
            ..self
        }
    }

    fn check(&self) -> Result<(), CommandError> {
        if let Some(path) = self.cancel_file {
            if path.try_exists().map_err(|e| at(path, e))? {
                return Err(CommandError::Usage(
                    "export cancelled before publication".into(),
                ));
            }
        }
        Ok(())
    }

    fn stage(&self, err: &mut dyn Write, label: &str) {
        if self.progress {
            let _ = writeln!(err, "export: {label}");
        }
    }
}

/// A successful publication. Paths and event layout messages may contain
/// private information. All table counts come from finalized writers.
#[derive(Debug)]
#[non_exhaustive]
pub struct ExportReceipt {
    pub destination: PathBuf,
    /// Prior output left after publication because cleanup failed. Inspect
    /// the directory before removal, as cleanup may have removed some files.
    pub retained_backup: Option<PathBuf>,
    pub tables: TableStats,
    pub replay_data_chunks: u64,
    pub checkpoint_chunks: u64,
    pub verdict: ValidationVerdict,
    /// Time through table completion, as recorded in the manifest.
    pub elapsed: Duration,
}

impl ExportReceipt {
    pub fn manifest_path(&self) -> PathBuf {
        self.destination.join(MANIFEST)
    }
}

/// Publish a new export, replacing an empty directory or a recognized prior
/// export. The input path must be UTF-8 for the manifest. Links and unrelated
/// directory entries are refused. If the final rename fails, the prior output
/// is restored when possible and the error describes any recoverable copies.
///
/// ```no_run
/// #![forbid(unsafe_code)]
/// use vrfkit::native::{ExportRequest, publish};
/// let request = ExportRequest::new("match.vrf", "tables").with_checkpoints(true);
/// let receipt = publish(request)?;
/// assert!(receipt.tables.checkpoints.is_some());
/// # Ok::<(), vrfkit::CommandError>(())
/// ```
pub fn publish(request: ExportRequest<'_>) -> Result<ExportReceipt, CommandError> {
    if request.progress {
        publish_to(request, &mut io::stderr())
    } else {
        publish_to(request, &mut io::sink())
    }
}

#[inline(never)]
pub(crate) fn publish_to(
    request: ExportRequest<'_>,
    err: &mut dyn Write,
) -> Result<ExportReceipt, CommandError> {
    request.check()?;
    let start = Instant::now();
    let source = request
        .input
        .to_str()
        .ok_or_else(|| CommandError::Usage("input replay path is not valid UTF-8".into()))?;
    let _ = writeln!(err, "reading {}...", safe(source));
    let input = open(request.input)?;
    let snapshots = request.checkpoints.then(|| input.reopen()).transpose()?;
    let pre = input.metadata();
    let _ = writeln!(
        err,
        "branch: {}, flags: 0x{:04X}, compressed: {}, duration: {} ms",
        safe(&pre.header.replay_version.branch),
        pre.header.flags,
        pre.info.compressed,
        pre.info.length_in_ms,
    );

    let mut txn = Transaction::begin(request.destination, request.input, err)?;
    let produce = || {
        let mut written = passes::write(request, input, snapshots, &mut txn, start, err)?;
        written.write_manifest(source, &mut txn)?;
        request.check()?;
        Ok(written)
    };
    let written = match produce() {
        Ok(done) => done,
        Err(error) => {
            txn.discard(err);
            return Err(error);
        }
    };
    let dropped = txn.dropped_tables(request.checkpoints);
    let retained_backup = txn.commit(request, err)?;
    request.stage(err, "complete");
    let _ = summary::print(err, request.destination, &written, &dropped);
    let main = &written.main;
    Ok(ExportReceipt {
        destination: request.destination.to_owned(),
        retained_backup,
        replay_data_chunks: main.replay_data_chunks,
        checkpoint_chunks: written.saved.as_ref().map_or(0, |s| s.chunks),
        verdict: vrf_engine::verdict_from_stats(&main.net, main.replay_data_trailing_bytes),
        tables: written.tables,
        elapsed: written.elapsed,
    })
}

type MainStats = vrf_engine::MainStats<std::sync::Arc<crate::Preamble>>;

struct Written {
    main: MainStats,
    saved: Option<CheckpointStats>,
    tables: TableStats,
    errors: OverlayErrorReport,
    elapsed: Duration,
}

impl Written {
    fn write_manifest(&mut self, source: &str, txn: &mut Transaction) -> io::Result<()> {
        let main = &self.main;
        let players: Vec<_> = main
            .players
            .iter()
            .map(|(guid, player)| Player {
                actor_net_guid: *guid,
                subject: player.subject.as_deref(),
                character_net_guids: &player.character_net_guids,
            })
            .collect();
        let mut doc = Manifest::new(
            source,
            main.file_size,
            &main.metadata,
            &main.registry,
            &main.net,
            &self.tables,
        );
        doc.players = &players;
        doc.run = manifest::RunStats {
            elapsed: self.elapsed,
            packets: u64::from(main.packets),
            chunks_processed: main.replay_data_chunks,
            unknown_chunks: main.unknown_chunks,
            replay_data_trailing_bytes: main.replay_data_trailing_bytes,
            frame_skips: main.frame_skips,
            non_finite_frame_times: main.non_finite_frame_times,
            overlay_error_buckets: self.errors.bucket_count() as u64,
            overlay_errors_reported: self.errors.total_errors(),
            overlay_errors_unattributed: self.errors.overflow_errors(),
            sink: sink_stats(&main.sink),
        };
        if let Some(cp) = &mut self.saved {
            // Lend the aggregate to the serializer without copying potentially
            // large diagnostic strings. Recover it for the terminal report.
            doc.checkpoints = manifest::CheckpointStats {
                chunks: cp.chunks,
                trailing_bytes: cp.trailing_bytes,
                literal_paths: cp.literal_paths,
                indexed_paths: cp.indexed_paths,
                resolved_path_indices: cp.resolved_path_indices,
                guid_entries: cp.guid_entries,
                group_records: cp.group_records,
                exported_fields: cp.exported_fields,
                frames: cp.frames,
                frame_skips: cp.frame_skips,
                non_finite_frame_times: cp.non_finite_frame_times,
                packets: cp.packets,
                actor_rows_dropped: dropped_actors(cp),
                movement_rows_dropped: cp.movement_rows,
                dropped_field_exports: cp.dropped_field_exports,
                replaced_export_groups: cp.replaced_export_groups,
                renamed_field_exports: cp.renamed_field_exports,
                net: std::mem::take(&mut cp.net),
                sink: sink_stats(&cp.sink),
            };
        }
        txn.manifest(&doc)?;
        if let Some(cp) = &mut self.saved {
            cp.net = doc.checkpoints.net;
        }
        Ok(())
    }
}

fn dropped_actors(stats: &CheckpointStats) -> u64 {
    (stats.net.actor_opens + stats.net.actor_closes).saturating_sub(stats.actor_rows)
}

fn sink_stats(stats: &DecodeStats) -> manifest::SinkStats {
    manifest::SinkStats {
        counters: stats.counters().into_iter().collect(),
        movement_first_error: stats.movement_first_error.clone(),
        struct_blob_first_error: stats.struct_blob_first_error.clone(),
    }
}
