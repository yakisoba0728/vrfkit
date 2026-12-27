//! Main-stream respawn poses and resurrections. A reset can reposition
//! a living character. It is not proof of death or revival.

pub use super::counters::Position;
use super::{
    actors::Actors,
    classes::Agent,
    counters::{Origin, Stream},
    health::{Body, Evidence, EvidenceKind, Prior},
    identity::spawn_slot,
};
use crate::{
    ReadError, ReadOptions, ReplayEvent, ReplayRecords, ReplaySummary,
    wire::{Counts, ResetPose, Resurrection, Route, Routes, Value},
};
use std::ops::Range;

#[cfg(test)]
pub(crate) mod tests;

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Event {
    Reset(ResetPose),
    Resurrect {
        value: Resurrection,
        /// Prior reciprocal body for the caster, independent of the target.
        caster: Option<Body>,
    },
}

/// One complete declaration-checked call in physical field order.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Call {
    pub position: Position,
    pub event: Event,
    /// Absent on a missing, stale, conflicting or unmeasured body binding.
    pub target: Option<Body>,
}

#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct History {
    /// Includes refusals. Only decoded calls appear in [`Self::calls`].
    pub wire: Counts,
    calls: Vec<Call>,
}

impl History {
    #[must_use]
    pub fn calls(&self) -> &[Call] {
        &self.calls
    }

    /// Half-open clock window in original call order.
    pub fn in_window(&self, ms: Range<u32>) -> impl Iterator<Item = &Call> {
        self.calls
            .iter()
            .filter(move |c| ms.contains(&c.position.source.time_ms))
    }

    fn resolve(&mut self, actors: &Actors, evidence: &[Evidence]) {
        let mut prior = Prior::new(actors);
        let mut writes = evidence.iter().peekable();
        for call in &mut self.calls {
            let at = call.position.source;
            if !actors.consistent(at) {
                continue;
            }
            while let Some(e) = writes.next_if(|e| e.row_ordinal < call.position.field_row_ordinal)
            {
                prior.insert(e);
            }
            let body = |id| {
                Agent::from_character_class(&actors.get(id)?.class)?;
                prior.body(id, at)
            };
            let player = |state| {
                let (id, _) = prior.reference(state, EvidenceKind::SpawnedCharacter, at)?;
                body(id).filter(|b| b.player_state_net_guid == state)
            };
            call.target = match &mut call.event {
                Event::Reset(pose) => body(pose.character_net_guid),
                Event::Resurrect { value, caster } => {
                    *caster = player(value.caster_player_state);
                    player(value.target_player_state)
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error("unmeasured life history branch")]
    Unsupported,
    #[error("respawn or resurrection observations were not enabled")]
    MissingWire,
    #[error("incomplete or inconsistent life history")]
    Incomplete,
}

/// Feed all callbacks from one read with [`Self::WIRE_ROUTES`].
#[derive(Default)]
pub struct Builder {
    stream: Stream,
    spawn: u32,
    evidence: Vec<Evidence>,
    history: History,
    error: Option<Error>,
}

impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = &[Route::ResetForRespawn, Route::Resurrect];

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        checked_observation!(
            self,
            match (&self.stream.branch, event) {
                (None, ReplayEvent::Metadata(m)) => {
                    let branch = &m.header.replay_version.branch;
                    self.spawn =
                        spawn_slot(vrf_decode::measured_version(branch).ok_or(Error::Unsupported)?);
                    self.stream.branch = Some(branch.clone());
                    self.history.wire.routes = Routes::only(Self::WIRE_ROUTES);
                    Ok(())
                }
                (Some(_), ReplayEvent::Records(batch)) => self.records(*batch),
                (Some(_), ReplayEvent::Checkpoint(_) | ReplayEvent::ContainerEvent(_)) => Ok(()),
                _ => Err(Error::Incomplete),
            }
        )
    }

    fn records(&mut self, batch: ReplayRecords<'_>) -> Result<(), Error> {
        if !Self::WIRE_ROUTES
            .iter()
            .all(|&r| batch.wire_routes.contains(r))
        {
            return Err(Error::MissingWire);
        }
        let start = self.stream.record(batch).ok_or(Error::Incomplete)?;
        let actors = &self.stream.actors;
        self.evidence
            .extend(batch.fields.iter().enumerate().filter_map(|(i, r)| {
                Evidence::binding(actors, self.spawn, r, batch.schema, start + i as u64)
            }));
        let mut end = 0;
        for obs in batch
            .wire_values
            .ok_or(Error::MissingWire)?
            .iter()
            .filter(|o| Self::WIRE_ROUTES.contains(&o.route))
        {
            let rows = obs.source(batch.fields).ok_or(Error::Incomplete)?;
            let first = rows.first().ok_or(Error::Incomplete)?;
            if obs.fields.start < end {
                return Err(Error::Incomplete);
            }
            end = obs.fields.end;
            self.history
                .wire
                .get_mut(obs.route)
                .observe(rows, &obs.value);
            let event = match (&obs.value, obs.route) {
                (Ok(Value::ResetForRespawn(p)), Route::ResetForRespawn) if rows.len() == 4 => {
                    Event::Reset(*p)
                }
                (Ok(Value::Resurrect(v)), Route::Resurrect)
                    if rows.len() == v.parameter_count() =>
                {
                    Event::Resurrect {
                        value: *v,
                        caster: None,
                    }
                }
                (Err(_), _) => continue,
                _ => return Err(Error::Incomplete),
            };
            if actors
                .class_at(first)
                .is_none_or(|c| Some(c) != first.group_path.strip_suffix("_ClassNetCache"))
            {
                return Err(Error::Incomplete);
            }
            self.history.calls.push(Call {
                position: Position::new(first, start + obs.fields.start as u64),
                event,
                target: None,
            });
        }
        Ok(())
    }

    pub fn finish(mut self, r: &ReplaySummary) -> Result<History, Error> {
        super::check_clock(self.error, r.non_finite_frame_times, Error::Clock)?;
        let counts = r.wire_counts.as_ref().ok_or(Error::MissingWire)?;
        for &route in Self::WIRE_ROUTES {
            if !counts.routes.contains(route) {
                return Err(Error::MissingWire);
            }
            if counts.get(route) != self.history.wire.get(route) {
                return Err(Error::Incomplete);
            }
        }
        if !self.stream.complete(r, Origin::FirstWrite) {
            return Err(Error::Incomplete);
        }
        self.history.resolve(&self.stream.actors, &self.evidence);
        Ok(self.history)
    }
}

/// Collect life calls without retaining movement or checkpoints.
pub fn read_path(
    path: impl AsRef<std::path::Path>,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    super::read_history(
        path,
        ReadOptions::default().with_wire_routes(Builder::WIRE_ROUTES),
        Builder::observe,
        Builder::finish,
    )
}
