//! Reciprocal body claims, independent controller ownership and the
//! measured chains from a heal or decay causer back to its instigator.

use super::{
    Actors, Builder, Call, Clock, Error, History, RecordProvenance, Update, clocks::Tick, health,
};
use crate::gameplay::counters::player;
use crate::gameplay::identity::SPAWNED_CHARACTER_CHECKSUM;
use crate::{FieldRecord, PacketSchema, ReplayRecords};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

mod profiles;

/// A supporting property. Every reference remains a main-stream NetGUID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum EvidenceKind {
    PlayerState,
    SpawnedCharacter,
    Owner,
    Instigator,
    TransformTime,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum EvidenceValue {
    Reference(u32),
    TransformTime(f32),
}

/// One supporting field, in physical order. An invalid write shadows a
/// valid earlier value. An explicit null stays a valid zero reference.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Evidence {
    pub row_ordinal: u64,
    pub source: RecordProvenance,
    pub kind: EvidenceKind,
    pub value: Option<EvidenceValue>,
}

/// A damage assist in wire order. Actor ordinals count every unfiltered
/// actor event. Only an active PlayerState supplies a player opening.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AssistSource {
    /// Index in [`History::calls`].
    pub call: usize,
    pub element_index: u8,
    pub player_state_open_ordinal: Option<u64>,
    /// Class name for a static class, full actor class path for a live instance.
    pub equippable_path: Option<Arc<str>>,
    /// Only a live dynamic instance has an actor opening.
    pub equippable_open_ordinal: Option<u64>,
}

impl AssistSource {
    pub(super) fn resolve(
        actors: &Actors,
        at: RecordProvenance,
        call: usize,
        element_index: u8,
        a: &health::Assist,
    ) -> Self {
        let active = |id| actors.get(id).filter(|v| v.active(at));
        let state = active(a.values.player_state_net_guid).filter(|p| player(&p.class));
        let (equippable_path, equippable_open_ordinal) = match a.values.equippable {
            Some(health::Equippable::Instance(id)) => active(id)
                .map(|e| (Some(Arc::clone(&e.class)), Some(e.opened.ordinal)))
                .unwrap_or_default(),
            Some(health::Equippable::Class(_)) => (a.equippable_class.clone(), None),
            None => (None, None),
        };
        Self {
            call,
            element_index,
            player_state_open_ordinal: state.map(|s| s.opened.ordinal),
            equippable_path,
            equippable_open_ordinal,
        }
    }
}

/// The two reciprocal writes that identify a body in one population.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Body {
    pub character_net_guid: u32,
    pub player_state_net_guid: u32,
    pub player_state_row_ordinal: u64,
    pub spawned_row_ordinal: u64,
}

/// Both earlier Owner writes identify a controller distinct from the body and state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Controller {
    pub controller_net_guid: u32,
    pub body_owner_row_ordinal: u64,
    pub state_owner_row_ordinal: u64,
}

/// One object in a checked causer-to-character chain.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Step {
    pub actor_net_guid: u32,
    pub class_path: Arc<str>,
    pub owner_net_guid: u32,
    /// Ordinals in the actor table, independent of field ordinals.
    pub opened_actor_ordinal: u64,
    pub prior_close_actor_ordinal: Option<u64>,
    pub owner_row_ordinal: u64,
    pub instigator_row_ordinal: u64,
}

/// The exact sequence of Owner and Instigator writes leading to an ability.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Origin {
    pub character_net_guid: u32,
    pub ability_net_guid: u32,
    /// First the transmitted causer, last the ability.
    pub steps: Vec<Step>,
}

/// Independently supported links for a heal, decay or section broadcast.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Links {
    /// Index in [`History::calls`].
    pub call: usize,
    pub recipient: Option<Body>,
    pub sender: Option<Body>,
    pub controller: Option<Controller>,
    pub origin: Option<Origin>,
    pub clock: Clock,
}

impl EvidenceKind {
    fn identify(name: &str) -> Option<Self> {
        Some(match name {
            "PlayerState" => Self::PlayerState,
            "SpawnedCharacter" => Self::SpawnedCharacter,
            "Owner" => Self::Owner,
            "Instigator" => Self::Instigator,
            "ReplayLastTransformUpdateTimeStamp" => Self::TransformTime,
            _ => return None,
        })
    }

    fn slot(handle: u32, spawn: u32) -> Option<Self> {
        Some(match handle {
            11 => Self::Owner,
            13 => Self::Instigator,
            14 => Self::PlayerState,
            26 => Self::TransformTime,
            h if h == spawn => Self::SpawnedCharacter,
            _ => return None,
        })
    }

    pub(in crate::gameplay) fn relevant(self, class: &str) -> bool {
        match self {
            Self::PlayerState => class.ends_with("_PC_C"),
            Self::SpawnedCharacter => player(class),
            Self::TransformTime => class.ends_with("_PC_C") || profiles::UTILITY.contains(&class),
            Self::Owner => {
                player(class)
                    || profiles::ALL
                        .iter()
                        .any(|p| p.character == class || p.chain.contains(&class))
            }
            Self::Instigator => profiles::ALL.iter().any(|p| p.chain.contains(&class)),
        }
    }

    fn value(
        self,
        row: &FieldRecord,
        schema: PacketSchema<'_>,
        spawn: u32,
    ) -> Option<EvidenceValue> {
        let (h, checksum) = match self {
            Self::PlayerState => (14, 3964024390),
            Self::SpawnedCharacter => (spawn, SPAWNED_CHARACTER_CHECKSUM),
            Self::Owner => (11, 1022089157),
            Self::Instigator => (13, 220456479),
            Self::TransformTime => (26, 1381193882),
        };
        if row.object_net_guid.is_some()
            || row.handle != h
            || row.compatible_checksum != Some(checksum)
            || schema.field(&row.group_path, h) != Some((row.field_name.as_deref()?, checksum))
        {
            return None;
        }
        if self == Self::TransformTime {
            return health::field_float(row)
                .ok()
                .map(EvidenceValue::TransformTime);
        }
        let id = health::field_guid(row).ok()?;
        if matches!(self, Self::Owner | Self::Instigator) && id & 1 != 0 {
            return None;
        }
        Some(EvidenceValue::Reference(id))
    }
}

impl Builder {
    pub(super) fn collect_evidence(&mut self, batch: ReplayRecords<'_>) -> Result<(), Error> {
        for (i, row) in batch.fields.iter().enumerate() {
            if self.packet != Some(row.packet_id) {
                return Err(Error::Incomplete);
            }
            if let Some(e) = self.supporting(
                row,
                batch.schema,
                self.fields + i as u64,
                EvidenceKind::relevant,
            ) {
                self.history.evidence.push(e);
            }
        }
        Ok(())
    }

    pub(in crate::gameplay) fn supporting(
        &self,
        row: &FieldRecord,
        schema: PacketSchema<'_>,
        ordinal: u64,
        select: impl Fn(EvidenceKind, &str) -> bool,
    ) -> Option<Evidence> {
        Evidence::capture(&self.actors, self.spawn, row, schema, ordinal, select)
    }
}

impl Evidence {
    pub(in crate::gameplay) fn binding(
        actors: &Actors,
        spawn: u32,
        row: &FieldRecord,
        schema: PacketSchema<'_>,
        ordinal: u64,
    ) -> Option<Self> {
        Self::capture(actors, spawn, row, schema, ordinal, |kind, class| {
            matches!(
                kind,
                EvidenceKind::PlayerState | EvidenceKind::SpawnedCharacter
            ) && kind.relevant(class)
        })
    }

    pub(in crate::gameplay) fn capture(
        actors: &Actors,
        spawn: u32,
        row: &FieldRecord,
        schema: PacketSchema<'_>,
        ordinal: u64,
        select: impl Fn(EvidenceKind, &str) -> bool,
    ) -> Option<Self> {
        let named = row.field_name.as_deref().and_then(EvidenceKind::identify);
        let slot = if row.object_net_guid.is_none() {
            EvidenceKind::slot(row.handle, spawn)
        } else {
            None
        };
        if named.is_none() && slot.is_none() {
            return None;
        }
        let class = &actors.get(row.actor_net_guid)?.class;
        // A missing or replaced member name at a known actor slot
        // invalidates its last write. A subobject cannot claim that slot.
        let kind = slot
            .filter(|&k| *class == row.group_path && select(k, class))
            .or_else(|| named.filter(|&k| select(k, class)))?;
        let value = if Some(kind) == named && actors.class_at(row) == Some(row.group_path.as_ref())
        {
            kind.value(row, schema, spawn)
        } else {
            None
        };
        Some(Evidence {
            row_ordinal: ordinal,
            source: RecordProvenance::of(row),
            kind,
            value,
        })
    }
}

pub(in crate::gameplay) struct Prior<'a> {
    actors: &'a Actors,
    states: BTreeSet<u32>,
    writes: BTreeMap<(u32, EvidenceKind), &'a Evidence>,
}

impl<'a> Prior<'a> {
    pub(in crate::gameplay) fn new(actors: &'a Actors) -> Self {
        Self {
            actors,
            states: BTreeSet::new(),
            writes: BTreeMap::new(),
        }
    }

    pub(in crate::gameplay) fn insert(&mut self, e: &'a Evidence) {
        let actor = e.source.actor_net_guid;
        if e.kind == EvidenceKind::SpawnedCharacter {
            self.states.insert(actor);
        }
        if e.kind != EvidenceKind::TransformTime {
            self.writes.insert((actor, e.kind), e);
        }
    }

    // Only the latest physical write is eligible, even if its clock
    // regressed or the declaration or payload was malformed.
    pub(in crate::gameplay) fn reference(
        &self,
        id: u32,
        key: EvidenceKind,
        at: RecordProvenance,
    ) -> Option<(u32, u64)> {
        let e = self.writes.get(&(id, key))?;
        let EvidenceValue::Reference(value) = e.value? else {
            return None;
        };
        (e.source.time_ms <= at.time_ms && e.source.packet_id <= at.packet_id)
            .then_some((value, e.row_ordinal))
    }

    pub(in crate::gameplay) fn body(&self, pawn: u32, at: RecordProvenance) -> Option<Body> {
        if !self.actors.get(pawn)?.active(at) {
            return None;
        }
        let (state, prior) = self.reference(pawn, EvidenceKind::PlayerState, at)?;
        let mut matches = self.states.iter().filter_map(|&id| {
            let (value, row) = self.reference(id, EvidenceKind::SpawnedCharacter, at)?;
            (value == pawn && self.actors.get(id)?.active(at)).then_some((id, row))
        });
        let (id, spawned) = matches.next()?;
        (id == state && matches.next().is_none()).then_some(Body {
            character_net_guid: pawn,
            player_state_net_guid: state,
            player_state_row_ordinal: prior,
            spawned_row_ordinal: spawned,
        })
    }

    pub(in crate::gameplay) fn controller(
        &self,
        id: u32,
        sender: Body,
        at: RecordProvenance,
    ) -> Option<Controller> {
        if id == 0
            || id & 1 != 0
            || id == sender.character_net_guid
            || id == sender.player_state_net_guid
        {
            return None;
        }
        let (body, b) = self.reference(sender.character_net_guid, EvidenceKind::Owner, at)?;
        let (state, s) = self.reference(sender.player_state_net_guid, EvidenceKind::Owner, at)?;
        (body == id && state == id).then_some(Controller {
            controller_net_guid: id,
            body_owner_row_ordinal: b,
            state_owner_row_ordinal: s,
        })
    }

    fn origin(&self, mut id: u32, pawn: u32, at: RecordProvenance) -> Option<Origin> {
        let character = self.actors.get(pawn)?;
        let path = self.actors.get(id)?.class.as_ref();
        let profile = profiles::ALL.iter().find(|p| p.chain[0] == path)?;
        if !character.active(at) || character.class.as_ref() != profile.character {
            return None;
        }
        let mut steps = Vec::with_capacity(profile.chain.len());
        for &expected in profile.chain {
            let actor = self.actors.get(id)?;
            let (owner, owner_row_ordinal) = self.reference(id, EvidenceKind::Owner, at)?;
            let (who, instigator_row_ordinal) = self.reference(id, EvidenceKind::Instigator, at)?;
            if actor.class.as_ref() != expected || who != pawn || !actor.opened.by(at) {
                return None;
            }
            let closed = if actor.active(at) {
                None
            } else {
                // A flame-wall manager can outlive its intermediate projectile.
                let end = actor.closed?;
                if expected != profiles::PROJECTILE || !end.by(at) {
                    return None;
                }
                Some(end.ordinal)
            };
            steps.push(Step {
                actor_net_guid: id,
                class_path: Arc::clone(&actor.class),
                owner_net_guid: owner,
                opened_actor_ordinal: actor.opened.ordinal,
                prior_close_actor_ordinal: closed,
                owner_row_ordinal,
                instigator_row_ordinal,
            });
            id = owner;
        }
        (id == pawn).then_some(Origin {
            character_net_guid: pawn,
            ability_net_guid: steps.last()?.actor_net_guid,
            steps,
        })
    }

    fn links(&self, c: &Call, index: usize, clock: Clock) -> Links {
        let (instigator, pawn, causer) = match c.update() {
            Some(Update::Heal(h)) => (h.event_instigator, h.event_instigator_pawn, h.heal_causer),
            Some(Update::OverhealDecay(d)) => (
                Some(d.event_instigator),
                Some(d.event_instigator_pawn),
                Some(d.decay_causer),
            ),
            _ => (None, None, None),
        };
        let sender = pawn.and_then(|id| self.body(id, c.source));
        Links {
            call: index,
            clock,
            recipient: self.body(c.source.actor_net_guid, c.source),
            sender,
            controller: instigator
                .zip(sender)
                .and_then(|(id, body)| self.controller(id, body, c.source)),
            origin: causer
                .zip(pawn)
                .and_then(|(id, pawn)| self.origin(id, pawn, c.source)),
        }
    }
}

impl History {
    pub(super) fn link(&mut self, actors: &Actors) {
        let ticks = Tick::collect(&self.calls, &mut self.evidence);
        let mut prior = Prior::new(actors);
        let mut writes = self.evidence.iter().peekable();
        let stats = &mut self.coverage;
        stats.rejected_writes = self.evidence.iter().filter(|e| e.value.is_none()).count() as u64;
        for (i, call) in self.calls.iter().enumerate() {
            let Some(update) = call.update() else {
                continue;
            };
            if let Update::Damage(damage) = update {
                for (index, assist) in damage.assists.iter().flatten().enumerate() {
                    let source = AssistSource::resolve(actors, call.source, i, index as u8, assist);
                    stats.unresolved_assisters +=
                        u64::from(source.player_state_open_ordinal.is_none());
                    if matches!(assist.values.equippable,Some(health::Equippable::Instance(id)|health::Equippable::Class(id)) if id!=0)
                        && source.equippable_path.is_none()
                    {
                        stats.unresolved_equippables += 1;
                    }
                    self.assists.push(source);
                }
                continue;
            }
            while let Some(e) = writes.next_if(|e| e.row_ordinal < call.fields.start) {
                prior.insert(e);
            }
            let tick = &ticks[&(call.source.actor_net_guid, call.source.time_ms)];
            let clock = tick.clock(&self.calls, i, &self.evidence, stats);
            let links = prior.links(call, i, clock);
            stats.recipients += u64::from(links.recipient.is_some());
            stats.senders += u64::from(links.sender.is_some());
            stats.controllers += u64::from(links.controller.is_some());
            stats.origins += u64::from(links.origin.is_some());
            self.links.push(links);
        }
    }
}
