"""Trace a firearm generation without turning a single ownership write into a receipt."""
from __future__ import annotations

from collections import Counter, defaultdict
from dataclasses import replace
from pathlib import Path

from ..parquet import Export
from . import _custody_fields as f, _custody_proxies as proxies
from ._custody_index import Index, at
from ._custody_types import (Edge, History, Interval, Item, Receipt, Release, Storage, Terminal, one, value)

TRANSITIONS = {"unseen": {"body"}, "body": {"zero", "flight", "body"}, "zero": {"body"},
               "flight": {"ground", "body"}, "ground": {"body", "flight"}}


def _release(book, generation, owner, sender, target):
    actor, ms = owner.actor, owner.time_ms
    restriction = book.single(actor, f.RESTRICT, ms)
    out = book.departure(sender, owner)
    if (not out or not restriction or restriction.value != sender.body or restriction.packet_id != owner.packet_id
            or restriction.row <= owner.row):
        return None
    inputs = tuple(note for note in book.inputs if (note.body, note.player) == (sender.body, sender.player)
                   and (note.button and abs(note.time_ms - ms) <= 50 or note.time_ms == ms and note.item == actor))
    return Release(generation, owner, sender, book.phase(ms), target, restriction, out, sender.in_hand(actor), None, inputs)


def _relation(book, previous, current, first):
    if previous == current:
        return "self"
    a, b = (book.roster.teams.player_code(who, first.clock()) for who in (previous, current))
    if a and b:
        return "ally" if a["code"] == b["code"] else "enemy"
    return None


def _receipt(book, generation, owner, holder, release, chain, pull):
    actor, ms = owner.actor, owner.time_ms
    call = one(book.picked.get((actor, ms), ()))
    source, attach = (book.single(actor, key, ms) for key in (f.SOURCE, f.ATTACH))
    if (not release or not call or call.first.actor != holder.body or call.player != holder.player
            or call.last_row >= min(owner.row, holder.slot.contents.row)
            or value(source) != holder.body or value(attach) != holder.body):
        return None
    if pull:
        if not pull.clear or (pull.body, pull.player) != (holder.body, holder.player):
            return None
        pull = replace(pull, receipt_row=call.first.row)
        route = "pull"
    elif not chain:
        route = "direct"
    elif chain[-1].kind == "flight":
        route = "air"
    else:
        route = "reland" if len(chain) > 2 else "ground"
    prior = book.slot(holder.body, holder.slot.index, ms, before=True)
    previous = prior.contents.value if prior and prior.contents.value in book.guns else None
    same = bool(previous is not None and book.guns[actor][2] == book.guns[previous][2])
    series = book.seq(holder.body, f.EQUIP)
    if not at(series, ms + 50):
        series = book.seq(holder.body, f.LEGACY_EQUIP)
    equip = next((w for w in series if ms <= w.time_ms <= ms + 50 and w.value == actor), None)
    revived = tuple(i for i in book.raised.get(holder.body, ()) if release.owner.row < i < call.first.row)
    return Receipt(generation, route, release, call, holder, owner, source, attach, tuple(chain), pull, book.phase(ms),
                   _relation(book, release.sender.player, holder.player, call.first), previous, "none", same, 0,
                   holder.in_hand(actor), equip, at(book.seq(actor, f.RESTRICT), ms), revived)


class PathHistory:
    """A broken chain is never bridged by a later, otherwise plausible change."""
    def __init__(self, index, guid):
        self.index = index
        self.item = index.generation(guid)
        self.owners = index.seq(guid, f.OWNER)
        self.receipts, self.releases, self.storage, self.pulls = [], [], [], []
        self.edges, self.intervals, self.chain = [], [], []
        self.origin = self.purchase = self.previous = None
        self.holder = self.proxy = self.outgoing = self.stored = None
        self.kind = "unseen"

    def _interval(self, end_ms, end_row, pull):
        before = self.previous
        if not before:
            return

        def add(kind, start, end, a, b, holder=None, proxy=None):
            self.intervals.append(Interval(self.item, kind, start, end, a, b, holder, proxy))

        if self.proxy and self.proxy.closed_ms is not None and (end_ms is None or self.proxy.closed_ms < end_ms):
            close = self.proxy.closed_ms
            add(self.kind, before.time_ms, close, before.row, self.proxy.close_row, proxy=self.proxy)
            add("pull" if pull else "unknown", close, end_ms, pull.start.row if pull else self.proxy.close_row, end_row)
        else:
            if self.holder and self.holder.slot.contents.time_ms > before.time_ms:
                later = self.holder.slot.contents
                add("unknown", before.time_ms, later.time_ms, before.row, later.row)
                before = later
            add(self.kind, before.time_ms, end_ms, before.row, end_row, self.holder, self.proxy)

    def _leave(self, owner, target, errors):
        book, ms, actor, who = self.index, owner.time_ms, owner.actor, self.previous.value
        sender = book.holder(actor, who, ms, before=True)
        if (not self.holder or not sender or self.holder.player != sender.player
                or any(value(at(book.seq(actor, k), ms, before=True)) != who for k in (f.SOURCE, f.ATTACH))):
            errors.append("sender")
        elif target != "zero":
            self.chain.clear()
            self.outgoing = _release(book, self.item, owner, sender, target)
            if not self.outgoing or owner.value == who:
                errors.append("release")
        elif value(book.single(actor, f.SOURCE, ms)) != 0:
            errors.append("clear")
        else:
            flag, marker = (book.single(actor, k, ms) for k in (f.PERSIST, f.STORE))
            if value(marker) is True and value(flag) is True and book.phase(ms) == 2:
                out = book.slot(who, sender.slot.index, ms)
                if (not out or out.contents.value != 0 or out.contents.time_ms != ms or out.binding != sender.slot.binding
                        or one(book.departures.get((actor, ms), ())) != out):
                    out = None
                self.stored = Storage(self.item, owner, marker, flag, sender, None, None, None, departure=out)
                self.storage.append(self.stored)

    def _proxy(self, owner, target, errors):
        book, ms, actor = self.index, owner.time_ms, owner.actor
        proxy = proxies.resolve(book, owner, target)
        if not proxy or not self.outgoing:
            errors.append("proxy")
            return None
        if (any(prior.actor == proxy.actor for prior in self.chain)
                or value(book.single(actor, f.ATTACH, ms)) != owner.value
                or value(at(book.seq(actor, f.SOURCE), ms)) != 0
                or self.kind == "body" and value(book.single(actor, f.SOURCE, ms)) != 0):
            errors.append("proxy_links")
        if target == "flight" and self.kind == "ground":
            call = one(book.picked.get((actor, ms), ()))
            block = book.single(actor, f.RESTRICT, ms)
            if (call and call.player and call.last_row < owner.row and value(block) == call.first.actor
                    and block.row > owner.row and block.packet_id == owner.packet_id):
                proxy = proxy._replace(relaunch_call=call)
        if target == "ground":
            relaunch = self.proxy and self.proxy.relaunch_call
            last = self.outgoing.sender.body if len(self.chain) == 1 else relaunch and relaunch.first.actor
            if value(proxy.last_owner) != last or last is None and book.seq(owner.value, "LastOwner"):
                errors.append("last_owner")
        return proxy

    def _receive(self, owner, pull, errors):
        book, actor, ms, who = self.index, owner.actor, owner.time_ms, owner.value
        holder = book.holder(actor, who, ms)
        if not holder and self.kind != "zero":
            holder = book.delayed(owner)
        if (not holder or value(book.single(actor, f.SOURCE, ms)) != who or value(at(book.seq(actor, f.ATTACH), ms)) != who):
            errors.append("holder")
            return None
        if self.kind == "unseen":
            if book.actors.opens[actor]["time_ms"] != ms:
                errors.append("origin")
            elif not errors:
                self.origin, self.purchase = holder, book.purchase(owner, holder)
        elif self.kind == "zero":
            if (not self.stored or value(book.single(actor, f.PERSIST, ms)) is not False
                    or book.phase(ms) != 3 or self.stored.previous.player != holder.player):
                errors.append("return")
            elif not errors:
                turns = book.number(ms) - book.number(self.stored.start.time_ms)
                self.storage[-1] = self.stored._replace(end=owner, returned=holder, rounds_later=turns)
                self.stored = None
        else:
            result = _receipt(book, self.item, owner, holder, self.outgoing, self.chain, pull)
            if not result:
                errors.append("receipt")
            elif not errors:
                self.receipts.append(result)
                if pull:
                    self.pulls[-1] = result.pull
        return holder

    def _advance(self, owner):
        index, ms = self.index, owner.time_ms
        target = index.kind(owner.value)
        errors = []
        if target not in TRANSITIONS.get(self.kind, ()):
            errors.append("transition")
        if (index.single(owner.actor, f.OWNER, ms) != owner or not index.live(owner.actor, ms)
                or self.previous and self.previous.time_ms >= ms):
            errors.append("lifetime")
        if self.kind == "body":
            self._leave(owner, target, errors)
        proxy = self._proxy(owner, target, errors) if target in ("flight", "ground") else None
        pull = None
        if self.proxy and self.proxy.closed_ms != ms:
            if self.kind == "ground" and (target == "body" or proxy and not errors):
                pull = proxies.pull(index, self.item, self.proxy, ms, proxy)
            if pull:
                self.pulls.append(pull)
            else:
                errors.append("proxy_close")
        holder = self._receive(owner, pull, errors) if target == "body" else None
        self.edges.append(Edge(self.item, owner, self.previous, self.kind, target, holder, proxy, tuple(errors)))
        self._interval(ms, owner.row, pull)
        self.previous = owner
        if errors:
            self.kind = "unknown"
            self.chain.clear()
            self.proxy = self.holder = self.outgoing = self.stored = None
            return
        if self.kind == "body" and target != "zero":
            self.releases.append(self.outgoing)
        if proxy:
            self.chain.append(proxy)
        if target == "body":
            self.outgoing = None
            self.chain.clear()
        self.kind, self.holder, self.proxy = target, holder, proxy

    def _end(self):
        book = self.index
        ms, ordinal = book.close(self.item.guid)
        if ms is None:
            return Terminal(self.kind, None, None, None, False, None, None)
        phase = book.phase(ms)
        first = self.owners[0] if self.owners else None
        buy = bool(first and self.kind == "body" and not self.releases and phase == 3
                   and book.phase(first.time_ms) == 3 and book.number(first.time_ms) == book.number(ms))
        money = self.purchase and one(book.net.get((self.purchase.buyer, ms), ()))
        debit = self.purchase and self.purchase.net
        reversal = debit.delta < 0 and debit.delta == -money.delta if debit and money else None
        return Terminal(self.kind, ordinal, ms, phase, buy, money, reversal)

    def build(self):
        for owner in self.owners:
            self._advance(owner)
        end, pull = self._end(), None
        if self.kind == "ground":
            horizon = end.time_ms if end.time_ms is not None else 2**32
            pull = proxies.pull(self.index, self.item, self.proxy, horizon, terminal=True)
            if pull:
                self.pulls.append(pull)
        self._interval(end.time_ms, end.close_row, pull)
        guid = self.item.guid
        writes = self.index.fields(f.GUN_FIELDS | f.MARKERS | {f.STORE}, guid)
        return Item(self.item, self.index.guns[guid][0], self.index.slots[guid], self.origin, self.purchase,
                    tuple(self.edges), tuple(self.intervals), end, writes)


def _associate(deaths, releases):
    claims, candidates = Counter(), {}
    for drop in releases:
        options = [d for d in deaths if d.pawn == drop.sender.body and d.victim == drop.sender.player
                   and d.event_ms is not None and d.event_row is not None and 0 <= drop.owner.time_ms - d.event_ms <= 50]
        claims.update(d.event_row for d in options)
        candidates[drop.owner.row] = one(options)
    for drop in sorted(releases, key=lambda entry: entry.owner.row):
        d = candidates[drop.owner.row]
        if d and claims[d.event_row] == 1 and d.fatal_health and d.time_ms == drop.owner.time_ms:
            drop = replace(drop, death_ms=d.event_ms, death_event=d.event_row, hit_row=d.hit_row)
        yield drop


def _cycles(book, storage, deaths):
    for cycle in storage:
        body, player = cycle.previous.body, cycle.previous.player
        n = book.number(cycle.start.time_ms)
        prior = max((d for d in deaths if d.pawn == body and d.victim == player and d.event_row is not None
                     and d.time_ms < cycle.start.time_ms and book.number(d.time_ms) == n), default=None, key=lambda d: d.hit_row)
        if prior:
            rows = tuple(i for i in book.raised.get(body, ()) if prior.hit_row < i < cycle.start.row)
            cycle = cycle._replace(prior_death=prior.event_row, revival_rows=rows)
        yield cycle


def _receipts(book, receipts, releases, ground):
    by_time = {(entry.item.guid, entry.owner.time_ms): entry for entry in releases}
    for receipt in sorted(receipts, key=lambda entry: entry.pickup.first.row):
        actor, ms, earlier = receipt.item.guid, receipt.owner.time_ms, receipt.previous_item
        release = by_time[actor, receipt.release.owner.time_ms]
        other = sum(iv.item.guid != actor and iv.start_ms < ms and (iv.end_ms is None or iv.end_ms >= ms)
                    for iv in ground[book.guns[actor][0]])
        change = "none"
        if earlier is not None:
            left = by_time.get((earlier, ms))
            if left and left.sender.body == receipt.holder.body:
                change = "explicit" if receipt.pickup.dropped is True else "unmarked"
            else:
                change = "old_close" if book.close(earlier)[0] == ms and book.phase(ms) == 3 else "unconfirmed"
        yield replace(receipt, release=release, replacement=change, same_class_ground=other)


def build(root: Path, *, with_inputs=True, with_combat=True) -> History:
    source = Export.open(root)
    book = Index(source, with_inputs)
    deaths = ()
    if with_combat:
        from .combat_evidence import build as combat
        deaths = combat(root).deaths
    items, decoys, drops, received, storage, pulls = [], [], [], [], [], []
    ground = defaultdict(list)
    for actor in book.guns:
        owners = book.seq(actor, f.OWNER)
        if owners and book.paths.get(owners[0].value) == f.DECOY:
            decoys.append(book.generation(actor))
            continue
        path = PathHistory(book, actor)
        item = path.build()
        items.append(item)
        drops.extend(path.releases)
        received.extend(path.receipts)
        storage.extend(path.storage)
        pulls.extend(path.pulls)
        ground[item.weapon].extend(iv for iv in item.intervals if iv.kind == "ground")
    releases = tuple(_associate(deaths, drops))
    receipts = tuple(_receipts(book, received, releases, ground))
    pulled = book.fields({f.PULLED})
    lifts = tuple(candidate for w in pulled if (candidate := proxies.lift(book, w)))
    return History(tuple(items), tuple(book.pickups), releases, receipts, tuple(_cycles(book, storage, deaths)), tuple(pulls),
                   book.inputs, tuple(sorted(book.refused)), tuple(decoys),
                   sum(p.first.value in book.guns for p in book.pickups), sum(map(len, book.positive.values())),
                   sum(map(len, book.departures.values())), book.input_calls, book.input_calls is not None, with_combat,
                   book.fields({f.USABLE}), book.fields(f.HANDS), pulled,
                   tuple(w for w in book.fields({f.START}) if w.value is not None), lifts)
