//! Positive telekinesis references are evidence even when a gun never
//! reaches a recipient or the target is a Spike.

use super::{
    Generation, Lift, LiftKind, Member, Pickup, Write, capture,
    index::{View, one, prior},
};
use crate::gameplay::classes::Asset;

impl View<'_> {
    pub(super) fn next_pulled(&self, start: Write) -> Option<Write> {
        let seq = self.book.seq(start.actor(), Member::Pulled);
        seq.get(seq.partition_point(|w| w.row() <= start.row()))
            .copied()
    }

    pub(super) fn lift(&self, start: Write) -> Option<Lift> {
        let id = start.value.filter(|&v| v != 0)?;
        let passive = start.actor();
        let ms = start.time_ms();
        let source = start.position.source;
        let b = self.book;
        let target_actor = self.actors.get(id)?;
        let ability = self.actors.get(passive)?;
        if ability.class.as_ref() != capture::PASSIVE
            || !ability.active(source)
            || !target_actor.active(source)
            || !self.live(id, ms)
            || !self.live(passive, ms)
            || one(b.pulling.get(&(id, ms))?.iter().copied()) != Some(start)
            || b.single(passive, Member::Pulled, ms) != Some(start)
            || prior(b.seq(passive, Member::Pulled), start.row())
                .is_some_and(|w| w.value != Some(0))
        {
            return None;
        }
        let kind = match Asset::identify(&target_actor.class)? {
            Asset::Primary(_) | Asset::Sidearm(_) if b.guns.contains_key(&id) => LiftKind::Gun,
            Asset::Other("Spike") => LiftKind::Spike,
            _ => return None,
        };
        let earlier = |member| {
            prior(b.seq(passive, member), start.row())
                .filter(|w| w.position.precedes(start.position) && w.value.is_some_and(|v| v != 0))
        };
        let owner = earlier(Member::Owner)?;
        let body = owner.value?;
        let instigator = earlier(Member::Instigator).filter(|w| w.value == Some(body))?;
        let creator = earlier(Member::Creator).filter(|w| w.value == Some(body))?;
        let player = self.body_before(body, start.position)?;
        let item = self.generation(id)?;
        let origin = b
            .origins
            .get(&(passive, ms))
            .and_then(|v| one(v.iter().copied()))
            .filter(|o| {
                !b.invalid_origins.contains(&(passive, ms))
                    && o.position.source == source
                    && o.position.field_row_ordinal < start.row()
            });
        let target = b
            .single(passive, Member::UsableTarget, ms)
            .filter(|w| w.position.source == source && w.row() < start.row());
        let clear = self.next_pulled(start).filter(|w| {
            w.value == Some(0)
                && start.position.precedes(w.position)
                && ability.active(w.position.source)
        });
        let pickup = clear.and_then(|w| self.lift_call(item, body, player, start, w));
        Some(Lift {
            ability: self.generation(passive)?,
            item,
            kind,
            body,
            player,
            owner,
            instigator,
            creator,
            start,
            origin,
            target,
            clear,
            pickup,
            closed_ms: target_actor.closed.map(|c| c.time),
            close_row: target_actor.closed.map(|c| c.ordinal),
        })
    }

    fn lift_call(
        &self,
        item: Generation,
        body: u32,
        player: u32,
        start: Write,
        clear: Write,
    ) -> Option<Pickup> {
        let calls = self.book.picked.get(&(item.guid, clear.time_ms()))?;
        let call = one(calls.iter().copied())?;
        (call.first.actor() == body
            && call.player == Some(player)
            && start.position.precedes(call.first.position)
            && self
                .actors
                .get(item.guid)?
                .active(call.first.position.source))
        .then_some(call)
    }
}
