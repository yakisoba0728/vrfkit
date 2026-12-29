//! One ordered index of checked bindings, with independent cursors per family.
use crate::ReplayRecords;
use crate::gameplay::{
    RecordProvenance, Subject,
    abilities::lineage,
    actors::Actors,
    counters::{self, Position, Stream},
    health::{Body, Controller, Evidence, EvidenceKind, Prior},
    identity::{checked_unique, spawn_slot},
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(in crate::gameplay) struct Context {
    pub stream: Stream,
    pub bindings: Vec<Evidence>,
    pub(super) accounts: Vec<(Position, Option<Subject>)>,
    states: BTreeSet<u32>,
    spawn: u32,
}

impl Context {
    pub fn start(&mut self, branch: &str) -> Option<()> {
        self.spawn = spawn_slot(vrf_decode::measured_version(branch)?);
        self.stream.branch = Some(branch.to_owned());
        Some(())
    }

    pub fn record(&mut self, batch: ReplayRecords<'_>) -> Option<u64> {
        self.record_at(batch, 0)
    }

    /// Keep the actor and field offsets of the complete checkpoint export
    /// while starting a new order and identity check for each snapshot.
    pub(super) fn record_at(&mut self, batch: ReplayRecords<'_>, base: u64) -> Option<u64> {
        let first = self.stream.record(batch)?.checked_add(base)?;
        first.checked_add(batch.fields.len() as u64)?;
        let actors = &self.stream.actors;
        for (offset, row) in batch.fields.iter().enumerate() {
            let ordinal = first + offset as u64;
            if row.object_net_guid.is_some() {
                continue;
            }
            if (row.handle == 20 || row.field_name.as_deref() == Some("UniqueId"))
                && counters::player(&row.group_path)
            {
                let id = (counters::declared(batch.schema, row, 20, "UniqueId", 1496955607)
                    && actors.class_at(row) == Some(row.group_path.as_ref()))
                .then(|| checked_unique(row).map(Subject::from))
                .flatten();
                self.accounts.push((Position::new(row, ordinal), id));
            }
            if let Some(write) = Evidence::capture(
                actors,
                self.spawn,
                row,
                batch.schema,
                ordinal,
                |kind, class| match kind {
                    EvidenceKind::Owner | EvidenceKind::Instigator => true,
                    EvidenceKind::PlayerState => {
                        kind.relevant(class) || lineage::original(class).is_some()
                    }
                    EvidenceKind::SpawnedCharacter => counters::player(class),
                    EvidenceKind::TransformTime => false,
                },
            ) {
                if write.kind == EvidenceKind::Owner
                    && actors
                        .get(row.actor_net_guid)
                        .is_some_and(|a| counters::player(&a.class))
                {
                    self.states.insert(row.actor_net_guid);
                }
                self.bindings.push(write);
            }
        }
        Some(first)
    }

    pub fn actors(&self) -> &Actors {
        &self.stream.actors
    }

    pub fn cursor(&self) -> Cursor<'_> {
        Cursor {
            context: self,
            prior: Prior::new(self.actors()),
            bindings: 0,
            accounts: 0,
            cut: 0,
            subjects: BTreeMap::new(),
        }
    }
}

/// Access the state strictly *before* a physical row. Callers use a new
/// cursor for each independent, physically ordered set of observations.
pub(in crate::gameplay) struct Cursor<'a> {
    context: &'a Context,
    pub prior: Prior<'a>,
    bindings: usize,
    accounts: usize,
    cut: u64,
    subjects: BTreeMap<u32, (Position, Option<&'a Subject>)>,
}

impl Cursor<'_> {
    pub fn before(&mut self, ordinal: u64) {
        debug_assert!(self.cut <= ordinal);
        self.cut = ordinal;
        while let Some(write) = self
            .context
            .bindings
            .get(self.bindings)
            .filter(|w| w.row_ordinal < ordinal)
        {
            self.prior.insert(write);
            self.bindings += 1;
        }
        while let Some((at, id)) = self
            .context
            .accounts
            .get(self.accounts)
            .filter(|(p, _)| p.field_row_ordinal < ordinal)
        {
            self.subjects
                .insert(at.source.actor_net_guid, (*at, id.as_ref()));
            self.accounts += 1;
        }
    }

    pub fn source(&self, pawn: u32, at: RecordProvenance) -> lineage::Source {
        lineage::Source::resolve(self.context.actors(), &self.prior, pawn, at)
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
        let body = self.body(state, at)?;
        let (id, _) = self.prior.reference(state, EvidenceKind::Owner, at)?;
        self.prior.controller(id, body, at)
    }

    pub fn player(&self, subject: &Subject, at: RecordProvenance) -> Option<u32> {
        let mut candidates = self.subjects.iter().filter_map(|(&state, &(id, value))| {
            (value == Some(subject)
                && id.source.time_ms <= at.time_ms
                && id.source.packet_id <= at.packet_id
                && self.context.actors().get(state)?.active(at))
            .then_some(state)
        });
        let player = candidates.next()?;
        candidates.next().is_none().then_some(player)
    }

    // Resolve a reporting actor through a *unique* common earlier Owner.
    pub fn reporter(&self, actor: u32, at: RecordProvenance) -> Option<u32> {
        let (controller, _) = self.prior.reference(actor, EvidenceKind::Owner, at)?;
        if controller == 0 || controller == actor || !self.context.actors().get(actor)?.active(at) {
            return None;
        }
        let mut candidates = self.context.states.iter().copied().filter(|&id| {
            id != actor
                && id != controller
                && self.context.actors().get(id).is_some_and(|a| a.active(at))
                && self
                    .prior
                    .reference(id, EvidenceKind::Owner, at)
                    .is_some_and(|(owner, _)| owner == controller)
        });
        let state = candidates.next()?;
        candidates.next().is_none().then_some(state)
    }
}
