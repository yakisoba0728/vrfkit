//! Main-stream damage and restoration histories.
//!
//! Retain transmitted amounts, signed section deltas and results separately.
//! A balance comparison tests two signs against earlier observations. It
//! never substitutes a reconstructed value. Player links require reciprocal
//! writes, and a clock or ability link needs its own evidence.
//!
//! ```no_run
//! use vrfkit::gameplay::health::{self, TOLERANCE};
//! let (history, summary) = health::read_path("match.vrf")?;
//! for balance in history.balances() {
//!     if balance.residual.is_some_and(|r| r.abs() > TOLERANCE) {
//!         let call = &history.calls()[balance.call];
//!         println!("inspect {:?} at row {}", call.route, call.fields.start);
//!     }
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod balances;
mod clocks;
mod sources;
#[cfg(test)]
mod tests;

pub use balances::{Balance, Sweep};
pub use clocks::{Clock, ClockBasis, Interval, Reading};
pub(super) use sources::Prior;
pub use sources::{
    AssistSource, Body, Controller, Evidence, EvidenceKind, EvidenceValue, Links, Origin, Step,
};

use super::{RecordProvenance, actors::Actors, identity::spawn_slot};
pub use crate::wire::health::{Change, Update};
use crate::wire::{self, Route, Routes, Value, health};
use crate::{ReadError, ReadOptions, ReplayEvent, ReplayReader, ReplayRecords, ReplaySummary};
use std::ops::Range;

/// Absolute tolerance used only when counting differences. Residuals
/// retain their values on both sides of the threshold.
pub const TOLERANCE: f64 = 0.00002;

/// One original broadcast, in physical field order. All index ranges
/// in this module are zero-based and half-open.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Call {
    /// The original field rows, including expanded children.
    pub fields: Range<u64>,
    pub source: RecordProvenance,
    pub route: Route,
    /// Failed calls remain in order and interrupt previous section evidence.
    pub result: Result<health::Call, wire::Error>,
    /// Indices in [`History::balances`], one per transmitted section.
    pub balances: Range<usize>,
    /// Taken damage plus signed deltas, or heal/decay amount minus delta.
    /// Absent on section-only broadcasts, omitted arrays and refusals.
    pub amount_residual: Option<f64>,
}

impl Call {
    pub(super) fn update(&self) -> Option<&Update> {
        self.result.as_ref().ok().map(|call| &call.update)
    }

    /// Observed sections in array order. Check [`Self::result`] to
    /// distinguish an omitted list from a refusal.
    #[must_use]
    pub fn changes(&self) -> &[Change] {
        match self.update() {
            Some(Update::Damage(d)) => d.life_changes.as_deref().unwrap_or_default(),
            Some(Update::Heal(h)) => std::slice::from_ref(&h.change),
            Some(Update::OverhealDecay(d)) => std::slice::from_ref(&d.change),
            Some(Update::SectionLifeChange(s)) => &s.changes,
            None => &[],
        }
    }

    /// The victim's respawn number on damage or the section broadcast's own.
    #[must_use]
    pub fn respawn_number(&self) -> Option<i32> {
        match self.update() {
            Some(Update::Damage(d)) => Some(d.victim_respawn_number),
            Some(Update::SectionLifeChange(s)) => Some(s.respawn_number),
            _ => None,
        }
    }

    #[must_use]
    pub fn event_index(&self) -> Option<i32> {
        match self.update() {
            Some(Update::Damage(d)) => Some(d.life_change_event_index),
            Some(Update::SectionLifeChange(s)) => Some(s.life_change_event_index),
            _ => None,
        }
    }

    fn residual(&self) -> Option<f64> {
        let delta = self
            .changes()
            .iter()
            .fold(0., |s, c| s + f64::from(c.delta_life));
        match self.update()? {
            Update::Damage(d) if d.life_changes.is_some() => {
                Some(f64::from(d.damage_taken) + delta)
            }
            Update::Heal(h) => Some(f64::from(h.heal_taken) - delta),
            Update::OverhealDecay(d) => Some(f64::from(d.decay_applied) - delta),
            _ => None,
        }
    }

    fn before(&self, next: &Self) -> bool {
        self.fields.end <= next.fields.start
            && self.source.packet_id <= next.source.packet_id
            && self.source.time_ms <= next.source.time_ms
            && self.source.channel_index == next.source.channel_index
    }
}

/// Independent main-stream counts. A failed evidence write can leave
/// a later link unresolved even when the broadcast itself decoded.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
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

/// Complete observations, with comparisons indexed into the same history.
#[derive(Debug, Default, PartialEq)]
pub struct History {
    pub coverage: Coverage,
    calls: Vec<Call>,
    balances: Vec<Balance>,
    sweeps: Vec<Sweep>,
    evidence: Vec<Evidence>,
    links: Vec<Links>,
    intervals: Vec<Interval>,
    assists: Vec<AssistSource>,
}

impl History {
    /// Every candidate including refusals. A zero-size list means no
    /// calls were observed by the selected routes.
    #[must_use]
    pub fn calls(&self) -> &[Call] {
        &self.calls
    }

    /// One set of supporting references per transmitted assist. Each
    /// record indexes its damage call and the entry within the list.
    #[must_use]
    pub fn assists(&self) -> &[AssistSource] {
        &self.assists
    }

    /// Every section update, including null and repeated references.
    #[must_use]
    pub fn balances(&self) -> &[Balance] {
        &self.balances
    }

    /// Multi-call broadcasts ordered by the first contributing row.
    #[must_use]
    pub fn sweeps(&self) -> &[Sweep] {
        &self.sweeps
    }

    /// Supporting main-stream writes. Clock rows are retained only
    /// for an actor and replay millisecond with a relevant call.
    #[must_use]
    pub fn evidence(&self) -> &[Evidence] {
        &self.evidence
    }

    /// One record per decoded heal, decay or section call.
    #[must_use]
    pub fn links(&self) -> &[Links] {
        &self.links
    }

    /// Comparisons with an adjacent leading write from the same source.
    #[must_use]
    pub fn intervals(&self) -> &[Interval] {
        &self.intervals
    }
}

/// A failed read or inconsistent callbacks invalidate the whole history.
/// Individual wire refusals and missing links stay in a successful result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("health call layout not measured on this branch")]
    Unsupported,
    #[error("health wire routes were not all selected")]
    MissingWire,
    #[error("missing or inconsistent health callback evidence")]
    Incomplete,
    #[error("conflicting actor or channel for a health call")]
    Actor,
}

/// Observe all unmodified callbacks from one read. Checkpoint populations
/// never contribute calls, actors or supporting writes to this history.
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

impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = health::ROUTES;

    /// Include metadata, every main batch and any intervening events.
    ///
    /// # Errors
    ///
    /// A callback failure poisons subsequent observations and completion.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let result = self.add(event);
        self.error = result.err();
        result
    }

    fn add(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        match (&self.branch, event) {
            (None, ReplayEvent::Metadata(m)) => {
                let branch = &m.header.replay_version.branch;
                self.spawn = spawn_slot(health::measured(branch).ok_or(Error::Unsupported)?);
                self.branch = Some(branch.clone());
                self.history.coverage.wire.routes = Routes::only(Self::WIRE_ROUTES);
                Ok(())
            }
            (Some(_), ReplayEvent::Records(batch)) => self.records(*batch),
            (Some(_), ReplayEvent::ContainerEvent(_) | ReplayEvent::Checkpoint(_)) => Ok(()),
            _ => Err(Error::Incomplete),
        }
    }

    fn records(&mut self, batch: ReplayRecords<'_>) -> Result<(), Error> {
        if !Self::WIRE_ROUTES
            .iter()
            .all(|r| batch.wire_routes.contains(*r))
        {
            return Err(Error::MissingWire);
        }
        let observations = batch.wire_values.ok_or(Error::MissingWire)?;
        if let Some(packet) = batch
            .fields
            .first()
            .map(|r| r.packet_id)
            .or_else(|| batch.actors.first().map(|r| r.packet_id))
        {
            if self.packet.is_some_and(|p| p >= packet)
                || batch.actors.iter().any(|r| r.packet_id != packet)
            {
                return Err(Error::Incomplete);
            }
            self.packet = Some(packet);
        }
        for actor in batch.actors {
            self.actors.observe(actor, |_| true);
        }
        let next = self
            .fields
            .checked_add(batch.fields.len() as u64)
            .ok_or(Error::Incomplete)?;
        let mut end = 0;
        for obs in observations
            .iter()
            .filter(|v| Self::WIRE_ROUTES.contains(&v.route))
        {
            let rows = batch
                .fields
                .get(obs.fields.clone())
                .filter(|r| !r.is_empty() && obs.fields.start >= end)
                .ok_or(Error::Incomplete)?;
            end = obs.fields.end;
            let first = &rows[0];
            let actor = first.actor_net_guid;
            if obs.value.is_ok() && actor & 1 == 0 && self.actors.class_at(first).is_none() {
                return Err(Error::Actor);
            }
            let result = match &obs.value {
                Ok(Value::Health(call)) if route(&call.update) == obs.route => Ok(call.clone()),
                Err(e) => Err(e.clone()),
                _ => return Err(Error::Incomplete),
            };
            let stats = &mut self.history.coverage;
            stats.wire.get_mut(obs.route).observe(rows, &obs.value);
            stats.call_rows += rows.len() as u64;
            stats.rejected_calls += u64::from(result.is_err());
            stats.placed_heals +=
                u64::from(result.is_ok() && obs.route == Route::Heal && actor & 1 != 0);
            self.history.calls.push(Call {
                fields: self.fields + obs.fields.start as u64..self.fields + end as u64,
                source: RecordProvenance::of(first),
                route: obs.route,
                result,
                balances: 0..0,
                amount_residual: None,
            });
        }
        self.collect_evidence(batch)?;
        self.fields = next;
        Ok(())
    }

    /// Complete with this read's successful main summary. Totals detect
    /// missing batches. They cannot authenticate a file.
    ///
    /// # Errors
    ///
    /// Returns the first callback error or inconsistent final evidence.
    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        self.finish_with_actors(replay).map(|(history, _)| history)
    }

    pub(super) fn actors(&self) -> &Actors {
        &self.actors
    }

    pub(super) fn finish_with_actors(
        mut self,
        replay: &ReplaySummary,
    ) -> Result<(History, Actors), Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let counts = replay.wire_counts.as_ref().ok_or(Error::MissingWire)?;
        if self.branch.as_ref() != Some(&replay.metadata.header.replay_version.branch)
            || self.fields != replay.field_rows
            || self.actors.rows != replay.actor_rows
            || self.packet.is_some_and(|p| p >= replay.packets)
            || Self::WIRE_ROUTES.iter().any(|&r| {
                !counts.routes.contains(r) || counts.get(r) != self.history.coverage.wire.get(r)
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

fn route(update: &Update) -> Route {
    match update {
        Update::Damage(d) if d.point.is_some() => Route::DamagePoint,
        Update::Damage(_) => Route::DamageBase,
        Update::Heal(_) => Route::Heal,
        Update::OverhealDecay(_) => Route::OverhealDecay,
        Update::SectionLifeChange(_) => Route::SectionLifeChange,
    }
}

/// Read a main-stream history. Keep the summary for transport diagnostics.
///
/// # Errors
///
/// Distinguishes reader errors from [`Builder`] errors.
pub fn read_path(
    path: impl AsRef<std::path::Path>,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    let mut builder = Builder::default();
    let replay = ReplayReader.read_path_with_options(
        path,
        ReadOptions::default()
            .with_movement_rows(false)
            .with_wire_routes(Builder::WIRE_ROUTES),
        |event| builder.observe(&event),
    )?;
    let history = builder.finish(&replay).map_err(ReadError::Consumer)?;
    Ok((history, replay))
}
