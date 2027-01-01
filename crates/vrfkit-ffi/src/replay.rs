#![forbid(unsafe_code)]

//! ABI-specific projections. Errors cross the boundary only as status codes.

use super::{
    Output, VRFKIT_STATUS_INVALID_RATE, VRFKIT_STATUS_IO, VRFKIT_STATUS_REPLAY,
    VRFKIT_STATUS_SERIALIZATION, VrfkitStatus,
};
use serde_json::{Value, json};
use std::convert::Infallible;
use std::io::Cursor;
use vrfkit::{
    CheckpointReader, Fault, MovementMode, ReadError, ReadOptions, ReplayEvent, ReplayReader,
    ValidationVerdict, gameplay, vrfview,
};

pub(super) enum Source<'a> {
    Path(&'a str),
    Bytes(&'a [u8]),
}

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

pub(super) fn inspect(source: Source<'_>, redact: bool) -> Output {
    match source {
        Source::Path(path) => {
            let index = CheckpointReader::open(path).map_err(fault_status)?;
            metadata(index.metadata(), index.checkpoints().len(), redact)
        }
        Source::Bytes(bytes) => {
            let preamble = vrfkit::read_preamble_seek(&mut Cursor::new(bytes))
                .map_err(|error| fault_status(error.into()))?;
            let count = checkpoint_count(&bytes[preamble.remaining_offset..])
                .ok_or(VRFKIT_STATUS_REPLAY)?;
            metadata(&preamble, count, redact)
        }
    }
}

// CheckpointReader is file-only. Inspect just the outer extents and snapshot
// envelopes, even on unknown builds or when the bodies cannot be decoded.
fn checkpoint_count(mut rest: &[u8]) -> Option<usize> {
    let mut count = 0;
    while !rest.is_empty() {
        let (kind, tail) = rest.split_first_chunk::<4>()?;
        let (size, payload) = tail.split_first_chunk::<4>()?;
        let (body, next) = payload.split_at_checked(u32::from_le_bytes(*size) as usize)?;
        if vrfkit::ChunkType::from_raw(u32::from_le_bytes(*kind)) == vrfkit::ChunkType::Checkpoint {
            if count == CheckpointReader::DEFAULT_LIMIT {
                return None;
            }
            check_envelope(body)?;
            count += 1;
        }
        rest = next;
    }
    Some(count)
}

fn check_envelope(mut body: &[u8]) -> Option<()> {
    // Three archive FStrings, each limited to 1 MiB, followed by two
    // timestamps and an archive length. Trailing extension bytes are legal.
    for _ in 0..3 {
        let (length, tail) = body.split_first_chunk::<4>()?;
        let units = i32::from_le_bytes(*length);
        let size = units
            .unsigned_abs()
            .checked_mul(if units < 0 { 2 } else { 1 })?;
        if size > 1 << 20 {
            return None;
        }
        let (text, next) = tail.split_at_checked(size as usize)?;
        if units < 0 {
            let words = text
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]));
            if char::decode_utf16(words).any(|ch| ch.is_err()) {
                return None;
            }
        } else {
            std::str::from_utf8(text).ok()?;
        }
        body = next;
    }
    let (size, archive) = body.get(8..)?.split_first_chunk::<4>()?;
    archive.get(..u32::from_le_bytes(*size) as usize)?;
    Some(())
}

fn metadata(preamble: &vrfkit::Preamble, count: usize, redact: bool) -> Output {
    let vrfkit::Preamble { header, info, .. } = preamble;
    let version = &header.replay_version;

    // Redacted keys remain present. Never serialize the complete preamble.
    encode(json!({
        "checkpoint_count": count,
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

pub(super) fn validate(source: Source<'_>) -> Output {
    // The lighter framing-only pass omits decode errors and partial rows.
    // Keep the full walk but avoid materializing unobserved movement rows.
    let options = ReadOptions::default().with_movement(MovementMode::Counts);
    let mut discard = |_: ReplayEvent<'_>| Ok::<_, Infallible>(());
    let reader = ReplayReader::new(options);
    let summary = match source {
        Source::Path(path) => reader.read_path(path, &mut discard),
        Source::Bytes(bytes) => reader.read_seek(Cursor::new(bytes), &mut discard),
    }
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

pub(super) fn gameplay(source: Source<'_>) -> Output {
    let decoded = match source {
        Source::Path(path) => gameplay::read_path(path),
        Source::Bytes(bytes) => {
            let options = gameplay::Options::default();
            ReplayReader::new(options.requirements())
                .project_seek(Cursor::new(bytes), gameplay::MatchBuilder::new(options))
        }
    }
    .map_err(read_status)?;
    let game = decoded.value;
    // ABI 1 exposes only local references and the resolved round/death data.
    // The full match formatter also includes coverage and evidence details.
    let mut report = json!({
        "schema_version": 1,
        "block_verdict": verdict(decoded.summary.block_verdict()),
        "awarded_rounds": game.rounds.awarded.len(),
        "unknown_events": game.unknown_events,
    });
    report["players"] = game
        .roster
        .players()
        .map(|player| {
            json!({
                "player_state": player.player_state_net_guid,
                "team": player.team().map(|team| team.as_str()),
            })
        })
        .collect();
    report["rounds"] = game
        .rounds
        .played
        .iter()
        .map(|round| {
            let outcome = round.win.as_ref();
            json!({
                "round_number": round.round_number(),
                "open_ms": round.open_ms,
                "winning_team": outcome.map(|win| win.winning_team.as_str()),
                "result": outcome.map(|win| win.result.as_str()),
                "plant_ms": round.spike.plant_ms,
                "defuse_ms": round.spike.defuse_ms,
                "explode_ms": round.spike.explode_ms,
            })
        })
        .collect();
    report["deaths"] = game
        .ledger
        .deaths
        .iter()
        .map(|death| {
            json!({
                "killer": death.killer.player_state_net_guid,
                "victim": death.victim.player_state_net_guid,
                "time_ms": death.time_ms,
            })
        })
        .collect();
    encode(report)
}

pub(super) fn viewer(source: Source<'_>, sample_hz: u16, gzip: bool) -> Output {
    let rate = vrfview::SampleRate::try_from(sample_hz).map_err(|_| VRFKIT_STATUS_INVALID_RATE)?;
    let options = vrfview::Options::default().with_sample_rate(rate);
    let bundle = match source {
        Source::Path(path) => options.read_path(path),
        Source::Bytes(bytes) => ReplayReader::new(options.requirements())
            .project_seek(Cursor::new(bytes), vrfview::Builder::new(options)),
    }
    .map_err(read_status)?
    .value;
    let mut bytes = Vec::new();
    if gzip {
        bundle
            .write_gzip(&mut bytes)
            .map_err(|_| VRFKIT_STATUS_SERIALIZATION)?;
    } else {
        bundle
            .write_json(&mut bytes)
            .map_err(|_| VRFKIT_STATUS_SERIALIZATION)?;
    }
    Ok(bytes)
}
