#![forbid(unsafe_code)]
//! A small independent inventory plus the exact rows expected at the CLI
//! boundary. Keep the dense movement projection, public event clocks and row counts.
mod json;
pub mod projections;

pub use json::document;

use parquet::arrow::{
    ARROW_SCHEMA_META_KEY, arrow_reader::ParquetRecordBatchReaderBuilder, encode_arrow_schema,
};
use std::fs::File;
use vrf_container::{EventValidation, validate_known_event};
use vrf_engine::{
    CheckpointEvent, CheckpointMode, DecodeStats, MovementMode, ReadOptions, RecordOrder,
    ReplayEvent, ReplayReader, ReplaySummary, Route, Routes, Verdict,
};
use vrf_net::NetStats;
use vrf_records::MovementRecord;

/// Parquet readers can reconstruct a schema from physical column types even
/// when the embedded IPC message went missing. Require exactly one message.
pub fn check_ipc(reader: &ParquetRecordBatchReaderBuilder<File>) -> Result<(), &'static str> {
    let mut entries = reader
        .metadata()
        .file_metadata()
        .key_value_metadata()
        .into_iter()
        .flatten()
        .filter(|entry| entry.key == ARROW_SCHEMA_META_KEY);
    let message = entries
        .next()
        .and_then(|entry| entry.value.as_deref())
        .filter(|message| !message.is_empty())
        .ok_or("missing Arrow schema")?;
    if entries.next().is_some() {
        return Err("duplicate Arrow schema");
    }
    // FlatBuffers cannot reliably generate the reference bytes for multiple
    // dictionary IDs on 4-byte-aligned hosts. There the caller still compares
    // the decoded schema with the table's public layout.
    if align_of::<i64>() >= 8 && message != encode_arrow_schema(reader.schema()) {
        return Err("IPC schema differs from the decoded Arrow layout");
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Facts {
    pub players: usize,
    pub moves: u64,
    pub rpcs: u64,
    pub events: u64,
    pub snapshots: u64,
    pub saved: u64,
    pub partials: u64,
    pub malformed: u64,
}

impl Facts {
    pub fn expected(id: &str) -> Self {
        // The cases are authored independently of ReplayReader and the reports.
        let (players, moves, rpcs, events) = match id {
            "s1" => (2, 24, 40, 5),
            "s2" => (6, 12, 50, 12),
            "lag" => (6, 12, 38, 6),
            "duel" => (6, 12, 29, 3),
            "reuse" => (6, 12, 39, 8),
            "s3" | "section-invalid" | "reopen" => (2, 6, 24, 4),
            "s4" => (2, 4, 60, 4),
            "rival-armor" => (2, 4, 19, 1),
            "s5" => (2, 4, 37, 1),
            "rays" => (2, 4, 12, 1),
            "sparse-ray" => (2, 4, 13, 1),
            "s7" | "swift-cn" => (2, 17, 77, 10),
            "overtime" => (2, 80, 397, 57),
            "short-handed" => (10, 18, 25, 1),
            "switch-tie" => (2, 8, 24, 3),
            "no-reviver" => (2, 5, 13, 2),
            "s6" | "s8" | "award" | "clip" | "conflict" | "partial" | "schema-loss"
            | "packet-cut" | "bad-phase" => (2, 4, 11, 1),
            _ => panic!("no decoded census for this case"),
        };
        let (snapshots, saved) = match id {
            "s5" => (1, 0),
            "s6" | "partial" => (3, 6),
            "schema-loss" => (3, 4),
            _ => (0, 0),
        };
        Self {
            players,
            moves,
            rpcs,
            events,
            snapshots,
            saved,
            partials: u64::from(id == "partial"),
            malformed: u64::from(id == "packet-cut"),
        }
    }
    pub fn observed(s: &ReplaySummary) -> Self {
        Self {
            players: s.players.len(),
            moves: s.movement_rows,
            rpcs: s.network.rpcs,
            events: s.event_chunks,
            snapshots: s.checkpoints.chunks,
            saved: s.checkpoints.movement_rows,
            partials: s.checkpoints.partial_rows,
            malformed: s.network.malformed_packets,
        }
    }
}

pub struct Evidence {
    pub summary: ReplaySummary,
    pub diagnostic_decode: DecodeStats,
    pub poses: Vec<MovementRecord>,
    pub starts: Vec<(u32, u32)>,
    pub deaths: Vec<u32>,
    pub saved_guids: u64,
    pub declarations: [u64; 3],
    pub saved_network: NetStats,
    pub saved_decode: DecodeStats,
}

pub fn reader() -> ReplayReader {
    let routes = Routes::VIEW
        .union(Routes::GAMEPLAY)
        .union(Routes::only(&[Route::EffectStop]));
    ReplayReader::new(
        ReadOptions::default()
            .with_checkpoints(CheckpointMode::Include)
            .with_movement(MovementMode::RowsWithWire)
            .with_routes(routes),
    )
}

impl Evidence {
    pub fn collect(bytes: &[u8]) -> Result<Self, &'static str> {
        let mut poses = Vec::new();
        let mut starts = Vec::new();
        let mut deaths = Vec::new();
        let mut saved_guids = 0;
        let mut saved_network = NetStats::default();
        let mut saved_decode = DecodeStats::default();
        let mut wall_rotations = 0;
        let mut declarations = [0; 3];
        let mut order = RecordOrder::default();
        let summary = reader()
            .read(bytes, &mut |event: ReplayEvent<'_>| {
                match event {
                    ReplayEvent::Records(rows) => {
                        order.record(rows).ok_or("packet order changed")?;
                        for row in rows.fields {
                            if row.field_name.as_deref() == Some("MulticastAddSmokeScreenPoint.249")
                            {
                                // The barrier generator writes an identity rotation.
                                if row.compatible_checksum != Some(177696787)
                                    || row.bit_count != 192
                                    || row.raw_bits.as_deref() != Some(&[0; 24][..])
                                    || row.value_str() != Some("(0,0,0)")
                                {
                                    return Err("unexpected wall rotation evidence");
                                }
                                wall_rotations += 1;
                            }
                        }
                        if rows.movement.len() != rows.movement_provenance.len()
                            || rows.movement_wire.map(|w| w.len()) != Some(rows.movement.len())
                        {
                            return Err("movement evidence misaligned");
                        }
                        for (m, proof) in rows.movement.iter().zip(rows.movement_provenance) {
                            let source = proof.source.ok_or("missing packet provenance")?;
                            if source.completion_packet_id != m.packet_id
                                || source.actor_net_guid != 4
                                || source.initial_packet_id > m.packet_id
                            {
                                return Err("movement packet mismatch");
                            }
                        }
                        poses.extend_from_slice(rows.movement);
                    }
                    ReplayEvent::ContainerEvent(event) => {
                        let payload = validate_known_event(&event, EventValidation::Strict)
                            .map_err(|_| "native event mismatch")?;
                        match event.group.as_str() {
                            "roundStarted" => starts.push((payload.words[0], event.time1)),
                            "characterDeath" => deaths.push(event.time1),
                            _ => (),
                        }
                    }
                    ReplayEvent::Checkpoint(event) => match event {
                        CheckpointEvent::GuidEntry(_) => declarations[0] += 1,
                        CheckpointEvent::ExportGroup(_) => declarations[1] += 1,
                        CheckpointEvent::ExportField(_) => declarations[2] += 1,
                        CheckpointEvent::Summary(saved) => {
                            saved_guids += saved.net_guids.len() as u64;
                            saved_network.absorb(&mut saved.network.clone());
                            saved_decode.merge_from(&saved.decode);
                        }
                        _ => (),
                    },
                    _ => (),
                }
                Ok(())
            })
            .map_err(|e| match e {
                vrf_base::ReadError::Consumer(msg) => msg,
                _ => "replay traversal failed",
            })?;
        if !order.covers(summary.field_rows, summary.actor_rows, summary.packets)
            || poses.len() as u64 != summary.movement_rows
        {
            return Err("row coverage mismatch");
        }
        // The v4 diagnostic catalog omits these record-only rotations. Keep the
        // original record counts for the export receipt and all other checks.
        let mut diagnostic_decode = summary.decode.clone();
        let overlay = &mut diagnostic_decode.overlay;
        overlay.decoded_ok = overlay
            .decoded_ok
            .checked_sub(wall_rotations)
            .ok_or("missing decoded wall rotations")?;
        overlay.not_in_table += wall_rotations;
        Ok(Self {
            summary,
            diagnostic_decode,
            poses,
            starts,
            deaths,
            saved_guids,
            declarations,
            saved_network,
            saved_decode,
        })
    }
    pub fn check(&self, id: &str) -> Result<(), &'static str> {
        let s = &self.summary;
        let verdict = if id == "packet-cut" {
            Verdict::ValidationFailed
        } else {
            Verdict::Passed
        };
        if Facts::observed(s) != Facts::expected(id)
            || s.block_verdict() != verdict
            || s.decode_error_count != 0
            || s.network.unresolved_rpc_payloads_preserved != if id == "s5" { 2 } else { 0 }
        {
            return Err("unexpected replay census or verdict");
        }
        if matches!(id, "s6" | "partial" | "schema-loss") {
            let missing = u64::from(id == "schema-loss");
            if s.checkpoints.field_rows != 84
                || s.checkpoints.actor_rows != 27
                || self.declarations != [66, 39 - missing, 150 - 3 * missing]
                || s.partial_rows != 0
            {
                return Err("checkpoint declaration or stream isolation mismatch");
            }
        }
        let counts = s.wire_counts.as_ref().ok_or("missing wire evidence")?;
        let expected = match id {
            "s2" => 12,
            "duel" => 2,
            "lag" => 5,
            "reuse" => 6,
            _ => 0,
        };
        let results = match id {
            "overtime" => 40,
            "s7" | "swift-cn" => 8,
            "s4" => 3,
            "s8" | "conflict" | "award" | "switch-tie" | "s3" | "section-invalid" | "reopen" => 2,
            _ => 1,
        };
        let shots = match id {
            "rays" | "sparse-ray" => 1,
            _ => 0,
        };
        for (route, n) in [
            (Route::RoundResults, results),
            (Route::TrackedRewards, if id == "s4" { 2 } else { 0 }),
            (Route::DamagePoint, expected),
            (Route::SectionLifeChange, if expected > 0 { 6 } else { 0 }),
            (Route::ActiveBlinds, if id == "s5" { 9 } else { 0 }),
            (Route::LocationPlay, shots),
            (Route::EffectStop, if id == "s5" { 2 } else { 0 }),
            (
                Route::Resurrect,
                match id {
                    "s1" => 2,
                    "s2" => 6,
                    "lag" | "reuse" => 4,
                    "duel" => 1,
                    "no-reviver" | "s7" => 1,
                    _ => 0,
                },
            ),
            (
                Route::ResetForRespawn,
                match id {
                    "s1" | "s2" => 7,
                    "lag" | "reuse" => 4,
                    "duel" => 1,
                    "s3" | "reopen" | "section-invalid" => 2,
                    "s7" | "swift-cn" => 1,
                    _ => 0,
                },
            ),
            (
                Route::ArmorSetLife,
                match id {
                    "s4" => 4,
                    "rival-armor" => 5,
                    _ => 0,
                },
            ),
        ] {
            let row = counts.get(route);
            if row.decoded != n
                || row.declaration_refusals
                    != u64::from(route == Route::LocationPlay && id == "sparse-ray")
                || row.unmeasured != u64::from(route == Route::Resurrect && id == "swift-cn")
                || row.wire_errors != 0
            {
                return Err("typed route census mismatch");
            }
        }
        Ok(())
    }
}
