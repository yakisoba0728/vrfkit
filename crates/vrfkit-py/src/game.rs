#![forbid(unsafe_code)]
//! Adapter for the shared gameplay API. The Python callback receives no raw evidence.

use crate::{error, input::Source, stream::Event};
use pyo3::prelude::*;
use vrfkit::{
    ReadError,
    gameplay::{self, EventStream, GameplayEvent, GameplayKind},
};

pub const AVAILABLE: bool = true;

pub fn gameplay(bytes: &[u8]) -> PyResult<String> {
    let decoded = gameplay::read(bytes).map_err(|e| match e {
        ReadError::Consumer(_) => error::decode(),
        ReadError::InputLimit { .. } => error::limit(),
        ReadError::Replay(fault) => error::classify(fault),
    })?;
    decoded
        .value
        .to_json(&decoded.summary)
        .map_err(|_| error::decode())
}

pub fn stream(
    source: Source<'_>,
    mut send: impl FnMut(Event) -> PyResult<()>,
) -> PyResult<[u64; 11]> {
    let mut sink = |item: GameplayEvent| {
        use GameplayKind::*;
        let mut event = Event::new(item.ordinal, item.time_ms, item.kind.as_str());
        match item.kind {
            RoundStarted { round_number } => event.round_number = Some(round_number),
            CharacterDeath { killer, victim } => {
                event.killer = Some(killer.net_guid);
                event.victim = Some(victim.net_guid);
            }
            CharacterUltimateUsed { character } => event.character = Some(character.net_guid),
            SwitchTeams { completed_round } => event.completed_round = Some(completed_round),
            RoundPhaseObserved(phase) => event.phase = Some(phase.wire_value()),
            SpikePlanted | SpikeDefused | SpikeExploded => {}
            _ => return Err(error::decode()),
        }
        send(event)
    };
    let mut stream = EventStream::new(&mut sink);
    let result = source.visit(stream.requirements(), &mut stream)?;
    let counts = stream.complete(result).map_err(error::stream)?;
    Ok([
        counts.emitted,
        counts.round_started,
        counts.character_death,
        counts.spike_planted,
        counts.spike_defused,
        counts.spike_exploded,
        counts.character_ultimate_used,
        counts.switch_teams,
        counts.round_phase_observed,
        counts.unknown_events,
        counts.unknown_phases,
    ])
}
