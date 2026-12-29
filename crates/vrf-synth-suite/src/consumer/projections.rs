#![forbid(unsafe_code)]
//! Opt-in until both CLI writers ship. Enabling either check is fail-closed.
use super::{Result, ensure, redacted};
use serde_json::Value;
use vrf_engine::Verdict;
use vrf_synth_suite::evidence::Evidence;

pub fn gameplay(bytes: &[u8], e: &Evidence) -> Result<()> {
    let doc: Value = serde_json::from_slice(bytes)?;
    redacted(&serde_json::to_vec(&doc)?, Some(e))?;
    let s = &e.summary;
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
    ensure(
        doc["counts"]["players"] == s.players.len()
            && doc["coverage"]["skipped_checkpoints"] == s.checkpoints.chunks
            && doc["coverage"]["decode_errors"] == 0
            && doc["coverage"]["block_verdict"] == verdict
            && doc["rounds"].is_array(),
        "gameplay coverage mismatch",
    )
}

pub fn viewer(bytes: &[u8], hz: u16, e: &Evidence) -> Result<()> {
    let doc: Value = serde_json::from_slice(bytes)?;
    redacted(&serde_json::to_vec(&doc)?, Some(e))?;
    let players = doc["players"].as_array().ok_or("missing viewer roster")?;
    let tracks = doc["tracks"].as_array().ok_or("missing viewer tracks")?;
    let active = e
        .summary
        .players
        .iter()
        .filter(|(_, p)| !p.character_net_guids.is_empty())
        .count();
    ensure(
        bytes.ends_with(b"\n")
            && !bytes[..bytes.len() - 1].contains(&b'\n')
            && doc["format"] == "vrfview"
            && doc["version"] == 1
            && doc["provenance"]["sampleHz"] == hz
            && doc["provenance"]["redacted"] == true
            && players.len() == e.summary.players.len()
            && players
                .iter()
                .enumerate()
                .all(|(i, p)| p["id"] == i + 1 && p["label"] == format!("Player {}", i + 1))
            && tracks.len() == active
            && tracks.iter().enumerate().all(|(i, t)| {
                t["p"] == i + 1 && t["samples"].as_array().is_some_and(|rows| !rows.is_empty())
            }),
        "viewer coverage mismatch",
    )
}
