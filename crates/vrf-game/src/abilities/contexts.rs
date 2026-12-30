#![forbid(unsafe_code)]

//! Compare effect-causing actors to the locations written by casts.
//! Direct and controlled reporters are independent comparisons. Each
//! exposes both the retained positions and the complete edit history.
mod index;
mod link;
pub(super) use index::{point, quantize};

use super::{Possession, Slot};
use crate::{RecordProvenance, effects, health, ownership, projection::one};
use std::{collections::BTreeMap, sync::Arc};
use vrf_decode::{Route, Routes, Value, wire::EffectContext};
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub struct Key {
    pub source_net_guid: u32,
    pub causer_net_guid: u32,
    pub associated_net_guid: u32,
    pub extra_word: Option<u32>,
}
impl Key {
    fn parse(value: EffectContext) -> Option<Self> {
        let a = value.source_net_guid?;
        let b = value.causer_net_guid?;
        let c = value.associated_net_guid?;
        if a == b || b == c || c == a || [a, b, c].iter().any(|&n| n == 0 || n % 2 != 0) {
            return None;
        }
        Some(Self {
            source_net_guid: a,
            causer_net_guid: b,
            associated_net_guid: c,
            extra_word: value.extra_word,
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub row_ordinal: u64,
    pub source: RecordProvenance,
    pub replication_id: i32,
    pub definition_net_guid: u32,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Opening {
    pub actor_row_ordinal: u64,
    pub time_ms: u32,
    pub packet_id: u32,
    pub position: [Option<f32>; 3],
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Final,
    All,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observation {
    pub frame: usize,
    pub row_ordinal: u64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Candidate {
    pub cast: usize,
    pub location: usize,
    pub first_cast_ms: u32,
    pub retained: bool,
    pub observations: Vec<Observation>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Link {
    pub cast: usize,
    pub owner_row_ordinal: u64,
    pub inventory: Slot,
    pub active_by_packet: bool,
    pub cast_preceding: bool,
    pub location_preceding: bool,
}
impl Link {
    pub fn observed_before(&self) -> bool {
        self.active_by_packet && self.cast_preceding && self.location_preceding
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reason {
    UnresolvedActor,
    OutsideActorInterval,
    UnmatchedLocation,
    MultipleCasts,
    RoundDisagreement,
    OwnerUnverified,
    InventoryUnverified,
    PossessionDisagreement,
}
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Controlled {
    pub body: health::Body,
    pub possession: Possession,
    pub owner_row_ordinal: u64,
    pub inventory: Slot,
    pub source: Comparison,
    pub form: Comparison,
}
#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub struct Group {
    pub key: Key,
    pub changes: Vec<Change>,
    pub opening: Option<Opening>,
    pub direct: Comparison,
    controlled: Option<Box<Controlled>>,
}
impl Group {
    pub fn controlled_owner(&self) -> Option<&Controlled> {
        self.controlled.as_deref()
    }
}
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Comparison {
    pub reporter_net_guid: u32,
    opened_ms: Option<u32>,
    positions: Arc<[Candidate]>,
    final_positions: Result<Link, Reason>,
    all_positions: Result<Link, Reason>,
}
impl Comparison {
    pub fn candidates(&self, view: View) -> impl Iterator<Item = &Candidate> {
        index::select(&self.positions, self.opened_ms, view)
    }
    pub fn unique_active_position(&self, view: View) -> Option<(Link, &Candidate)> {
        let link = self.result(view).ok().filter(|v| v.active_by_packet)?;
        Some((link, one(self.candidates(view))?))
    }
    pub fn result(&self, view: View) -> Result<Link, Reason> {
        match view {
            View::Final => self.final_positions,
            View::All => self.all_positions,
        }
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Counts {
    pub unique_position: u64,
    pub repeated_position: u64,
    pub previously_observed: u64,
    pub reported_by_source: u64,
    pub reported_by_form: u64,
    pub reported_by_both: u64,
}
impl Counts {
    fn count(&mut self, group: &Group, view: View) {
        if let Ok(link) = group.direct.result(view) {
            if group.direct.candidates(view).nth(1).is_some() {
                self.repeated_position += 1
            } else {
                self.unique_position += 1
            }
            self.previously_observed += u64::from(link.observed_before());
        }
        if let Some(controlled) = group.controlled_owner() {
            let source = controlled.source.result(view).is_ok();
            let form = controlled.form.result(view).is_ok();
            self.reported_by_source += u64::from(source);
            self.reported_by_form += u64::from(form);
            self.reported_by_both += u64::from(source && form);
        }
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Coverage {
    pub excluded_changes: u64,
    pub candidate_changes: u64,
    pub controlled_owners: u64,
    pub final_positions: Counts,
    pub all_positions: Counts,
}
#[derive(Debug, PartialEq)]
pub struct History {
    pub coverage: Coverage,
    abilities: super::History,
    effects: effects::History,
    groups: Vec<Group>,
}
impl History {
    pub fn groups(&self) -> &[Group] {
        &self.groups
    }
    pub fn abilities(&self) -> &super::History {
        &self.abilities
    }
    pub fn effects(&self) -> &effects::History {
        &self.effects
    }
    pub fn unresolved(&self, view: View, reason: Reason) -> usize {
        self.groups
            .iter()
            .filter(|g| g.direct.result(view) == Err(reason))
            .count()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Abilities(#[from] super::Error),
    #[error(transparent)]
    Effects(#[from] effects::Error),
    #[error("incomplete effect context evidence")]
    Incomplete,
}
#[derive(Default)]
pub struct Builder {
    abilities: super::Builder,
    effects: effects::Builder,
    spawns: BTreeMap<u32, [Option<f32>; 3]>,
    owners: Vec<health::Evidence>,
    by_key: BTreeMap<Key, usize>,
    groups: Vec<(Key, Vec<Change>)>,
    coverage: Coverage,
    error: Option<Error>,
}
history!(Routes::only(Builder::WIRE_ROUTES));
impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = &[
        Route::DamageBase,
        Route::DamagePoint,
        Route::Heal,
        Route::OverhealDecay,
        Route::SectionLifeChange,
        Route::MultiContents,
        Route::GameplayEffects,
    ];
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            let start = self.abilities.fields;
            self.abilities.observe(event)?;
            self.effects.observe(event)?;
            if let ReplayEvent::Records(records) = event {
                self.capture(*records, start)?;
            }
            Ok(())
        })
    }
    fn capture(&mut self, batch: ReplayRecords<'_>, start: u64) -> Result<(), Error> {
        for row in batch.actors {
            let id = row.actor_net_guid;
            if row.event == "open" && id != 0 && id % 2 == 0 {
                self.spawns
                    .entry(id)
                    .or_insert([row.spawn_x, row.spawn_y, row.spawn_z]);
            }
        }
        for (i, row) in batch.fields.iter().enumerate() {
            let evidence = self.abilities.health.supporting(
                row,
                batch.schema,
                start + i as u64,
                |kind, class| match kind {
                    health::EvidenceKind::Owner => true,
                    health::EvidenceKind::Instigator => ownership::alternate(class).is_some(),
                    _ => false,
                },
            );
            self.owners.extend(evidence);
        }
        for value in batch
            .wire_values
            .ok_or(Error::Incomplete)?
            .iter()
            .filter(|v| v.route == Route::GameplayEffects)
        {
            let Ok(Value::GameplayEffects { delta, .. }) = &value.value else {
                return Err(Error::Incomplete);
            };
            let row = value.fields.start;
            let source = RecordProvenance::of(batch.fields.get(row).ok_or(Error::Incomplete)?);
            for change in &delta.changed_items {
                let Some(key) = Key::parse(change.context) else {
                    self.coverage.excluded_changes += 1;
                    continue;
                };
                self.coverage.candidate_changes += 1;
                let bucket = self.by_key.entry(key).or_insert_with(|| {
                    let id = self.groups.len();
                    self.groups.push((key, Vec::new()));
                    id
                });
                self.groups[*bucket].1.push(Change {
                    source,
                    row_ordinal: start + row as u64,
                    replication_id: change.replication_id,
                    definition_net_guid: change.definition_net_guid,
                });
            }
        }
        Ok(())
    }
    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let (abilities, actors, loadout) = self.abilities.finish_with_evidence(replay)?;
        let effects = self.effects.finish(replay)?;
        let mut coverage = self.coverage;
        if coverage.excluded_changes + coverage.candidate_changes != effects.coverage.changed_items
        {
            return Err(Error::Incomplete);
        }
        let mut index = link::Index::new(&abilities, &actors, &loadout, &self.owners);
        let mut groups = Vec::with_capacity(self.groups.len());
        for (key, changes) in self.groups {
            let group = index.resolve(key, changes, self.spawns.get(&key.causer_net_guid).copied());
            coverage.controlled_owners += u64::from(group.controlled.is_some());
            coverage.final_positions.count(&group, View::Final);
            coverage.all_positions.count(&group, View::All);
            groups.push(group);
        }
        Ok(History {
            coverage,
            abilities,
            effects,
            groups,
        })
    }
}
