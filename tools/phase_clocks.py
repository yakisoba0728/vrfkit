"""Pair controller and game-state phase evidence without resetting on echoes.

A transition is witnessed three times. The current controller phase ends,
the game state broadcasts a byte, and the controller begins that phase.
A later stand-alone broadcast of the current phase is retained separately.
All ordinals here refer to the main stream.
"""
from __future__ import annotations

from bisect import bisect_left, bisect_right

from combat_reports import _typed
from effect_links import witness
from inventory_slots import BUILDS
from team_state import GAME
from wire_bits import WireError, same_coordinates, valid_window

PROPERTY = "Phase"
END = "ClientGamePhaseEnded.OldPhase"
SET = "MulticastSetPhase.NewPhase"
BEGIN = "ClientGamePhaseBegin.NewPhase"
NAMES = (PROPERTY, END, SET, BEGIN)
CNC = "_ClassNetCache"
JANUS = "/Game/Characters/_Core/BaseJanusController.BaseJanusController_C"
REPLAY = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C"
CLIENT = "/Script/ShooterGame.AresPlayerController:"
STATE = "/Script/ShooterGame.ShooterGameState:"
NEW = 3954716686
OLD = 3848100358
INITIAL = 959494593
NEXT = {1: (2,), 2: (3,), 3: (4,), 4: (5,), 5: (2, 6), 6: (2,)}


def phase_actor(roster, row):
    """Both transition and clock samples must come from the live actor itself."""
    if roster.build not in BUILDS or row["object_net_guid"] is not None or not same_coordinates(row, row):
        return False
    opened = roster.actors.on_channel(row)
    return bool(opened and not row["actor_net_guid"] & 1 and opened["class_path"] == row["group_path"].removesuffix(CNC))


class Decoder:
    def __init__(self, roster):
        self.roster = roster
        build = roster.build.removeprefix("++Ares-Core+release-")
        # Both controller slots moved together. The game-state change
        # preceded the first controller move by one release.
        early = build in ("11.06", "11.07", "11.08", "11.09")
        janus = early or build in ("11.10", "11.11", "12.00", "12.01", "12.02", "12.03",
                                   "12.04", "12.05", "12.06")
        ctrl = (JANUS if janus else REPLAY) + CNC
        slot = 19 if early or build == "11.10" else 21 if build in ("13.11", "china-13.11") else 20
        self.routes = {(ctrl, slot): (BEGIN, 2539044092, NEW), (ctrl, slot+1): (END, 506138309, OLD)}
        for game in GAME:
            self.routes[game+CNC, 23 if early else 25] = SET, 1520891497, NEW
            fields = roster.declared.get(game, {})
            phase = [h for h, (name, _) in fields.items() if name == PROPERTY]
            if len(phase) == 1:
                self.routes[game, phase[0]] = PROPERTY, INITIAL, INITIAL

    def relevant(self, row):
        return row["field_name"] in NAMES or (row["group_path"], row["handle"]) in self.routes

    def _read(self, row):
        group, h = row["group_path"], row["handle"]
        route = self.routes.get((group, h))
        if not route or not phase_actor(self.roster, row):
            raise WireError("phase_route")
        path, crc, child = route
        name, _, arg = path.partition(".")
        declared = self.roster.declared
        if (row["field_name"] != path or row["compatible_checksum"] != child
                or declared.get(group, {}).get(h) != (name, crc)):
            raise WireError("phase_declaration")
        if arg:
            nested = (STATE if path == SET else CLIENT) + name
            if declared.get(nested) != {0: (arg, child)}:
                raise WireError("phase_parameter")
        _typed(row, "value_i64")
        value = row["value_i64"]
        if value not in NEXT or not valid_window(row["raw_bits"], row["bit_count"], 8) or row["raw_bits"][0] != value:
            raise WireError("phase_value")
        return value

    def read(self, i, row):
        try:
            value, status = self._read(row), "decoded"
        except WireError as error:
            value, status = None, str(error)
        return {**witness(row, i, value), "status": status}


def _index(row):
    return row["physical_row_ordinal"]


def _ordered(rows):
    previous = None
    for row in rows:
        if row["status"] != "decoded":
            raise WireError("phase_invalid_sample")
        if previous and (_index(row) <= _index(previous) or row["packet_id"] <= previous["packet_id"]
                         or row["time_ms"] < previous["time_ms"]):
            raise WireError("phase_order")
        previous = row
        yield row


class Timeline:
    """Keep a final reset even when no subsequent round starts.

    Use the game-state write as the physical boundary. The matching client
    write can be several packets later. Replay times for the event and the
    phase use different millisecond rounding.
    """

    def __init__(self, rows, starts):
        self.transitions, self.repeats = [], []
        self.starts = starts
        self.phases = {}
        source = _ordered(rows)
        seed = next(source, None)
        if not seed or seed["field_name"] != PROPERTY or seed["value"] != 1:
            raise WireError("phase_initial")
        self.initial = _index(seed)
        game, controller, phase = seed["actor_net_guid"], None, 1
        n, reset = 0, None
        for ended in source:
            if ended["field_name"] == SET:
                if (phase not in (3, 4, 5) or ended["value"] != phase or ended["actor_net_guid"] != game
                        or ended["time_ms"] <= self.transitions[-1]["time_ms"]):
                    raise WireError("phase_repeat")
                self.repeats.append({"phase": phase, "time_ms": ended["time_ms"], "row_ordinal": _index(ended),
                                     "transition_row_ordinal": self.transitions[-1]["state_row_ordinal"]})
                continue
            state, began = next(source, None), next(source, None)
            if (ended["field_name"] != END or not state or state["field_name"] != SET
                    or not began or began["field_name"] != BEGIN):
                raise WireError("phase_triple")
            if controller is None:
                controller = ended["actor_net_guid"]
            ms = state["time_ms"]
            if (state["actor_net_guid"] != game or ended["actor_net_guid"] != controller
                    or began["actor_net_guid"] != controller or _index(ended)+1 != _index(state)
                    or ended["packet_id"]+1 != state["packet_id"] or ended["time_ms"] != ms or began["time_ms"] != ms):
                raise WireError("phase_boundary")
            new = state["value"]
            if ended["value"] != phase or began["value"] != new or new not in NEXT[phase]:
                raise WireError("phase_transition")
            if new == 2:
                reset = starts[n] if n < len(starts) else None
            if new == 3:
                if not reset or reset["round"] != n or ms - reset["time_ms"] not in (0, 1):
                    raise WireError("phase_event")
                n += 1
            number = reset and reset["round"]
            step = {"phase": new, "old_phase": phase, "time_ms": ms, "packet_id": state["packet_id"],
                    "ended_row_ordinal": _index(ended), "state_row_ordinal": _index(state),
                    "began_row_ordinal": _index(began), "round": number,
                    "round_event_ordinal": reset and reset["event_row_ordinal"], "event_time_ms": reset and reset["time_ms"]}
            self.transitions.append(step)
            if number is not None:
                self.phases[number, new] = step
            phase = new
        if not n or n != len(starts):
            raise WireError("phase_count")

    def phase(self, number, phase):
        return self.phases.get((number, phase))

    def at(self, i, ms, packet):
        n = bisect_left(self.transitions, i, key=lambda s: s["state_row_ordinal"])
        if n:
            item = self.transitions[n-1]
            if item["time_ms"] <= ms and item["packet_id"] <= packet:
                return item
        return None

    def observation(self, i, ms, packet, number, phase):
        """Compare the live prefix to the inclusive frame without moving either clock."""
        prior = self.at(i, ms, packet)
        pos = bisect_right(self.transitions, ms, key=lambda step: step["time_ms"])
        through = self.transitions[pos - 1] if pos else None
        pos = bisect_right(self.starts, ms, key=lambda event: event["time_ms"])
        event = self.starts[pos - 1] if pos else None
        start = self.phase(number, phase)
        in_interval = None
        if start:
            j = bisect_right(self.transitions, start["state_row_ordinal"], key=lambda s: s["state_row_ordinal"])
            in_interval = start["time_ms"] < ms and (j == len(self.transitions) or ms <= self.transitions[j]["time_ms"])
        return {"prior_phase": prior and prior["phase"],
                "prior_state_row_ordinal": prior and prior["state_row_ordinal"],
                "through_ms_phase": through and through["phase"],
                "through_ms_state_row_ordinal": through and through["state_row_ordinal"],
                "round_event_index": event and event["round"],
                "round_event_ordinal": event and event["event_row_ordinal"],
                "round_event_agrees": event and event["round"] == number,
                "in_reported_interval": in_interval}

    def project(self, number, phase, seconds, observed_ms):
        """Compare both origins. No rounding, clamping or nearest-fit choice."""
        def using(code):
            start = self.phase(number, code)
            if not start:
                return None
            projected = start["time_ms"] + 1000 * seconds
            return {"state_row_ordinal": start["state_row_ordinal"], "time_ms": start["time_ms"],
                    "projected_ms": projected, "observation_minus_projection_ms": observed_ms - projected}

        return {"reported_phase": using(phase), "buy_end": using(4)}
