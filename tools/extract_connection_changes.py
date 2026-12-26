"""Write local player connection-state changes from the main replication stream.

Each record preserves all owner witnesses, including disagreement and the
last explicit main-field ordinal of each member. The report contains local
actor references and no account strings. Keep it private like its source.
"""
from __future__ import annotations

from collections import Counter

from atomic_io import report_hashes, run_report_cli, staged_output, strict_json_loads, write_line
from domain_report import source_files
from check_connection_status import main_history
from connection_changes import changes
from connection_controllers import Assignments
from connection_scope import roster
from replication_schema import Declarations, main_declarations

INPUTS = ("manifest.json", "fields.parquet", "actors.parquet", "net_guids.parquet")
SOURCES = source_files(__file__)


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
            write_line(stream, record)
    bindings = stage / "controllers.ndjson"
    with bindings.open("w", encoding="utf-8", newline="\n") as stream:
        for record in controllers.records(history):
            write_line(stream, record)
    return {
        "schema_version": 1, "replay_build": build, "counts": counts,
        "conflicts": conflicts.summary(), "controllers": controllers.counts, "fields": inputs,
        **report_hashes(stage, SOURCES),
        "scope": "Changes in distinct AFK and status pairs from main-stream views with a nonzero owner.",
    }


def extract(export, out):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".connection-")


def main(argv=None):
    return run_report_cli(__doc__, extract, "connections", argv, summaries=("counts",), failure=lambda _: 0,
                          error_message="Could not verify the connection changes and their supporting fields.")


if __name__ == "__main__":
    raise SystemExit(main())
