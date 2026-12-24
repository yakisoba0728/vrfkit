"""Replay ability statistics and compare reported healing with health broadcasts.

Use the main stream of one export. 'health/' contains the independently
decoded source calls and owner evidence. 'updates' indexes the original
cast windows without copying account-bearing bytes. A rejected input
disables healing comparisons and makes the command exit nonzero.
"""
from __future__ import annotations

import argparse
from collections import Counter
from contextlib import ExitStack
import json
from pathlib import Path
import sys

import pyarrow as pa

from ability_bindings import Rounds
from ability_healing import Healing, HEALING
from ability_stream import Stream
from ability_views import Casts, first_heal
from atomic_io import sha256_file as sha, staged_output
import combat_stream
from effect_links import write_line
import extract_health as health
import health_calls
from phase_clocks import Timeline
from wire_bits import WireError, read_parquet

INPUTS = (*health.INPUTS, "events.parquet")
SOURCES = (*health.SOURCES, "extract_ability_outcomes.py", "ability_bindings.py", "ability_healing.py",
           "ability_history.py", "ability_stream.py", "ability_totals.py", "ability_updates.py", "ability_views.py",
           "controlled_pawns.py", "extract_ability_stats.py", "extract_economy.py", "equippable_table.py",
           "extract_kill_ledger.py", "kill_state.py", "phase_clocks.py", "phase_samples.py", "team_state.py")
OUTPUTS = ("rounds", "phases", "transitions", "repeats", "clocks", "references", "inventory",
           "updates", "frames", "casts", "changes", "heals")
COUNTS = (*OUTPUTS, "cast_rows", "verified_frames", "controlled_updates", "extra_zero_arrays", "rejected",
          "health_rejected", "bound_heals", "matched_heals", "unmatched_bound_heals", "healing_targets",
          "exact_prefixes", "first_heal_clocks", "sampled_effect_times", "equal_effect_times")
EVENTS = ["group", "word0", "word1", "payload_tag", "payload_size", "payload_name", "time1",
          "payload_seconds", "raw_payload"]


def _lines(root, name):
    with (root / (name + ".ndjson")).open(encoding="utf-8") as src:
        for line in src:
            yield json.loads(line)


def _read_heals(root, reader):
    calls = (x for x in _lines(root, "calls") if x["function"] in health_calls.CALLS)
    for call, link in zip(calls, _lines(root, "links"), strict=True):
        if call["first_row_ordinal"] != link["first_row_ordinal"]:
            raise WireError("ability_health_order")
        if call["function"] == health_calls.HEAL:
            reader.offer(call, link)
            yield call["first_row_ordinal"], (reader.heals[-1], link["transform_time"])


class Outcomes:
    def __init__(self, files, roster):
        self.files = files
        self.stream = Stream(roster)
        self.counts = Counter(dict.fromkeys(COUNTS, 0))
        self.reasons, self.bindings, self.results = Counter(), Counter(), Counter()

    def reject(self, reason, n=1):
        self.reasons[reason] += n
        self.counts["rejected"] += n

    def emit(self, name, record):
        self.counts[name] += 1
        if record.get("status", "decoded") != "decoded":
            self.reject(record["status"])
        write_line(self.files[name], record)

    def _phase(self, rounds):
        if any(r["status"] != "decoded" for r in self.stream.phase_rows):
            return None, None
        try:
            timeline = Timeline(self.stream.phase_rows, rounds.starts)
        except WireError as exc:
            self.reject(str(exc))
            return None, None
        for step in timeline.transitions:
            self.emit("transitions", step)
        for entry in timeline.repeats:
            self.emit("repeats", entry)
        return timeline, self.stream.phase_rows[0]["actor_net_guid"]

    def _casts(self, timeline, game):
        casts = Casts(self.stream)
        for rows in self.stream.updates():
            item, frames = casts.read(rows)
            self.counts["cast_rows"] += len(rows)
            self.counts["controlled_updates"] += item.get("possession") is not None
            self.counts["extra_zero_arrays"] += sum(node["extra_zero"] for node in item["shapes"] or ())
            self.emit("updates", item)
            for frame in frames:
                self.counts["verified_frames"] += frame["source_player_state_net_guid"] is not None
                self.emit("frames", frame)
        for cast in casts.summaries(timeline, game):
            self.emit("casts", cast)
        return casts.changes

    def _compare(self, change, calls, timeline, game):
        for target in change["targets"]:
            result = target["heal_prefix"]["result"]
            self.results[result] += 1
            self.counts["healing_targets"] += 1
            self.counts["exact_prefixes"] += result == "unique_sum"
        onset = first_heal(change, calls, timeline, self.stream.samples, game)
        if onset:
            self.counts["first_heal_clocks"] += 1
            equal = onset["sample"]["elapsed"]["equal"]
            self.counts["sampled_effect_times"] += equal is not None
            self.counts["equal_effect_times"] += equal is True
        change["first_heal"] = onset

    def run(self, export, stage):
        rounds = Rounds(read_parquet(export / "events.parquet", columns=EVENTS).to_pylist())
        for event in rounds.starts:
            self.emit("rounds", event)
        for name, record in self.stream.records(export):
            self.emit(name, record)
        timeline, game = self._phase(rounds)
        changes = self._casts(timeline, game)
        root = stage / "health"
        receipt = health.extract(export, root)
        self.counts["health_rejected"] = receipt["counts"]["rejected"]
        for reason, n in receipt["rejection_reasons"].items():
            self.reject("health." + reason, n)
        reader = Healing(rounds, self.stream.slots)
        calls = dict(_read_heals(root, reader))
        for change in changes:
            if (change["statistic"], change["string_table"], change["localized_stat"]) == HEALING:
                reader.compare(change, valid=not self.reasons)
                self._compare(change, calls, timeline, game)
            self.emit("changes", change)
        for heal in reader.heals:
            self.bindings[heal["basis"]] += 1
            bound, matched = heal["basis"] == "bound", heal["counter"] is not None
            self.counts["bound_heals"] += bound
            self.counts["matched_heals"] += matched
            self.counts["unmatched_bound_heals"] += bound and not matched
            self.emit("heals", heal)


def write(export, stage):
    roster = combat_stream.roster(export)
    with ExitStack() as stack:
        files = {name: stack.enter_context((stage / (name + ".ndjson")).open("w", encoding="utf-8", newline="\n"))
                 for name in OUTPUTS}
        report = Outcomes(files, roster)
        report.run(export, stage)
    return {"schema_version": 1, "replay_build": roster.build, "counts": report.counts,
            "rejection_reasons": report.reasons, "heal_bindings": report.bindings, "heal_results": report.results,
            "output_sha256": {p.name: sha(p) for p in stage.glob("*.ndjson")},
            "health_receipt_sha256": sha(stage / "health" / "receipt.json"),
            "source_sha256": {name: sha(Path(__file__).with_name(name)) for name in SOURCES}}


def extract(export, out):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".ability-outcomes-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", required=True, type=Path)
    parser.add_argument("--out-dir", required=True, type=Path)
    args = parser.parse_args(argv)
    try:
        doc = extract(args.export_dir, args.out_dir)
    except (OSError, KeyError, TypeError, ValueError, pa.ArrowException) as error:
        print(f"ability input or output failed ({type(error).__name__})", file=sys.stderr)
        return 1
    for k in ("counts", "rejection_reasons", "heal_bindings", "heal_results"):
        print(json.dumps(doc[k], sort_keys=True))
    return int(bool(doc["rejection_reasons"]))


if __name__ == "__main__":
    raise SystemExit(main())
