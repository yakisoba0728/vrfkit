#![forbid(unsafe_code)]

//! Physical respawn and resurrection calls. A link requires a mutually
//! confirmed state and pawn before the first parameter row of the call.
pub use crate::counters::Position;
use crate::{
    actors::Actors,
    classes::Agent,
    counters::{Origin, Stream},
    health::{Body, Evidence, EvidenceKind, Prior},
    identity::spawn_slot,
    projection,
};
use std::ops::Range;
use vrf_decode::{
    Route, Routes, Value,
    wire::{Counts, ResetPose, Resurrection},
};
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary};

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Event {
    Reset(ResetPose),
    Resurrect {
        value: Resurrection,
        caster: Option<Body>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Call {
    pub position: Position,
    pub event: Event,
    pub target: Option<Body>,
}

#[derive(Debug, Default, PartialEq)]
pub struct History {
    pub wire: Counts,
    calls: Vec<Call>,
}

impl History {
    pub fn calls(&self) -> &[Call] {
        &self.calls
    }
    pub fn in_window(&self, ms: Range<u32>) -> impl Iterator<Item = &Call> {
        self.calls
            .iter()
            .filter(move |call| ms.contains(&call.position.source.time_ms))
    }

    fn resolve(&mut self, actors: &Actors, evidence: &[Evidence]) {
        let mut prior = Prior::new(actors);
        let mut writes = evidence.iter().peekable();
        for call in &mut self.calls {
            let source = call.position.source;
            if !actors.consistent(source) {
                continue;
            }
            while let Some(e) = writes.next_if(|e| e.row_ordinal < call.position.field_row_ordinal)
            {
                prior.insert(e);
            }
            let pawn = |id| {
                Agent::from_character_class(&actors.get(id)?.class)?;
                prior.body(id, source)
            };
            let state = |id| {
                let (body, _) = prior.reference(id, EvidenceKind::SpawnedCharacter, source)?;
                pawn(body).filter(|b| b.player_state_net_guid == id)
            };
            call.target = match &mut call.event {
                Event::Reset(pose) => pawn(pose.character_net_guid),
                Event::Resurrect { value, caster } => {
                    *caster = state(value.caster_player_state);
                    state(value.target_player_state)
                }
            };
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error("unmeasured life history layout")]
    Unsupported,
    #[error("missing respawn or resurrection route")]
    MissingWire,
    #[error("inconsistent life observations or counters")]
    Incomplete,
}

#[derive(Default)]
pub struct Builder {
    stream: Stream,
    history: History,
    evidence: Vec<Evidence>,
    spawn: u32,
    error: Option<Error>,
}

history!(Routes::only(Builder::WIRE_ROUTES));

impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = &[Route::ResetForRespawn, Route::Resurrect];

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            if let Some(branch) =
                projection::enter(&mut self.stream.branch, event, Error::Incomplete)?
            {
                self.spawn =
                    spawn_slot(vrf_decode::measured_version(branch).ok_or(Error::Unsupported)?);
                self.history.wire.routes = Routes::only(Self::WIRE_ROUTES);
            }
            if let ReplayEvent::Records(rows) = event {
                self.packet(*rows)?;
            }
            Ok(())
        })
    }

    fn packet(&mut self, rows: ReplayRecords<'_>) -> Result<(), Error> {
        if !Self::WIRE_ROUTES
            .iter()
            .all(|&r| rows.wire_routes.contains(r))
        {
            return Err(Error::MissingWire);
        }
        let start = self.stream.record(rows).ok_or(Error::Incomplete)?;
        let actors = &self.stream.actors;
        self.evidence
            .extend(rows.fields.iter().enumerate().filter_map(|(i, row)| {
                Evidence::binding(actors, self.spawn, row, rows.schema, start + i as u64)
            }));
        let mut end = 0;
        for obs in rows.wire_values.ok_or(Error::MissingWire)? {
            if !Self::WIRE_ROUTES.contains(&obs.route) {
                continue;
            }
            if obs.fields.start < end {
                return Err(Error::Incomplete);
            }
            end = obs.fields.end;
            let fields = obs.source(rows.fields).ok_or(Error::Incomplete)?;
            let first = fields.first().ok_or(Error::Incomplete)?;
            self.history
                .wire
                .get_mut(obs.route)
                .observe(fields, &obs.value);
            let event = match (&obs.value, obs.route) {
                (Err(_), _) => continue,
                (Ok(Value::ResetForRespawn(pose)), Route::ResetForRespawn) if fields.len() == 4 => {
                    Event::Reset(*pose)
                }
                (Ok(Value::Resurrect(v)), Route::Resurrect)
                    if fields.len() == v.parameter_count() =>
                {
                    Event::Resurrect {
                        value: *v,
                        caster: None,
                    }
                }
                _ => return Err(Error::Incomplete),
            };
            let class = actors.class_at(first).ok_or(Error::Incomplete)?;
            if first.group_path.strip_suffix("_ClassNetCache") != Some(class) {
                return Err(Error::Incomplete);
            }
            let position = Position::new(first, start + obs.fields.start as u64);
            self.history.calls.push(Call {
                position,
                event,
                target: None,
            });
        }
        Ok(())
    }

    pub fn finish(mut self, replay: &ReplaySummary) -> Result<History, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        let counts = replay.wire_counts.as_ref().ok_or(Error::MissingWire)?;
        for &route in Self::WIRE_ROUTES {
            if !counts.routes.contains(route) {
                return Err(Error::MissingWire);
            }
            if counts.get(route) != self.history.wire.get(route) {
                return Err(Error::Incomplete);
            }
        }
        if !self.stream.complete(replay, Origin::FirstWrite) {
            return Err(Error::Incomplete);
        }
        self.history.resolve(&self.stream.actors, &self.evidence);
        Ok(self.history)
    }
}
