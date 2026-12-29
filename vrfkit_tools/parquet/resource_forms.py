"""Smonk form lifetimes and the narrowly witnessed mixed checkpoint boundary."""
from __future__ import annotations

from collections import Counter, defaultdict
from operator import itemgetter

from .ability_resources import CHARGE, COUNTERS
from .resource_history import MISMATCH, ORDER, TIME, WIRE
from .resource_links import LAG, SHIFT
from .respawns import BODY, FORM, ITEM
from .team_state import prior

PACKET = itemgetter("actor_net_guid", "object_net_guid", "packet_id", "time_ms")


def _changes(context, history):
    rows = [r for r in history.rows if r["status"] == "decoded" and r["class_path"] == ITEM and r["group_path"] == CHARGE]
    ends = {PACKET(r): ORDER(r) + 1 for r in rows}
    for row in rows:
        if row["field_name"] != COUNTERS[3][0]:
            continue
        i, guid = ORDER(row), row["actor_net_guid"]
        owner = prior(context.owners.get(guid, ()), row, i)
        who = owner and owner["value"]
        actor = context.stream.roster.actors.at(who, row) if who else None
        inventory = context.stream.slots.find(who, guid, row, i) if actor and actor["class_path"] == BODY else None
        at = dict(row, physical_row_ordinal=ends[PACKET(row)])
        limits = {}
        for h in (2, 3, 5, 6, 7):
            prev = history.prior(at, h)
            limits[COUNTERS[h][0]] = prev and dict(row_ordinal=ORDER(prev), value=prev["value"],
                                                  same_packet=PACKET(prev) == PACKET(row))
        yield dict(row_ordinal=i, item_net_guid=guid, owner_net_guid=who, owner_row_ordinal=owner and ORDER(owner),
                   inventory=inventory, limits=limits,
                   **{k: row[k] for k in ("time_ms", "packet_id", "object_net_guid", "value",
                                          "previous_row_ordinal", "previous_value")})


def _forms(context, changes):
    actors, pawns = context.stream.roster.actors, context.stream.pawns
    for guid, opened in actors.opens.items():
        if opened["class_path"] != FORM:
            continue
        writes = pawns.history.get((guid, "PlayerState"), ())
        link = pawns.resolve(guid, writes[0], ORDER(writes[0]) + 1) if len(writes) == 1 else None
        ms, close = TIME(opened), actors.closes.get(guid)
        if (not actors.at(guid, opened) or close and ORDER(close) <= ORDER(opened)
                or link and link["pawn_open_ordinal"] != ORDER(opened)):
            link = None
        body = link and link["source_body"]["character_net_guid"]

        def events(t):
            return [dict(event_row_ordinal=e["event_row_ordinal"], lag_ms=t - e["time1"])
                    for e in context.deaths.get(body, ()) if 0 <= t - e["time1"] <= LAG]

        def limits(t):
            return [r["row_ordinal"] for r in changes if r["value"] == 1 and TIME(r) == t and r["inventory"]
                    and r["owner_net_guid"] == body and r["packet_id"] >= opened["packet_id"]]

        yield dict(form_net_guid=guid, open_ordinal=ORDER(opened), open_ms=ms,
                   close_ordinal=close and ORDER(close), close_ms=close and TIME(close), possession=link,
                   player_state_rows=list(map(ORDER, writes)), death_events=events(ms), shifted_death_events=events(ms + SHIFT),
                   limit_candidates=limits(ms), shifted_limits=limits(ms + SHIFT))


def _pair(change, maximum, allowance):
    slot = change["inventory"]
    if not slot or slot["slot"] != 5 or slot["item_net_guid"] != change["item_net_guid"]:
        return None
    rows = {}
    for h, expected in ((3, maximum), (7, allowance)):
        counter = change["limits"][COUNTERS[h][0]]
        if not counter or not counter["same_packet"] or counter["value"] != expected:
            return None
        rows[h] = counter["row_ordinal"]
    return rows if rows[3] == change["row_ordinal"] else None


class Limits:
    def __init__(self, context, history, signals):
        self.context = context
        self.changes = list(_changes(context, history))
        self.indexed = {r["row_ordinal"]: r for r in self.changes}
        self.forms = list(_forms(context, self.changes))
        candidates = Counter(n for form in self.forms for n in form["limit_candidates"])
        restored = {r["previous_row_ordinal"]: r for r in self.changes if r["value"] == 2 and r["previous_value"] == 1}
        for form in self.forms:
            rows = form["limit_candidates"]
            at = rows[0] if len(rows) == 1 and candidates[rows[0]] == 1 else None
            form.update(limit_row=at, restore_row=None, restore_minus_close_ms=None, restore_signals=None,
                        owner_changes=[], round_starts=[])
            if at in restored:
                old, new = self.indexed[at], restored[at]
                ms, end = TIME(new), form["close_ms"]
                writes = context.owners[old["item_net_guid"]]
                form.update(restore_row=new["row_ordinal"], restore_minus_close_ms=ms - end if end is not None else None,
                            restore_signals=signals.at(old["owner_net_guid"], ms),
                            owner_changes=[ORDER(r) for r in writes if at < ORDER(r) < new["row_ordinal"]],
                            round_starts=[r["event_row_ordinal"] for r in context.starts if 0 <= ms - TIME(r) <= LAG])

    def _candidate(self, form):
        if (form["restore_row"] is None or form["close_ms"] is None or form["restore_minus_close_ms"] <= 0
                or len(form["owner_changes"]) != 2 or len(form["death_events"]) != 1 or len(form["round_starts"]) != 1
                or not form["restore_signals"]["advanced"]):
            return None
        low, high = self.indexed[form["limit_row"]], self.indexed[form["restore_row"]]
        start, end = _pair(low, 1, 0), _pair(high, 2, 1)
        bought = high["limits"][COUNTERS[5][0]]
        if not start or not end or not bought or not bought["same_packet"] or bought["value"] != 0:
            return None
        item = low["item_net_guid"]
        drop, take = (r for r in self.context.owners[item] if ORDER(r) in form["owner_changes"])
        event = next(r for r in self.context.starts if r["event_row_ordinal"] in form["round_starts"])
        if (not all(r["status"] == "decoded" for r in (drop, take)) or drop["value"] != 0
                or TIME(drop) != form["close_ms"] or take["value"] != low["owner_net_guid"]
                or ORDER(take) != high["owner_row_ordinal"] or TIME(take) != TIME(high)
                or take["packet_id"] != high["packet_id"] or TIME(event) <= TIME(drop)):
            return None
        proof = dict(form_net_guid=form["form_net_guid"], close_ordinal=form["close_ordinal"], clear_owner_row=ORDER(drop),
                     return_owner_row=ORDER(take), respawn_row=form["restore_signals"]["respawn_rows"][0],
                     round_event_row=event["event_row_ordinal"], death_event_row=form["death_events"][0]["event_row_ordinal"],
                     limit_row=start[3], restore_row=end[3], restore_delay_ms=form["restore_minus_close_ms"])
        return (item, low["object_net_guid"], TIME(drop)), (start, end, proof)

    def annotate(self, snapshots, main):
        if not any(r["status"] == MISMATCH and r["class_path"] == ITEM for r in snapshots):
            return snapshots
        candidates, groups = defaultdict(list), defaultdict(list)
        for form in self.forms:
            if candidate := self._candidate(form):
                candidates[candidate[0]].append(candidate[1])
        for row in snapshots:
            if row["class_path"] == ITEM and row["group_path"] == CHARGE:
                groups[row["actor_net_guid"], row["object_net_guid"], TIME(row)].append(row)
        revised = {}
        for key, rows in groups.items():
            if len(candidates[key]) == 1:
                revised.update(_compare(rows, candidates[key][0], main))
        return [revised.get(ORDER(r), r) for r in snapshots]


def _compare(rows, candidate, main):
    if ([r["handle"] for r in rows] not in ([2, 3, 5, 7], [2, 3, 5, 6, 7])
            or len({(r["checkpoint_index"], r["checkpoint_id"], r["packet_id"]) for r in rows}) != 1):
        return {}
    saved = {r["handle"]: r for r in rows}
    if (saved[2]["value"] not in (0, 1) or saved[5]["value"] != 1 or 6 in saved and saved[6]["value"] != 0
            or any(r["status"] != "decoded" for h, r in saved.items() if h not in (3, 7))):
        return {}
    before, after, proof = candidate
    changes = {}
    for h in (3, 7):
        row, restored = saved[h], main[after[h]]
        if (row["status"] != MISMATCH or row["main"]["rows_at_time"] or row["main"]["through_row_ordinal"] != before[h]
                or restored["previous_row_ordinal"] != before[h] or WIRE(row) != WIRE(restored)):
            return {}
        changes[ORDER(row)] = dict(row, status="decoded", comparison_status=MISMATCH,
                                   boundary=dict(proof, restored_field_row=ORDER(restored)))
    return changes
