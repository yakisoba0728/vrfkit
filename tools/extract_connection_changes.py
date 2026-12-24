"""Write local player connection-state changes from the main replication stream.

Each record preserves all owner witnesses, including disagreement and the
last explicit main-field ordinal of each member. The report contains local
actor references and no account strings. Keep it private like its source.
"""
from __future__ import annotations

import argparse
from collections import Counter
import json
from pathlib import Path
import sys

import pyarrow as pa

from atomic_io import sha256_file as sha, staged_output, strict_json_loads
from check_connection_status import main_history
from connection_changes import changes
from connection_controllers import Assignments
from connection_scope import roster
from replication_schema import Declarations, main_declarations

INPUTS = ("manifest.json", "fields.parquet", "actors.parquet", "net_guids.parquet")
SOURCES = (
    "extract_connection_changes.py", "connection_changes.py", "connection_votes.py", "connection_controllers.py",
    "check_connection_status.py", "connection_history.py", "connection_predictions.py",
    "connection_windows.py", "connection_children.py", "connection_scope.py", "team_state.py",
    "check_unique_ids.py", "player_identity.py", "inventory_slots.py", "movement_evidence.py",
    "replication_schema.py", "hold_interactions.py", "continuous_values.py", "wire_bits.py", "atomic_io.py",
)


class Conflicts:
    """Keep one interval open when a disagreement changes to another disagreement."""
    def __init__(self):
        self.started = {}
        self.counts = Counter(intervals=0, resolved=0, within_50_ms=0, within_1000_ms=0, unresolved=0)

    def observe(self, record):
        player = record["player_state_net_guid"]
        time = record["time_ms"]
        if record["kind"] == "conflict" and player not in self.started:
            self.started[player] = time
            self.counts["intervals"] += 1
        elif record["kind"] != "conflict" and player in self.started:
            elapsed = time - self.started.pop(player)
            if record["kind"] == "consensus":
                self.counts["resolved"] += 1
                self.counts["within_50_ms"] += elapsed <= 50
                self.counts["within_1000_ms"] += elapsed <= 1000

    def summary(self):
        result = self.counts.copy()
        result["unresolved"] = result["intervals"] - result["resolved"]
        return result


def write(export, stage):
    manifest = strict_json_loads((export / "manifest.json").read_bytes())
    build, players = manifest["replay_build"], roster(manifest["players"])
    declared = {None: Declarations(members=main_declarations(manifest))}
    _, history, inputs = main_history(export, build, players, declared)
    timeline = history.timeline
    counts = Counter(times=len(timeline.times()), changes=0, consensus=0, conflict=0, missing=0,
                     votes=0, afk_true=0, status_1=0, status_2=0, status_3=0, status_4=0)
    conflicts = Conflicts()
    controllers = Assignments(players)
    path = stage / "changes.ndjson"
    with path.open("w", encoding="utf-8", newline="\n") as stream:
        for record in changes(timeline, tuple(players)):
            conflicts.observe(record)
            controllers.observe(record)
            counts["changes"] += 1
            counts[record["kind"]] += 1
            counts["votes"] += len(record["votes"])
            if record["kind"] == "consensus":
                counts["afk_true"] += record["afk"]
                counts["status_" + str(record["status"])] += 1
            history.member_origins(record["votes"])
            stream.write(json.dumps(record, allow_nan=False, separators=(",", ":")) + "\n")
    bindings = stage / "controllers.ndjson"
    with bindings.open("w", encoding="utf-8", newline="\n") as stream:
        for record in controllers.records(history):
            stream.write(json.dumps(record, allow_nan=False, separators=(",", ":")) + "\n")
    return {
        "schema_version": 1, "replay_build": build, "counts": counts,
        "conflicts": conflicts.summary(), "controllers": controllers.counts, "fields": inputs,
        "source_sha256": {name: sha(Path(__file__).with_name(name)) for name in SOURCES},
        "output_sha256": {p.name: sha(p) for p in (path, bindings)},
        "scope": "Changes in distinct AFK and status pairs from main-stream views with a nonzero owner.",
    }


def extract(export, out):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".connection-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        report = extract(args.export_dir, args.out_dir)
    except (OSError, ValueError, TypeError, KeyError, OverflowError, pa.ArrowException):
        print("Could not verify the connection changes and their supporting fields.", file=sys.stderr)
        return 1
    print(json.dumps(report["counts"], sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
