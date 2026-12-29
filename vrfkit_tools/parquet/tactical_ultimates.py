"""Match flag rises to server payloads only on a unique two-way live-round join."""
from __future__ import annotations

from collections import Counter, defaultdict

from ..wire import WireError
from .hold_interactions import ACTIVE
from .tactical_rounds import live

WINDOW_MS = 100
METRICS = ("live_ultimate_true_runs", "live_ultimate_rises", "live_ultimate_matches")
ROUND_METRICS = (*METRICS, "live_ultimate_events", "live_distinct_ultimate_payloads")
COUNTS = (*ROUND_METRICS, "ultimate_true_runs", "ultimate_initial_true", "ultimate_repeats",
          "distinct_ultimate_payloads", "repeated_ultimate_payloads", "ultimate_outside_live",
          "ultimate_unknown_body", "ultimate_missing_event", "ambiguous_ultimate_starts", "unpaired_ultimate_events")


def metrics(flag):
    if flag["starts_true_run"] and flag["in_live_window"]:
        yield METRICS[0]
        if flag["previous_value"] is False:
            yield METRICS[1]
        if flag["event_row_ordinal"] is not None:
            yield METRICS[2]


def _flag(write, prior, totals):
    last = prior and prior["value"]
    if prior:
        if (write["first_row_ordinal"] <= prior["first_row_ordinal"]
                or write["time_ms"] < prior["time_ms"] or write["packet_id"] < prior["packet_id"]):
            raise WireError("ultimate_order")
        totals["ultimate_repeats"] += last == write["value"]
    start = write["value"] and last is not True
    totals["ultimate_true_runs"] += start
    totals["ultimate_initial_true"] += start and last is None
    return dict(write, starts_true_run=start, previous_value=last,
                previous_row_ordinal=prior and prior["first_row_ordinal"], body_at_write=None,
                candidate_event_rows=[], event_row_ordinal=None)


class Ultimates:
    def __init__(self, match, number, counts: Counter):
        self.events, self.flags = [], {}
        self.rounds = [Counter(dict.fromkeys(ROUND_METRICS, 0)) for _ in match.rounds]
        markers, previous, candidates = defaultdict(list), {}, {}

        def locate(entry):
            i = number(entry["time_ms"])
            game = match.rounds[i] if i >= 0 else None
            entry.update(round_number=game and game["round_number"], in_live_window=bool(game and live(game, entry["time_ms"])))
            return i

        for source in match.ultimates:
            event = dict(source, candidate_start_rows=[], start_row_ordinal=None, event_minus_write_ms=None)
            self.events.append(event)
            original = event["payload_index"] == 0
            counts["distinct_ultimate_payloads" if original else "repeated_ultimate_payloads"] += 1
            i = locate(event)
            if event["in_live_window"]:
                self.rounds[i]["live_ultimate_events"] += 1
                self.rounds[i]["live_distinct_ultimate_payloads"] += original
                markers[i, event["word0"]].append(event)

        for write in match.signals.get(ACTIVE, ()):
            state, row = write["actor_net_guid"], write["first_row_ordinal"]
            flag = self.flags[row] = _flag(write, previous.get(state), counts)
            previous[state] = write
            i = locate(flag)
            if not flag["starts_true_run"]:
                continue
            if not flag["in_live_window"]:
                counts["ultimate_outside_live"] += 1
                continue
            body = flag["body_at_write"] = match.roster.current_body(state, write, row)
            if not body:
                counts["ultimate_unknown_body"] += 1
                continue
            eligible = markers[i, body["character_net_guid"]]
            candidates[row] = [event for event in eligible if abs(event["time_ms"] - write["time_ms"]) <= WINDOW_MS]
            for event in candidates[row]:
                event["candidate_start_rows"].append(row)
                flag["candidate_event_rows"].append(event["event_row_ordinal"])

        for row, plausible in candidates.items():
            if not plausible:
                counts["ultimate_missing_event"] += 1
            elif len(plausible) > 1 or len(plausible[0]["candidate_start_rows"]) > 1:
                counts["ambiguous_ultimate_starts"] += 1
            else:
                event, flag = plausible[0], self.flags[row]
                flag["event_row_ordinal"] = event["event_row_ordinal"]
                event.update(start_row_ordinal=row, event_minus_write_ms=event["time_ms"] - flag["time_ms"])
        for flag in self.flags.values():
            if flag["in_live_window"]:
                self.rounds[flag["round_number"]].update(metrics(flag))
        for summary in self.rounds:
            counts.update(summary)
        counts["unpaired_ultimate_events"] = len(self.events) - counts["live_ultimate_matches"]
