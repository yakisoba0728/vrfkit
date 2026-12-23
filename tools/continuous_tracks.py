"""Pair continuous effects on one manager without collapsing repeated commands."""
from __future__ import annotations

from collections import Counter, defaultdict

from continuous_effects import STOP

KEY = ("target_net_guid", "manager_net_guid", "source_id", "effect_id", "local", "transient")


def _after(play, stop):
    return (stop["first_row_ordinal"] > play["last_row_ordinal"]
            and stop["time_ms"] >= play["time_ms"] and stop["packet_id"] >= play["packet_id"])


class Commands:
    """Retain only decoded commands. Each link refers to source row ordinals."""

    def __init__(self):
        self.plays = Counter()
        self.stops = defaultdict(list)
        self.order = []

    def add(self, event, rows):
        start, first = rows[0]
        key = tuple(event[k] for k in KEY)
        record = {"first_row_ordinal": start, "last_row_ordinal": rows[-1][0], "time_ms": first["time_ms"],
                  "packet_id": first["packet_id"], "movement_time": event["movement_time"],
                  "stop_effect_type": event["stop_effect_type"], "function": event["function"]}
        if event["function"] == STOP:
            self.stops[key].append(record)
        else:
            self.plays[key] += 1
            record.update(target_net_guid=event["target_net_guid"], context_net_guid=event["context_net_guid"],
                          context_outer_net_guid=event["context_outer_net_guid"],
                          container_path=event["container_path"], requested=event["floats"].get("FXC.TimedStateDuration"),
                          ammo=event["floats"].get("FiringState.AmmoRemaining"))
        self.order.append((key, record))

    def links(self, evidence, counts):
        paired = set()
        for key, command in self.order:
            stop = command["function"] == STOP
            start = command["first_row_ordinal"]
            if stop and start in paired:
                continue
            matches = []
            state = observed = seconds = magazine = None
            if stop:
                status = "unmatched_stop"
                counts["unmatched_stops"] += 1
                matches = [command]
            elif self.plays[key] != 1:
                status = "ambiguous_play"
                counts["ambiguous_plays"] += 1
            else:
                matches = [s for s in self.stops.get(key, ()) if _after(command, s)]
                paired.update(s["first_row_ordinal"] for s in matches)
                if not matches:
                    status = "unmatched_play"
                elif len(matches) > 1:
                    status = "repeated_stops"
                else:
                    status = "single_stop"
                    end, = matches
                    observed = end["time_ms"] - command["time_ms"]
                    lo, hi = command["movement_time"], end["movement_time"]
                    if lo is not None and hi is not None and 0 <= lo <= hi:
                        seconds = hi - lo
                counts[status] += 1
                counts["matched_stops"] += len(matches)
                counts["matched_explicit_type"] += sum(s["stop_effect_type"] is not None for s in matches)
                state = evidence.match(command, matches)
                counts["state_matches"] += state is not None
                if command["ammo"] is not None:
                    magazine = evidence.magazine(command)
                    counts["reported_ammo"] += 1
                    counts["prior_ammo_matches"] += bool(magazine and magazine["matches_reported"])
            yield {**dict(zip(KEY, key)), "play_row_ordinal": None if stop else start,
                   "stop_row_ordinals": [s["first_row_ordinal"] for s in matches],
                   "status": status, "observed_ms": observed, "movement_seconds": seconds, "state": state,
                   "magazine": magazine,
                   "container_path": command.get("container_path"), "timed_state_duration": command.get("requested")}
