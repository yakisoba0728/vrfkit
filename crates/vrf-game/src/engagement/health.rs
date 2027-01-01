#![forbid(unsafe_code)]

//! Damage, healing and section histories. Calls, comparisons and clock
//! readings retain independent evidence, including refused wire observations.
mod balance;
mod clocks;
mod evidence;
mod joins;
mod profiles;
pub use balance::{Balance, Sweep};
pub use clocks::{Clock, ClockBasis, Interval, Reading};
pub use evidence::{Evidence, EvidenceKind, EvidenceValue};
pub(crate) use joins::Prior;
pub use joins::{AssistSource, Body, Controller, Links, Origin, Step};
pub use vrf_decode::wire::health::{Change, Update};

use crate::{RecordProvenance, actors::Actors, identity::spawn_slot, projection};
use std::ops::Range;
use vrf_decode::{
    Route, Routes, Value,
    wire::{self, health},
};
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::FieldRecord;

pub const TOLERANCE: f64 = 0.00002;

#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub fields: Range<u64>,
    pub source: RecordProvenance,
    pub route: Route,
    pub result: Result<health::Call, wire::Error>,
    pub balances: Range<usize>,
    pub amount_residual: Option<f64>,
}

impl Call {
    pub fn update(&self) -> Option<&Update> {
        Some(&self.result.as_ref().ok()?.update)
    }
    pub fn changes(&self) -> &[Change] {
        self.update().map_or(&[], Update::changes)
    }
    pub fn respawn_number(&self) -> Option<i32> {
        match self.update()? {
            Update::Damage(d) => Some(d.victim_respawn_number),
            Update::SectionLifeChange(section) => Some(section.respawn_number),
            _ => None,
        }
    }
    pub fn event_index(&self) -> Option<i32> {
        match self.update()? {
            Update::Damage(d) => Some(d.life_change_event_index),
            Update::SectionLifeChange(section) => Some(section.life_change_event_index),
            _ => None,
        }
    }

    fn before(&self, later: &Call) -> bool {
        self.source.channel_index == later.source.channel_index
            && self.fields.end <= later.fields.start
            && self.source.packet_id <= later.source.packet_id
            && self.source.time_ms <= later.source.time_ms
    }

    fn residual(&self) -> Option<f64> {
        let amount: f64 = self.changes().iter().map(|c| f64::from(c.delta_life)).sum();
        match self.update()? {
            Update::Damage(d) if d.life_changes.is_some() => {
                Some(f64::from(d.damage_taken) + amount)
            }
            Update::Heal(h) => Some(f64::from(h.heal_taken) - amount),
            Update::OverhealDecay(d) => Some(f64::from(d.decay_applied) - amount),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Coverage {
    pub wire: wire::Counts,
    pub call_rows: u64,
    pub rejected_calls: u64,
    pub rejected_writes: u64,
    pub placed_heals: u64,
    pub unresolved_assisters: u64,
    pub unresolved_equippables: u64,
    pub compared_amounts: u64,
    pub different_amounts: u64,
    pub recipients: u64,
    pub senders: u64,
    pub controllers: u64,
    pub origins: u64,
    pub unique_clocks: u64,
    pub alternating_clocks: u64,
    pub ambiguous_clocks: u64,
    pub missing_clocks: u64,
    pub prior_sections: u64,
    pub balanced: u64,
    pub opposite_balanced: u64,
    pub older_sections: u64,
    pub older_balanced: u64,
    pub complete_sweeps: u64,
    pub changing_sweeps: u64,
}

#[derive(Debug, Default, PartialEq)]
pub struct History {
    pub coverage: Coverage,
    calls: Vec<Call>,
    balances: Vec<Balance>,
    sweeps: Vec<Sweep>,
    links: Vec<Links>,
    evidence: Vec<Evidence>,
    intervals: Vec<Interval>,
    assists: Vec<AssistSource>,
}

impl History {
    pub fn calls(&self) -> &[Call] {
        &self.calls
    }
    pub fn assists(&self) -> &[AssistSource] {
        &self.assists
    }
    pub fn balances(&self) -> &[Balance] {
        &self.balances
    }
    pub fn sweeps(&self) -> &[Sweep] {
        &self.sweeps
    }
    pub fn links(&self) -> &[Links] {
        &self.links
    }
    pub fn evidence(&self) -> &[Evidence] {
        &self.evidence
    }
    pub fn intervals(&self) -> &[Interval] {
        &self.intervals
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error("unmeasured health layout")]
    Unsupported,
    #[error("missing health wire routes")]
    MissingWire,
    #[error("inconsistent health observations or counters")]
    Incomplete,
    #[error("health receiver is absent or has a conflicting channel")]
    Actor,
}

#[derive(Default)]
pub struct Builder {
    branch: Option<String>,
    spawn: u32,
    actors: Actors,
    fields: u64,
    packet: Option<u32>,
    history: History,
    error: Option<Error>,
}

history!(Routes::only(Builder::WIRE_ROUTES));

impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = health::ROUTES;

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            if let Some(branch) = projection::enter(&mut self.branch, event, Error::Incomplete)? {
                self.spawn =
                    spawn_slot(vrf_decode::measured_version(branch).ok_or(Error::Unsupported)?);
                self.history.coverage.wire.routes = Routes::only(Self::WIRE_ROUTES);
            }
            if let ReplayEvent::Records(rows) = event {
                self.accept(rows)?;
            }
            Ok(())
        })
    }

    fn accept(&mut self, rows: &ReplayRecords<'_>) -> Result<(), Error> {
        if !Self::WIRE_ROUTES
            .iter()
            .all(|&r| rows.wire_routes.contains(r))
        {
            return Err(Error::MissingWire);
        }
        let observations = rows.wire_values.ok_or(Error::MissingWire)?;
        let packet = rows
            .fields
            .first()
            .map(|f| f.packet_id)
            .or_else(|| rows.actors.first().map(|a| a.packet_id));
        if let Some(id) = packet {
            if self.packet.replace(id).is_some_and(|last| last >= id)
                || rows.actors.iter().any(|a| a.packet_id != id)
            {
                return Err(Error::Incomplete);
            }
        }
        if !rows.actors.is_empty() {
            self.actors.observe_all(rows.actors);
        }
        let next = self
            .fields
            .checked_add(rows.fields.len() as u64)
            .ok_or(Error::Incomplete)?;
        let mut end = 0;
        for obs in observations {
            if !Self::WIRE_ROUTES.contains(&obs.route) {
                continue;
            }
            if obs.fields.start < end {
                return Err(Error::Incomplete);
            }
            self.call(obs, obs.source(rows.fields).ok_or(Error::Incomplete)?)?;
            end = obs.fields.end;
        }
        for (i, field) in rows.fields.iter().enumerate() {
            if self.packet != Some(field.packet_id) {
                return Err(Error::Incomplete);
            }
            if let Some(write) = self.supporting(
                field,
                rows.schema,
                self.fields + i as u64,
                EvidenceKind::relevant,
            ) {
                self.history.evidence.push(write);
            }
        }
        self.fields = next;
        Ok(())
    }

    fn call(&mut self, obs: &wire::Observation, rows: &[FieldRecord]) -> Result<(), Error> {
        let first = rows.first().ok_or(Error::Incomplete)?;
        let placed = first.actor_net_guid & 1 != 0;
        if !placed && obs.value.is_ok() && self.actors.class_at(first).is_none() {
            return Err(Error::Actor);
        }
        let result = match &obs.value {
            Ok(Value::Health(data)) if route(&data.update) == Some(obs.route) => Ok(data.clone()),
            Err(error) => Err(error.clone()),
            _ => return Err(Error::Incomplete),
        };
        let stats = &mut self.history.coverage;
        stats.wire.get_mut(obs.route).observe(rows, &obs.value);
        stats.call_rows += rows.len() as u64;
        stats.rejected_calls += u64::from(result.is_err());
        stats.placed_heals += u64::from(placed && obs.route == Route::Heal && result.is_ok());
        let start = self.fields + obs.fields.start as u64;
        self.history.calls.push(Call {
            source: RecordProvenance::of(first),
            result,
            route: obs.route,
            fields: start..start + rows.len() as u64,
            balances: 0..0,
            amount_residual: None,
        });
        Ok(())
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        self.finish_with_actors(replay).map(|(history, _)| history)
    }

    pub(crate) fn actors(&self) -> &Actors {
        &self.actors
    }

    pub(crate) fn finish_with_actors(
        mut self,
        replay: &ReplaySummary,
    ) -> Result<(History, Actors), Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        let wire = replay.wire_counts.as_ref().ok_or(Error::MissingWire)?;
        if self.branch.as_deref() != Some(projection::branch(replay))
            || self.fields != replay.field_rows
            || self.actors.rows != replay.actor_rows
            || self.packet.is_some_and(|p| p >= replay.packets)
            || (!self.history.calls.is_empty() && !projection::ordered_registry(&replay.net_guids))
            || Self::WIRE_ROUTES.iter().any(|&r| {
                !wire.routes.contains(r) || wire.get(r) != self.history.coverage.wire.get(r)
            })
        {
            return Err(Error::Incomplete);
        }
        if self.history.calls.iter().any(|c| {
            c.result.is_ok()
                && c.source.actor_net_guid & 1 == 0
                && !self.actors.consistent(c.source)
        }) {
            return Err(Error::Actor);
        }
        self.history.compare(&replay.net_guids);
        self.history.link(&self.actors);
        self.history.compare_intervals();
        Ok((self.history, self.actors))
    }
}

fn route(update: &Update) -> Option<Route> {
    Some(match update {
        Update::Damage(d) if d.point.is_some() => Route::DamagePoint,
        Update::Damage(_) => Route::DamageBase,
        Update::Heal(_) => Route::Heal,
        Update::OverhealDecay(_) => Route::OverhealDecay,
        Update::SectionLifeChange(_) => Route::SectionLifeChange,
        _ => return None,
    })
}
