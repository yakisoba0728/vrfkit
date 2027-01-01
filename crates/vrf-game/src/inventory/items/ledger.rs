#![forbid(unsafe_code)]

//! Replay each weapon's owner writes in order, retaining even the rejected
//! transitions. Emit half-open intervals only after checking the next edge.
mod joins;
mod transfers;
use super::{
    book::{at, one, value},
    view::View,
    *,
};
use crate::{MatchSummary, combat};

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
    path: Vec<Proxy>,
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
            path: Vec::new(),
            edges: Vec::new(),
            intervals: Vec::new(),
            origin: None,
            purchase: None,
            released: false,
        }
    }
    fn interval(&mut self, end_ms: Option<u32>, end_row: Option<u64>, pull: Option<Pull>) {
        let Some(prior) = self.previous else { return };
        let mut span = Interval {
            item: self.item,
            kind: self.kind,
            start_ms: prior.time_ms(),
            end_ms,
            start_row: prior.row(),
            end_row,
            holder: self.holder,
            proxy: self.proxy,
        };
        if let Some(proxy) = self.proxy {
            if let Some((time, close)) = proxy
                .closed_ms
                .zip(proxy.close_row)
                .filter(|&(t, _)| end_ms.is_none_or(|end| t < end))
            {
                self.intervals.push(Interval {
                    end_ms: Some(time),
                    end_row: Some(close),
                    ..span
                });
                span.start_ms = time;
                span.start_row = pull.map_or(close, |p| p.start.row());
                span.proxy = None;
                span.kind = if pull.is_some() {
                    Kind::Pull
                } else {
                    Kind::Unknown
                };
            }
        } else if let Some(binding) = self
            .holder
            .map(|h| h.slot.contents)
            .filter(|w| w.time_ms() > prior.time_ms())
        {
            self.intervals.push(Interval {
                kind: Kind::Unknown,
                holder: None,
                end_ms: Some(binding.time_ms()),
                end_row: Some(binding.row()),
                ..span
            });
            span.start_ms = binding.time_ms();
            span.start_row = binding.row();
        }
        self.intervals.push(span);
    }

    fn gap(&mut self, edge: &mut Edge) -> Option<Pull> {
        let time = edge.position.time_ms();
        let previous = self.proxy.filter(|p| p.closed_ms != Some(time))?;
        if edge.before == Kind::Ground
            && (edge.after == Kind::Body || edge.proxy.is_some() && edge.verified())
        {
            if let Some(p) = self
                .view
                .pull(self.item, previous, Some(time), edge.proxy, false)
            {
                self.out.pulls.push(p);
                return Some(p);
            }
        }
        edge.failures.push(Issue::ProxyClose);
        None
    }
    fn advance(&mut self, w: Write) {
        use Kind::*;
        let time = w.time_ms();
        let before = self.kind;
        let after = self.view.kind(w.value);
        let mut edge = Edge {
            item: self.item,
            position: w,
            previous: self.previous,
            before,
            after,
            holder: None,
            proxy: None,
            failures: Vec::new(),
        };
        let allowed = matches!(
            (before, after),
            (Body, Zero | Flight | Body)
                | (Ground, Flight | Body)
                | (Flight, Ground | Body)
                | (Zero | Unseen, Body)
        );
        if !allowed {
            edge.failures.push(Issue::Transition);
        }
        if self.view.book.single(self.item.guid, Member::Owner, time) != Some(w)
            || !self.view.live(self.item.guid, time)
            || self.previous.is_some_and(|prev| prev.time_ms() >= time)
        {
            edge.failures.push(Issue::Lifetime);
        }
        let releases = self.out.releases.len();
        if before == Body {
            if let Err(why) = self.leave(w, after) {
                edge.failures.push(why);
            }
        }
        if matches!(after, Flight | Ground) {
            self.enter_proxy(&mut edge);
        }
        let pull = self.gap(&mut edge);
        if after == Body {
            self.enter_body(&mut edge, pull);
        }
        self.interval(Some(time), Some(w.row()), pull);
        self.previous = Some(w);
        if edge.verified() {
            self.released |= before == Body && after != Zero;
            if let Some(proxy) = edge.proxy {
                self.path.push(proxy);
            }
            if after == Body {
                self.path.clear();
                self.release = None;
            }
            self.holder = edge.holder;
            self.proxy = edge.proxy;
            self.kind = after;
        } else {
            self.out.releases.truncate(releases);
            self.path.clear();
            self.holder = None;
            self.proxy = None;
            self.storage = None;
            self.release = None;
            self.kind = Unknown;
        }
        self.edges.push(edge);
    }
    fn terminal(&self, opening: Option<Write>) -> Terminal {
        let close = self.view.close(self.item.guid);
        let time_ms = close.map(|s| s.time);
        let phase = time_ms.and_then(|ms| self.view.phase(ms));
        let buy_close = self.kind == Kind::Body
            && !self.released
            && phase == Some(RoundPhase::RoundStart)
            && opening.is_some_and(|w| {
                self.view.phase(w.time_ms()) == phase
                    && self.view.number(w.time_ms()) == time_ms.and_then(|t| self.view.number(t))
            });
        let money = self
            .purchase
            .and_then(|p| self.view.book.change(p.buyer, time_ms?));
        let opening_reversal = self
            .purchase
            .and_then(|p| p.net)
            .zip(money)
            .map(|(a, b)| a.delta < 0 && b.delta == -a.delta);
        Terminal {
            kind: self.kind,
            close_row: close.map(|s| s.ordinal),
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
            .and_then(|p| self.view.pull(self.item, p, terminal.time_ms, None, true));
        if let Some(p) = pull {
            self.out.pulls.push(p);
        }
        self.interval(terminal.time_ms, terminal.close_row, pull);
        let mut writes = b
            .fields
            .range((id, Member::Owner)..=(id, Member::TransactionSource))
            .flat_map(|(_, rows)| rows.iter().copied())
            .collect::<Vec<_>>();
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
    let mut guns = Vec::with_capacity(view.book.guns.len());
    for (&id, &weapon) in &view.book.guns {
        match view.generation(id) {
            Some(item) => guns.push((item, weapon)),
            None => out
                .refused
                .extend(view.book.seq(id, Member::Owner).iter().map(|v| v.row())),
        }
    }
    guns.sort_unstable_by_key(|(item, _)| item.opening);
    for (item, (weapon, slot)) in guns {
        let opening = view
            .book
            .seq(item.guid, Member::Owner)
            .first()
            .and_then(|w| w.value);
        if opening
            .and_then(|id| view.actors.get(id))
            .is_some_and(|a| a.class.as_ref() == declarations::DECOY)
        {
            out.decoys.push(item);
        } else {
            let result = Track::new(view, &mut out, item).finish(weapon, slot);
            out.items.push(result);
        }
    }
    joins::link(view, &mut out, game, combat);
    out
}
