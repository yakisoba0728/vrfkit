#![forbid(unsafe_code)]

//! Deliberately select fields. Even a private report must never contain
//! opaque extensions, roster strings, encryption keys or raw diagnostics.

use napi_derive::napi;
use serde_json::{Value, json};
use vrfkit::{ChunkType, Preamble, ValidationSummary, ValidationVerdict};

#[derive(Default)]
pub struct Inventory {
    data: usize,
    data_bytes: usize,
    checkpoints: usize,
    events: usize,
    headers: usize,
    unknown: usize,
}

impl Inventory {
    pub fn add(&mut self, kind: ChunkType, size: usize) {
        match kind {
            ChunkType::ReplayData => {
                self.data += 1;
                self.data_bytes += size;
            }
            ChunkType::Checkpoint => self.checkpoints += 1,
            ChunkType::Event => self.events += 1,
            ChunkType::Header => self.headers += 1,
            ChunkType::Unknown(_) => self.unknown += 1,
        }
    }

    pub fn finish(self, mut fields: Value) -> String {
        fields["chunks"] = json!({
            "replay_data": {"count": self.data, "bytes": self.data_bytes},
            "checkpoint": self.checkpoints,
            "event": self.events,
            "header_extra": self.headers,
            "unknown": self.unknown,
        });
        fields.to_string()
    }
}

pub fn metadata(preamble: &Preamble, size: u64, redact: bool) -> Value {
    let info = &preamble.info;
    let header = &preamble.header;
    let version = &header.replay_version;
    json!({
        "schema_version": 1,
        "file_size_bytes": size,
        "replay_info": {
            "length_in_ms": info.length_in_ms,
            "is_live": info.is_live,
            "compressed": info.compressed,
            "encrypted": info.encrypted,
            "friendly_name": (!redact).then_some(&info.friendly_name),
            "timestamp_ticks": (!redact).then_some(info.timestamp),
            "network_version": info.network_version,
            "changelist": info.changelist,
        },
        "header": {
            "network_version": header.network_version,
            "network_checksum": header.network_checksum,
            "engine_network_protocol_version": header.engine_network_protocol_version,
            "game_network_protocol_version": header.game_network_protocol_version,
            "guid": (!redact).then_some(header.guid),
            "platform": (!redact).then_some(&header.platform),
            "replay_version": {
                "branch": (!redact).then_some(&version.branch),
                "major": version.major,
                "minor": version.minor,
                "patch": version.patch,
                "changelist": version.changelist,
            },
        },
    })
}

#[napi(object, object_from_js = false)]
pub struct Validation {
    pub passed: bool,
    pub verdict: String,
    pub report: String,
}

pub fn validation(summary: &ValidationSummary, redact: bool) -> Validation {
    let result = summary.block_verdict();
    let passed = result == ValidationVerdict::Passed;
    let verdict = match result {
        ValidationVerdict::Passed => "passed",
        ValidationVerdict::ValidationFailed => "failed",
        ValidationVerdict::NoContentBlocks => "no_content_blocks",
    };
    let net = &summary.network;
    let report = json!({
        "schema_version": 1,
        "passed": passed,
        "verdict": verdict,
        "exit_code": result.exit_code(),
        "branch": (!redact).then_some(&summary.metadata.header.replay_version.branch),
        "replay_data_chunks": summary.replay_data_chunks,
        "replay_data_trailing_bytes": summary.replay_data_trailing_bytes,
        "skipped_checkpoints": summary.skipped_checkpoint_chunks,
        "unknown_chunks": summary.unknown_chunks,
        "frames": summary.frames,
        "packets": net.packets,
        "malformed_packets": net.malformed_packets,
        "content_blocks": net.content_blocks,
        "class_net_cache_blocks": net.class_net_cache_blocks,
        "rep_layout_blocks": net.rep_layout_blocks,
        "lost_content_blocks": net.lost_content_blocks(),
    });
    Validation {
        passed,
        verdict: verdict.into(),
        report: report.to_string(),
    }
}
