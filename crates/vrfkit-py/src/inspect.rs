// SPDX-License-Identifier: Apache-2.0
//! Header-only inspection. Select explicitly before encoding any metadata.
use crate::error::Error;
use serde_json::json;
use std::io::{Read, Seek};
use vrf_container::{ChunkType, read_chunk_header, read_preamble};
use vrf_transform::TransformVersion;

pub fn read(mut input: impl Read + Seek, size: u64, redact: bool) -> Result<String, Error> {
    let preamble = read_preamble(&mut input)?;
    let mut remaining = size
        .checked_sub(preamble.remaining_offset as u64)
        .ok_or(Error::Input)?;
    let (mut replay_data, mut data_bytes, mut checkpoint, mut event, mut unknown, mut extra) =
        (0_u64, 0_u64, 0_u64, 0_u64, 0_u64, 0_u64);
    while let Some((kind, len)) = read_chunk_header(&mut input, remaining)? {
        match kind {
            ChunkType::ReplayData => {
                replay_data += 1;
                data_bytes += len as u64;
            }
            ChunkType::Checkpoint => checkpoint += 1,
            ChunkType::Event => event += 1,
            ChunkType::Unknown(_) => unknown += 1,
            ChunkType::Header => extra += 1,
        }
        input.seek_relative(len as i64)?;
        remaining -= 8 + len as u64;
    }
    let h = preamble.header;
    let info = preamble.info;
    let version = h.replay_version;
    let branch = if redact {
        TransformVersion::from_branch(&version.branch).map(TransformVersion::branch)
    } else {
        Some(version.branch.as_str())
    };
    let metadata = json!({
        "file_size_bytes": size,
        "replay_info": {
            "length_in_ms": info.length_in_ms,
            "network_version": info.network_version,
            "changelist": info.changelist,
            "friendly_name": (!redact).then_some(info.friendly_name),
            "is_live": info.is_live,
            "timestamp_ticks": (!redact).then_some(info.timestamp),
            "compressed": info.compressed,
            "encrypted": info.encrypted,
            "encryption_key_bytes": info.encryption_key.len()
        },
        "header": {
            "network_version": h.network_version,
            "network_checksum": h.network_checksum,
            "engine_network_protocol_version": h.engine_network_protocol_version,
            "game_network_protocol_version": h.game_network_protocol_version,
            "guid": (!redact).then_some(h.guid),
            "replay_version": {
                "major": version.major, "minor": version.minor, "patch": version.patch,
                "changelist": version.changelist, "branch": branch
            },
            "platform": (!redact).then_some(h.platform),
            "trailing_bytes": h.trailing_bytes,
            "game_specific_data_lengths": h.game_specific_data.iter().map(String::len).collect::<Vec<_>>()
        },
        "chunks": {
            "replay_data": {"count": replay_data, "bytes": data_bytes},
            "checkpoint": checkpoint, "event": event, "unknown": unknown, "header_extra": extra
        }
    });
    Ok(metadata.to_string() + "\n")
}
