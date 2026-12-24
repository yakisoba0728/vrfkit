"""Associate life reports without collapsing an event into a single RPC."""
from __future__ import annotations

from collections import defaultdict

from life_calls import RAISE, RESET
from life_history import FIRST, LAST, PACKET, ROW, TIME
import life_reports
from temporary_deaths import OLD


def _actor(call):
    return call["target"]["character_net_guid"]


def _before(a, b):
    return LAST(a) < FIRST(b) and PACKET(a) < PACKET(b)


class Links:
    def __init__(self, calls, inventory, reports, index, events):
        self.temporary = {}
        post, resets = defaultdict(list), defaultdict(list)
        sizes = defaultdict(int)
        for row in inventory:
            if row["status"] == "decoded":
                post[row["actor_net_guid"], TIME(row)].append(row)

        for call in calls:
            if call["status"] != "decoded":
                continue
            t, actor = TIME(call), _actor(call)
            key = actor, t
            context = events.at(t)
            call["round_context"] = context
            if call["function"].startswith(OLD):
                call.update(events=events.temporary(call), damage_rows=[])
                self.temporary[FIRST(call)] = call
                value = call["damage"]["VictimRespawnNumber"] if call.get("damage") and call["dealer"] else None
                call["life"] = index.compare(actor, FIRST(call), t, PACKET(call), value)
                continue
            call["inventory_rows"] = [ROW(r) for r in post[key] if ROW(r) > LAST(call) and PACKET(r) > PACKET(call)]
            prefix = index.compare(actor, FIRST(call), t, PACKET(call), None)
            if call["function"] == RESET:
                n = prefix["reset_count"]
                call.update(new_reset_count=n+1 if n is not None else None, revive_rows=[])
                sizes[t] += 1
                resets[key].append(call)
            elif call["function"] == RAISE:
                prior = [r for r in resets[key] if _before(r, call)]
                for reset in prior:
                    reset["revive_rows"].append(FIRST(call))
                call.update(life=prefix, reset_rows=list(map(FIRST, prior)), events=events.resurrection(call),
                            report_rows=life_reports.matches(reports, call, context["round"]))
        for (_, t), items in resets.items():
            for reset in items:
                reset["group_size"] = sizes[t]

    def match(self, damage):
        if damage["status"] == "decoded":
            for i in damage["temporary_rows"]:
                self.temporary[i]["damage_rows"].append(FIRST(damage))

    def episodes(self):
        # Two events can carry identical actor and time. Keep their source
        # ordinals together. Without a unique clock give each call its own row.
        groups = defaultdict(list)
        for i, call in self.temporary.items():
            stamp = call["events"]["ultimate_time_ms"]
            groups[_actor(call), stamp, i if stamp is None else None].append(call)
        for (actor, t, _), rows in groups.items():
            marks = sorted({j for call in rows for j in call["events"]["ultimate_rows"]})
            dealer = [FIRST(r) for r in rows if r["dealer"]]
            start, end = rows[0], rows[-1]
            pair = (len(rows) == 2 and start["dealer"] and not end["dealer"]
                    and _before(start, end) and TIME(start) <= TIME(end))
            yield dict(character_net_guid=actor, target=start["target"], ultimate_time_ms=t,
                       ultimate_rows=marks, call_rows=list(map(FIRST, rows)), dealer_rows=dealer,
                       first_time_ms=TIME(start), last_time_ms=TIME(end),
                       follow_up_ms=TIME(end)-TIME(start) if pair else None,
                       elapsed_ms=TIME(start)-t if t is not None else None)
