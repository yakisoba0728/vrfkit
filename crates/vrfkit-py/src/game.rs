#![forbid(unsafe_code)]
//! Adapter for the shared gameplay API. The Python callback receives no raw evidence.

use crate::{error, input::Source, stream::Event};
use pyo3::prelude::*;
use vrfkit::gameplay::{EventStream, GameplayEvent, GameplayKind, MatchBuilder, timeline};

pub fn gameplay(source: Source<'_>) -> PyResult<String> {
    let builder = MatchBuilder::default();
    let decoded = source.project(builder.requirements(), builder, |_| error::decode())?;
    decoded
        .value
        .to_json(&decoded.summary)
        .map_err(|_| error::decode())
}

pub fn timeline(source: Source<'_>, mask: timeline::EventMask) -> PyResult<String> {
    let builder = timeline::Builder::new(mask);
    let decoded = source.project(builder.requirements(), builder, |cause| match cause {
        timeline::Error::Limit => error::limit(),
        _ => error::decode(),
    })?;
    Ok(decoded.value.to_json())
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
