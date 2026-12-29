#![forbid(unsafe_code)]

//! ABI-specific projections. Errors cross the boundary only as status codes.

use super::{
    Output, VRFKIT_STATUS_INTERNAL_PANIC, VRFKIT_STATUS_INVALID_RATE, VRFKIT_STATUS_IO,
    VRFKIT_STATUS_REPLAY, VRFKIT_STATUS_SERIALIZATION, VrfkitStatus,
};
use serde_json::{Value, json};
use std::convert::Infallible;
use vrfkit::{
    CheckpointReader, Fault, MovementMode, ReadError, ReadOptions, ReplayEvent, ReplayFile,
    ReplayReader, ValidationVerdict,
};

fn fault_status(error: Fault) -> VrfkitStatus {
    match error {
        Fault::Io(_) => VRFKIT_STATUS_IO,
        _ => VRFKIT_STATUS_REPLAY,
    }
}

fn read_status<E>(error: ReadError<E>) -> VrfkitStatus {
    match error {
        ReadError::Replay(fault) => fault_status(fault),
        ReadError::InputLimit { .. } | ReadError::Consumer(_) => VRFKIT_STATUS_REPLAY,
    }
}

fn encode(report: Value) -> Output {
    serde_json::to_vec(&report).map_err(|_| VRFKIT_STATUS_SERIALIZATION)
}

pub(super) fn inspect(path: &str, redact: bool) -> Output {
    let index = CheckpointReader::open(path).map_err(fault_status)?;
    let vrfkit::Preamble { header, info, .. } = index.metadata();
    let version = &header.replay_version;

    // Redacted keys remain present. Never serialize the complete preamble.
    encode(json!({
        "checkpoint_count": index.checkpoints().len(),
        "header": {
            "network_version": header.network_version,
            "replay_version": {
                "branch": (!redact).then_some(&version.branch),
                "changelist": version.changelist,
                "major": version.major,
                "minor": version.minor,
                "patch": version.patch,
            },
        },
        "replay_info": {
            "compressed": info.compressed,
            "encrypted": info.encrypted,
            "friendly_name": (!redact).then_some(&info.friendly_name),
            "length_in_ms": info.length_in_ms,
            "timestamp_ticks": (!redact).then_some(info.timestamp),
        },
        "schema_version": 1,
    }))
}

fn verdict(value: ValidationVerdict) -> &'static str {
    match value {
        ValidationVerdict::Passed => "passed",
        ValidationVerdict::NoContentBlocks => "no_content_blocks",
        ValidationVerdict::ValidationFailed => "failed",
    }
}

pub(super) fn validate(path: &str) -> Output {
    // The lighter framing-only pass omits decode errors and partial rows.
    // Keep the full walk but avoid materializing unobserved movement rows.
    let options = ReadOptions::default().with_movement(MovementMode::Counts);
    let mut discard = |_: ReplayEvent<'_>| Ok::<_, Infallible>(());
    let summary = ReplayReader::new(options)
        .read_path(path, &mut discard)
        .map_err(read_status)?;
    encode(json!({
        "block_verdict": verdict(summary.block_verdict()),
        "decode_errors": summary.decode_error_count,
        "event_chunks": summary.event_chunks,
        "frames": summary.frames,
        "packets": summary.packets,
        "partial_rows": summary.partial_rows,
        "replay_data_chunks": summary.replay_data_chunks,
        "schema_version": 1,
        "skipped_checkpoints": summary.skipped_checkpoint_chunks,
        "unknown_chunks": summary.unknown_chunks,
    }))
}

// Preserve input errors while the two downstream readers are unavailable.
fn unavailable(path: &str) -> Output {
    ReplayFile::open(path).map_err(fault_status)?;
    Err(VRFKIT_STATUS_INTERNAL_PANIC)
}

pub(super) fn gameplay(path: &str) -> Output {
    // Wave 3C hook: project vrfkit::gameplay::read_path into the ABI 1 report.
    unavailable(path)
}

pub(super) fn viewer(path: &str, sample_hz: u16, _gzip: bool) -> Output {
    // Wave 3C hook: use vrfkit::vrfview::SampleRate and the bundle writers.
    if sample_hz > 1000 {
        return Err(VRFKIT_STATUS_INVALID_RATE);
    }
    unavailable(path)
}
