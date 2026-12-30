#![forbid(unsafe_code)]

//! Replay-local evidence shared by opt-in projections. Each query cursor
//! advances independently through the same immutable row log.
use crate::{
    RecordProvenance, Subject,
    actors::Actors,
    counters::{self, Position, Stream},
    health::{Body, Controller, Evidence, EvidenceKind, Prior},
    identity::{checked_unique, spawn_slot},
    ownership::{self, Source},
};
use std::collections::{BTreeMap, BTreeSet};
use vrf_engine::ReplayRecords;

#[derive(Default)]
pub(crate) struct Context {
    pub stream: Stream,
    pub bindings: Vec<Evidence>,
    pub accounts: Vec<(Position, Option<Subject>)>,
    states: BTreeSet<u32>,
    spawn: u32,
}

fn include(role: EvidenceKind, path: &str) -> bool {
    match role {
        EvidenceKind::Owner | EvidenceKind::Instigator => true,
        EvidenceKind::PlayerState => role.relevant(path) || ownership::original(path).is_some(),
        EvidenceKind::SpawnedCharacter => counters::player(path),
        EvidenceKind::TransformTime => false,
    }
}

impl Context {
    pub fn start(&mut self, branch: &str) -> Option<()> {
        self.spawn = spawn_slot(vrf_decode::measured_version(branch)?);
        self.stream.branch = Some(branch.to_owned());
        Some(())
    }
    pub fn actors(&self) -> &Actors {
        &self.stream.actors
    }
    pub fn record(&mut self, batch: ReplayRecords<'_>) -> Option<u64> {
        self.record_at(batch, 0)
    }
    pub fn record_at(&mut self, batch: ReplayRecords<'_>, base: u64) -> Option<u64> {
        let start = base.checked_add(self.stream.record(batch)?)?;
        start.checked_add(batch.fields.len() as u64)?;
        let actors = &self.stream.actors;
        for (i, row) in batch.fields.iter().enumerate() {
            if row.object_net_guid.is_some() {
                continue;
            }
            let ordinal = start + i as u64;
            if (row.handle == 20 || row.field_name.as_deref() == Some("UniqueId"))
                && counters::player(&row.group_path)
            {
                let id = if counters::declared(batch.schema, row, 20, "UniqueId", 1_496_955_607)
                    && actors.class_at(row) == Some(&row.group_path)
                {
                    checked_unique(row).map(Subject::from)
                } else {
                    None
                };
                self.accounts.push((Position::new(row, ordinal), id));
            }
            if let Some(e) =
                Evidence::capture(actors, self.spawn, row, batch.schema, ordinal, include)
            {
                let actor = row.actor_net_guid;
                if e.kind == EvidenceKind::Owner
                    && actors
                        .get(actor)
                        .is_some_and(|a| counters::player(&a.class))
                {
                    self.states.insert(actor);
                }
                self.bindings.push(e);
            }
        }
        Some(start)
    }
    pub fn cursor(&self) -> Cursor<'_> {
        Cursor {
            context: self,
            prior: Prior::new(self.actors()),
            bindings: &self.bindings,
            accounts: &self.accounts,
            subjects: BTreeMap::new(),
            limit: 0,
        }
    }
}

pub(crate) struct Cursor<'a> {
    context: &'a Context,
    pub prior: Prior<'a>,
    bindings: &'a [Evidence],
    accounts: &'a [(Position, Option<Subject>)],
    subjects: BTreeMap<u32, (Position, Option<&'a Subject>)>,
    limit: u64,
}

use crate::projection::one as only;
impl Cursor<'_> {
    pub fn before(&mut self, ordinal: u64) {
        debug_assert!(self.limit <= ordinal);
        self.limit = ordinal;
        while let Some((e, tail)) = self.bindings.split_first() {
            if e.row_ordinal >= ordinal {
                break;
            }
            self.prior.insert(e);
            self.bindings = tail;
        }
        while let Some(((point, subject), tail)) = self.accounts.split_first() {
            if point.field_row_ordinal >= ordinal {
                break;
            }
            self.subjects
                .insert(point.source.actor_net_guid, (*point, subject.as_ref()));
            self.accounts = tail;
        }
    }
    pub fn source(&self, pawn: u32, at: RecordProvenance) -> Source {
        Source::resolve(self.context.actors(), &self.prior, pawn, at)
    }
    pub fn body(&self, state: u32, at: RecordProvenance) -> Option<Body> {
        let (pawn, _) = self
            .prior
            .reference(state, EvidenceKind::SpawnedCharacter, at)?;
        self.prior
            .body(pawn, at)
            .filter(|b| b.player_state_net_guid == state)
    }
    pub fn controller(&self, state: u32, at: RecordProvenance) -> Option<Controller> {
        let (owner, _) = self.prior.reference(state, EvidenceKind::Owner, at)?;
        self.prior.controller(owner, self.body(state, at)?, at)
    }
    pub fn player(&self, id: &Subject, at: RecordProvenance) -> Option<u32> {
        only(self.subjects.iter().filter_map(|(&state, (p, value))| {
            (*value == Some(id)
                && p.source.time_ms <= at.time_ms
                && p.source.packet_id <= at.packet_id
                && self.context.actors().get(state)?.active(at))
            .then_some(state)
        }))
    }
    pub fn reporter(&self, actor: u32, at: RecordProvenance) -> Option<u32> {
        let (owner, _) = self.prior.reference(actor, EvidenceKind::Owner, at)?;
        if owner == 0 || owner == actor || !self.context.actors().get(actor)?.active(at) {
            return None;
        }
        only(self.context.states.iter().copied().filter(|&id| {
            id != owner
                && id != actor
                && self.context.actors().get(id).is_some_and(|a| a.active(at))
                && self
                    .prior
                    .reference(id, EvidenceKind::Owner, at)
                    .is_some_and(|(v, _)| v == owner)
        }))
    }
}
