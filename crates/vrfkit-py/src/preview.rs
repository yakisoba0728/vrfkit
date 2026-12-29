#![forbid(unsafe_code)]
//! Pre-integration adapter for the engine-only checkout. Use the facade's
//! measured observations to exercise the bridge before EventStream lands.

use crate::{error, input::Source, projection, stream::Event};
use pyo3::prelude::*;
use vrfkit::{
    BuildId, EventKind, EventObservationError, FieldRecord, MovementMode, ReadOptions, ReplayEvent,
};

pub const AVAILABLE: bool = false;

pub fn gameplay(bytes: &[u8]) -> PyResult<String> {
    projection::unavailable(bytes)
}

fn phase(row: &FieldRecord) -> PyResult<u8> {
    const BOMB: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache";
    const SWIFT: &str = concat!(
        "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/",
        "Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C_ClassNetCache"
    );
    let code = row
        .value_i64()
        .and_then(|n| u8::try_from(n).ok())
        .ok_or_else(error::decode)?;
    if row.compatible_checksum != Some(3_954_716_686)
        || row.object_net_guid.is_some()
        || !matches!(row.group_path.as_ref(), BOMB | SWIFT)
        || row.bit_count != 8
        || row.raw_bits.as_deref() != Some(&[code][..])
    {
        return Err(error::decode());
    }
    Ok(code)
}

pub fn stream(
    source: Source<'_>,
    mut send: impl FnMut(Event) -> PyResult<()>,
) -> PyResult<[u64; 11]> {
    let mut totals = [0; 11];
    let mut branch = None;
    let mut visit = |item: ReplayEvent<'_>| -> PyResult<()> {
        match item {
            ReplayEvent::Metadata(pre) => {
                branch =
                    BuildId::for_branch(&pre.header.replay_version.branch).map(BuildId::branch);
            }
            ReplayEvent::ContainerEvent(chunk) => {
                let mut event = Event::new(totals[0], chunk.time1, "");
                let (slot, label) = match chunk.observation(branch.ok_or_else(error::decode)?) {
                    Ok(observation) => match observation.kind {
                        EventKind::RoundStarted { round_index } => {
                            event.round_number = Some(round_index);
                            (1, "round_started")
                        }
                        EventKind::CharacterDeath { instigator, victim } => {
                            event.killer = Some(instigator.unwrap_or_default());
                            event.victim = Some(victim);
                            (2, "character_death")
                        }
                        EventKind::SpikePlanted => (3, "spike_planted"),
                        EventKind::SpikeDefused => (4, "spike_defused"),
                        EventKind::SpikeExploded => (5, "spike_exploded"),
                        EventKind::CharacterUltimateUsed { character } => {
                            event.character = Some(character);
                            (6, "character_ultimate_used")
                        }
                        EventKind::SwitchTeams { round_index } => {
                            event.completed_round = Some(round_index);
                            (7, "switch_teams")
                        }
                        _ => {
                            totals[9] += 1;
                            return Ok(());
                        }
                    },
                    Err(EventObservationError::Scope) => {
                        totals[9] += 1;
                        return Ok(());
                    }
                    Err(_) => return Err(error::container()),
                };
                event.kind = label;
                send(event)?;
                totals[slot] += 1;
                totals[0] += 1;
            }
            ReplayEvent::Records(packet) => {
                for row in packet.fields {
                    if row.field_name.as_deref() == Some("MulticastSetPhase.NewPhase") {
                        let code = phase(row)?;
                        let mut event = Event::new(totals[0], row.time_ms, "round_phase_observed");
                        event.phase = Some(code);
                        send(event)?;
                        totals[0] += 1;
                        totals[8] += 1;
                        totals[10] += u64::from(!(2..=6).contains(&code));
                    }
                }
            }
            ReplayEvent::Checkpoint(_) => {}
        }
        Ok(())
    };
    let options = ReadOptions::default().with_movement(MovementMode::Counts);
    source.visit(options, &mut visit)?.map_err(error::stream)?;
    Ok(totals)
}
