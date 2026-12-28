"""Compare player-state activity writes with character events without inferring casts."""
from __future__ import annotations

from collections import Counter, defaultdict

import tactical_rounds as tactics
from tactical_signals import ACTIVE
from wire_bits import WireError

WINDOW_MS = 100
METRICS = ("live_ultimate_true_runs", "live_ultimate_rises", "live_ultimate_matches")
ROUND_METRICS = (*METRICS, "live_ultimate_events", "live_distinct_ultimate_payloads")
COUNTS = (*ROUND_METRICS, "ultimate_true_runs", "ultimate_initial_true", "ultimate_repeats",
          "distinct_ultimate_payloads", "repeated_ultimate_payloads",
          "ultimate_outside_live", "ultimate_unknown_body", "ultimate_missing_event",
          "ambiguous_ultimate_starts", "unpaired_ultimate_events")


def metrics(flag):
    """Player aggregates come only from the replicated flag, including its initial state."""
    if flag["starts_true_run"] and flag["in_live_window"]:
        yield "live_ultimate_true_runs"
        if flag["previous_value"] is False:
            yield "live_ultimate_rises"
        if flag["event_row_ordinal"] is not None:
            yield "live_ultimate_matches"


def _flag(write, previous, counts):
    if previous is not None:
        if (previous["first_row_ordinal"] >= write["first_row_ordinal"]
                or any(previous[k] > write[k] for k in ("time_ms", "packet_id"))):
            raise WireError("ultimate_order")
        counts["ultimate_repeats"] += previous["value"] == write["value"]
    prior = previous["value"] if previous else None
    start = write["value"] and prior is not True
    counts["ultimate_initial_true"] += start and prior is None
    counts["ultimate_true_runs"] += start
    return {**write, "previous_value": prior, "starts_true_run": start,
            "previous_row_ordinal": previous["first_row_ordinal"] if previous else None,
            "body_at_write": None, "candidate_event_rows": [], "event_row_ordinal": None}


class Ultimates:
    """A unique event corroborates a unique run start. Both clocks must be live in one round."""

    def __init__(self, match, number, counts):
        self.rounds = [Counter(dict.fromkeys(ROUND_METRICS, 0)) for _ in match.rounds]
        self.events, self.flags = [], {}
        by_body = defaultdict(list)

        def place(row):
            n = number(row["time_ms"])
            item = match.rounds[n] if n >= 0 else None
            row["round_number"] = item["round_number"] if item else None
            row["in_live_window"] = bool(item and tactics.live(item, row["time_ms"]))
            return n

        for observed in match.ultimates:
            event = dict(observed, candidate_start_rows=[], start_row_ordinal=None, event_minus_write_ms=None)
            self.events.append(event)
            first = event["payload_index"] == 0
            counts["distinct_ultimate_payloads" if first else "repeated_ultimate_payloads"] += 1
            n = place(event)
            if event["in_live_window"]:
                self.rounds[n]["live_ultimate_events"] += 1
                self.rounds[n]["live_distinct_ultimate_payloads"] += first
                by_body[n, event["word0"]].append(event)
        candidates = self._candidates(match, place, by_body, counts)
        self._pair(candidates, counts)
        for flag in self.flags.values():
            if flag["in_live_window"]:
                self.rounds[flag["round_number"]].update(metrics(flag))
        for row in self.rounds:
            counts.update(row)
        counts["unpaired_ultimate_events"] = len(self.events) - counts["live_ultimate_matches"]

    def _candidates(self, match, place, by_body, counts):
        previous, candidates = {}, {}
        for write in match.signals.get(ACTIVE, ()):
            state, i = write["actor_net_guid"], write["first_row_ordinal"]
            flag = _flag(write, previous.get(state), counts)
            self.flags[i], previous[state] = flag, write
            n = place(flag)
            if not flag["starts_true_run"]:
                continue
            if not flag["in_live_window"]:
                counts["ultimate_outside_live"] += 1
                continue
            body = match.roster.current_body(state, write, i)
            flag["body_at_write"] = body
            if body:
                hits = [e for e in by_body[n, body["character_net_guid"]]
                        if abs(e["time_ms"] - write["time_ms"]) <= WINDOW_MS]
                for event in hits:
                    event["candidate_start_rows"].append(i)
                    flag["candidate_event_rows"].append(event["event_row_ordinal"])
                candidates[i] = hits
            else:
                counts["ultimate_unknown_body"] += 1
        return candidates

    def _pair(self, candidates, counts):
        """Only now do we know whether another start claims the same event."""
        for i, hits in candidates.items():
            if not hits:
                counts["ultimate_missing_event"] += 1
            elif len(hits) != 1 or len(hits[0]["candidate_start_rows"]) != 1:
                counts["ambiguous_ultimate_starts"] += 1
            else:
                event, flag = hits[0], self.flags[i]
                flag["event_row_ordinal"] = event["event_row_ordinal"]
                event["start_row_ordinal"] = i
                event["event_minus_write_ms"] = event["time_ms"] - flag["time_ms"]
