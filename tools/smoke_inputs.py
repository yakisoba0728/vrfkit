"""Compare item states to paired controller calls on the same character."""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import Counter, defaultdict
from contextlib import closing

from extract_input_actions import observations
from resource_history import ORDER, TIME
from smoke_fields import DOWN, EQUIP, RELEASE, UP
from smoke_links import AGAIN, SHIFT, SLOT, _ordered

WINDOW = 64
TARGET, NORMAL = "TargetingToggle_TargetViewMode", "TargetingToggle_NormalMode"
START = "RespondToEventState_StartCast"
WANTED = {EQUIP, RELEASE, UP, DOWN, AGAIN, TARGET, NORMAL, START}


def _edge(event, actors):
    command = event["input"]
    owner = event["association"]
    a = owner.get("character_net_guid")
    if owner["status"] != "mapped" or a not in actors:
        return None
    tag = command["tag"]
    if tag == 1 and command["slot"] == SLOT and command["item_index"] == 0:
        code = SLOT
    elif tag == 0 and command["code"] in (0, 1, 2):
        code = command["code"]
    else:
        return None
    identity = event["identity"]
    data = event["data_parameter"]
    return dict(physical_row_ordinal=ORDER(data), packet_id=identity["packet_id"], time_ms=TIME(identity),
                character_net_guid=a, controller_net_guid=identity["actor_net_guid"],
                player_parameter_row=ORDER(event["player_parameter"]), data_parameter=data,
                association=owner, slot_observation=event["slot_observation"], tag=tag, code=code,
                pressed=command["pressed"], movement_time_seconds=command.get("movement_time_seconds"))


class Edges:
    def __init__(self, events, actors):
        self.by_body = defaultdict(list)
        self.calls = 0
        self.rejected = Counter()
        self.rows = []
        for event in events:
            self.calls += 1
            if event["status"] != "decoded":
                self.rejected[event["status"]] += 1
                continue
            edge = _edge(event, actors)
            if edge:
                _ordered(self.by_body[edge["character_net_guid"]], edge)
                self.rows.append(edge)

    @classmethod
    def read(cls, export, manifest, actors, *, collected=None):
        if not actors:
            return cls((), actors)
        reasons = Counter()
        with closing(observations(export, manifest, Counter(), reasons, collected=collected)) as stream:
            out = cls(stream, actors)
        out.rejected.update(reasons)
        return out

    def _window(self, row, shift):
        seq = self.by_body.get(row["character_net_guid"], ())
        at = TIME(row) + shift
        lo = bisect_left(seq, at-WINDOW, key=TIME)
        hi = bisect_right(seq, at+WINDOW, key=TIME)
        window, slot, bound = [], [], []
        for r in seq[lo:hi]:
            i, dt = ORDER(r), TIME(r)-at
            obs = r["slot_observation"]
            matches = obs["item_net_guid"] == row["actor_net_guid"] if obs and obs["status"] == "observed" else None
            window.append(dict(data_row=i, delta_ms=dt, before_state_row=i < ORDER(row), item_matches=matches))
            if r["tag"] == 1 and r["pressed"] and dt <= 0:
                slot.append(i)
                if matches:
                    bound.append(i)
        return dict(edges=window, preceding_slot_presses=slot, matching_item_presses=bound)

    def compare(self, states):
        for row in states:
            if row["state"] in WANTED:
                yield dict(state_row=ORDER(row), state=row["state"], character_net_guid=row["character_net_guid"],
                           item_net_guid=row["actor_net_guid"], observed=self._window(row, 0),
                           shifted=self._window(row, SHIFT))
