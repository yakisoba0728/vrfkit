//! Project each ordered Owner history. Retain all original edges, including
//! rejected proofs. Other independent evidence cannot fill a missing link.
use super::{
    index::{View, at, one, prior, value},
    *,
};
use crate::gameplay::{MatchSummary, combat, summary::association::associate};
use std::collections::BTreeMap;

mod joins;

impl View<'_> {
    fn proxy(&self, owner: Write, kind: Kind) -> Option<Proxy> {
        let actor = owner.value?;
        let t = owner.time_ms();
        if !self.live(actor, t)
            || self.actors.get(actor)?.opened.time != t
            || one(self.book.owners.get(&(actor, t))?.iter().copied()) != Some(owner)
        {
            return None;
        }
        let member = if kind == Kind::Flight {
            Member::FlightItem
        } else {
            Member::GroundItem
        };
        let reference = one(self.book.seq(actor, member).iter().copied())?;
        if reference.time_ms() != t
            || reference.value != Some(owner.actor())
            || !self.live(owner.actor(), t)
        {
            return None;
        }
        let closed = self.close(actor);
        Some(Proxy {
            actor: self.generation(actor)?,
            kind,
            reference,
            last_owner: self.book.single(actor, Member::LastOwner, t),
            silent: self.book.single(actor, Member::Silent, t),
            closed_ms: closed.map(|c| c.time),
            close_row: closed.map(|c| c.ordinal),
            relaunch_call: None,
        })
    }

    fn pull(
        &self,
        item: Generation,
        ground: Proxy,
        end: Option<u32>,
        relaunch: Option<Proxy>,
    ) -> Option<Pull> {
        let b = self.book;
        let t = ground.closed_ms?;
        if end.is_some_and(|e| e <= t) || !self.live(item.guid, t) {
            return None;
        }
        let start = one(b.pulling.get(&(item.guid, t))?.iter().copied())?;
        if value(b.single(item.guid, Member::Attachment, t)) != Some(0) {
            return None;
        }
        let passive = start.actor();
        let body = value(prior(b.seq(passive, Member::Owner), start.row()))?;
        if !self.live(passive, t)
            || body == 0
            || [Member::Instigator, Member::Creator]
                .into_iter()
                .any(|k| value(prior(b.seq(passive, k), start.row())) != Some(body))
        {
            return None;
        }
        let player = self.body_before(body, start.position)?;
        let seq = b.seq(passive, Member::Pulled);
        let pos = seq.partition_point(|w| w.row() < start.row());
        if pos != 0 && seq[pos - 1].value != Some(0) {
            return None;
        }
        let clear = seq.get(pos + 1).copied();
        if let Some(flight) = relaunch {
            let c = clear?;
            let t = end?;
            if c.value != Some(0)
                || c.time_ms() < t
                || flight.closed_ms.is_some_and(|v| c.time_ms() >= v)
                || value(at(b.seq(item.guid, Member::Attachment), t.checked_sub(1)?)) != Some(0)
            {
                return None;
            }
        } else if clear.is_some_and(|c| c.value != Some(0) || Some(c.time_ms()) != end) {
            return None;
        }
        let ended_ms =
            end.filter(|&ms| clear.is_some() || self.close(passive).is_some_and(|c| c.time == ms));
        Some(Pull {
            item,
            ability: self.generation(passive)?,
            ground: ground.actor,
            body,
            player,
            start,
            origin: b
                .origins
                .get(&(passive, t))
                .and_then(|v| one(v.iter().copied())),
            target: b.single(passive, Member::UsableTarget, t),
            clear,
            receipt_row: None,
            ended_ms,
            relaunch: relaunch.map(|p| p.actor),
        })
    }

    fn release(&self, item: Generation, w: Write, sender: Holder, target: Kind) -> Option<Release> {
        let t = w.time_ms();
        let restriction = self.book.single(item.guid, Member::Restriction, t)?;
        let outgoing_slot = self.departure(sender, w)?;
        if restriction.value != Some(sender.body)
            || restriction.position.source.packet_id != w.position.source.packet_id
            || restriction.row() <= w.row()
            || w.value == Some(sender.body)
        {
            return None;
        }
        let inputs = self
            .book
            .output
            .inputs
            .iter()
            .copied()
            .filter(|i| {
                let when = i.position.source.time_ms;
                i.body == sender.body
                    && i.player == sender.player
                    && match i.action {
                        InputAction::ButtonSixPressed => when.abs_diff(t) <= 50,
                        InputAction::Relinquish(gun) => gun == item.guid && when == t,
                    }
            })
            .collect();
        Some(Release {
            item,
            owner: w,
            sender,
            phase: self.phase(t),
            target,
            restriction,
            outgoing_slot,
            death: None,
            inputs,
        })
    }

    fn storage(&self, item: Generation, w: Write, sender: Holder) -> Option<Storage> {
        let t = w.time_ms();
        let marker = self.book.single(item.guid, Member::MoveToStorage, t)?;
        let flag = self.book.single(item.guid, Member::Persistent, t)?;
        if marker.value != Some(1)
            || flag.value != Some(1)
            || self.phase(t) != Some(RoundPhase::Reset)
        {
            return None;
        }
        let departure = self
            .departure(sender, w)
            .filter(|s| s.contents.value == Some(0) && s.contents.time_ms() == t);
        Some(Storage {
            item,
            start: w,
            marker,
            flag,
            previous: sender,
            end: None,
            returned: None,
            rounds_later: None,
            prior_death: None,
            revival_rows: Vec::new(),
            departure,
        })
    }
}

struct Track<'v, 'a> {
    view: &'v View<'a>,
    out: &'v mut History,
    item: Generation,
    kind: Kind,
    previous: Option<Write>,
    holder: Option<Holder>,
    proxy: Option<Proxy>,
    release: Option<usize>,
    storage: Option<usize>,
    proxies: Vec<Proxy>,
    edges: Vec<Edge>,
    intervals: Vec<Interval>,
    origin: Option<Holder>,
    purchase: Option<Purchase>,
    released: bool,
}

impl<'v, 'a> Track<'v, 'a> {
    fn new(view: &'v View<'a>, out: &'v mut History, item: Generation) -> Self {
        Self {
            view,
            out,
            item,
            kind: Kind::Unseen,
            previous: None,
            holder: None,
            proxy: None,
            release: None,
            storage: None,
            proxies: Vec::new(),
            edges: Vec::new(),
            intervals: Vec::new(),
            origin: None,
            purchase: None,
            released: false,
        }
    }

    fn interval(&mut self, end: Option<u32>, row: Option<u64>, pull: Option<Pull>) {
        let Some(previous) = self.previous else {
            return;
        };
        let mut interval = Interval {
            item: self.item,
            kind: self.kind,
            start_ms: previous.time_ms(),
            end_ms: end,
            start_row: previous.row(),
            end_row: row,
            holder: self.holder,
            proxy: self.proxy,
        };
        if let Some(p) = self.proxy {
            if let (Some(ms), Some(close)) = (p.closed_ms, p.close_row) {
                if end.is_none_or(|t| ms < t) {
                    self.intervals.push(Interval {
                        end_ms: Some(ms),
                        end_row: Some(close),
                        ..interval
                    });
                    interval.start_ms = ms;
                    interval.start_row = pull.map_or(close, |u| u.start.row());
                    interval.proxy = None;
                    interval.kind = if pull.is_some() {
                        Kind::Pull
                    } else {
                        Kind::Unknown
                    };
                }
            }
        } else if let Some(first) = self
            .holder
            .map(|h| h.slot.contents)
            .filter(|w| w.time_ms() > previous.time_ms())
        {
            self.intervals.push(Interval {
                kind: Kind::Unknown,
                end_ms: Some(first.time_ms()),
                end_row: Some(first.row()),
                holder: None,
                ..interval
            });
            interval.start_ms = first.time_ms();
            interval.start_row = first.row();
        }
        self.intervals.push(interval);
    }

    fn sender(&mut self, w: Write, after: Kind) -> Result<(), Issue> {
        let view = self.view;
        let id = self.item.guid;
        let body = value(self.previous).ok_or(Issue::Sender)?;
        let ms = w.time_ms().checked_sub(1).ok_or(Issue::Sender)?;
        let sender = view.holder(id, body, ms, false).ok_or(Issue::Sender)?;
        if self.holder.is_none_or(|h| h.player != sender.player)
            || [Member::Instigator, Member::Attachment]
                .into_iter()
                .any(|k| value(at(view.book.seq(id, k), ms)) != Some(body))
        {
            return Err(Issue::Sender);
        }
        if after == Kind::Zero {
            if value(view.book.single(id, Member::Instigator, w.time_ms())) != Some(0) {
                return Err(Issue::Clear);
            }
            if let Some(entry) = view.storage(self.item, w, sender) {
                self.storage = Some(self.out.storage.len());
                self.out.storage.push(entry);
            }
        } else {
            self.proxies.clear();
            let r = view
                .release(self.item, w, sender, after)
                .ok_or(Issue::Release)?;
            self.release = Some(self.out.releases.len());
            self.out.releases.push(r);
        }
        Ok(())
    }

    fn check_proxy(&self, w: Write, after: Kind, failures: &mut Vec<Issue>) -> Option<Proxy> {
        let b = self.view.book;
        let t = w.time_ms();
        let id = self.item.guid;
        let (Some(mut proxy), Some(drop)) = (
            self.view.proxy(w, after),
            self.release.and_then(|i| self.out.releases.get(i)),
        ) else {
            failures.push(Issue::Proxy);
            return None;
        };
        if self.proxies.iter().any(|p| p.actor == proxy.actor)
            || value(b.single(id, Member::Attachment, t)) != w.value
            || value(at(b.seq(id, Member::Instigator), t)) != Some(0)
            || (self.kind == Kind::Body && value(b.single(id, Member::Instigator, t)) != Some(0))
        {
            failures.push(Issue::ProxyLinks);
        }
        if after == Kind::Flight && self.kind == Kind::Ground {
            if let (Some(p), Some(block)) = (
                b.picked.get(&(id, t)).and_then(|v| one(v.iter().copied())),
                b.single(id, Member::Restriction, t),
            ) {
                if p.player.is_some()
                    && p.last_row < w.row()
                    && block.value == Some(p.first.actor())
                    && block.row() > w.row()
                    && block.position.source.packet_id == w.position.source.packet_id
                {
                    proxy.relaunch_call = Some(p);
                }
            }
        }
        if after == Kind::Ground {
            let expected = if self.proxies.len() == 1 {
                Some(drop.sender.body)
            } else {
                self.proxy
                    .and_then(|p| p.relaunch_call)
                    .map(|call| call.first.actor())
            };
            if value(proxy.last_owner) != expected
                || (expected.is_none() && !b.seq(proxy.actor.guid, Member::LastOwner).is_empty())
            {
                failures.push(Issue::LastOwner);
            }
        }
        Some(proxy)
    }

    fn check_body(
        &mut self,
        w: Write,
        pull: Option<Pull>,
        failures: &mut Vec<Issue>,
    ) -> Option<Holder> {
        let view = self.view;
        let b = view.book;
        let t = w.time_ms();
        let id = self.item.guid;
        let body = w.value?;
        let holder = view.holder(id, body, t, true).or_else(|| {
            if self.kind != Kind::Zero {
                view.late_holder(id, w)
            } else {
                None
            }
        });
        if holder.is_none()
            || value(b.single(id, Member::Instigator, t)) != Some(body)
            || value(at(b.seq(id, Member::Attachment), t)) != Some(body)
        {
            failures.push(Issue::Holder);
            return None;
        }
        let holder = holder?;
        match self.kind {
            Kind::Unseen => {
                if view.actors.get(id).is_none_or(|a| a.opened.time != t) {
                    failures.push(Issue::Origin);
                } else if failures.is_empty() {
                    self.origin = Some(holder);
                    self.purchase = view.purchase(id, t, holder);
                }
            }
            Kind::Zero => {
                if let Some(s) = self
                    .storage
                    .and_then(|k| self.out.storage.get_mut(k))
                    .filter(|s| {
                        value(b.single(id, Member::Persistent, t)) == Some(0)
                            && view.phase(t) == Some(RoundPhase::RoundStart)
                            && s.previous.player == holder.player
                    })
                {
                    if failures.is_empty() {
                        s.end = Some(w);
                        s.returned = Some(holder);
                        s.rounds_later = view
                            .number(t)
                            .zip(view.number(s.start.time_ms()))
                            .and_then(|(end, start)| end.checked_sub(start));
                        self.storage = None;
                    }
                } else {
                    failures.push(Issue::Return);
                }
            }
            _ => {
                if let Some(receipt) = self.receipt(w, holder, pull) {
                    if failures.is_empty() {
                        if let (Some(p), Some(last)) = (receipt.pull, self.out.pulls.last_mut()) {
                            *last = p;
                        }
                        self.out.receipts.push(receipt);
                    }
                } else {
                    failures.push(Issue::Receipt);
                }
            }
        }
        Some(holder)
    }

    fn receipt(&self, w: Write, holder: Holder, mut pull: Option<Pull>) -> Option<Receipt> {
        let b = self.view.book;
        let id = self.item.guid;
        let t = w.time_ms();
        let release = self.release?;
        let sender = self.out.releases.get(release)?.sender;
        let pickup = one(b.picked.get(&(id, t))?.iter().copied())?;
        let source = b.single(id, Member::Instigator, t)?;
        let attachment = b.single(id, Member::Attachment, t)?;
        if pickup.first.actor() != holder.body
            || pickup.player != Some(holder.player)
            || pickup.last_row >= w.row().min(holder.slot.contents.row())
            || source.value != Some(holder.body)
            || attachment.value != Some(holder.body)
        {
            return None;
        }
        let route = if let Some(p) = &mut pull {
            if p.body != holder.body || p.player != holder.player || p.clear.is_none() {
                return None;
            }
            p.receipt_row = Some(pickup.first.row());
            Route::Pull
        } else if self.proxies.is_empty() {
            Route::Direct
        } else if self.kind == Kind::Flight {
            Route::Air
        } else if self.proxies.len() > 2 {
            Route::Reland
        } else {
            Route::Ground
        };
        let previous_item = t
            .checked_sub(1)
            .and_then(|prior| b.slot(holder.body, holder.slot.index, prior))
            .and_then(|s| s.contents.value)
            .filter(|v| b.guns.contains_key(v));
        let same_class_slot =
            previous_item.is_some_and(|prior| b.guns.get(&prior) == b.guns.get(&id));
        let end = t.saturating_add(50);
        let mut seq = b.seq(holder.body, Member::Hand);
        if at(seq, end).is_none() {
            seq = b.seq(holder.body, Member::LegacyHand);
        }
        let equip_within_50 = seq
            [seq.partition_point(|v| v.time_ms() < t)..seq.partition_point(|v| v.time_ms() <= end)]
            .iter()
            .find(|v| v.value == Some(id))
            .copied();
        let revival_rows = b
            .raised
            .get(&holder.body)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&i| self.out.releases[release].owner.row() < i && i < pickup.first.row())
            .collect();
        Some(Receipt {
            item: self.item,
            route,
            release,
            pickup,
            holder,
            owner: w,
            source,
            attachment,
            proxies: self.proxies.clone(),
            pull,
            phase: self.view.phase(t),
            relation: b.relation(sender.player, holder.player, pickup.first.position),
            previous_item,
            replacement: Replacement::None,
            same_class_slot,
            same_class_ground: 0,
            equip_within_50,
            restriction: at(b.seq(id, Member::Restriction), t),
            revival_rows,
        })
    }

    fn advance(&mut self, w: Write) {
        use Kind::*;
        let before = self.kind;
        let after = self.view.kind(w.value);
        let t = w.time_ms();
        let id = self.item.guid;
        let mut failures = Vec::new();
        if !matches!(
            (before, after),
            (Body, Zero | Flight | Body)
                | (Ground, Flight | Body)
                | (Flight, Ground | Body)
                | (Zero | Unseen, Body)
        ) {
            failures.push(Issue::Transition);
        }
        if self.view.book.single(id, Member::Owner, t) != Some(w)
            || !self.view.live(id, t)
            || self.previous.is_some_and(|v| v.time_ms() >= t)
        {
            failures.push(Issue::Lifetime);
        }
        let mut pull = None;
        let release_count = self.out.releases.len();
        if before == Body {
            if let Err(issue) = self.sender(w, after) {
                failures.push(issue);
            }
        }
        let proxy = if matches!(after, Flight | Ground) {
            self.check_proxy(w, after, &mut failures)
        } else {
            None
        };
        if let Some(prior) = self.proxy.filter(|p| p.closed_ms != Some(t)) {
            if before == Ground && (after == Body || proxy.is_some() && failures.is_empty()) {
                pull = self.view.pull(self.item, prior, Some(t), proxy);
            }
            if let Some(p) = pull {
                self.out.pulls.push(p);
            } else {
                failures.push(Issue::ProxyClose);
            }
        }
        let holder = if after == Body {
            self.check_body(w, pull, &mut failures)
        } else {
            None
        };
        let ok = failures.is_empty();
        self.edges.push(Edge {
            item: self.item,
            position: w,
            previous: self.previous,
            before,
            after,
            holder,
            proxy,
            failures,
        });
        self.interval(Some(t), Some(w.row()), pull);
        self.previous = Some(w);
        if !ok {
            self.out.releases.truncate(release_count);
            self.kind = Unknown;
            self.holder = None;
            self.proxy = None;
            self.release = None;
            self.storage = None;
            self.proxies.clear();
            return;
        }
        self.released |= before == Body && after != Zero;
        if let Some(p) = proxy {
            self.proxies.push(p);
        }
        if after == Body {
            self.proxies.clear();
            self.release = None;
        }
        self.holder = holder;
        self.proxy = proxy;
        self.kind = after;
    }

    fn terminal(&self, first: Option<Write>) -> Terminal {
        let view = self.view;
        let close = view.close(self.item.guid);
        let time_ms = close.map(|c| c.time);
        let phase = time_ms.and_then(|ms| view.phase(ms));
        let buy_close = self.kind == Kind::Body
            && !self.released
            && phase == Some(RoundPhase::RoundStart)
            && first.is_some_and(|w| {
                view.phase(w.time_ms()) == phase
                    && view.number(w.time_ms()) == time_ms.and_then(|t| view.number(t))
            });
        let money = self
            .purchase
            .and_then(|p| view.book.change(p.buyer, time_ms?));
        let opening_reversal = self
            .purchase
            .and_then(|p| p.net)
            .zip(money)
            .map(|(a, b)| a.delta < 0 && b.delta == -a.delta);
        Terminal {
            kind: self.kind,
            close_row: close.map(|c| c.ordinal),
            time_ms,
            phase,
            buy_close,
            money,
            opening_reversal,
        }
    }

    fn finish(mut self, weapon: &'static str, slot: u8) -> Item {
        let id = self.item.guid;
        let b = self.view.book;
        let owners = b.seq(id, Member::Owner);
        for &w in owners {
            self.advance(w);
        }
        let terminal = self.terminal(owners.first().copied());
        let pull = self
            .proxy
            .filter(|_| self.kind == Kind::Ground)
            .and_then(|proxy| self.view.pull(self.item, proxy, terminal.time_ms, None));
        if let Some(p) = pull {
            self.out.pulls.push(p);
        }
        self.interval(terminal.time_ms, terminal.close_row, pull);
        let mut writes: Vec<_> = b
            .fields
            .range((id, Member::Owner)..=(id, Member::TransactionSource))
            .flat_map(|(_, seq)| seq.iter().copied())
            .collect();
        writes.sort_unstable_by_key(|w| w.row());
        Item {
            generation: self.item,
            weapon,
            slot,
            origin: self.origin,
            purchase: self.purchase,
            edges: self.edges,
            intervals: self.intervals,
            terminal,
            writes,
        }
    }
}

pub(super) fn assemble(
    view: &View<'_>,
    game: Option<&MatchSummary>,
    combat: Option<&combat::History>,
) -> History {
    let mut out = History::default();
    let mut guns = Vec::new();
    for (&actor, &(weapon, slot)) in &view.book.guns {
        if let Some(item) = view.generation(actor) {
            guns.push((item, weapon, slot));
        } else {
            out.refused
                .extend(view.book.seq(actor, Member::Owner).iter().map(|w| w.row()));
        }
    }
    guns.sort_unstable_by_key(|g| g.0.opening);
    for (item, weapon, slot) in guns {
        let first = view.book.seq(item.guid, Member::Owner).first();
        if first
            .and_then(|w| w.value)
            .and_then(|body| view.actors.get(body))
            .is_some_and(|a| a.class.as_ref() == capture::DECOY)
        {
            out.decoys.push(item);
            continue;
        }
        let track = Track::new(view, &mut out, item);
        let entry = track.finish(weapon, slot);
        out.items.push(entry);
    }
    joins::link(view, &mut out, game, combat);
    out
}
