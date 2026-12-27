//! Firing plays on a replay controller, in physical order. Each play is one
//! observation, including multi-projectile attacks. A firing observation
//! implies neither a hit nor an ammo change.
//!
//! ```no_run
//! use vrfkit::gameplay::firing;
//! let (history, _) = firing::read_path("match.vrf")?;
//! for shot in history.in_window(60_000..70_000) {
//!     println!("{} fired {} projectiles", shot.weapon, shot.vectors.len());
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#[cfg(test)]
pub(crate) mod tests;

pub use super::counters::Position;
use super::{
    BodyClaim, Player, Roster,
    actors::Actors,
    classes::{Agent, Asset},
    counters::{Origin, Stream, player},
};
use crate::{
    ReadError, ReadOptions, ReplayEvent, ReplayRecords, ReplaySummary,
    wire::{EffectId, FiringParameters, LocationPlay, Route, RouteCounts, Value},
};
use std::ops::Range;
pub use vrf_decode::{FRotator, FVector};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error("unmeasured firing branch")]
    Unsupported,
    #[error("location play observations were not enabled")]
    MissingWire,
    #[error("incomplete or inconsistent firing observations")]
    Incomplete,
    #[error("a location play was refused")]
    Play,
    #[error("unverified firing actor or component")]
    Actor,
}

/// One shot. Actor ordinals count every main-stream actor record from zero.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Shot {
    /// First parameter, including controller, component and packet.
    pub position: Position,
    /// Half-open range of all parameters in the main field stream.
    pub fields: Range<u64>,
    pub id: EffectId,
    pub effect_container_net_guid: u32,
    pub parameters: FiringParameters,
    pub location: FVector,
    pub rotation: FRotator,
    pub start_movement_time: f32,
    /// Every AttackVector in transmitted projectile order.
    pub vectors: Box<[[f64; 3]]>,
    pub agent: Agent,
    /// Allowlisted name of the weapon or ability weapon.
    pub weapon: &'static str,
    pub controller_open: u64,
    pub character_open: u64,
    pub player_state_open: u64,
    pub weapon_open: u64,
}

impl Shot {
    /// Require the whole-replay body's unambiguous roster claim to agree
    /// with the PlayerState sent by the firing effect.
    #[must_use]
    pub fn player<'a>(&self, roster: &'a Roster) -> Option<&'a Player> {
        match roster.body(self.parameters.character_net_guid) {
            BodyClaim::Earlier(p) | BodyClaim::LastNonzero(p)
                if p.player_state_net_guid == self.parameters.player_state_net_guid =>
            {
                Some(p)
            }
            _ => None,
        }
    }
}

/// A location play for which no verified firing event can be published.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Refusal {
    /// Half-open main-stream field range, including any preserved raw payload.
    pub fields: Range<u64>,
    pub reason: Reason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reason {
    /// The complete RPC did not pass the declaration and payload checks.
    Wire(crate::wire::Error),
    /// Verified firing parameters lacked a consistent active actor or class.
    Actor,
}

#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct History {
    /// All location plays including non-firing effects such as pings.
    pub plays: RouteCounts,
    /// The branch has measured location plays, even if none were recorded here.
    pub supported: bool,
    shots: Vec<Shot>,
    refusals: Vec<Refusal>,
}

impl History {
    #[must_use]
    pub fn shots(&self) -> &[Shot] {
        &self.shots
    }

    /// Rejected calls in field order when using [`Builder::recording_refusals`].
    /// A successfully decoded non-firing effect is not a refusal.
    #[must_use]
    pub fn refusals(&self) -> &[Refusal] {
        &self.refusals
    }

    /// Half-open replay clock window. File order is preserved even when
    /// timestamps repeat or regress.
    pub fn in_window(&self, ms: Range<u32>) -> impl Iterator<Item = &Shot> {
        self.shots
            .iter()
            .filter(move |s| ms.contains(&s.position.source.time_ms))
    }

    #[must_use]
    pub fn projectiles(&self) -> u64 {
        self.shots.iter().map(|s| s.vectors.len() as u64).sum()
    }
}

/// Feed every reader event from a main-stream read with [`Self::WIRE_ROUTES`].
#[derive(Default)]
pub struct Builder {
    stream: Stream,
    controller: Option<&'static str>,
    history: History,
    error: Option<Error>,
    keep_refusals: bool,
}

impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = &[Route::LocationPlay];

    /// Keep independently verified shots when other plays fail wire or
    /// actor checks. Stream order, count and clock errors remain fatal.
    #[must_use]
    pub fn recording_refusals() -> Self {
        Self {
            keep_refusals: true,
            ..Self::default()
        }
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        checked_observation!(self, self.add(event))
    }

    fn add(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        match (&self.stream.branch, event) {
            (None, ReplayEvent::Metadata(metadata)) => {
                let branch = &metadata.header.replay_version.branch;
                let version = vrf_decode::measured_version(branch).ok_or(Error::Unsupported)?;
                self.history.supported = vrf_decode::continuous_effects::Layout::for_branch(branch)
                    .is_some_and(|l| l.has_location_play());
                self.controller = Some(crate::groups::replay_controller(version));
                self.stream.branch = Some(branch.clone());
                Ok(())
            }
            (Some(_), ReplayEvent::Records(batch)) => self.records(*batch),
            (Some(_), ReplayEvent::Checkpoint(_) | ReplayEvent::ContainerEvent(_)) => Ok(()),
            _ => Err(Error::Incomplete),
        }
    }

    fn records(&mut self, batch: ReplayRecords<'_>) -> Result<(), Error> {
        if !batch.wire_routes.contains(Route::LocationPlay) {
            return Err(Error::MissingWire);
        }
        let start = self.stream.record(batch).ok_or(Error::Incomplete)?;
        let actors = &self.stream.actors;
        let mut end = 0;
        for obs in batch
            .wire_values
            .ok_or(Error::MissingWire)?
            .iter()
            .filter(|o| o.route == Route::LocationPlay)
        {
            let rows = obs.source(batch.fields).ok_or(Error::Incomplete)?;
            if obs.fields.start < end {
                return Err(Error::Incomplete);
            }
            self.history.plays.observe(rows, &obs.value);
            end = obs.fields.end;
            let fields = start + obs.fields.start as u64..start + end as u64;
            let call = match &obs.value {
                Ok(Value::LocationPlay(call)) => call,
                Err(err) if self.keep_refusals => {
                    self.history.refusals.push(Refusal {
                        fields,
                        reason: Reason::Wire(err.clone()),
                    });
                    continue;
                }
                _ => return Err(Error::Play),
            };
            if !self.history.supported || rows.len() != call.values.handles().count() {
                return Err(Error::Incomplete);
            }
            if let Some(params) = call.firing {
                let first = rows.first().ok_or(Error::Incomplete)?;
                let at = Position::new(first, fields.start);
                let result = if actors.class_at(first) == self.controller {
                    shot(actors, at, fields.clone(), call, params)
                } else {
                    Err(Error::Actor)
                };
                match result {
                    Ok(s) => self.history.shots.push(s),
                    Err(Error::Actor) if self.keep_refusals => {
                        self.history.refusals.push(Refusal {
                            fields,
                            reason: Reason::Actor,
                        });
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(())
    }

    pub fn finish(mut self, r: &ReplaySummary) -> Result<History, Error> {
        super::check_clock(self.error, r.non_finite_frame_times, Error::Clock)?;
        let counts = r
            .wire_counts
            .as_ref()
            .filter(|c| c.routes.contains(Route::LocationPlay))
            .ok_or(Error::MissingWire)?;
        if !self.stream.complete(r, Origin::FirstWrite)
            || counts.get(Route::LocationPlay) != &self.history.plays
        {
            return Err(Error::Incomplete);
        }
        let actors = &self.stream.actors;
        let refused = &mut self.history.refusals;
        self.history.shots.retain(|shot| {
            let p = shot.parameters;
            let valid = actors.consistent(shot.position.source)
                && [
                    p.weapon_net_guid,
                    p.player_state_net_guid,
                    p.character_net_guid,
                ]
                .iter()
                .all(|&id| {
                    actors
                        .get(id)
                        .is_some_and(|a| a.active(shot.position.source))
                });
            if !valid {
                refused.push(Refusal {
                    fields: shot.fields.clone(),
                    reason: Reason::Actor,
                });
            }
            valid
        });
        if !self.keep_refusals && !refused.is_empty() {
            return Err(Error::Actor);
        }
        refused.sort_by_key(|r| r.fields.start);
        Ok(self.history)
    }
}

fn shot(
    actors: &Actors,
    position: Position,
    fields: Range<u64>,
    call: &LocationPlay,
    parameters: FiringParameters,
) -> Result<Shot, Error> {
    let active = |id| {
        actors
            .get(id)
            .filter(|a| a.current(position.source))
            .ok_or(Error::Actor)
    };
    let controller = active(position.source.actor_net_guid)?;
    let state = active(parameters.player_state_net_guid)?;
    let body = active(parameters.character_net_guid)?;
    let gun = active(parameters.weapon_net_guid)?;
    let agent = Agent::from_character_class(&body.class).ok_or(Error::Actor)?;
    let asset = Asset::identify(&gun.class).ok_or(Error::Actor)?;
    let weapon = asset.firearm().ok_or(Error::Actor)?;
    if !player(&state.class)
        || matches!(asset, Asset::Ability(class,_) if class.ability.is_none_or(|a|a.agent!=agent))
    {
        return Err(Error::Actor);
    }
    let p = &call.values;
    Ok(Shot {
        position,
        fields,
        id: p.id,
        effect_container_net_guid: p.effect_container_net_guid,
        parameters,
        location: p.position,
        rotation: p.rotation,
        start_movement_time: p.start_movement_time,
        vectors: p.vectors.iter().map(|v| v.value).collect(),
        agent,
        weapon,
        controller_open: controller.opened.ordinal,
        character_open: body.opened.ordinal,
        player_state_open: state.opened.ordinal,
        weapon_open: gun.opened.ordinal,
    })
}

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
