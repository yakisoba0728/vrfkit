//! The optional Checkpoint pass.
//!
//! A checkpoint is a full-state snapshot (its own GUID cache, export map and a
//! DemoFrame re-opening every live actor), so each gets a fresh decode pass:
//! sharing its cache, reader or channels would leak snapshot opens and
//! archetype mappings into the ReplayData pass. Its rows go to separate
//! tables because packet, channel and NetGUID namespaces restart in each
//! snapshot, which also leaves the main tables byte-identical either way.

use std::io::Write;

use vrf_export::{
    CheckpointActorRecord, CheckpointActorsTable, CheckpointBlocksTable,
    CheckpointExportFieldsTable, CheckpointExportGroupsTable, CheckpointFieldRecord,
    CheckpointFieldsTable, CheckpointGuidEntriesTable, CheckpointNetGuidRecord,
    CheckpointNetGuidsTable, PartialRecord, PartialsTable, Table,
};
use vrf_frame::FrameSkips;
use vrf_net::stats::NetStats;
use vrf_schema::SchemaLimits;

use super::writers::TableSink;
use crate::checkpoints::{CheckpointDecode, CheckpointMode, CheckpointOutput, decode_checkpoint};
use crate::error::CliError;
use crate::pass::{Replay, net_guid_record, sorted_net_guid_entries};
use crate::sink::{ExportStats, MovementCapture};

/// Counters for the optional checkpoint pass, kept together so the summary
/// cannot report one and quietly omit another.
#[derive(Debug, Default)]
pub(crate) struct CheckpointStats {
    pub chunks: u64,
    /// Bytes after each chunk's archive plus archive bytes the Oodle codec
    /// never read; 0 on every corpus checkpoint.
    pub trailing_bytes: u64,
    pub guid_entries: u64,
    pub literal_paths: u64,
    pub indexed_paths: u64,
    pub resolved_path_indices: u64,
    pub group_records: u64,
    pub exported_fields: u64,
    /// DemoFrames walked, not assumed to be one per chunk.
    pub frames: u64,
    pub frame_skips: FrameSkips,
    pub non_finite_frame_times: u64,
    pub packets: u64,
    pub field_rows: u64,
    pub actor_rows_written: u64,
    pub net_guid_rows_written: u64,
    pub block_rows_written: u64,
    pub guid_entry_rows_written: u64,
    pub export_group_rows_written: u64,
    pub export_field_rows_written: u64,
    pub partial_rows: u64,
    pub partial_bits: u64,
    /// Each chunk's opens and closes (one row each) less the actor rows it
    /// wrote.
    pub actor_rows_dropped: u64,
    pub movement_rows_dropped: u64,
    /// Apart from the main pass's baseline-pinned totals, which mixing would
    /// move by a flag-dependent amount.
    pub sink: ExportStats,
    /// Replication/framing counters from every finalized checkpoint reader.
    pub net: NetStats,
    /// The three schema-loss counts of [`vrf_schema::NetGuidCache`], summed
    /// over each chunk's own cache; the main pass's cache sees none of them.
    pub dropped_field_exports: u64,
    pub replaced_export_groups: u64,
    pub renamed_field_exports: u64,
}

impl CheckpointStats {
    /// Fold in one finished chunk's reader counters and its dropped actor
    /// rows.
    fn absorb_chunk_net(&mut self, chunk_net: &mut NetStats, actor_rows: u64) {
        self.actor_rows_dropped +=
            (chunk_net.actor_opens + chunk_net.actor_closes).saturating_sub(actor_rows);
        self.net.absorb(chunk_net);
    }
}

pub(super) struct CheckpointWriters<W: Write + Send> {
    pub fields: TableSink<CheckpointFieldsTable, W>,
    pub actors: TableSink<CheckpointActorsTable, W>,
    pub net_guids: TableSink<CheckpointNetGuidsTable, W>,
    pub blocks: TableSink<CheckpointBlocksTable, W>,
    pub guid_entries: TableSink<CheckpointGuidEntriesTable, W>,
    pub export_groups: TableSink<CheckpointExportGroupsTable, W>,
    pub export_fields: TableSink<CheckpointExportFieldsTable, W>,
}

impl<W: Write + Send> CheckpointWriters<W> {
    /// Every checkpoint table's writer, over `create(file name)`.
    pub fn new(
        mut create: impl FnMut(&str) -> Result<W, CliError>,
        serial: bool,
    ) -> Result<Self, CliError>
    where
        W: 'static,
    {
        Ok(Self {
            // The one checkpoint table large enough to take off the decode
            // thread, for the reason `writers` gives for fields and movement.
            fields: TableSink::open(&mut create, "checkpoint_fields", serial)?,
            actors: TableSink::open(&mut create, "checkpoint_actors", true)?,
            net_guids: TableSink::open(&mut create, "checkpoint_net_guids", true)?,
            blocks: TableSink::open(&mut create, "checkpoint_blocks", true)?,
            guid_entries: TableSink::open(&mut create, "checkpoint_guid_entries", true)?,
            export_groups: TableSink::open(&mut create, "checkpoint_export_groups", true)?,
            export_fields: TableSink::open(&mut create, "checkpoint_export_fields", true)?,
        })
    }

    // Drain each batch before the next packet reuses its buffers. Only
    // partial fragments wait for the main stream's writer to catch up.
    fn write_output(
        &mut self,
        output: CheckpointOutput<'_>,
        partials: &mut Vec<PartialRecord>,
        partial_bytes: &mut usize,
    ) -> Result<(), CliError> {
        match output {
            CheckpointOutput::Metadata(_) => Ok(()),
            CheckpointOutput::GuidEntry(row) => self.guid_entries.push(row),
            CheckpointOutput::ExportGroup(row) => self.export_groups.push(row),
            CheckpointOutput::ExportField(row) => self.export_fields.push(row),
            CheckpointOutput::Records(metadata, buffers, _) => {
                self.blocks.append(&mut buffers.checkpoint_blocks)?;
                let checkpoint = &metadata.identity;
                self.fields.extend(buffers.fields.drain(..).map(|field| {
                    CheckpointFieldRecord {
                        checkpoint: checkpoint.clone(),
                        field,
                    }
                }))?;
                self.actors.extend(buffers.actors.drain(..).map(|actor| {
                    CheckpointActorRecord {
                        checkpoint: checkpoint.clone(),
                        actor,
                    }
                }))?;
                reserve_partial_rows(partial_bytes, &buffers.partials)?;
                partials.append(&mut buffers.partials);
                Ok(())
            }
        }
    }

    pub fn finish(self) -> Result<(), CliError> {
        // Close the small inline tables first so their buffers are released
        // before the large fields writer encodes its final row group.
        self.actors.finish()?;
        self.net_guids.finish()?;
        self.blocks.finish()?;
        self.guid_entries.finish()?;
        self.export_groups.finish()?;
        self.export_fields.finish()?;
        self.fields.finish()?;
        Ok(())
    }
}

// These rows wait until all main partials are written. Cap their cumulative
// size across snapshots, including the row structs even for empty payloads.
const MAX_CHECKPOINT_PARTIAL_BYTES: usize = 64 * 1024 * 1024;

fn reserve_partial_rows(used: &mut usize, incoming: &[PartialRecord]) -> Result<(), CliError> {
    let mut bytes = *used;
    for row in incoming {
        bytes = bytes
            .saturating_add(std::mem::size_of::<PartialRecord>())
            .saturating_add(PartialsTable::retained_bytes(row));
        if bytes > MAX_CHECKPOINT_PARTIAL_BYTES {
            return Err(CliError::Usage(format!(
                "checkpoint partial rows exceed the {MAX_CHECKPOINT_PARTIAL_BYTES}-byte buffer limit"
            )));
        }
    }
    *used = bytes;
    Ok(())
}

/// What the checkpoint pass hands back to the main thread.
#[derive(Default)]
pub(super) struct CheckpointPass {
    pub stats: CheckpointStats,
    /// Labelled with their checkpoint, for the main thread's
    /// `partials.parquet` writer, which counts them.
    pub partials: Vec<PartialRecord>,
    partial_bytes: usize,
}

/// Decode every Checkpoint chunk in file order into `writers`, then close
/// them.
pub(super) fn run<W: Write + Send + 'static>(
    replay: &Replay<'_>,
    mut writers: CheckpointWriters<W>,
    chunks: impl FnOnce(&mut dyn FnMut(&[u8]) -> Result<(), CliError>) -> Result<(), CliError>,
) -> Result<CheckpointPass, CliError> {
    let mut out = CheckpointPass::default();
    // Reuse one decompression buffer. Field rows acquire their checkpoint
    // identity directly as they enter the writer's batch.
    let mut scratch = Vec::new();
    chunks(&mut |payload| process_chunk(payload, replay, &mut writers, &mut out, &mut scratch))?;
    // Release the last decompressed snapshot before the writers encode their
    // final row groups.
    drop(scratch);
    writers.finish()?;
    Ok(out)
}

/// Decode one Checkpoint chunk and write its rows.
fn process_chunk<W: Write + Send>(
    payload: &[u8],
    replay: &Replay<'_>,
    writers: &mut CheckpointWriters<W>,
    out: &mut CheckpointPass,
    plain: &mut Vec<u8>,
) -> Result<(), CliError> {
    let CheckpointPass {
        stats,
        partials,
        partial_bytes,
    } = out;
    let decoded = decode_checkpoint(
        || Ok(payload),
        replay,
        stats.chunks,
        CheckpointDecode {
            schema_limits: SchemaLimits::default(),
            mode: CheckpointMode::Records {
                movement_capture: MovementCapture::Rows,
                wire_routes: crate::wire::Routes::NONE,
                field_row_offset: stats.field_rows,
            },
            scratch: plain,
        },
        &mut stats.sink,
        |output| writers.write_output(output, partials, partial_bytes),
    )?;
    let checkpoint = decoded.metadata.identity;
    let mut pass = decoded.pass;
    let tables = decoded.tables;
    stats.trailing_bytes += decoded.metadata.trailing_bytes;
    stats.guid_entry_rows_written += u64::from(tables.guid_count);
    stats.export_group_rows_written += u64::from(tables.group_count);
    stats.export_field_rows_written += u64::from(tables.exported_fields);
    stats.field_rows += decoded.rows.fields;
    stats.block_rows_written += decoded.rows.blocks;
    stats.actor_rows_written += decoded.rows.actors;
    stats.movement_rows_dropped += decoded.rows.movement;
    stats.absorb_chunk_net(&mut pass.reader.into_stats(), decoded.rows.actors);
    stats.dropped_field_exports += pass.cache.dropped_field_exports();
    stats.replaced_export_groups += pass.cache.replaced_export_groups();
    stats.renamed_field_exports += pass.cache.renamed_field_exports();
    // The snapshot's group declarations are no longer needed; release their
    // lookup tables before building and writing the final GUID rows.
    pass.cache.release_group_lookup_tables();

    let net_guids = sorted_net_guid_entries(&pass.cache);
    stats.net_guid_rows_written += net_guids.len() as u64;
    writers
        .net_guids
        .extend(net_guids.iter().map(|entry| CheckpointNetGuidRecord {
            checkpoint: checkpoint.clone(),
            net_guid: net_guid_record(entry),
        }))?;
    drop(net_guids);

    stats.chunks += 1;
    stats.guid_entries += u64::from(tables.guid_count);
    stats.literal_paths += u64::from(tables.literal_paths);
    stats.indexed_paths += u64::from(tables.indexed_paths);
    stats.resolved_path_indices += u64::from(tables.resolved_path_indices);
    stats.group_records += u64::from(tables.group_count);
    stats.exported_fields += u64::from(tables.exported_fields);
    stats.frames += u64::from(pass.frames);
    stats.frame_skips.absorb(pass.frame_skips);
    stats.non_finite_frame_times += pass.non_finite_frame_times;
    stats.packets += u64::from(pass.packets);
    Ok(())
}

#[cfg(test)]
mod tests {
    use vrf_container::parse_preamble;
    use vrf_testkit::replay::{checkpoint, checkpoint_tables, frame, unfinished_partial_packet};
    use vrf_testkit::{chunk, replay_preamble};

    use super::*;

    /// The main thread writes these rows as they come back, so each must
    /// already name its own snapshot; no measured replay has one.
    #[test]
    fn partial_rows_come_back_labelled_with_their_own_checkpoint() {
        let packet = unfinished_partial_packet();
        let snapshot = checkpoint_tables(&frame(1.5, &[], 0, &[&packet]));
        let mut data = replay_preamble();
        for index in 0..2 {
            data.extend(chunk(2, &checkpoint(index, &snapshot, 0)));
        }
        let preamble = parse_preamble(&data).unwrap();
        let writers = CheckpointWriters::new(|_| Ok(Vec::new()), false).unwrap();
        let replay = Replay::new(&preamble);
        let out = run(&replay, writers, |on_checkpoint| {
            crate::reader_input::for_each_chunk(&data, &replay, |chunk| {
                if let crate::pass::Chunk::Checkpoint(payload) = chunk {
                    on_checkpoint(payload)?;
                }
                Ok(())
            })?;
            Ok(())
        })
        .unwrap();
        let cost = out
            .partials
            .iter()
            .map(|row| {
                std::mem::size_of::<PartialRecord>() + row.raw_bits.len() + "checkpoint0".len()
            })
            .sum::<usize>();
        assert_eq!(out.partial_bytes, cost);
        let mut used = MAX_CHECKPOINT_PARTIAL_BYTES - cost;
        reserve_partial_rows(&mut used, &out.partials).unwrap();
        assert_eq!(used, MAX_CHECKPOINT_PARTIAL_BYTES);
        assert!(reserve_partial_rows(&mut used, &out.partials).is_err());
        assert_eq!(used, MAX_CHECKPOINT_PARTIAL_BYTES);
        let labels: Vec<_> = (out.partials.iter())
            .map(|row| (row.source, row.checkpoint_id.as_deref()))
            .collect();
        assert_eq!(
            labels,
            [
                ("checkpoint", Some("checkpoint0")),
                ("checkpoint", Some("checkpoint1"))
            ]
        );
    }

    /// Per chunk, so one chunk's surplus cannot cancel another's loss.
    #[test]
    fn actor_rows_a_chunk_opened_or_closed_but_did_not_write_are_dropped() {
        let mut stats = CheckpointStats::default();
        let mut clean = NetStats::default();
        clean.actor_opens = 3;
        clean.actor_closes = 1;
        stats.absorb_chunk_net(&mut clean, 4);
        assert_eq!(stats.actor_rows_dropped, 0);

        let mut lossy = NetStats::default();
        lossy.actor_opens = 2;
        stats.absorb_chunk_net(&mut lossy, 1);
        assert_eq!(stats.actor_rows_dropped, 1, "one open wrote no row");

        let mut surplus = NetStats::default();
        surplus.actor_opens = 1;
        stats.absorb_chunk_net(&mut surplus, 2);
        assert_eq!(stats.actor_rows_dropped, 1, "a surplus is not a refund");
        assert_eq!((stats.net.actor_opens, stats.net.actor_closes), (6, 1));
    }
}
