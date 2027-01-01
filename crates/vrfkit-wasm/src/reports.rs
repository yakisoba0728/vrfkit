#![forbid(unsafe_code)]

//! Redacted ABI 1 reports. Never serialize raw metadata or diagnostics.

use crate::Failure;
use std::io::{Read, Seek};
use vrfkit::{
    BuildId, ChunkType, ReadOptions, ReplaySummary, ValidationVerdict, gameplay,
    vrfview::{
        ViewError,
        browser::{self, Phase},
    },
};

pub enum Report {
    Inspect,
    Validate,
    Gameplay,
}

pub fn run(
    report: Report,
    mut input: impl Read + Seek,
    total: u32,
    mut progress: impl FnMut(Phase, u32, u32) -> Result<(), Failure>,
) -> Result<String, Failure> {
    let text = match report {
        Report::Inspect => inspect(&mut input, total)?,
        Report::Validate => {
            let summary = browser::read_evidence(
                &mut input,
                total,
                ReadOptions::default(),
                &mut progress,
                |_| Ok(()),
            )?;
            progress(Phase::Build, 0, 0)?;
            validation(&summary)
        }
        Report::Gameplay => {
            let mut game = gameplay::MatchBuilder::default();
            let summary = browser::read_evidence(
                &mut input,
                total,
                game.requirements(),
                &mut progress,
                |event| {
                    game.observe(&event).map_err(ViewError::from)?;
                    Ok(())
                },
            )?;
            progress(Phase::Build, 0, 0)?;
            let mut game = game.finish(&summary).map_err(ViewError::from)?;
            prepare_game(&mut game)?;
            game.to_json(&summary).map_err(|_| Failure::Serialize)?
        }
    };
    if text.len() > browser::MAX_OUTPUT_BYTES as usize {
        return Err(Failure::OutputLimit);
    }
    Ok(text)
}

// Native gameplay v1 retains evidence labels. At the browser boundary,
// preserve row positions but only emit labels in the public catalogs.
pub(super) fn prepare_game(game: &mut gameplay::MatchSummary) -> Result<(), Failure> {
    let rewards = game.rewards.as_mut().ok_or(Failure::Serialize)?;
    let events = game.custody.intervals.len()
        + game.ledger.deaths.len()
        + game.ledger.observations.len()
        + rewards.lives.len();
    if game.roster.players().count() > 64
        || game.rounds.starts.len() > 256
        || game.rounds.played.len() > 256
        || game.rounds.awarded.len() > 256
        || events > 65_536
        || game
            .roster
            .players()
            .map(|p| p.character_net_guids.len())
            .sum::<usize>()
            > 16_384
    {
        return Err(Failure::Budget);
    }
    for round in &mut game.rounds.played {
        if round.public_ceremony().is_none() {
            round.ceremony = None;
        }
    }
    for life in &mut rewards.lives {
        if life.public_name().is_none() {
            life.values.name = None;
        }
    }
    Ok(())
}

// Format fixed JSON keys with integers, booleans and trusted JSON fragments
// only. Keep wire text out of this formatter, including unknown build labels.
macro_rules! object {
    ($first:ident = $value:expr $(, $key:ident = $item:expr)* $(,)?) => {
        format!(
            concat!("{{\"", stringify!($first), "\":{}", $(",\"", stringify!($key), "\":{}"),*, "}}"),
            $value, $($item),*
        )
    };
}

fn inspect(input: &mut (impl Read + Seek), total: u32) -> Result<String, Failure> {
    let (mut data, mut bytes, mut checkpoints, mut events, mut extra, mut unknown) =
        (0, 0, 0, 0, 0, 0);
    let metadata = vrfkit::browser::inspect(input, total, |kind, size| {
        match kind {
            ChunkType::Header => extra += 1,
            ChunkType::ReplayData => {
                data += 1;
                bytes += size;
            }
            ChunkType::Checkpoint => checkpoints += 1,
            ChunkType::Event => events += 1,
            ChunkType::Unknown(_) => unknown += 1,
        }
        Ok::<_, Failure>(())
    })?;
    let info = metadata.info;
    let header = metadata.header;
    let v = header.replay_version;
    // Use only the catalog's static ASCII release tokens, never a wire string.
    let build = BuildId::for_branch(&v.branch);
    let branch = build.map_or_else(|| "null".into(), |id| format!("\"{}\"", id.branch()));
    let version = object!(
        major = v.major,
        minor = v.minor,
        patch = v.patch,
        changelist = v.changelist,
        branch = branch,
    );
    let replay_info = object!(
        friendly_name = "null",
        timestamp_ticks = "null",
        encryption_key_bytes = info.encryption_key.len(),
        length_in_ms = info.length_in_ms,
        compressed = info.compressed,
        encrypted = info.encrypted,
        is_live = info.is_live,
        network_version = info.network_version,
        changelist = info.changelist,
    );
    let header = object!(
        guid = "null",
        platform = "null",
        network_checksum = header.network_checksum,
        trailing_bytes = header.trailing_bytes,
        network_version = header.network_version,
        engine_network_protocol_version = header.engine_network_protocol_version,
        game_network_protocol_version = header.game_network_protocol_version,
        flags = header.flags,
        replay_version = version,
    );
    let chunks = object!(
        replay_data = object!(count = data, bytes = bytes),
        checkpoint = checkpoints,
        event = events,
        unknown = unknown,
        header_extra = extra,
    );
    Ok(object!(
        schema_version = 1,
        file_size_bytes = total,
        supported = build.is_some(),
        replay_info = replay_info,
        header = header,
        chunks = chunks,
    ))
}

fn validation(summary: &ReplaySummary) -> String {
    let verdict = summary.block_verdict();
    let label = match verdict {
        ValidationVerdict::Passed => "passed",
        ValidationVerdict::ValidationFailed => "failed",
        ValidationVerdict::NoContentBlocks => "no_content_blocks",
    };
    let net = &summary.network;
    object!(
        schema_version = 1,
        verdict = format_args!("\"{label}\""),
        passed = verdict == ValidationVerdict::Passed,
        exit_code = verdict.exit_code(),
        frames = summary.frames,
        packets = summary.packets,
        replay_data_chunks = summary.replay_data_chunks,
        replay_data_trailing_bytes = summary.replay_data_trailing_bytes,
        skipped_checkpoints = summary.skipped_checkpoint_chunks,
        unknown_chunks = summary.unknown_chunks,
        event_chunks = summary.event_chunks,
        partial_rows = summary.partial_rows,
        decode_errors = summary.decode_error_count,
        rep_layout_blocks = net.rep_layout_blocks,
        class_net_cache_blocks = net.class_net_cache_blocks,
        content_blocks = net.content_blocks,
        classified_content_blocks = net.classified_content_blocks(),
        lost_content_blocks = net.lost_content_blocks(),
        malformed_packets = net.malformed_packets,
        unfinished_partials = net.unfinished_partials,
        bunch_header_failures = net.bunch_header_failures,
        bunches_on_unopened_channel = net.bunches_on_unopened_channel,
        package_map_exports = net.package_map_exports,
        fields = net.fields,
        rpcs = net.rpcs,
    )
}
