#![forbid(unsafe_code)]

//! Resolve groups in first-change order. Only evidence strictly before a
//! group's first member can prove ownership and inventory membership.
use super::super::{History, Update, loadout::Loadout};
use super::{
    Candidate, Change, Comparison, Controlled, Group, Key, Link, Observation, Opening, Possession,
    Reason, Slot, View, index,
};
use crate::{
    actors::Actors,
    health::{Body, Evidence, EvidenceKind, Prior},
    ownership,
};

#[derive(Clone, Copy)]
struct Form<'a> {
    body: Body,
    owner_row: u64,
    inventory: Slot,
    proof: &'a Possession,
}
#[derive(Clone, Copy)]
struct Subject<'a> {
    key: Key,
    events: &'a [Change],
    open: Option<Opening>,
}

fn earlier(update: &Update, change: &Change) -> bool {
    update.fields.end <= change.row_ordinal
        && update.source.time_ms <= change.source.time_ms
        && update.source.packet_id <= change.source.packet_id
}
pub(super) struct Index<'a> {
    casts: &'a History,
    actors: &'a Actors,
    items: &'a Loadout,
    positions: index::Positions,
    prior: Prior<'a>,
    health: &'a [Evidence],
    owners: &'a [Evidence],
}
impl<'a> Index<'a> {
    pub fn new(
        casts: &'a History,
        actors: &'a Actors,
        items: &'a Loadout,
        owners: &'a [Evidence],
    ) -> Self {
        Self {
            casts,
            actors,
            items,
            owners,
            positions: index::Positions::build(casts),
            health: casts.health.evidence(),
            prior: Prior::new(actors),
        }
    }
    fn advance(&mut self, limit: u64) {
        // These disjoint evidence kinds have independent latest values.
        while let Some((e, rest)) = self
            .health
            .split_first()
            .filter(|(e, _)| e.row_ordinal < limit)
        {
            if matches!(
                e.kind,
                EvidenceKind::PlayerState | EvidenceKind::SpawnedCharacter
            ) {
                self.prior.insert(e);
            }
            self.health = rest;
        }
        while let Some((e, rest)) = self
            .owners
            .split_first()
            .filter(|(e, _)| e.row_ordinal < limit)
        {
            self.prior.insert(e);
            self.owners = rest;
        }
    }
    pub fn resolve(
        &mut self,
        key: Key,
        changes: Vec<Change>,
        coords: Option<[Option<f32>; 3]>,
    ) -> Group {
        self.advance(changes[0].row_ordinal);
        let opening = coords
            .zip(self.actors.get(key.causer_net_guid))
            .map(|(position, actor)| {
                let stamp = actor.opened;
                Opening {
                    actor_row_ordinal: stamp.ordinal,
                    time_ms: stamp.time,
                    packet_id: stamp.packet,
                    position,
                }
            });
        let subject = Subject {
            key,
            events: &changes,
            open: opening,
        };
        let direct = self.compare(subject, key.source_net_guid, None);
        let controlled = self.controlled(subject).map(Box::new);
        Group {
            key,
            changes,
            opening,
            direct,
            controlled,
        }
    }

    fn round(&self, time: u32) -> Option<u32> {
        let rounds = self.casts.rounds();
        rounds[..rounds.partition_point(|r| r.time_ms <= time)]
            .last()
            .map(|r| r.round_number)
    }
    fn owner(&self, s: Subject<'_>) -> Option<(u32, u64)> {
        self.prior.reference(
            s.key.associated_net_guid,
            EvidenceKind::Owner,
            s.events[0].source,
        )
    }
    fn controlled(&self, s: Subject<'_>) -> Option<Controlled> {
        let (id, owner_row_ordinal) = self.owner(s)?;
        let key = s.key;
        let first = &s.events[0];
        let at = first.source;
        let item = key.associated_net_guid;
        if [key.source_net_guid, key.causer_net_guid, item].contains(&id)
            || !self.actors.get(item)?.active(at)
        {
            return None;
        }
        let class = ownership::alternate(&self.actors.get(id)?.class)?;
        let (body, possession) = ownership::controlled(self.actors, &self.prior, id, at, class)?;
        if body.character_net_guid != key.source_net_guid {
            return None;
        }
        let inventory = self.items.find(id, item, None, first.row_ordinal, at)?;
        let proof = Some(Form {
            body,
            inventory,
            owner_row: owner_row_ordinal,
            proof: &possession,
        });
        let source = self.compare(s, key.source_net_guid, proof);
        let form = self.compare(s, id, proof);
        Some(Controlled {
            source,
            form,
            body,
            possession,
            owner_row_ordinal,
            inventory,
        })
    }
    fn compare(
        &self,
        s: Subject<'_>,
        reporter_net_guid: u32,
        form: Option<Form<'_>>,
    ) -> Comparison {
        let positions = s
            .open
            .and_then(|o| self.positions.get(reporter_net_guid, o.position))
            .unwrap_or_default();
        Comparison {
            reporter_net_guid,
            opened_ms: s.open.map(|o| o.time_ms),
            final_positions: self.link(s, &positions, View::Final, form),
            all_positions: self.link(s, &positions, View::All, form),
            positions,
        }
    }
    fn check_owner(
        &self,
        s: Subject<'_>,
        cast: usize,
        slot: u8,
        form: Option<Form<'_>>,
    ) -> Result<(u64, Slot), Reason> {
        let id = s.key.source_net_guid;
        let first = &s.events[0];
        let Some(form) = form else {
            let (_, owner) = self
                .owner(s)
                .filter(|&(o, _)| o == id)
                .ok_or(Reason::OwnerUnverified)?;
            let item = self
                .items
                .find(
                    id,
                    s.key.associated_net_guid,
                    Some(slot),
                    first.row_ordinal,
                    first.source,
                )
                .ok_or(Reason::InventoryUnverified)?;
            return Ok((owner, item));
        };
        if form.inventory.slot != slot {
            return Err(Reason::InventoryUnverified);
        }
        let valid = self.casts.cast_frames(cast).all(|frame| {
            let report = &self.casts.updates[frame.update];
            let agrees = frame.source.is_some_and(|b| {
                b.character_net_guid == id
                    && b.player_state_net_guid == form.body.player_state_net_guid
            });
            agrees
                && (report.source.actor_net_guid == id
                    || report.possession.as_ref().is_some_and(|p| {
                        p.pawn_net_guid == form.proof.pawn_net_guid
                            && p.shared_owner.controller_net_guid
                                == form.proof.shared_owner.controller_net_guid
                    }))
        });
        valid
            .then_some((form.owner_row, form.inventory))
            .ok_or(Reason::PossessionDisagreement)
    }
    fn link(
        &self,
        s: Subject<'_>,
        options: &[Candidate],
        view: View,
        form: Option<Form<'_>>,
    ) -> Result<Link, Reason> {
        let open = s.open.ok_or(Reason::UnresolvedActor)?;
        let get = |id| self.actors.get(id).ok_or(Reason::UnresolvedActor);
        get(s.key.source_net_guid)?;
        get(s.key.associated_net_guid)?;
        let causer = get(s.key.causer_net_guid)?;
        let last = causer.closed.map_or(u32::MAX, |end| end.time);
        if s.events
            .iter()
            .any(|c| !(open.time_ms..=last).contains(&c.source.time_ms))
        {
            return Err(Reason::OutsideActorInterval);
        }
        let first = &s.events[0];
        let predates = |o: &Observation| {
            earlier(
                &self.casts.updates[self.casts.frames[o.frame].update],
                first,
            )
        };
        let mut chosen = None;
        let mut location_preceding = false;
        for point in index::select(options, Some(open.time_ms), view) {
            if *chosen.get_or_insert(point.cast) != point.cast {
                return Err(Reason::MultipleCasts);
            }
            location_preceding |= match view {
                View::All => point.observations.iter().any(predates),
                View::Final => point.observations.last().is_some_and(predates),
            }
        }
        let cast = chosen.ok_or(Reason::UnmatchedLocation)?;
        let hit = &self.casts.casts[cast];
        let values = &self.casts.frames[hit.last].values;
        let round = self.round(open.time_ms).ok_or(Reason::RoundDisagreement)?;
        if u32::try_from(values.round.value) != Ok(round)
            || s.events
                .iter()
                .any(|e| self.round(e.source.time_ms) != Some(round))
        {
            return Err(Reason::RoundDisagreement);
        }
        let (owner_row_ordinal, inventory) = self.check_owner(s, cast, values.slot.value, form)?;
        let start = &self.casts.updates[self.casts.frames[hit.first].update];
        Ok(Link {
            cast,
            owner_row_ordinal,
            inventory,
            active_by_packet: s.events.iter().all(|e| causer.active(e.source)),
            cast_preceding: earlier(start, first),
            location_preceding,
        })
    }
}
