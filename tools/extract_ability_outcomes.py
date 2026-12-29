"""Replay ability statistics and compare reported healing with health broadcasts.

Use the main stream of one export. 'health/' contains the independently
decoded source calls and owner evidence. 'updates' indexes the original
cast windows without copying account-bearing bytes. A rejected input
disables healing comparisons and makes the command exit nonzero.
With --with-checkpoints, compare saved casts to the last main update
through the checkpoint frame. Saved differences never create new casts.
"""
from __future__ import annotations

from collections import Counter
from contextlib import closing

from ability_bindings import Rounds
import ability_checkpoints
from ability_healing import Healing, HEALING
from ability_stream import Stream
from ability_views import CHECK_COUNTS, Casts, Checks, first_heal
from atomic_io import load_manifest, ndjson_files, ndjson_reader, report_tool, sha256_file as sha
from domain_report import CHECKPOINTS, Report, source_files
import combat_stream
import extract_health as health
import health_calls
from phase_clocks import Timeline
from wire_bits import WireError

PENDING_LIMIT = 16 << 20
INPUTS = (*health.INPUTS, "events.parquet")
SOURCES = source_files(__file__)
OUTPUTS = ("rounds", "phases", "transitions", "repeats", "clocks", "references", "inventory",
           "updates", "frames", "casts", "changes", "heals")
COUNTS = (*OUTPUTS, *CHECK_COUNTS, "cast_rows", "verified_frames", "controlled_updates", "extra_zero_arrays", "rejected",
          "health_rejected", "bound_heals", "matched_heals", "unmatched_bound_heals", "healing_targets",
          "exact_prefixes", "first_heal_clocks", "sampled_effect_times", "equal_effect_times")


def _read_heals(root, reader):
    with ndjson_reader(root, "calls") as rows, ndjson_reader(root, "links") as links:
        calls = (x for x in rows if x["function"] in health_calls.CALLS)
        for call, link in zip(calls, links, strict=True):
            if call["first_row_ordinal"] != link["first_row_ordinal"]:
                raise WireError("ability_health_order")
            if call["function"] == health_calls.HEAL:
                reader.offer(call, link)
                yield call["first_row_ordinal"], (reader.heals[-1], link["transform_time"])


class Outcomes(Report):
    def __init__(self, files, roster, saved=False):
        super().__init__(files, (*COUNTS, "cast_snapshots", *ability_checkpoints.COUNTS) if saved else COUNTS)
        self.stream = Stream(roster)
        self.bindings, self.results = Counter(), Counter()
        self.checks = Checks()
        self.saved, self.snapshots = saved, None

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
            if self.snapshots:
                self.snapshots.observe(item, casts.history)
            self.counts["cast_rows"] += len(rows)
            self.counts["controlled_updates"] += item.get("possession") is not None
            self.counts["extra_zero_arrays"] += sum(node["extra_zero"] for node in item["shapes"] or ())
            self.emit("updates", item)
            for frame in frames:
                self.counts["verified_frames"] += frame["source_player_state_net_guid"] is not None
                if frame["changed"]:
                    frame["effect_identity_changes"] = self.checks.frame(frame)
                self.emit("frames", frame)
        for cast in casts.summaries(timeline, game):
            self.checks.cast(cast)
            self.emit("casts", cast)
        self.counts.update(self.checks.counts)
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

    def run(self, export, stage, manifest=None):
        rounds = Rounds.read(export)
        for event in rounds.starts:
            self.emit("rounds", event)
        pending = health.pending_calls(self.stream.roster, PENDING_LIMIT)
        self.stream.publish(export, self.emit, pending)
        timeline, game = self._phase(rounds)
        if self.saved:
            self.snapshots = ability_checkpoints.Snapshots(rounds, timeline)
        changes = self._casts(timeline, game)
        root = stage / "health"
        receipt = health._extract(export, root, pending)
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
        if self.snapshots:
            with closing(self.snapshots.records(export, manifest, self.counts)) as snapshots:
                for record in snapshots:
                    self.emit("cast_snapshots", record)


def write(export, stage, saved=False):
    manifest = load_manifest(export)
    roster = combat_stream.roster(export, manifest)
    with ndjson_files(stage, (*OUTPUTS, "cast_snapshots") if saved else OUTPUTS) as files:
        report = Outcomes(files, roster, saved)
        report.run(export, stage, manifest)
    return report.receipt(stage, SOURCES, roster.build, with_checkpoints=saved,
                          reported_observed_pair=report.checks.phase_pairs,
                          heal_bindings=report.bindings,
                          heal_results=report.results, health_receipt_sha256=sha(stage / "health" / "receipt.json"))


extract, main = report_tool(
    __doc__, "ability", INPUTS, write, prefix=".ability-outcomes-", checkpoints=CHECKPOINTS,
    summaries=("counts", "rejection_reasons", "heal_bindings", "heal_results"))


if __name__ == "__main__":
    raise SystemExit(main())
