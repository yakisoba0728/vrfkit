//! End-of-millisecond lookups for custody and strictly prior lookups for calls.
use super::{capture, requests, *};
use crate::gameplay::{
    MatchSummary, RoundTable,
    actors::{Actors, Stamp},
    classes::Agent,
    combat,
    health::{Evidence, EvidenceKind, EvidenceValue},
    review::Context,
};
use std::collections::{BTreeMap, BTreeSet};

type Key = (u32, u32);
pub(super) fn one<T>(mut it: impl Iterator<Item = T>) -> Option<T> {
    let first = it.next()?;
    it.next().is_none().then_some(first)
}

pub(super) fn at(seq: &[Write], ms: u32) -> Option<Write> {
    seq[..seq.partition_point(|w| w.time_ms() <= ms)]
        .last()
        .copied()
}

pub(super) fn during(seq: &[Write], ms: u32) -> &[Write] {
    &seq[seq.partition_point(|w| w.time_ms() < ms)..seq.partition_point(|w| w.time_ms() <= ms)]
}

pub(super) fn prior(seq: &[Write], row: u64) -> Option<Write> {
    seq[..seq.partition_point(|w| w.row() < row)]
        .last()
        .copied()
}

pub(super) fn value(w: Option<Write>) -> Option<u32> {
    w?.value
}

#[derive(Default)]
pub(super) struct Book {
    pub output: History,
    pub guns: BTreeMap<u32, (&'static str, u8)>,
    pub fields: BTreeMap<(u32, Member), Vec<Write>>,
    contents: BTreeMap<Key, Vec<Write>>,
    pub origins: BTreeMap<Key, Vec<Origin>>,
    pub invalid_origins: BTreeSet<Key>,
    pub raised: BTreeMap<u32, Vec<u64>>,
    pub requests: Vec<requests::Request>,
    pub fulfills: BTreeMap<u32, (u32, Position)>,
    pub health: BTreeSet<(u32, u32, u32)>,
    pub registered: BTreeSet<Key>,
    balances: BTreeMap<u32, (Position, Option<i32>)>,
    net: BTreeMap<Key, Vec<Money>>,
    pub owners: BTreeMap<Key, Vec<Write>>,
    pub pulling: BTreeMap<Key, Vec<Write>>,
    pub picked: BTreeMap<Key, Vec<Pickup>>,
    positive: BTreeMap<Key, Vec<Slot>>,
    pub departures: BTreeMap<Key, Vec<Slot>>,
    ever: BTreeMap<u32, BTreeSet<(u32, u8)>>,
    bindings: BTreeMap<(u32, EvidenceKind), Vec<Evidence>>,
    states: BTreeSet<u32>,
}

impl Book {
    pub fn push(&mut self, w: Write) {
        let actor = w.actor();
        if w.value.is_none() {
            self.output.refused.push(w.row());
        }
        match w.member {
            Member::Hand | Member::LegacyHand => self.output.hand_writes.push(w),
            Member::UsableTarget => self.output.usable_targets.push(w),
            Member::Pulled => self.output.pulled_writes.push(w),
            _ => {}
        }
        if w.member == Member::Contents {
            if let Some(obj) = w.position.source.object_net_guid {
                self.contents.entry((actor, obj)).or_default().push(w);
            }
            return;
        }
        self.fields.entry((actor, w.member)).or_default().push(w);
        if let Some(id) = w.value {
            match w.member {
                Member::Owner if self.guns.contains_key(&actor) => {
                    self.owners.entry((id, w.time_ms())).or_default().push(w)
                }
                Member::Pulled if id != 0 => {
                    self.pulling.entry((id, w.time_ms())).or_default().push(w)
                }
                _ => {}
            }
        }
    }

    pub fn money(&mut self, position: Position, value: Option<i32>) {
        let state = position.source.actor_net_guid;
        let prior = self.balances.insert(state, (position, value));
        if value.is_none() {
            self.output.refused.push(position.field_row_ordinal);
        }
        if let (Some((previous, Some(before))), Some(after)) = (prior, value) {
            if previous.source.object_net_guid == position.source.object_net_guid {
                self.net
                    .entry((state, position.source.time_ms))
                    .or_default()
                    .push(Money {
                        position,
                        previous,
                        delta: i64::from(after) - i64::from(before),
                    });
            }
        }
    }

    pub fn change(&self, player: u32, ms: u32) -> Option<Money> {
        one(self.net.get(&(player, ms))?.iter().copied())
    }

    pub fn seq(&self, actor: u32, key: Member) -> &[Write] {
        self.fields.get(&(actor, key)).map_or(&[], Vec::as_slice)
    }

    pub fn single(&self, actor: u32, key: Member, ms: u32) -> Option<Write> {
        one(during(self.seq(actor, key), ms).iter().copied())
    }

    pub fn hand(&self, body: u32, ms: u32) -> Option<Write> {
        at(self.seq(body, Member::Hand), ms).or_else(|| at(self.seq(body, Member::LegacyHand), ms))
    }

    pub fn slot(&self, body: u32, index: u8, ms: u32) -> Option<Slot> {
        let binding = at(self.seq(body, Member::ItemSlot(index)), ms)?;
        let slot = binding.value.filter(|v| *v != 0)?;
        let contents = at(self.contents.get(&(body, slot))?, ms)?;
        // The slot can be declared after its initial Contents in the same packet.
        (contents.value.is_some() && contents.time_ms() >= binding.time_ms()).then_some(Slot {
            body,
            index,
            binding,
            contents,
        })
    }

    fn index_slots(&mut self) {
        for (&(body, obj), writes) in &self.contents {
            let mut previous = None;
            for &w in writes {
                let gun = w.value.filter(|item| self.guns.contains_key(item));
                if gun.is_some() || previous.is_some() {
                    for index in [0, 1] {
                        let Some(binding) =
                            at(self.seq(body, Member::ItemSlot(index)), w.time_ms())
                                .filter(|b| b.value == Some(obj))
                        else {
                            continue;
                        };
                        let slot = Slot {
                            body,
                            index,
                            binding,
                            contents: w,
                        };
                        if let Some(item) = gun {
                            self.positive
                                .entry((item, w.time_ms()))
                                .or_default()
                                .push(slot);
                            self.ever.entry(item).or_default().insert((body, index));
                            self.output.positive_slots += 1;
                        }
                        if let Some(item) = previous.filter(|&item| Some(item) != w.value) {
                            self.departures
                                .entry((item, w.time_ms()))
                                .or_default()
                                .push(slot);
                            self.output.departures += 1;
                        }
                    }
                }
                previous = gun;
            }
        }
    }

    fn team(&self, player: u32, first: Position) -> Option<u32> {
        let seq = self.seq(player, Member::Team);
        let side = prior(seq, first.field_row_ordinal)?;
        let code = side.value?;
        (side.position.precedes(first)
            && seq.iter().all(|w| {
                w.value.is_none_or(|v| v == code)
                    && w.position.source.object_net_guid == side.position.source.object_net_guid
            }))
        .then_some(code)
    }

    pub fn relation(&self, a: u32, b: u32, at: Position) -> Option<Relation> {
        Some(if a == b {
            Relation::Same
        } else if self.team(a, at)? == self.team(b, at)? {
            Relation::Ally
        } else {
            Relation::Enemy
        })
    }

    fn index_calls(&mut self, context: &Context) {
        let mut cursor = context.cursor();
        for call in &mut self.output.pickups {
            let at = call.first.position;
            cursor.before(at.field_row_ordinal);
            call.player = cursor
                .prior
                .body(at.source.actor_net_guid, at.source)
                .map(|b| b.player_state_net_guid);
            if let Some(item) = call.first.value {
                self.picked
                    .entry((item, call.first.time_ms()))
                    .or_default()
                    .push(*call);
                self.output.gun_calls += usize::from(self.guns.contains_key(&item));
            }
        }
        let mut cursor = context.cursor();
        self.output.inputs.retain(|input| {
            let at = input.position;
            cursor.before(at.field_row_ordinal);
            context.actors().consistent(at.source)
                && cursor
                    .prior
                    .body(input.body, at.source)
                    .is_some_and(|b| b.player_state_net_guid == input.player)
        });
        for &binding in &context.bindings {
            let actor = binding.source.actor_net_guid;
            match binding.kind {
                EvidenceKind::SpawnedCharacter => {
                    self.states.insert(actor);
                }
                EvidenceKind::PlayerState => {}
                _ => continue,
            }
            self.bindings
                .entry((actor, binding.kind))
                .or_default()
                .push(binding);
        }
    }

    pub fn finish(
        mut self,
        context: &Context,
        game: Option<&MatchSummary>,
        combat: Option<&combat::History>,
    ) -> History {
        self.index_calls(context);
        self.index_slots();
        requests::resolve(&mut self, context);
        let view = View {
            book: &self,
            actors: context.actors(),
            rounds: game.map(|g| &g.rounds),
        };
        let mut out = ledger::assemble(&view, game, combat);
        out.lifts = self
            .output
            .pulled_writes
            .iter()
            .filter_map(|&w| view.lift(w))
            .collect();
        out.pickups = self.output.pickups;
        out.inputs = self.output.inputs;
        out.usable_targets = self.output.usable_targets;
        out.hand_writes = self.output.hand_writes;
        out.pulled_writes = self.output.pulled_writes;
        out.origins = self.origins.into_values().flatten().collect();
        out.origins.sort_by_key(|o| o.position.field_row_ordinal);
        out.input_coverage = self.output.input_coverage;
        out.life_error = self.output.life_error;
        out.refused.extend(self.output.refused);
        out.refused.sort_unstable();
        out.positive_slots = self.output.positive_slots;
        out.departures = self.output.departures;
        out.gun_calls = self.output.gun_calls;
        out
    }
}

pub(super) struct View<'a> {
    pub book: &'a Book,
    pub actors: &'a Actors,
    pub rounds: Option<&'a RoundTable>,
}

impl View<'_> {
    pub fn close(&self, actor: u32) -> Option<Stamp> {
        self.actors.get(actor)?.closed
    }
    pub fn live(&self, actor: u32, ms: u32) -> bool {
        self.actors
            .get(actor)
            .is_some_and(|a| a.opened.time <= ms && a.closed.is_none_or(|end| end.time > ms))
    }
    pub fn generation(&self, actor: u32) -> Option<Generation> {
        Some(Generation {
            guid: actor,
            opening: self.actors.get(actor)?.opened.ordinal,
        })
    }
    pub fn kind(&self, actor: Option<u32>) -> Kind {
        if actor == Some(0) {
            return Kind::Zero;
        }
        match actor
            .and_then(|id| self.actors.get(id))
            .map(|a| a.class.as_ref())
        {
            Some(capture::FLIGHT) => Kind::Flight,
            Some(capture::GROUND) => Kind::Ground,
            Some(path) if Agent::from_character_class(path).is_some() => Kind::Body,
            _ => Kind::Unknown,
        }
    }
    pub fn phase(&self, ms: u32) -> Option<RoundPhase> {
        Some(self.rounds?.phase_at(ms)?.phase)
    }
    pub fn number(&self, ms: u32) -> Option<u32> {
        u32::try_from(self.rounds?.starts.partition_point(|r| r.time_ms <= ms)).ok()
    }

    fn link(&self, actor: u32, key: EvidenceKind, ms: u32) -> Option<u32> {
        let seq = self.book.bindings.get(&(actor, key))?;
        let e = seq[..seq.partition_point(|e| e.source.time_ms <= ms)].last()?;
        let EvidenceValue::Reference(id) = e.value? else {
            return None;
        };
        Some(id)
    }

    pub fn body(&self, pawn: u32, ms: u32) -> Option<u32> {
        if self.kind(Some(pawn)) != Kind::Body || !self.live(pawn, ms) {
            return None;
        }
        let state = self.link(pawn, EvidenceKind::PlayerState, ms)?;
        let unique = one(self.book.states.iter().copied().filter(|&player| {
            self.live(player, ms)
                && self.link(player, EvidenceKind::SpawnedCharacter, ms) == Some(pawn)
        }))?;
        (state == unique).then_some(state)
    }

    pub fn holder(&self, item: u32, body: u32, ms: u32, fresh: bool) -> Option<Holder> {
        let b = self.book;
        let player = self.body(body, ms)?;
        let index = b.guns.get(&item)?.1;
        let slot = b.slot(body, index, ms)?;
        if slot.contents.value != Some(item)
            || (fresh && one(b.positive.get(&(item, ms))?.iter().copied()) != Some(slot))
        {
            return None;
        }
        for &(other, number) in b.ever.get(&item)? {
            if (other, number) != (body, index)
                && self.live(other, ms)
                && b.slot(other, number, ms)
                    .is_some_and(|s| s.contents.value == Some(item))
            {
                return None;
            }
        }
        Some(Holder {
            body,
            player,
            slot,
            hand: b.hand(body, ms),
        })
    }

    pub fn purchase(&self, id: u32, ms: u32, holder: Holder) -> Option<Purchase> {
        let b = self.book;
        let buyer = one(b.seq(id, Member::Buyer).iter().copied())?;
        let asset = one(b.seq(id, Member::Purchaseable).iter().copied())?;
        let player = buyer.value?;
        let obj = buyer.position.source.object_net_guid?;
        if !self.live(player, ms)
            || !self
                .actors
                .get(player)
                .is_some_and(|a| crate::gameplay::counters::player(&a.class))
            || buyer.time_ms() != ms
            || asset.time_ms() != ms
            || asset.position.source.object_net_guid != Some(obj)
            || [asset.value?, player, holder.body].contains(&obj)
            || self.actors.get(obj).is_some()
        {
            return None;
        }
        let read = |key| {
            b.single(id, key, ms)
                .filter(|w| w.position.source.object_net_guid == Some(obj))?
                .value
        };
        let call = b.fulfills.get(&id);
        Some(Purchase {
            buyer: player,
            asset: asset.value?,
            component: obj,
            registered: b.registered.contains(&(id, obj)),
            buyer_row: buyer.row(),
            asset_row: asset.row(),
            session: read(Member::Session).map(|v| v != 0),
            transaction_source: read(Member::TransactionSource).and_then(|v| u8::try_from(v).ok()),
            payer: call.map(|p| p.0),
            fulfillment: call.map(|p| p.1),
            net: b.change(player, ms),
        })
    }
}

impl View<'_> {
    pub fn late_holder(&self, id: u32, w: Write) -> Option<Holder> {
        let b = self.book;
        let body = w.value?;
        let t = w.time_ms();
        if value(b.single(id, Member::Attachment, t)) != Some(body) {
            return None;
        }
        let binding = at(b.seq(body, Member::ItemSlot(b.guns.get(&id)?.1)), t)?;
        let seq = b.contents.get(&(body, binding.value?))?;
        let first = seq.get(seq.partition_point(|s| s.time_ms() < t))?;
        let ms = first.time_ms();
        if first.value != Some(id)
            || ms == t
            || !self.live(id, ms)
            || at(b.seq(id, Member::Owner), ms) != Some(w)
            || b.positive.range((id, t)..(id, ms)).next().is_some()
            || [Member::Instigator, Member::Attachment]
                .into_iter()
                .any(|k| {
                    b.seq(id, k)
                        .iter()
                        .any(|u| (t..=ms).contains(&u.time_ms()) && u.value != Some(body))
                })
        {
            return None;
        }
        let mut holder = self
            .holder(id, body, ms, true)
            .filter(|h| h.slot.binding == binding && self.body(body, t) == Some(h.player))?;
        for (actor, kind, expected) in [
            (body, EvidenceKind::PlayerState, holder.player),
            (holder.player, EvidenceKind::SpawnedCharacter, body),
        ] {
            if b.bindings.get(&(actor, kind))?.iter().any(|e| {
                e.source.time_ms > t
                    && e.source.time_ms <= ms
                    && e.value != Some(EvidenceValue::Reference(expected))
            }) {
                return None;
            }
        }
        holder.hand = b.hand(body, t);
        Some(holder)
    }

    pub fn departure(&self, sender: Holder, owner: Write) -> Option<Slot> {
        let b = self.book;
        let actor = owner.actor();
        let seq = b.contents.get(&(sender.body, sender.slot.binding.value?))?;
        let first = seq.get(seq.partition_point(|s| s.time_ms() < owner.time_ms()))?;
        let ms = first.time_ms();
        let out = b.slot(sender.body, sender.slot.index, ms)?;
        let departure = one(b.departures.get(&(actor, ms))?.iter().copied())?;
        if out.binding != sender.slot.binding
            || out.contents.value == Some(actor)
            || b.seq(actor, Member::Owner).iter().any(|w| {
                owner.time_ms() < w.time_ms()
                    && w.time_ms() <= ms
                    && !matches!(self.kind(w.value), Kind::Flight | Kind::Ground)
            })
        {
            return None;
        }
        if departure == out {
            return Some(out);
        }
        // A slot can clear and refill across several packets at the same
        // clock. Keep the physical clear on the outgoing release.
        if ms != owner.time_ms()
            || self.kind(owner.value) != Kind::Flight
            || departure.binding != out.binding
            || departure.index != out.index
            || departure.body != out.body
            || departure.contents.value != Some(0)
            || during(seq, ms) != [departure.contents, out.contents]
        {
            return None;
        }
        let replacement = out.contents.value.filter(|&id| id != 0)?;
        let pickup = one(b.picked.get(&(replacement, ms))?.iter().copied())?;
        let receipt = b.single(replacement, Member::Owner, ms)?;
        let holder = self.holder(replacement, sender.body, ms, true)?;
        let order = [
            departure.contents,
            owner,
            pickup.first,
            out.contents,
            receipt,
        ];
        (pickup.first.actor() == sender.body
            && pickup.player == Some(sender.player)
            && pickup.last_row < out.contents.row()
            && order.windows(2).all(|pair| {
                pair[0].row() < pair[1].row()
                    && pair[0].position.source.packet_id <= pair[1].position.source.packet_id
            })
            && self.live(replacement, ms)
            && holder.slot == out
            && holder.player == sender.player
            && receipt.value == Some(sender.body)
            && value(b.single(replacement, Member::Instigator, ms)) == receipt.value
            && value(b.single(replacement, Member::Attachment, ms)) == receipt.value)
            .then_some(departure)
    }
}

impl View<'_> {
    pub fn body_before(&self, pawn: u32, at: Position) -> Option<u32> {
        let latest = |actor: u32, key: EvidenceKind| {
            let seq = self.book.bindings.get(&(actor, key))?;
            let entry =
                seq[..seq.partition_point(|e| e.row_ordinal < at.field_row_ordinal)].last()?;
            if entry.source.packet_id > at.source.packet_id
                || entry.source.time_ms > at.source.time_ms
                || !self.actors.get(actor)?.active(at.source)
            {
                return None;
            }
            let EvidenceValue::Reference(id) = entry.value? else {
                return None;
            };
            Some(id)
        };
        let player = latest(pawn, EvidenceKind::PlayerState)?;
        let unique = one(self
            .book
            .states
            .iter()
            .copied()
            .filter(|&state| latest(state, EvidenceKind::SpawnedCharacter) == Some(pawn)))?;
        (unique == player).then_some(player)
    }
}
