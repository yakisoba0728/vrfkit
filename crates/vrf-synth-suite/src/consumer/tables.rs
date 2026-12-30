#![forbid(unsafe_code)]
use super::{Result, ensure, receipt};
use parquet::{arrow::arrow_reader::ParquetRecordBatchReaderBuilder, basic::Compression};
use serde_json::Value;
use std::{
    fs::{self, File},
    path::Path,
};
use vrf_export::{self as tables, CHECKPOINT_TABLES, MAIN_TABLES, MANIFEST, Table};
use vrf_synth_suite::evidence::{Evidence, check_ipc};

pub fn verify(path: &Path, expected: &Evidence, size: u64, saved: bool) -> Result<()> {
    let s = &expected.summary;
    let cp = s.checkpoints;
    let manifest: Value = serde_json::from_slice(&fs::read(path.join(MANIFEST))?)?;
    let quality = &manifest["quality"];
    receipt::export(quality, &s.network, &s.decode)?;
    ensure(
        manifest["source_size_bytes"] == size
            && manifest["elapsed_ms"].as_u64().is_some()
            && manifest["duration_ms"] == s.metadata.info.length_in_ms
            && manifest["counts"]["rpcs"] == s.network.rpcs
            && manifest["counts"]["content_blocks"] == s.network.content_blocks
            && manifest["counts"]["fields"] == s.network.fields
            && manifest["counts"]["actor_opens"] == s.network.actor_opens
            && manifest["counts"]["actor_closes"] == s.network.actor_closes
            && manifest["stats"]["packet_count"] == s.packets
            && manifest["stats"]["bunch_count"] == s.network.bunches
            && manifest["stats"]["malformed_packet_count"] == s.network.malformed_packets
            && manifest["stats"]["partial_error_count"] == s.network.partial_errors
            && manifest["stats"]["partial_fragments"] == s.network.partial_fragments
            && manifest["stats"]["partial_completed"] == s.network.partial_completed
            && quality["checkpoints_enabled"] == saved
            && quality["chunks_processed"] == s.replay_data_chunks
            && quality["unknown_chunks"] == s.unknown_chunks
            && quality["event_rows"] == s.event_chunks
            && quality["net_guid_rows"] == s.net_guids.len()
            && quality["partial_rows"] == s.partial_rows
            && quality["partial_bits"] == s.network.unfinished_partial_bits
            && quality["event_trailing_bytes"] == s.event_trailing_bytes
            && quality["replay_data_trailing_bytes"] == s.replay_data_trailing_bytes
            && quality["frame_non_finite_times"] == s.non_finite_frame_times
            && quality["movement_rows"] == s.movement_rows
            && quality["content_blocks_lost"] == 0
            && quality["event_layout_mismatches"] == 0
            && quality["event_payloads_decoded"] == s.event_chunks,
        "export manifest mismatch",
    )?;
    ensure(
        fs::read_dir(path)?.count() == if saved { 14 } else { 7 },
        "incorrect output inventory",
    )?;
    if saved {
        let c = &quality["checkpoints"];
        receipt::export(c, &expected.saved_network, &expected.saved_decode)?;
        ensure(
            c["checkpoint_chunks"] == cp.chunks
                && c["checkpoint_frames"] == cp.frames
                && c["checkpoint_packets"] == cp.packets
                && c["checkpoint_trailing_bytes"] == cp.trailing_bytes
                && c["checkpoint_field_rows"] == cp.field_rows
                && c["checkpoint_actor_rows_written"] == cp.actor_rows
                && c["checkpoint_net_guid_rows_written"] == expected.saved_guids
                && c["checkpoint_guid_entry_rows_written"] == expected.declarations[0]
                && c["checkpoint_export_group_rows_written"] == expected.declarations[1]
                && c["checkpoint_export_field_rows_written"] == expected.declarations[2]
                && c["checkpoint_block_rows_written"] == cp.block_rows
                && c["checkpoint_partial_rows"] == cp.partial_rows
                && c["checkpoint_partial_bits"] == expected.saved_network.unfinished_partial_bits
                && c["checkpoint_movement_rows_dropped"] == cp.movement_rows,
            "checkpoint receipt mismatch",
        )?;
    } else {
        ensure(
            quality.get("checkpoints") == Some(&Value::Null),
            "unexpected checkpoint receipt",
        )?;
    }
    let sizes = [
        s.field_rows,
        s.movement_rows,
        s.actor_rows,
        s.net_guids.len() as u64,
        s.event_chunks,
        s.partial_rows + if saved { cp.partial_rows } else { 0 },
        cp.field_rows,
        cp.actor_rows,
        expected.saved_guids,
        cp.block_rows,
        expected.declarations[0],
        expected.declarations[1],
        expected.declarations[2],
    ];
    let schemas = [
        tables::FieldsTable::schema(),
        tables::MovementTable::schema(),
        tables::ActorsTable::schema(),
        tables::NetGuidsTable::schema(),
        tables::EventsTable::schema(),
        tables::PartialsTable::schema(),
        tables::CheckpointFieldsTable::schema(),
        tables::CheckpointActorsTable::schema(),
        tables::CheckpointNetGuidsTable::schema(),
        tables::CheckpointBlocksTable::schema(),
        tables::CheckpointGuidEntriesTable::schema(),
        tables::CheckpointExportGroupsTable::schema(),
        tables::CheckpointExportFieldsTable::schema(),
    ];
    for ((file, rows), schema) in MAIN_TABLES
        .into_iter()
        .chain(CHECKPOINT_TABLES)
        .take(if saved { 13 } else { 6 })
        .zip(sizes)
        .zip(schemas)
    {
        let builder = ParquetRecordBatchReaderBuilder::try_new(File::open(path.join(file))?)?;
        check_ipc(&builder)?;
        ensure(
            builder.schema() == &schema,
            "Parquet column names, order, types or nullability changed",
        )?;
        ensure(
            builder.metadata().file_metadata().num_rows() == rows as i64,
            "Parquet receipt mismatch",
        )?;
        for group in builder.metadata().row_groups() {
            ensure(
                group
                    .columns()
                    .iter()
                    .all(|col| matches!(col.compression(), Compression::ZSTD(_))),
                "expected ZSTD",
            )?;
        }
        let mut offset = 0;
        for batch in builder.with_batch_size(8192).build()? {
            let batch: arrow_array::RecordBatch = batch?;
            let end = offset + batch.num_rows();
            if file == tables::MovementTable::FILE_NAME {
                let input = expected
                    .poses
                    .get(offset..end)
                    .ok_or("extra movement rows")?;
                ensure(
                    batch == tables::MovementTable::build_batch(input)?,
                    "movement columns differ from packet rows",
                )?;
            }
            offset = end;
        }
        ensure(offset as u64 == rows, "decoded row count mismatch")?;
    }
    Ok(())
}

/// A checkpoint drain may add to the partials table. All other main files
/// must remain byte-identical when snapshots are enabled.
pub fn main_preserved(a: &Path, b: &Path, extra_partials: bool) -> Result<()> {
    for file in MAIN_TABLES {
        if extra_partials && file == tables::PartialsTable::FILE_NAME {
            continue;
        }
        ensure(
            fs::read(a.join(file))? == fs::read(b.join(file))?,
            "table bytes changed between modes",
        )?;
    }
    Ok(())
}

pub fn same_export(a: &Path, b: &Path, saved: bool) -> Result<()> {
    main_preserved(a, b, false)?;
    if saved {
        for file in CHECKPOINT_TABLES {
            ensure(
                fs::read(a.join(file))? == fs::read(b.join(file))?,
                "checkpoint table bytes changed",
            )?;
        }
    }
    let normalized = |dir: &Path| -> Result<Value> {
        let mut doc: Value = serde_json::from_slice(&fs::read(dir.join(MANIFEST))?)?;
        doc.as_object_mut()
            .ok_or("invalid manifest")?
            .remove("elapsed_ms")
            .ok_or("missing elapsed time")?;
        Ok(doc)
    };
    ensure(normalized(a)? == normalized(b)?, "export receipts differ")
}
