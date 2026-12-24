"""Compare Smonk post-death forms with smoke limits on the primary body.

The alternate pawn, the body and the equippable have separate actor
lifetimes. Preserve every form and every measured maximum. Do not use
the closing packet as a proxy for a new life or an ultimate.
"""
from __future__ import annotations

from collections import defaultdict

from ability_resources import CHARGE, COUNTERS
from extract_kill_ledger import MAX_REPLICATION_LAG_MS
from reload_evidence import _prior
from resource_history import ORDER, TIME
from resource_respawns import BODY, FORM, ITEM

MAX = "MaxCharges"
ALLOWANCE = "TotalChargesAllowedToPurchaseThisRound"


def _one(rows):
    return rows[0] if len(rows) == 1 else None


def _packet(row):
    return row["actor_net_guid"], row["object_net_guid"], row["packet_id"], TIME(row)


def _limits(history, anchor, end):
    result = {}
    at = dict(anchor, physical_row_ordinal=ORDER(end)+1)
    for h in (2, 3, 5, 6, 7):
        prev = history.prior(at, h)
        result[COUNTERS[h][0]] = prev and dict(row_ordinal=ORDER(prev), value=prev["value"],
                                              same_packet=_packet(prev) == _packet(anchor))
    return result


def _changes(context, history):
    stream = context.stream
    rows = [r for r in history.rows if r["status"] == "decoded" and r["class_path"] == ITEM
            and r["group_path"] == CHARGE]
    ends = {_packet(r): r for r in rows}
    for row in rows:
        if row["field_name"] != MAX:
            continue
        i, a = ORDER(row), row["actor_net_guid"]
        owner = _prior(context.owners.get(a, ()), row)
        who = owner and owner["value"]
        body = stream.roster.actors.at(who, row) if who else None
        item = stream.slots.find(who, a, row, i) if body and body["class_path"] == BODY else None
        limits = _limits(history, row, ends[_packet(row)])
        yield dict(row_ordinal=i, time_ms=TIME(row), packet_id=row["packet_id"], item_net_guid=a,
                   object_net_guid=row["object_net_guid"], value=row["value"],
                   previous_row_ordinal=row["previous_row_ordinal"], previous_value=row["previous_value"],
                   owner_net_guid=who, owner_row_ordinal=owner and ORDER(owner), inventory=item, limits=limits)


def _forms(context, changes):
    stream = context.stream
    actors = stream.roster.actors
    registrations = defaultdict(list)
    for entry in stream.pawns.registrations():
        registrations[entry["pawn_net_guid"]].append(entry)
    for pawn, opened in actors.opens.items():
        if opened["class_path"] != FORM:
            continue
        t = TIME(opened)
        closed = actors.closes.get(pawn)
        registration = _one(registrations[pawn])
        link = registration and registration["evidence"]
        if (not actors.at(pawn, opened) or (closed and ORDER(closed) <= ORDER(opened))
                or (link and link["pawn_open_ordinal"] != ORDER(opened))):
            link = None
        body = link and link["source_body"]["character_net_guid"]

        def events(ms):
            return [dict(event_row_ordinal=i, lag_ms=ms-death)
                    for i, death, _ in context.deaths.events.get(body, ()) if 0 <= ms-death <= MAX_REPLICATION_LAG_MS]

        def matches(ms):
            return [r["row_ordinal"] for r in changes if r["value"] == 1 and TIME(r) == ms and r["inventory"]
                    and r["owner_net_guid"] == body and opened["packet_id"] <= r["packet_id"]]

        yield dict(form_net_guid=pawn, open_ordinal=ORDER(opened), open_ms=t, close_ordinal=closed and ORDER(closed),
                   close_ms=closed and TIME(closed), possession=link,
                   player_state_rows=[r["player_state_row_ordinal"] for r in registrations[pawn]],
                   death_events=events(t), shifted_death_events=events(t+2000), limit_candidates=matches(t),
                   shifted_limits=matches(t+2000))


class Limits:
    def __init__(self, context, history, signals):
        self.changes = list(_changes(context, history))
        self.by_index = {r["row_ordinal"]: r for r in self.changes}
        self.forms = list(_forms(context, self.changes))
        reverse, following = defaultdict(list), {}
        for form in self.forms:
            for i in form["limit_candidates"]:
                reverse[i].append(form)
        for r in self.changes:
            if r["value"] == 2 and r["previous_value"] == 1:
                following[r["previous_row_ordinal"]] = r
        for form in self.forms:
            i = _one(form["limit_candidates"])
            if i is not None and len(reverse[i]) != 1:
                i = None
            later = following.get(i)
            form.update(limit_row=i, restore_row=None, restore_minus_close_ms=None, restore_signals=None,
                        owner_changes=[], round_starts=[])
            if later:
                earlier = self.by_index[i]
                t, end = TIME(later), form["close_ms"]
                who, item = earlier["owner_net_guid"], earlier["item_net_guid"]
                form.update(restore_row=later["row_ordinal"], restore_minus_close_ms=t-end if end is not None else None,
                            restore_signals=signals.at(who, t),
                            owner_changes=[ORDER(r) for r in context.owners[item] if i < ORDER(r) < later["row_ordinal"]],
                            round_starts=[r["event_row_ordinal"] for r in context.rounds.starts
                                          if 0 <= t-TIME(r) <= MAX_REPLICATION_LAG_MS])
