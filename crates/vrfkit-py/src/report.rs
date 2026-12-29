#![forbid(unsafe_code)]
//! Python v1 reports are explicit projections. Never serialize an entire replay header.

use crate::{error, input::Source};
use pyo3::prelude::*;
use serde_json::{Value, json};
use std::io::Cursor;
use vrfkit::{BuildId, ChunkType, Preamble, ReadOptions, ReplayReader, ValidationVerdict};

#[derive(Default)]
struct Inventory {
    data: usize,
    bytes: usize,
    events: usize,
    snapshots: usize,
    extra: usize,
    other: usize,
}

impl Inventory {
    fn add(&mut self, kind: ChunkType, size: usize) {
        match kind {
            ChunkType::ReplayData => {
                self.bytes += size;
                self.data += 1;
            }
            ChunkType::Checkpoint => self.snapshots += 1,
            ChunkType::Header => self.extra += 1,
            ChunkType::Event => self.events += 1,
            ChunkType::Unknown(_) => self.other += 1,
        }
    }

    // ReplayFile exposes header iteration only on native files. Check both
    // little-endian words and the declared extent before advancing a slice.
    fn scan(&mut self, mut rest: &[u8]) -> PyResult<()> {
        while !rest.is_empty() {
            let Some((tag, tail)) = rest.split_first_chunk::<4>() else {
                return Err(error::container());
            };
            let Some((len, payload)) = tail.split_first_chunk::<4>() else {
                return Err(error::container());
            };
            let size = u32::from_le_bytes(*len) as usize;
            rest = payload.get(size..).ok_or_else(error::container)?;
            self.add(ChunkType::from_raw(u32::from_le_bytes(*tag)), size);
        }
        Ok(())
    }
}

pub fn inspect(source: Source<'_>, redact: bool) -> PyResult<String> {
    let mut inventory = Inventory::default();
    let mut report = match source {
        Source::Path(path) => {
            let file = path.open()?;
            // Extract just the public fields before traversal consumes the file.
            // Cloning the whole header would duplicate opaque extension bytes.
            let report = metadata(file.metadata(), file.len(), redact);
            file.for_each_header(|kind, size| inventory.add(kind, size))
                .map_err(error::classify)?;
            report
        }
        Source::Buffer(bytes) => {
            let preamble = ReplayReader::default()
                .read_metadata(bytes)
                .map_err(error::classify)?;
            // Same header ceiling as ReplayFile's seek reader.
            if preamble.header.consumed_bytes + preamble.header.trailing_bytes > 16 << 20 {
                return Err(error::limit());
            }
            inventory.scan(&bytes[preamble.remaining_offset..])?;
            metadata(&preamble, bytes.len() as u64, redact)
        }
    };
    report["chunks"] = json!({
        "checkpoint": inventory.snapshots, "event": inventory.events,
        "header_extra": inventory.extra, "unknown": inventory.other,
        "replay_data": {"bytes": inventory.bytes, "count": inventory.data},
    });
    Ok(format!("{report}\n"))
}

fn metadata(pre: &Preamble, size: u64, redact: bool) -> Value {
    let i = &pre.info;
    let h = &pre.header;
    let v = &h.replay_version;
    let branch = match redact {
        false => Some(v.branch.as_str()),
        true => BuildId::for_branch(&v.branch).map(BuildId::branch),
    };
    let lengths: Vec<_> = h.game_specific_data.iter().map(String::len).collect();
    let version = json!({
        "branch": branch, "changelist": v.changelist,
        "major": v.major, "minor": v.minor, "patch": v.patch,
    });
    let header = json!({
        "replay_version": version, "guid": (!redact).then_some(h.guid),
        "platform": (!redact).then_some(&h.platform),
        "network_checksum": h.network_checksum, "network_version": h.network_version,
        "game_network_protocol_version": h.game_network_protocol_version,
        "engine_network_protocol_version": h.engine_network_protocol_version,
        "game_specific_data_lengths": lengths, "trailing_bytes": h.trailing_bytes,
    });
    let info = json!({
        "friendly_name": (!redact).then_some(&i.friendly_name),
        "timestamp_ticks": (!redact).then_some(i.timestamp),
        "length_in_ms": i.length_in_ms, "is_live": i.is_live,
        "compressed": i.compressed, "encrypted": i.encrypted,
        "encryption_key_bytes": i.encryption_key.len(),
        "changelist": i.changelist, "network_version": i.network_version,
    });
    json!({"header": header, "replay_info": info, "file_size_bytes": size})
}

pub fn validate(source: Source<'_>) -> PyResult<String> {
    let options = ReadOptions::default().with_serial(true);
    let summary = match source {
        Source::Buffer(bytes) => ReplayReader::new(options).validate_seek(Cursor::new(bytes)),
        Source::Path(path) => path.open()?.validate(options),
    }
    .map_err(error::classify)?;
    let verdict = summary.block_verdict();
    let label = match verdict {
        ValidationVerdict::Passed => "passed",
        ValidationVerdict::ValidationFailed => "failed",
        ValidationVerdict::NoContentBlocks => "no_content_blocks",
    };
    let net = &summary.network;
    Ok(json!({
        "verdict": label, "passed": verdict == ValidationVerdict::Passed,
        "exit_code": verdict.exit_code(),
        "replay_data_chunks": summary.replay_data_chunks,
        "replay_data_trailing_bytes": summary.replay_data_trailing_bytes,
        "skipped_checkpoints": summary.skipped_checkpoint_chunks,
        "unknown_chunks": summary.unknown_chunks,
        "malformed_packets": net.malformed_packets,
        "class_net_cache_blocks": net.class_net_cache_blocks,
        "rep_layout_blocks": net.rep_layout_blocks,
        "content_blocks": net.content_blocks,
    })
    .to_string())
}
