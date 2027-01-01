#![forbid(unsafe_code)]

//! Telekinesis uses an independent ownership chain. A lift can be valid
//! even if it never ends in a confirmed weapon receipt.
use super::{
    book::{at, one, prior, value},
    declarations::PASSIVE,
    view::View,
    *,
};
use crate::classes::Asset;

impl View<'_> {
    fn next_pulled(&self, start: Write) -> Option<Write> {
        let writes = self.book.seq(start.actor(), Member::Pulled);
        writes
            .get(writes.partition_point(|w| w.row() <= start.row()))
            .copied()
    }
    pub fn lift(&self, start: Write) -> Option<Lift> {
        let id = start.value.filter(|&id| id != 0)?;
        let passive = start.actor();
        let time = start.time_ms();
        let source = start.position.source;
        let b = self.book;
        let target_actor = self.actors.get(id)?;
        let ability = self.actors.get(passive)?;
        if ability.class.as_ref() != PASSIVE
            || !ability.active(source)
            || !target_actor.active(source)
            || !self.live(id, time)
            || !self.live(passive, time)
            || one(b.pulling.get(&(id, time))?.iter().copied()) != Some(start)
            || b.single(passive, Member::Pulled, time) != Some(start)
            || prior(b.seq(passive, Member::Pulled), start.row())
                .is_some_and(|w| w.value != Some(0))
        {
            return None;
        }
        let kind = match Asset::identify(&target_actor.class)? {
            Asset::Other("Spike") => LiftKind::Spike,
            Asset::Primary(_) | Asset::Sidearm(_) if b.guns.contains_key(&id) => LiftKind::Gun,
            _ => return None,
        };
        let read = |key| {
            prior(b.seq(passive, key), start.row()).filter(|w| {
                w.position.precedes(start.position) && w.value.is_some_and(|id| id != 0)
            })
        };
        let owner = read(Member::Owner)?;
        let body = owner.value?;
        let instigator = read(Member::Instigator).filter(|v| v.value == owner.value)?;
        let creator = read(Member::Creator).filter(|v| v.value == owner.value)?;
        let player = self.body_before(body, start.position)?;
        let origin = b
            .origins
            .get(&(passive, time))
            .and_then(|v| one(v.iter().copied()))
            .filter(|o| {
                !b.invalid_origins.contains(&(passive, time))
                    && o.position.source == source
                    && o.position.field_row_ordinal < start.row()
            });
        let target = b
            .single(passive, Member::UsableTarget, time)
            .filter(|w| w.position.source == source && w.row() < start.row());
        let clear = self.next_pulled(start).filter(|v| {
            v.value == Some(0)
                && start.position.precedes(v.position)
                && ability.active(v.position.source)
        });
        let pickup = clear
            .and_then(|w| one(b.picked.get(&(id, w.time_ms()))?.iter().copied()))
            .filter(|p| {
                p.first.actor() == body
                    && p.player == Some(player)
                    && start.position.precedes(p.first.position)
                    && target_actor.active(p.first.position.source)
            });
        Some(Lift {
            ability: self.generation(passive)?,
            item: self.generation(id)?,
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
            closed_ms: target_actor.closed.map(|s| s.time),
            close_row: target_actor.closed.map(|s| s.ordinal),
        })
    }

    pub fn pull(
        &self,
        item: Generation,
        ground: Proxy,
        end: Option<u32>,
        relaunch: Option<Proxy>,
        terminal: bool,
    ) -> Option<Pull> {
        let b = self.book;
        let time = ground.closed_ms?;
        if end.is_some_and(|t| t <= time)
            || value(b.single(item.guid, Member::Attachment, time)) != Some(0)
        {
            return None;
        }
        let start = one(b.pulling.get(&(item.guid, time))?.iter().copied())?;
        let lift = self.lift(start)?;
        let clear = lift.clear;
        if lift.kind != LiftKind::Gun || lift.item != item || self.next_pulled(start) != clear {
            return None;
        }
        if let Some(flight) = relaunch {
            let cleared = clear?.time_ms();
            let next = end?;
            if cleared < next
                || flight.closed_ms.is_some_and(|t| cleared >= t)
                || value(at(
                    b.seq(item.guid, Member::Attachment),
                    next.checked_sub(1)?,
                )) != Some(0)
            {
                return None;
            }
        } else if let Some(stop) = clear {
            let next = end?;
            if stop.time_ms() != next
                && !(terminal && lift.closed_ms == Some(next) && stop.time_ms() > next)
            {
                return None;
            }
        }
        let ended_ms = end.filter(|&ms| {
            clear.is_some() || self.close(start.actor()).is_some_and(|s| s.time == ms)
        });
        Some(Pull {
            item,
            ability: lift.ability,
            ground: ground.actor,
            body: lift.body,
            player: lift.player,
            start,
            origin: lift.origin,
            target: lift.target,
            clear,
            receipt_row: None,
            ended_ms,
            relaunch: relaunch.map(|p| p.actor),
        })
    }
}
