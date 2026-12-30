#![forbid(unsafe_code)]

//! Firing vectors from qualified location plays. Strict readers stop on
//! a refused play. Viewer readers retain ordered reasons and continue.
pub use crate::counters::Position;
use crate::{
    BodyClaim, Player, Roster,
    actors::Actors,
    classes::{Agent, Asset},
    counters::{Origin, Stream, player},
    projection,
};
use std::ops::Range;
use vrf_data::BuildId;
pub use vrf_decode::{FRotator, FVector};
use vrf_decode::{
    Route, Routes, Value,
    continuous_effects::Layout,
    wire::{self, EffectId, FiringParameters, LocationPlay, RouteCounts},
};
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error("unmeasured firing layout")]
    Unsupported,
    #[error("location play capture is missing")]
    MissingWire,
    #[error("inconsistent location play history")]
    Incomplete,
    #[error("location play refused")]
    Play,
    #[error("unverified firing actor or component")]
    Actor,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shot {
    pub position: Position,
    pub fields: Range<u64>,
    pub id: EffectId,
    pub effect_container_net_guid: u32,
    pub parameters: FiringParameters,
    pub location: FVector,
    pub rotation: FRotator,
    pub start_movement_time: f32,
    pub vectors: Box<[[f64; 3]]>,
    pub agent: Agent,
    pub weapon: &'static str,
    pub controller_open: u64,
    pub character_open: u64,
    pub player_state_open: u64,
    pub weapon_open: u64,
}

impl Shot {
    pub fn player<'a>(&self, roster: &'a Roster) -> Option<&'a Player> {
        let p = match roster.body(self.parameters.character_net_guid) {
            BodyClaim::Earlier(p) | BodyClaim::LastNonzero(p) => p,
            _ => return None,
        };
        (p.player_state_net_guid == self.parameters.player_state_net_guid).then_some(p)
    }

    fn capture(
        actors: &Actors,
        position: Position,
        fields: Range<u64>,
        call: &LocationPlay,
        parameters: FiringParameters,
    ) -> Option<Self> {
        let active = |guid| {
            actors
                .get(guid)
                .filter(|actor| actor.current(position.source))
        };
        let controller = active(position.source.actor_net_guid)?;
        let state = active(parameters.player_state_net_guid)?;
        let character = active(parameters.character_net_guid)?;
        let item = active(parameters.weapon_net_guid)?;
        let agent = Agent::from_character_class(&character.class)?;
        let asset = Asset::identify(&item.class)?;
        if !player(&state.class)
            || matches!(asset, Asset::Ability(c, _) if c.ability.is_none_or(|a| a.agent != agent))
        {
            return None;
        }
        let values = &call.values;
        Some(Self {
            position,
            fields,
            parameters,
            agent,
            weapon: asset.firearm()?,
            id: values.id,
            effect_container_net_guid: values.effect_container_net_guid,
            location: values.position,
            rotation: values.rotation,
            start_movement_time: values.start_movement_time,
            vectors: values.vectors.iter().map(|v| v.value).collect(),
            controller_open: controller.opened.ordinal,
            character_open: character.opened.ordinal,
            player_state_open: state.opened.ordinal,
            weapon_open: item.opened.ordinal,
        })
    }

    fn confirmed(&self, actors: &Actors) -> bool {
        let at = self.position.source;
        let p = self.parameters;
        actors.consistent(at)
            && [
                p.weapon_net_guid,
                p.player_state_net_guid,
                p.character_net_guid,
            ]
            .into_iter()
            .all(|id| actors.get(id).is_some_and(|a| a.active(at)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub fields: Range<u64>,
    pub reason: Reason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reason {
    Wire(wire::Error),
    Actor,
}

#[derive(Debug, Default, PartialEq)]
pub struct History {
    pub plays: RouteCounts,
    pub supported: bool,
    shots: Vec<Shot>,
    refusals: Vec<Refusal>,
}

impl History {
    pub fn shots(&self) -> &[Shot] {
        &self.shots
    }
    /// Consume the history in evidence order, transferring ownership of
    /// each shot and its projectile vectors to the caller.
    pub fn into_shots(self) -> std::vec::IntoIter<Shot> {
        self.shots.into_iter()
    }
    pub fn refusals(&self) -> &[Refusal] {
        &self.refusals
    }
    pub fn in_window(&self, ms: Range<u32>) -> impl Iterator<Item = &Shot> {
        self.shots
            .iter()
            .filter(move |s| ms.contains(&s.position.source.time_ms))
    }
    pub fn projectiles(&self) -> u64 {
        self.shots.iter().map(|s| s.vectors.len() as u64).sum()
    }
}

#[derive(Default)]
pub struct Builder {
    stream: Stream,
    controller: Option<&'static str>,
    history: History,
    keep: bool,
    error: Option<Error>,
}
history!(Routes::only(Builder::WIRE_ROUTES));

impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = &[Route::LocationPlay];
    pub fn recording_refusals() -> Self {
        Self {
            keep: true,
            ..Self::default()
        }
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            if let Some(version) =
                projection::enter(&mut self.stream.branch, event, Error::Incomplete)?
            {
                let build = BuildId::for_branch(version).ok_or(Error::Unsupported)?;
                self.controller = Some(build.replay_controller());
                self.history.supported = Layout::from(build).has_location_play();
            }
            if let ReplayEvent::Records(rows) = event {
                self.packet(*rows)?;
            }
            Ok(())
        })
    }

    fn packet(&mut self, rows: ReplayRecords<'_>) -> Result<(), Error> {
        if !rows.wire_routes.contains(Route::LocationPlay) {
            return Err(Error::MissingWire);
        }
        let start = self.stream.record(rows).ok_or(Error::Incomplete)?;
        let actors = &self.stream.actors;
        let mut end = 0;
        for obs in rows.wire_values.ok_or(Error::MissingWire)? {
            if obs.route != Route::LocationPlay {
                continue;
            }
            let source = obs.source(rows.fields).ok_or(Error::Incomplete)?;
            if obs.fields.start < end {
                return Err(Error::Incomplete);
            }
            end = obs.fields.end;
            self.history.plays.observe(source, &obs.value);
            let fields = start + obs.fields.start as u64..start + end as u64;
            let call = match &obs.value {
                Ok(Value::LocationPlay(call)) => call,
                Err(error) if self.keep => {
                    self.history.refusals.push(Refusal {
                        fields,
                        reason: Reason::Wire(error.clone()),
                    });
                    continue;
                }
                _ => return Err(Error::Play),
            };
            if !self.history.supported || source.len() != call.values.handles().count() {
                return Err(Error::Incomplete);
            }
            let Some(params) = call.firing else { continue };
            let first = source.first().ok_or(Error::Incomplete)?;
            let position = Position::new(first, fields.start);
            let shot = (actors.class_at(first) == self.controller)
                .then(|| Shot::capture(actors, position, fields.clone(), call, params))
                .flatten();
            match shot {
                Some(s) => self.history.shots.push(s),
                None if self.keep => self.history.refusals.push(Refusal {
                    fields,
                    reason: Reason::Actor,
                }),
                None => return Err(Error::Actor),
            }
        }
        Ok(())
    }

    pub fn finish(mut self, replay: &ReplaySummary) -> Result<History, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        let route = Route::LocationPlay;
        let counts = replay
            .wire_counts
            .as_ref()
            .filter(|c| c.routes.contains(route))
            .ok_or(Error::MissingWire)?;
        if !self.stream.complete(replay, Origin::FirstWrite)
            || counts.get(route) != &self.history.plays
        {
            return Err(Error::Incomplete);
        }
        let refusals = &mut self.history.refusals;
        self.history.shots.retain(|shot| {
            let valid = shot.confirmed(&self.stream.actors);
            if !valid {
                refusals.push(Refusal {
                    fields: shot.fields.clone(),
                    reason: Reason::Actor,
                });
            }
            valid
        });
        if !self.keep && !refusals.is_empty() {
            return Err(Error::Actor);
        }
        refusals.sort_by_key(|r| r.fields.start);
        Ok(self.history)
    }
}
