#![forbid(unsafe_code)]

//! One reader supplies both viewer data and native observations.

use crate::{error, input::Source};
use pyo3::prelude::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use vrfkit::{
    RecordSink, ReplayEvent, ReplaySummary, ReplayVisitor,
    gameplay::{self, GameplayKind},
    vrfview::{Builder, Options, ViewError},
};

// Native observations remain in physical order, including repeated phases.
// Viewer projections are ordered by replay time and use local player numbers.
struct Sink {
    view: Option<Builder>,
    collect: bool,
    stream: Vec<Value>,
}

impl Sink {
    fn record(&mut self, time: u32, kind: GameplayKind) -> PyResult<()> {
        use GameplayKind::*;
        if self.stream.len() >= 1 << 20 {
            return Err(error::limit());
        }
        let mut row = json!({"ordinal": self.stream.len(), "time_ms": time, "kind": kind.as_str()});
        match kind {
            RoundStarted { round_number } => row["round_number"] = round_number.into(),
            CharacterDeath { killer, victim } => {
                row["killer_net_guid"] = killer.net_guid.into();
                row["victim_net_guid"] = victim.net_guid.into();
            }
            CharacterUltimateUsed { character } => {
                row["character_net_guid"] = character.net_guid.into()
            }
            SwitchTeams { completed_round } => row["completed_round"] = completed_round.into(),
            RoundPhaseObserved(phase) => row["phase"] = phase.wire_value().into(),
            SpikePlanted | SpikeDefused | SpikeExploded => {}
            _ => return Err(error::decode()),
        }
        self.stream.push(row);
        Ok(())
    }
}

fn view_error(err: ViewError) -> PyErr {
    match err {
        ViewError::Capacity => error::limit(),
        _ => error::decode(),
    }
}

impl ReplayVisitor for Sink {
    type Error = PyErr;

    fn visit(&mut self, event: ReplayEvent<'_>) -> PyResult<()> {
        if self.collect {
            match &event {
                ReplayEvent::ContainerEvent(chunk) => {
                    if let Some(item) = gameplay::native_event_with_activity(chunk)
                        .map_err(|_| error::container())?
                    {
                        self.record(chunk.time1, item.kind)?;
                    }
                }
                ReplayEvent::Records(rows) => {
                    for row in rows.fields {
                        if let Some(item) =
                            gameplay::round_phase_event(row).map_err(|_| error::decode())?
                        {
                            self.record(row.time_ms, item.kind)?;
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(view) = &mut self.view {
            view.visit(event).map_err(view_error)?;
        }
        Ok(())
    }
}

impl RecordSink for Sink {
    type Output = Value;

    fn finish(self, summary: &ReplaySummary) -> PyResult<Value> {
        let mut doc = match self.view.map(|v| v.finish(summary)) {
            Some(Ok(bundle)) => {
                // Bound the largest allocation before widening packed tracks.
                if bundle.counts()["movement"] > (512 << 20) / (6 * size_of::<Value>() as u64) {
                    return Err(error::limit());
                }
                serde_json::to_value(bundle).map_err(|_| error::decode())?
            }
            // A valid event-only replay need not have a roster or any poses.
            // Preserve its observed events without inventing any movement.
            Some(Err(ViewError::Roster | ViewError::Movement)) => untracked(summary, &self.stream),
            Some(Err(err)) => return Err(view_error(err)),
            None => json!({}),
        };
        doc["gameplay_events"] = Value::Array(self.stream);
        Ok(doc)
    }
}

pub(super) fn read(data: Source<'_>, hz: u16, view: bool, collect: bool) -> PyResult<Value> {
    let options = Options::default()
        .with_sample_hz(hz)
        .map_err(|_| error::input())?;
    let requirements = if view {
        options.requirements()
    } else {
        vrfkit::ReadOptions::default().with_movement(vrfkit::MovementMode::Counts)
    };
    let sink = Sink {
        view: view.then(|| Builder::new(options)),
        collect,
        stream: Vec::new(),
    };
    Ok(data
        .project(requirements, sink, std::convert::identity)?
        .value)
}

fn untracked(summary: &ReplaySummary, stream: &[Value]) -> Value {
    let mut players = Vec::new();
    let mut bodies = HashMap::new();
    for (_, player) in &summary.players {
        let id = player.subject.as_ref().map(|_| players.len() + 1);
        if let Some(id) = id {
            players.push(json!({"id": id}));
        }
        for &body in &player.character_net_guids {
            bodies
                .entry(u64::from(body))
                .and_modify(|p| *p = None)
                .or_insert(id);
        }
    }
    let player = |v: &Value| v.as_u64().and_then(|i| bodies.get(&i).copied().flatten());
    let mut starts = Vec::new();
    let mut events = Vec::new();
    for event in stream {
        let time = &event["time_ms"];
        let item = match event["kind"].as_str() {
            Some("round_started") => {
                starts.push(event);
                continue;
            }
            Some("character_death") => json!({"t": time, "kind": "kill",
                "p": player(&event["killer_net_guid"]), "target": player(&event["victim_net_guid"])}),
            Some("spike_planted") => json!({"t": time, "kind": "plant"}),
            Some("spike_defused") => json!({"t": time, "kind": "defuse"}),
            Some("spike_exploded") => json!({"t": time, "kind": "explode"}),
            _ => continue,
        };
        events.push(item);
    }
    events.sort_by_key(|e| e["t"].as_u64());
    starts.sort_by_key(|e| e["time_ms"].as_u64());
    let rounds = starts
        .iter()
        .enumerate()
        .map(|(i, row)| {
            json!({
                "number": i + 1, "sourceNumber": row["round_number"], "start": row["time_ms"],
                "end": starts.get(i + 1).map(|next| &next["time_ms"])
            })
        })
        .collect();
    let mut doc = json!({});
    doc["players"] = Value::Array(players);
    doc["rounds"] = Value::Array(rounds);
    doc["events"] = Value::Array(events);
    doc
}
