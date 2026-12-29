"""Join pickup actors and telekinesis changes to their independent item lifetimes."""
from __future__ import annotations

from bisect import bisect_right

from . import _custody_fields as f
from ._custody_index import ROW, Index, at, prior
from ._custody_types import Lift, Proxy, Pull, one, value


def resolve(book: Index, owner, kind):
    item, actor, ms = owner.actor, owner.value, owner.time_ms
    if (not book.live(actor, ms) or not book.live(item, ms) or book.actors.opens[actor]["time_ms"] != ms
            or one(book.owners.get((actor, ms), ())) != owner):
        return None
    link = one(book.seq(actor, f.F_ITEM if kind == "flight" else f.G_ITEM))
    if not link or link.time_ms != ms or link.value != item:
        return None
    return Proxy(book.generation(actor), kind, link, book.single(actor, "LastOwner", ms),
                 book.single(actor, f.SILENT, ms), *book.close(actor))


def _following(book, start):
    records = book.seq(start.actor, f.PULLED)
    pos = bisect_right(records, start.row, key=ROW)
    return records[pos] if pos < len(records) else None


def lift(book, start):
    item, ability, ms = start.value, start.actor, start.time_ms
    if not item or (item not in book.guns and book.paths.get(item) != f.SPIKE):
        return None
    if (book.paths.get(ability) != f.PASSIVE or not book.live(ability, ms) or not book.live(item, ms)
            or not book.actors.at(item, start.clock()) or not book.actors.at(ability, start.clock())
            or one(book.pulling.get((item, ms), ())) != start or book.single(ability, f.PULLED, ms) != start):
        return None
    earlier = prior(book.seq(ability, f.PULLED), start.row)
    if earlier and earlier.value != 0:
        return None
    roles = [prior(book.seq(ability, key), start.row) for key in (f.OWNER, f.SOURCE, f.CREATOR)]
    body = value(roles[0])
    if not body or any(value(w) != body or w.time_ms > ms or w.packet_id > start.packet_id for w in roles):
        return None
    link = book.roster.link(body, start.clock(), start.row)
    if not link:
        return None

    def hint(key):
        write = book.single(ability, key, ms)
        if (write and write.row < start.row and write.packet_id == start.packet_id
                and write.component == start.component and (key != f.START or write.value is not None)):
            return write
        return None

    stop = _following(book, start)
    call = None
    if stop:
        if stop.value != 0 or stop.time_ms < ms or stop.packet_id < start.packet_id or not book.actors.at(ability, stop.clock()):
            stop = None
        else:
            option = one(book.picked.get((item, stop.time_ms), ()))
            if (option and option.player == link.state and option.first.actor == body and option.first.row > start.row
                    and option.first.packet_id >= start.packet_id and book.actors.at(item, option.first.clock())):
                call = option
    return Lift(book.generation(ability), book.generation(item), "gun" if item in book.guns else "spike",
                body, link.state, *roles, start, hint(f.START), hint(f.USABLE), stop, call, *book.close(item))


def pull(book, item, ground, end, relaunch=None, *, terminal=False):
    ms = ground.closed_ms
    if ms is None or ms >= end or value(book.single(item.guid, f.ATTACH, ms)) != 0:
        return None
    start = one(book.pulling.get((item.guid, ms), ()))
    witness = start and lift(book, start)
    if (not witness or witness.kind != "gun" or witness.item != item or witness.clear != _following(book, start)):
        return None
    stop = witness.clear
    if relaunch:
        if (not stop or stop.time_ms < end or relaunch.closed_ms is not None and stop.time_ms >= relaunch.closed_ms
                or value(at(book.seq(item.guid, f.ATTACH), end, before=True)) != 0):
            return None
    elif stop and stop.time_ms != end and (not terminal or witness.closed_ms != end or stop.time_ms < end):
        return None
    ended = end if stop or book.close(start.actor)[0] == end else None
    return Pull(item, witness.ability, ground.actor, witness.body, witness.player, start, witness.origin, witness.target,
                stop, None, ended, relaunch and relaunch.actor)
