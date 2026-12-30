#![forbid(unsafe_code)]

//! Queries keep missing, ambiguous and explicitly cleared evidence distinct.
use super::{book::one, *};
use std::collections::{BTreeMap, BTreeSet};

impl History {
    pub fn item(&self, generation: Generation) -> Option<&Item> {
        self.items.iter().find(|i| i.generation == generation)
    }
    pub fn for_player(&self, player: u32) -> impl Iterator<Item = &Receipt> {
        self.receipts
            .iter()
            .filter(move |r| r.holder.player == player)
    }
    pub fn for_item(&self, id: Generation) -> impl Iterator<Item = &Receipt> {
        self.receipts.iter().filter(move |r| r.item == id)
    }
    pub fn by_buyer(&self, player: u32) -> impl Iterator<Item = &Item> {
        self.items
            .iter()
            .filter(move |item| item.purchase.is_some_and(|p| p.buyer == player))
    }
    pub fn by_request_payer(&self, player: u32) -> impl Iterator<Item = &Item> {
        self.items
            .iter()
            .filter(move |item| item.purchase.is_some_and(|p| p.payer == Some(player)))
    }
    pub fn releases_by(&self, player: u32) -> impl Iterator<Item = &Release> {
        self.releases
            .iter()
            .filter(move |r| r.sender.player == player)
    }
    pub fn replacement_release(&self, receipt: &Receipt) -> Option<&Release> {
        let previous = receipt.previous_item?;
        let holder = receipt.holder;
        if !matches!(
            receipt.replacement,
            Replacement::Explicit | Replacement::Unmarked
        ) || !self.receipts.contains(receipt)
        {
            return None;
        }
        one(self.releases_by(holder.player).filter(|r| {
            r.item.guid == previous
                && r.owner.time_ms() == receipt.owner.time_ms()
                && r.sender.body == holder.body
                && r.sender.slot.index == holder.slot.index
                && r.outgoing_slot.binding == holder.slot.binding
        }))
    }
    pub fn held_at(&self, player: u32, ms: u32) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(move |item| {
            item.at(ms)
                .and_then(|s| s.holder)
                .is_some_and(|h| h.player == player)
        })
    }
    pub fn hand_evidence(&self, body: u32, ms: u32) -> Option<Write> {
        let end = self.hand_writes.partition_point(|w| w.time_ms() <= ms);
        let mut fallback = None;
        for &hand in self.hand_writes[..end]
            .iter()
            .rev()
            .filter(|w| w.actor() == body)
        {
            if hand.member == Member::Hand {
                return Some(hand);
            }
            fallback.get_or_insert(hand);
        }
        fallback
    }
    pub fn equipped_at(&self, player: u32, ms: u32) -> impl Iterator<Item = &Item> {
        self.held_at(player, ms).filter(move |item| {
            let hand = item
                .at(ms)
                .and_then(|s| s.holder)
                .and_then(|h| self.hand_evidence(h.body, ms));
            hand.and_then(|w| w.value) == Some(item.generation.guid)
        })
    }
    pub fn lifts_by(&self, player: u32) -> impl Iterator<Item = &Lift> {
        self.lifts.iter().filter(move |lift| lift.player == player)
    }
    pub fn receipt_for_lift(&self, lift: &Lift) -> Option<&Receipt> {
        if lift.kind != LiftKind::Gun {
            return None;
        }
        one(self.for_item(lift.item).filter(|r| {
            r.holder.player == lift.player
                && r.holder.body == lift.body
                && r.pull
                    .is_some_and(|p| p.ability == lift.ability && p.start == lift.start)
        }))
    }
    pub fn complete_storage(&self) -> impl Iterator<Item = &Storage> {
        self.storage.iter().filter(|v| v.complete())
    }
    pub fn unconfirmed(&self) -> impl Iterator<Item = &Pickup> {
        let items = self
            .items
            .iter()
            .map(|i| i.generation.guid)
            .collect::<BTreeSet<_>>();
        let claimed = self
            .receipts
            .iter()
            .map(|r| r.pickup.first.row())
            .collect::<BTreeSet<_>>();
        self.pickups.iter().filter(move |p| {
            !claimed.contains(&p.first.row()) && p.first.value.is_some_and(|id| items.contains(&id))
        })
    }
    pub fn unconfirmed_evidence(&self) -> impl Iterator<Item = UnconfirmedEvidence<'_>> {
        let mut flights = BTreeMap::new();
        let mut closing = BTreeMap::new();
        for item in &self.items {
            if let Some(end) = item.terminal.close_row.zip(item.terminal.time_ms) {
                closing.insert(item.generation, end);
            }
            for e in &item.edges {
                if !e.verified()
                    || e.item != item.generation
                    || e.before != Kind::Ground
                    || e.after != Kind::Flight
                {
                    continue;
                }
                if let Some(call) = e
                    .proxy
                    .and_then(|p| p.relaunch_call)
                    .filter(|p| p.first.value == Some(e.item.guid))
                {
                    flights
                        .entry(call.first.row())
                        .and_modify(|slot| *slot = None)
                        .or_insert(Some(e));
                }
            }
        }
        let mut lifts = BTreeMap::new();
        for lift in &self.lifts {
            let (Some(call), Some(clear), Some(end)) = (lift.pickup, lift.clear, lift.close_row)
            else {
                continue;
            };
            let at = call.first.time_ms();
            if lift.kind == LiftKind::Gun
                && call.first.value == Some(lift.item.guid)
                && clear.time_ms() == at
                && lift.closed_ms == Some(at)
                && closing.get(&lift.item) == Some(&(end, at))
            {
                lifts
                    .entry(call.first.row())
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some(lift));
            }
        }
        self.unconfirmed().map(move |call| {
            let row = call.first.row();
            let relaunch = flights
                .get(&row)
                .copied()
                .flatten()
                .filter(|e| e.proxy.and_then(|p| p.relaunch_call).as_ref() == Some(call));
            let lift_at_close = lifts
                .get(&row)
                .copied()
                .flatten()
                .filter(|l| l.pickup.as_ref() == Some(call));
            UnconfirmedEvidence {
                call,
                relaunch,
                lift_at_close,
            }
        })
    }
}
