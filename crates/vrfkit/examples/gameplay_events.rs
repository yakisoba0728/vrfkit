//! Count optional gameplay projections without printing player identities.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use vrfkit::gameplay::{
    GameplayError, GameplayKind, RoundPhase, damage_events, kill_events, native_event,
    round_info_events, round_phase_event, round_result_events, team_economy_events,
};
use vrfkit::{ReplayEvent, ReplayReader};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let input = args.next().ok_or("usage: gameplay_events <replay.vrf>")?;
    if args.next().is_some() {
        return Err("usage: gameplay_events <replay.vrf>".into());
    }
    let mut counts = BTreeMap::from([
        ("native_round_started", 0_u64),
        ("native_character_death", 0),
        ("native_spike_planted", 0),
        ("native_spike_defused", 0),
        ("native_spike_exploded", 0),
        ("native_unprojected", 0),
        ("derived_phase_observations", 0),
        ("derived_unknown_phase", 0),
        ("record_damage_events", 0),
        ("record_round_results", 0),
        ("record_team_economy", 0),
        ("record_kills", 0),
        ("record_round_infos", 0),
        ("record_refused", 0),
        ("record_parents_without_elements", 0),
    ]);
    let summary = ReplayReader::new().read_path(input, |event| {
        match event {
            ReplayEvent::ContainerEvent(raw) => {
                let key = match native_event(&raw)?.map(|event| event.kind) {
                    Some(GameplayKind::RoundStarted { .. }) => "native_round_started",
                    Some(GameplayKind::CharacterDeath { .. }) => "native_character_death",
                    Some(GameplayKind::SpikePlanted) => "native_spike_planted",
                    Some(GameplayKind::SpikeDefused) => "native_spike_defused",
                    Some(GameplayKind::SpikeExploded) => "native_spike_exploded",
                    _ => "native_unprojected",
                };
                *counts.get_mut(key).expect("declared counter") += 1;
            }
            ReplayEvent::Records(batch) => {
                // Each projection is one pass over this packet's rows; the
                // refusals are printed with the rest, zeros included.
                let (damage, results, economy, kills, infos) = (
                    damage_events(batch.fields),
                    round_result_events(batch.fields),
                    team_economy_events(batch.fields),
                    kill_events(batch.fields),
                    round_info_events(batch.fields),
                );
                *counts.get_mut("record_parents_without_elements").unwrap() += results
                    .parents_without_elements
                    + economy.parents_without_elements
                    + kills.parents_without_elements
                    + infos.parents_without_elements;
                // A finisher-only update names no new victim.
                let victims = kills.items.iter().filter(|kill| kill.victim.is_some());
                let victims = victims.count();
                for (key, found, refused) in [
                    ("record_damage_events", damage.items.len(), damage.refused),
                    ("record_round_results", results.items.len(), results.refused),
                    ("record_team_economy", economy.items.len(), economy.refused),
                    ("record_kills", victims, kills.refused),
                    ("record_round_infos", infos.items.len(), infos.refused),
                ] {
                    *counts.get_mut(key).expect("declared counter") += found as u64;
                    *counts.get_mut("record_refused").unwrap() += refused;
                }
                for field in batch.fields {
                    if let Some(projected) = round_phase_event(field)? {
                        *counts.get_mut("derived_phase_observations").unwrap() += 1;
                        if matches!(
                            projected.kind,
                            GameplayKind::RoundPhaseObserved(RoundPhase::Unknown(_))
                        ) {
                            *counts.get_mut("derived_unknown_phase").unwrap() += 1;
                        }
                    }
                }
            }
            _ => {}
        }
        Ok::<(), GameplayError>(())
    })?;
    // Publish only after the complete read and every requested projection pass.
    for (key, count) in counts {
        println!("{key}: {count}");
    }
    println!("skipped_checkpoints: {}", summary.skipped_checkpoint_chunks);
    println!("block_verdict: {:?}", summary.block_verdict());
    Ok(())
}
