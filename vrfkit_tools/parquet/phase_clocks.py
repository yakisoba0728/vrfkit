"""Validate phase boundaries and preserve echoes separately from transitions."""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from operator import itemgetter

from ..wire import WireError, same_coordinates
from .export_scan import RELEASE_PREFIX
from .inventory_slots import BUILDS
from .parameters import CACHE, small, witness
from .player_identity import GAME

PROPERTY = "Phase"
BEGIN = "ClientGamePhaseBegin.NewPhase"
END = "ClientGamePhaseEnded.OldPhase"
SET = "MulticastSetPhase.NewPhase"
NAMES = (PROPERTY, END, SET, BEGIN)
NEXT = {1: (2,), 2: (3,), 3: (4,), 4: (5,), 5: (2, 6), 6: (2,)}
GAME_STATE = "/Script/ShooterGame.ShooterGameState:"
CLIENT = "/Script/ShooterGame.AresPlayerController:"
STATE_ROW = itemgetter("state_row_ordinal")
TIME = itemgetter("time_ms")


class Decoder:
    def __init__(self, roster):
        self.roster = roster
        version = roster.build.removeprefix(RELEASE_PREFIX).removeprefix("china-")
        kind = "Janus" if version <= "12.06" else "Replay"
        path = f"/Game/Characters/_Core/Base{kind}Controller.Base{kind}Controller_C{CACHE}"
        slot = 19 if version <= "11.10" else 21 if version == "13.11" else 20
        self.routes = {(path, slot): (BEGIN, 2539044092, 3954716686), (path, slot + 1): (END, 506138309, 3848100358)}
        for group in GAME:
            self.routes[group + CACHE, 23 if version <= "11.09" else 25] = (SET, 1520891497, 3954716686)
            fields = [h for h, entry in roster.declared.get(group, {}).items() if entry[0] == PROPERTY]
            if len(fields) == 1:
                self.routes[group, fields[0]] = PROPERTY, 959494593, 959494593

    def relevant(self, row):
        return row["field_name"] in NAMES or (row["group_path"], row["handle"]) in self.routes

    def _check(self, row):
        group, slot = row["group_path"], row["handle"]
        entry = self.routes.get((group, slot))
        opened = self.roster.actors.on_channel(row)
        if (not entry or self.roster.build not in BUILDS or row["object_net_guid"] is not None
                or not same_coordinates(row, row) or not opened or row["actor_net_guid"] & 1
                or opened["class_path"] != group.removesuffix(CACHE)):
            raise WireError("phase_route")
        expected, checksum, child = entry
        name, _, param = expected.partition(".")
        declared = self.roster.declared
        if (row["field_name"] != expected or row["compatible_checksum"] != child
                or declared.get(group, {}).get(slot) != (name, checksum)):
            raise WireError("phase_declaration")
        if param and declared.get((GAME_STATE if expected == SET else CLIENT) + name) != {0: (param, child)}:
            raise WireError("phase_parameter")
        code = small(row, 8)
        if code not in NEXT or row["value_i64"] is None:
            raise WireError("phase_value")
        return code

    def read(self, i, row):
        try:
            value, status = self._check(row), "decoded"
        except WireError as exc:
            value, status = None, str(exc)
        return dict(witness(i, row, value), status=status)


class Timeline:
    def __init__(self, rows, starts):
        self.transitions, self.repeats, self.starts = [], [], starts
        self.phases = {}
        self.initial = None
        if not rows and not starts:
            return
        for n, row in enumerate(rows):
            if row["status"] != "decoded":
                raise WireError("phase_invalid_sample")
            if n and (TIME(row) < TIME(rows[n - 1]) or row["packet_id"] <= rows[n - 1]["packet_id"]
                      or row["physical_row_ordinal"] <= rows[n - 1]["physical_row_ordinal"]):
                raise WireError("phase_order")
        if not rows or rows[0]["field_name"] != PROPERTY or rows[0]["value"] != 1:
            raise WireError("phase_initial")
        self.initial = rows[0]["physical_row_ordinal"]
        actor = rows[0]["actor_net_guid"]
        ctrl, current, rounds, event = None, 1, 0, None
        it = iter(rows[1:])
        for before in it:
            if before["field_name"] == SET:
                if (current not in (3, 4, 5) or before["value"] != current or before["actor_net_guid"] != actor
                        or TIME(before) <= TIME(self.transitions[-1])):
                    raise WireError("phase_repeat")
                self.repeats.append(dict(phase=current, time_ms=TIME(before), row_ordinal=before["physical_row_ordinal"],
                                         transition_row_ordinal=STATE_ROW(self.transitions[-1])))
                continue
            middle, after = next(it, None), next(it, None)
            if (not middle or not after or (before["field_name"], middle["field_name"], after["field_name"]) != (END, SET, BEGIN)):
                raise WireError("phase_triple")
            ctrl = ctrl if ctrl is not None else before["actor_net_guid"]
            ms, new = TIME(middle), middle["value"]
            if (middle["actor_net_guid"] != actor or before["actor_net_guid"] != ctrl or after["actor_net_guid"] != ctrl
                    or before["physical_row_ordinal"] + 1 != middle["physical_row_ordinal"]
                    or middle["packet_id"] != before["packet_id"] + 1 or TIME(before) != ms or TIME(after) != ms):
                raise WireError("phase_boundary")
            if new not in NEXT[current] or before["value"] != current or after["value"] != new:
                raise WireError("phase_transition")
            if new == 2:
                event = starts[rounds] if rounds < len(starts) else None
            elif new == 3:
                if not event or event["round"] != rounds or ms - TIME(event) not in (0, 1):
                    raise WireError("phase_event")
                rounds += 1
            step = dict(phase=new, old_phase=current, time_ms=ms, packet_id=middle["packet_id"],
                        ended_row_ordinal=before["physical_row_ordinal"], state_row_ordinal=middle["physical_row_ordinal"],
                        began_row_ordinal=after["physical_row_ordinal"], round=event and event["round"],
                        round_event_ordinal=event and event["event_row_ordinal"], event_time_ms=event and TIME(event))
            self.transitions.append(step)
            if event:
                self.phases[event["round"], new] = step
            current = new
        if rounds == 0 or rounds != len(starts):
            raise WireError("phase_count")

    def phase(self, number, phase):
        return self.phases.get((number, phase))

    def at(self, ordinal, ms, packet):
        end = bisect_left(self.transitions, ordinal, key=STATE_ROW)
        if end and TIME(self.transitions[end - 1]) <= ms and self.transitions[end - 1]["packet_id"] <= packet:
            return self.transitions[end - 1]
        return None

    def through(self, ms):
        index = bisect_right(self.transitions, ms, key=TIME)
        return self.transitions[index - 1] if index else None

    def observation(self, i, ms, packet, number, phase):
        prior, whole = self.at(i, ms, packet), self.through(ms)
        pos = bisect_right(self.starts, ms, key=TIME)
        event = self.starts[pos - 1] if pos else None
        start = self.phase(number, phase)
        inside = None
        if start:
            stop = bisect_right(self.transitions, STATE_ROW(start), key=STATE_ROW)
            inside = TIME(start) < ms and (stop == len(self.transitions) or ms <= TIME(self.transitions[stop]))
        return dict(prior_phase=prior and prior["phase"], prior_state_row_ordinal=prior and STATE_ROW(prior),
                    through_ms_phase=whole and whole["phase"], through_ms_state_row_ordinal=whole and STATE_ROW(whole),
                    round_event_index=event and event["round"], round_event_ordinal=event and event["event_row_ordinal"],
                    round_event_agrees=event and event["round"] == number, in_reported_interval=inside)

    def project(self, number, phase, seconds, observed_ms):
        result = {}
        for name, code in (("reported_phase", phase), ("buy_end", 4)):
            start = self.phase(number, code)
            result[name] = None
            if start:
                when = TIME(start) + 1000 * seconds
                result[name] = dict(time_ms=TIME(start), state_row_ordinal=STATE_ROW(start), projected_ms=when,
                                    observation_minus_projection_ms=observed_ms - when)
        return result
