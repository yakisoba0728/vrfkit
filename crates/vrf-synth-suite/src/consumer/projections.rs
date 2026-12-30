#![forbid(unsafe_code)]
//! Check the public gameplay report and redacted viewer bundle against main-stream evidence.
use super::{Result, ensure, redacted};
use serde_json::Value;
use vrf_engine::Verdict;
use vrf_synth_suite::{
    CASES,
    evidence::{Evidence, projections},
    scale,
};

pub fn gameplay(bytes: &[u8], e: &Evidence, case: &str) -> Result<()> {
    let doc: Value = serde_json::from_slice(bytes)?;
    redacted(&serde_json::to_vec(&doc)?, Some(e))?;
    let s = &e.summary;
    if case == "scale" {
        scale::check_gameplay(&doc, s.checkpoints.chunks.try_into()?)?;
    } else if CASES.contains(&case) {
        projections::check_gameplay(&doc, case)?;
    }
    let players = doc["players"].as_array().ok_or("missing gameplay roster")?;
    ensure(
        players.len() == s.players.len(),
        "gameplay roster length mismatch",
    )?;
    for (row, (actor, identity)) in players.iter().zip(&s.players) {
        ensure(
            row["actor_net_guid"] == *actor
                && row["character_net_guids"]
                    == serde_json::to_value(&identity.character_net_guids)?,
            "gameplay player/body attribution mismatch",
        )?;
    }
    let verdict = match s.block_verdict() {
        Verdict::Passed => "passed",
        Verdict::ValidationFailed => "failed",
        _ => return Err("unexpected empty gameplay input".into()),
    };
    let rounds = doc["rounds"].as_array().ok_or("missing gameplay rounds")?;
    let deaths = doc["deaths"].as_array().ok_or("missing gameplay deaths")?;
    ensure(
        bytes.ends_with(b"}\n")
            && doc["schema_version"] == 1
            && doc["replay_build"] == s.metadata.header.replay_version.branch
            && doc["counts"]["players"] == s.players.len()
            && doc["counts"]["played"] == e.starts.len()
            && doc["counts"]["deaths"] == e.deaths.len()
            && doc["coverage"]["skipped_checkpoints"] == s.checkpoints.chunks
            && doc["coverage"]["decode_errors"] == s.decode_error_count
            && doc["coverage"]["block_verdict"] == verdict
            && rounds.len() == e.starts.len()
            && rounds
                .iter()
                .zip(&e.starts)
                .enumerate()
                .all(|(i, (row, &(number, ms)))| {
                    row["round_ordinal"] == i
                        && row["round_number"] == number
                        && row["native_start_ms"] == ms
                })
            && deaths.len() == e.deaths.len()
            && deaths
                .iter()
                .zip(&e.deaths)
                .all(|(row, &ms)| row["time_ms"] == ms),
        "gameplay coverage mismatch",
    )
}

pub fn viewer(bytes: &[u8], hz: u16, e: &Evidence, case: &str) -> Result<()> {
    let doc: Value = serde_json::from_slice(bytes)?;
    redacted(&serde_json::to_vec(&doc)?, Some(e))?;
    let players = doc["players"].as_array().ok_or("missing viewer roster")?;
    let tracks = doc["tracks"].as_array().ok_or("missing viewer tracks")?;
    let s = &e.summary;
    if case == "scale" {
        scale::check_viewer(&doc, s.checkpoints.chunks.try_into()?, hz)?;
    } else if CASES.contains(&case) {
        projections::check_viewer(&doc, case, hz)?;
    }
    let active = s
        .players
        .iter()
        .enumerate()
        .filter_map(|(i, (_, identity))| {
            (!identity.character_net_guids.is_empty()).then_some(i + 1)
        });
    let mut count = 0usize;
    for track in tracks {
        let samples = track["samples"]
            .as_array()
            .ok_or("missing viewer samples")?;
        ensure(
            !samples.is_empty() && samples.len() % 6 == 0,
            "incomplete viewer sample",
        )?;
        count += samples.len() / 6;
        let mut prior = None;
        for row in samples.chunks_exact(6) {
            let ms = row[0].as_u64().ok_or("missing viewer clock")?;
            ensure(
                prior.is_none_or(|t| t < ms) && row[1..].iter().all(Value::is_number),
                "invalid viewer clock or pose",
            )?;
            prior = Some(ms);
        }
    }
    let proof = &doc["provenance"];
    let tables = &proof["tables"];
    ensure(
        bytes.ends_with(b"\n")
            && !bytes[..bytes.len() - 1].contains(&b'\n')
            && doc["format"] == "vrfview"
            && doc["version"] == 1
            && proof["sampleHz"] == hz
            && proof["redacted"] == true
            && proof["counts"]["movement"] == count
            && proof["counts"]["players"] == players.len()
            && tables["movement"] == s.movement_rows
            && tables["actors"] == s.actor_rows
            && tables["fields"] == s.field_rows
            && tables["events"] == s.event_chunks
            && players.len() == s.players.len()
            && players
                .iter()
                .enumerate()
                .all(|(i, p)| p["id"] == i + 1 && p["label"] == format!("Player {}", i + 1))
            && tracks
                .iter()
                .map(|t| &t["p"])
                .eq(active.map(|id| id as u64)),
        "viewer coverage mismatch",
    )
}
