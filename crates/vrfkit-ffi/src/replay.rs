//! Only explicitly selected fields leave the reader. In particular, never
//! serialize errors, registry paths, or stream failure text.

use super::{
    Output, VRFKIT_STATUS_INVALID_RATE, VRFKIT_STATUS_IO, VRFKIT_STATUS_REPLAY,
    VRFKIT_STATUS_SERIALIZATION, VrfkitStatus,
};
use serde_json::{Value, json};
use std::convert::Infallible;
use vrfkit::{CheckpointReader, ReadError, ReplayError, ReplayReader, ValidationVerdict, vrfview};

fn replay_error(error: ReplayError) -> VrfkitStatus {
    match error {
        ReplayError::Io(_) => VRFKIT_STATUS_IO,
        _ => VRFKIT_STATUS_REPLAY,
    }
}

fn read_error<E>(error: ReadError<E>) -> VrfkitStatus {
    match error {
        ReadError::Replay(error) => replay_error(error),
        _ => VRFKIT_STATUS_REPLAY,
    }
}

fn json_bytes(report: Value) -> Output {
    serde_json::to_vec(&report).map_err(|_| VRFKIT_STATUS_SERIALIZATION)
}

fn verdict(value: ValidationVerdict) -> &'static str {
    match value {
        ValidationVerdict::Passed => "passed",
        ValidationVerdict::ValidationFailed => "failed",
        ValidationVerdict::NoContentBlocks => "no_content_blocks",
        _ => "unknown",
    }
}

pub(super) fn inspect(path: &str, redact: bool) -> Output {
    let index = CheckpointReader::open(path).map_err(replay_error)?;
    let metadata = index.metadata();
    let info = &metadata.info;
    let header = &metadata.header;
    let version = &header.replay_version;
    json_bytes(json!({
        "schema_version": 1,
        "replay_info": {
            "length_in_ms": info.length_in_ms,
            "compressed": info.compressed,
            "encrypted": info.encrypted,
            "friendly_name": (!redact).then_some(&info.friendly_name),
            "timestamp_ticks": (!redact).then_some(info.timestamp),
        },
        "header": {
            "network_version": header.network_version,
            "replay_version": {
                "major": version.major,
                "minor": version.minor,
                "patch": version.patch,
                "changelist": version.changelist,
                "branch": (!redact).then_some(&version.branch),
            },
        },
        "checkpoint_count": index.checkpoints().len(),
    }))
}

pub(super) fn validate(path: &str) -> Output {
    let replay = ReplayReader::new()
        .read_path(path, |_| Ok::<_, Infallible>(()))
        .map_err(read_error)?;
    json_bytes(json!({
        "schema_version": 1,
        "block_verdict": verdict(replay.block_verdict()),
        "frames": replay.frames,
        "packets": replay.packets,
        "replay_data_chunks": replay.replay_data_chunks,
        "skipped_checkpoints": replay.skipped_checkpoint_chunks,
        "event_chunks": replay.event_chunks,
        "unknown_chunks": replay.unknown_chunks,
        "decode_errors": replay.decode_error_count,
        "partial_rows": replay.partial_rows,
    }))
}

pub(super) fn gameplay(path: &str) -> Output {
    let (game, replay) = vrfkit::gameplay::read_path(path).map_err(read_error)?;
    let players: Vec<_> = game
        .roster
        .players()
        .map(|player| {
            json!({
                "player_state": player.player_state_net_guid,
                "team": player.team().map(|t| t.as_str()),
            })
        })
        .collect();
    let rounds: Vec<_> = game
        .rounds
        .played
        .iter()
        .map(|round| {
            let win = round.win.as_ref();
            json!({
                "round_number": round.round_number(),
                "open_ms": round.open_ms,
                "winning_team": win.map(|w| w.winning_team.as_str()),
                "result": win.map(|w| w.result.as_str()),
                "plant_ms": round.spike.plant_ms,
                "defuse_ms": round.spike.defuse_ms,
                "explode_ms": round.spike.explode_ms,
            })
        })
        .collect();
    let deaths: Vec<_> = game
        .ledger
        .deaths
        .iter()
        .map(|death| {
            json!({
                "time_ms": death.time_ms,
                "killer": death.killer.player_state_net_guid,
                "victim": death.victim.player_state_net_guid,
            })
        })
        .collect();
    json_bytes(json!({
        "schema_version": 1,
        "block_verdict": verdict(replay.block_verdict()),
        "players": players,
        "rounds": rounds,
        "deaths": deaths,
        "awarded_rounds": game.rounds.awarded.len(),
        "unknown_events": game.unknown_events,
    }))
}

pub(super) fn viewer(path: &str, hz: u16, gzip: bool) -> Output {
    let options = vrfview::Options::default()
        .with_sample_hz(hz)
        .map_err(|_| VRFKIT_STATUS_INVALID_RATE)?;
    let (bundle, _) = options.read_path(path).map_err(read_error)?;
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
