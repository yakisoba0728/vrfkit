#![forbid(unsafe_code)]

//! Resolve reciprocal states, controller ownership and exact heal chains
//! before a call. An ambiguous or uncorroborated edge remains unbound.
use super::{
    Actors, Call, Clock, Evidence, EvidenceKind, EvidenceValue, History, RecordProvenance, Update,
    clocks, health, profiles,
};
use crate::{classes, counters::player};
use std::{collections::BTreeSet, sync::Arc};
use vrf_records::FxHashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssistSource {
    pub call: usize,
    pub element_index: u8,
    pub player_state_open_ordinal: Option<u64>,
    pub equippable_path: Option<Arc<str>>,
    pub equippable_open_ordinal: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Body {
    pub character_net_guid: u32,
    pub player_state_net_guid: u32,
    pub player_state_row_ordinal: u64,
    pub spawned_row_ordinal: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Controller {
    pub controller_net_guid: u32,
    pub body_owner_row_ordinal: u64,
    pub state_owner_row_ordinal: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub actor_net_guid: u32,
    pub class_path: Arc<str>,
    pub owner_net_guid: u32,
    pub opened_actor_ordinal: u64,
    pub prior_close_actor_ordinal: Option<u64>,
    pub owner_row_ordinal: u64,
    pub instigator_row_ordinal: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub character_net_guid: u32,
    pub ability_net_guid: u32,
    pub steps: Vec<Step>,
}

impl Origin {
    pub fn ability_class(&self) -> Option<&'static classes::Class> {
        let last = self
            .steps
            .last()
            .filter(|s| s.actor_net_guid == self.ability_net_guid)?;
        classes::lookup(&last.class_path)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Links {
    pub call: usize,
    pub recipient: Option<Body>,
    pub sender: Option<Body>,
    pub controller: Option<Controller>,
    pub origin: Option<Origin>,
    pub clock: Clock,
}

pub(crate) struct Prior<'a> {
    actors: &'a Actors,
    states: BTreeSet<u32>,
    writes: FxHashMap<(u32, EvidenceKind), &'a Evidence>,
}

impl<'a> Prior<'a> {
    pub fn new(actors: &'a Actors) -> Self {
        Self {
            actors,
            states: BTreeSet::new(),
            writes: FxHashMap::default(),
        }
    }

    pub fn insert(&mut self, row: &'a Evidence) {
        let actor = row.source.actor_net_guid;
        match row.kind {
            EvidenceKind::TransformTime => return,
            EvidenceKind::SpawnedCharacter => {
                self.states.insert(actor);
            }
            _ => {}
        }
        self.writes.insert((actor, row.kind), row);
    }

    pub fn reference(
        &self,
        actor: u32,
        kind: EvidenceKind,
        at: RecordProvenance,
    ) -> Option<(u32, u64)> {
        let row = self.writes.get(&(actor, kind))?;
        if row.source.packet_id > at.packet_id || row.source.time_ms > at.time_ms {
            return None;
        }
        let EvidenceValue::Reference(id) = row.value? else {
            return None;
        };
        Some((id, row.row_ordinal))
    }

    pub fn body(&self, pawn: u32, at: RecordProvenance) -> Option<Body> {
        if !self.actors.get(pawn)?.active(at) {
            return None;
        }
        let (state, player_state_row_ordinal) =
            self.reference(pawn, EvidenceKind::PlayerState, at)?;
        let mut claimant = None;
        for &id in &self.states {
            let Some((target, ordinal)) = self.reference(id, EvidenceKind::SpawnedCharacter, at)
            else {
                continue;
            };
            if target == pawn && self.actors.get(id).is_some_and(|a| a.active(at)) {
                if id != state {
                    return None;
                }
                claimant = Some(ordinal);
            }
        }
        Some(Body {
            character_net_guid: pawn,
            player_state_net_guid: state,
            player_state_row_ordinal,
            spawned_row_ordinal: claimant?,
        })
    }

    pub fn controller(&self, id: u32, sender: Body, at: RecordProvenance) -> Option<Controller> {
        if id & 1 != 0 || [0, sender.character_net_guid, sender.player_state_net_guid].contains(&id)
        {
            return None;
        }
        let owner = |guid| {
            self.reference(guid, EvidenceKind::Owner, at)
                .filter(|&(target, _)| target == id)
                .map(|(_, row)| row)
        };
        Some(Controller {
            controller_net_guid: id,
            body_owner_row_ordinal: owner(sender.character_net_guid)?,
            state_owner_row_ordinal: owner(sender.player_state_net_guid)?,
        })
    }

    fn origin(&self, mut actor: u32, pawn: u32, at: RecordProvenance) -> Option<Origin> {
        let class = self.actors.get(actor)?.class.as_ref();
        let &(agent, chain) = profiles::CHAINS.iter().find(|(_, path)| path[0] == class)?;
        let body = self.actors.get(pawn)?;
        if !body.active(at) || agent.character_class() != body.class.as_ref() {
            return None;
        }
        let mut steps = Vec::with_capacity(chain.len());
        for &expected in chain {
            let node = self.actors.get(actor)?;
            let (who, instigator_row_ordinal) =
                self.reference(actor, EvidenceKind::Instigator, at)?;
            let (owner_net_guid, owner_row_ordinal) =
                self.reference(actor, EvidenceKind::Owner, at)?;
            if who != pawn || node.class.as_ref() != expected || !node.opened.by(at) {
                return None;
            }
            let prior_close_actor_ordinal = if node.active(at) {
                None
            } else if expected == profiles::PROJECTILE {
                Some(node.closed.filter(|end| end.by(at))?.ordinal)
            } else {
                return None;
            };
            steps.push(Step {
                actor_net_guid: actor,
                class_path: node.class.clone(),
                owner_net_guid,
                opened_actor_ordinal: node.opened.ordinal,
                prior_close_actor_ordinal,
                owner_row_ordinal,
                instigator_row_ordinal,
            });
            actor = owner_net_guid;
        }
        if actor != pawn {
            return None;
        }
        Some(Origin {
            character_net_guid: pawn,
            ability_net_guid: steps.last()?.actor_net_guid,
            steps,
        })
    }

    fn link(&self, call: usize, row: &Call, clock: Clock) -> Links {
        let (controller, pawn, causer) = match row.update() {
            Some(Update::Heal(h)) => (h.event_instigator, h.event_instigator_pawn, h.heal_causer),
            Some(Update::OverhealDecay(d)) => (
                Some(d.event_instigator),
                Some(d.event_instigator_pawn),
                Some(d.decay_causer),
            ),
            _ => (None, None, None),
        };
        let at = row.source;
        let sender = pawn.and_then(|guid| self.body(guid, at));
        Links {
            call,
            clock,
            sender,
            recipient: self.body(at.actor_net_guid, at),
            controller: sender
                .zip(controller)
                .and_then(|(b, c)| self.controller(c, b, at)),
            origin: pawn.zip(causer).and_then(|(p, c)| self.origin(c, p, at)),
        }
    }
}

impl AssistSource {
    fn resolve(
        actors: &Actors,
        at: RecordProvenance,
        call: usize,
        element_index: u8,
        assist: &health::Assist,
    ) -> Self {
        let active = |id| actors.get(id).filter(|a| a.active(at));
        let player_state_open_ordinal = active(assist.values.player_state_net_guid)
            .filter(|a| player(&a.class))
            .map(|a| a.opened.ordinal);
        let (equippable_path, equippable_open_ordinal) = match assist.values.equippable {
            Some(health::Equippable::Instance(id)) => active(id)
                .map(|a| (Some(a.class.clone()), Some(a.opened.ordinal)))
                .unwrap_or_default(),
            Some(health::Equippable::Class(_)) => (assist.equippable_class.clone(), None),
            _ => (None, None),
        };
        Self {
            call,
            element_index,
            player_state_open_ordinal,
            equippable_path,
            equippable_open_ordinal,
        }
    }
}

impl History {
    pub(super) fn link(&mut self, actors: &Actors) {
        let ticks = clocks::index(&self.calls, &mut self.evidence);
        let mut prior = Prior::new(actors);
        let mut pending = self.evidence.iter().peekable();
        let stats = &mut self.coverage;
        stats.rejected_writes = self.evidence.iter().filter(|e| e.value.is_none()).count() as u64;
        for (i, call) in self.calls.iter().enumerate() {
            match call.update() {
                None => continue,
                Some(Update::Damage(d)) => {
                    for (slot, a) in d.assists.iter().flatten().enumerate() {
                        let source = AssistSource::resolve(actors, call.source, i, slot as u8, a);
                        stats.unresolved_assisters +=
                            u64::from(source.player_state_open_ordinal.is_none());
                        if source.equippable_path.is_none()
                            && matches!(
                                a.values.equippable,
                                Some(health::Equippable::Instance(id) | health::Equippable::Class(id))
                                    if id != 0
                            )
                        {
                            stats.unresolved_equippables += 1;
                        }
                        self.assists.push(source);
                    }
                    continue;
                }
                _ => {}
            }
            while let Some(write) = pending.next_if(|e| e.row_ordinal < call.fields.start) {
                prior.insert(write);
            }
            let tick = &ticks[&(call.source.actor_net_guid, call.source.time_ms)];
            let links = prior.link(i, call, tick.clock(&self.calls, i, &self.evidence, stats));
            stats.recipients += u64::from(links.recipient.is_some());
            stats.senders += u64::from(links.sender.is_some());
            stats.controllers += u64::from(links.controller.is_some());
            stats.origins += u64::from(links.origin.is_some());
            self.links.push(links);
        }
    }
}
