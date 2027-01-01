#![forbid(unsafe_code)]

//! A time query sees all writes at the selected millisecond. A prior-row
//! query excludes the row itself, even when two calls share the same time.
use super::{
    book::{Book, at, during, one, value},
    declarations::{FLIGHT, GROUND},
    *,
};
use crate::{
    RoundTable,
    actors::{Actors, Stamp},
    classes::Agent,
    counters,
    health::{Evidence, EvidenceKind, EvidenceValue},
};

pub(super) struct View<'a> {
    pub book: &'a Book,
    pub actors: &'a Actors,
    pub rounds: Option<&'a RoundTable>,
}
impl View<'_> {
    pub fn close(&self, id: u32) -> Option<Stamp> {
        self.actors.get(id)?.closed
    }
    pub fn live(&self, id: u32, time: u32) -> bool {
        self.actors
            .get(id)
            .is_some_and(|v| v.opened.time <= time && v.closed.is_none_or(|end| time < end.time))
    }
    pub fn generation(&self, guid: u32) -> Option<Generation> {
        Some(Generation {
            guid,
            opening: self.actors.get(guid)?.opened.ordinal,
        })
    }
    pub fn kind(&self, id: Option<u32>) -> Kind {
        if id == Some(0) {
            return Kind::Zero;
        }
        match id
            .and_then(|v| self.actors.get(v))
            .map(|v| v.class.as_ref())
        {
            Some(FLIGHT) => Kind::Flight,
            Some(GROUND) => Kind::Ground,
            Some(path) if Agent::from_character_class(path).is_some() => Kind::Body,
            _ => Kind::Unknown,
        }
    }
    pub fn phase(&self, time: u32) -> Option<RoundPhase> {
        Some(self.rounds?.phase_at(time)?.phase)
    }
    pub fn number(&self, time: u32) -> Option<u32> {
        self.rounds?
            .starts
            .partition_point(|v| v.time_ms <= time)
            .try_into()
            .ok()
    }

    fn link(
        &self,
        actor: u32,
        kind: EvidenceKind,
        test: impl FnMut(&Evidence) -> bool,
    ) -> Option<&Evidence> {
        let rows = self.book.bindings.get(&(actor, kind))?;
        rows[..rows.partition_point(test)].last()
    }
    fn resolve(&self, pawn: u32, lookup: impl Fn(u32, EvidenceKind) -> Option<u32>) -> Option<u32> {
        let expected = lookup(pawn, EvidenceKind::PlayerState)?;
        let player = one(self
            .book
            .states
            .iter()
            .copied()
            .filter(|&v| lookup(v, EvidenceKind::SpawnedCharacter) == Some(pawn)))?;
        (expected == player).then_some(player)
    }
    pub fn body(&self, pawn: u32, time: u32) -> Option<u32> {
        if self.kind(Some(pawn)) != Kind::Body {
            return None;
        }
        self.resolve(pawn, |actor, kind| {
            if !self.live(actor, time) {
                return None;
            }
            let link = self.link(actor, kind, |row| row.source.time_ms <= time)?;
            let EvidenceValue::Reference(id) = link.value? else {
                return None;
            };
            Some(id)
        })
    }
    pub fn body_before(&self, pawn: u32, position: Position) -> Option<u32> {
        let at = position.source;
        self.resolve(pawn, |actor, kind| {
            let row = self.link(actor, kind, |e| e.row_ordinal < position.field_row_ordinal)?;
            if row.source.time_ms > at.time_ms
                || row.source.packet_id > at.packet_id
                || !self.actors.get(actor)?.active(at)
            {
                return None;
            }
            let EvidenceValue::Reference(id) = row.value? else {
                return None;
            };
            Some(id)
        })
    }
    pub fn holder(&self, item: u32, body: u32, time: u32, fresh: bool) -> Option<Holder> {
        let b = self.book;
        let player = self.body(body, time)?;
        let index = b.guns.get(&item)?.1;
        let slot = b.slot(body, index, time)?;
        if slot.contents.value != Some(item)
            || (fresh && one(b.positive.get(&(item, time))?.iter().copied()) != Some(slot))
        {
            return None;
        }
        if b.ever.get(&item)?.iter().any(|&(other, k)| {
            (other, k) != (body, index)
                && self.live(other, time)
                && b.slot(other, k, time)
                    .is_some_and(|s| s.contents.value == Some(item))
        }) {
            return None;
        }
        Some(Holder {
            body,
            player,
            slot,
            hand: b.hand(body, time),
        })
    }

    pub fn purchase(&self, id: u32, time: u32, holder: Holder) -> Option<Purchase> {
        let b = self.book;
        let buyer = one(b.seq(id, Member::Buyer).iter().copied())?;
        let asset = one(b.seq(id, Member::Purchaseable).iter().copied())?;
        let player = buyer.value?;
        let component = buyer.position.source.object_net_guid?;
        if !self.live(player, time)
            || !counters::player(&self.actors.get(player)?.class)
            || buyer.time_ms() != time
            || asset.time_ms() != time
            || asset.position.source.object_net_guid != Some(component)
            || [asset.value?, player, holder.body].contains(&component)
            || self.actors.get(component).is_some()
        {
            return None;
        }
        let read = |key| {
            b.single(id, key, time)
                .filter(|v| v.position.source.object_net_guid == Some(component))?
                .value
        };
        let fulfilled = b.fulfills.get(&id);
        Some(Purchase {
            buyer: player,
            asset: asset.value?,
            component,
            registered: b.registered.contains(&(id, component)),
            buyer_row: buyer.row(),
            asset_row: asset.row(),
            session: read(Member::Session).map(|v| v != 0),
            transaction_source: read(Member::TransactionSource).and_then(|n| n.try_into().ok()),
            payer: fulfilled.map(|v| v.0),
            fulfillment: fulfilled.map(|v| v.1),
            net: b.change(player, time),
        })
    }

    /// A late slot write needs uninterrupted identity and equipment links
    /// from the ownership packet through the first contents observation.
    pub fn late_holder(&self, id: u32, owner: Write) -> Option<Holder> {
        let b = self.book;
        let body = owner.value?;
        let start = owner.time_ms();
        if value(b.single(id, Member::Attachment, start)) != Some(body) {
            return None;
        }
        let slot = Member::ItemSlot(b.guns.get(&id)?.1);
        let binding = at(b.seq(body, slot), start)?;
        let writes = b.contents.get(&(body, binding.value?))?;
        let first = writes.get(writes.partition_point(|w| w.time_ms() < start))?;
        let end = first.time_ms();
        if end <= start
            || first.value != Some(id)
            || !self.live(id, end)
            || at(b.seq(id, Member::Owner), end) != Some(owner)
            || b.positive.range((id, start)..(id, end)).next().is_some()
        {
            return None;
        }
        for member in [Member::Instigator, Member::Attachment] {
            if b.seq(id, member)
                .iter()
                .any(|w| (start..=end).contains(&w.time_ms()) && w.value != Some(body))
            {
                return None;
            }
        }
        let mut holder = self.holder(id, body, end, true)?;
        if holder.slot.binding != binding || self.body(body, start) != Some(holder.player) {
            return None;
        }
        for (actor, kind, expected) in [
            (body, EvidenceKind::PlayerState, holder.player),
            (holder.player, EvidenceKind::SpawnedCharacter, body),
        ] {
            if b.bindings.get(&(actor, kind))?.iter().any(|e| {
                e.source.time_ms > start
                    && e.source.time_ms <= end
                    && e.value != Some(EvidenceValue::Reference(expected))
            }) {
                return None;
            }
        }
        holder.hand = b.hand(body, start);
        Some(holder)
    }

    pub fn departure(&self, sender: Holder, owner: Write) -> Option<Slot> {
        let b = self.book;
        let item = owner.actor();
        let start = owner.time_ms();
        let writes = b.contents.get(&(sender.body, sender.slot.binding.value?))?;
        let time = writes
            .get(writes.partition_point(|v| v.time_ms() < start))?
            .time_ms();
        let current = b.slot(sender.body, sender.slot.index, time)?;
        let departure = one(b.departures.get(&(item, time))?.iter().copied())?;
        if current.binding != sender.slot.binding
            || current.contents.value == Some(item)
            || b.seq(item, Member::Owner).iter().any(|w| {
                w.time_ms() > start
                    && w.time_ms() <= time
                    && !matches!(self.kind(w.value), Kind::Flight | Kind::Ground)
            })
        {
            return None;
        }
        if departure == current {
            return Some(current);
        }
        if start != time
            || self.kind(owner.value) != Kind::Flight
            || departure.binding != current.binding
            || departure.index != current.index
            || departure.body != current.body
            || departure.contents.value != Some(0)
            || during(writes, time) != [departure.contents, current.contents]
        {
            return None;
        }
        // One packet may clear the old item and confirm its replacement.
        let replacement = current.contents.value.filter(|&id| id != 0)?;
        let pickup = one(b.picked.get(&(replacement, time))?.iter().copied())?;
        let receipt = b.single(replacement, Member::Owner, time)?;
        let holder = self.holder(replacement, sender.body, time, true)?;
        let order = [
            departure.contents,
            owner,
            pickup.first,
            current.contents,
            receipt,
        ];
        let ordered = order.windows(2).all(|p| {
            p[0].row() < p[1].row()
                && p[0].position.source.packet_id <= p[1].position.source.packet_id
        });
        (ordered
            && pickup.first.actor() == sender.body
            && pickup.player == Some(sender.player)
            && pickup.last_row < current.contents.row()
            && self.live(replacement, time)
            && holder.slot == current
            && holder.player == sender.player
            && receipt.value == Some(sender.body)
            && [Member::Instigator, Member::Attachment]
                .into_iter()
                .all(|m| value(b.single(replacement, m, time)) == receipt.value))
        .then_some(departure)
    }
}
