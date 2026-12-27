"""Counting and provenance shared by the readers that publish an NDJSON report."""
from __future__ import annotations

import re
from collections import Counter
from functools import cache
from pathlib import Path

from atomic_io import is_file, report_hashes, write_line

TOOLS = Path(__file__).parent
_IMPORT = re.compile(r"^[ \t]*(?:from[ \t]+(\w+)[ \t]+import\b|import[ \t]+([^\n#]+))", re.MULTILINE)
# Snapshot tables shared by these readers. See atomic_io.CHECKPOINT_PARQUET_FILES for all tables.
CHECKPOINTS = tuple(f"checkpoint_{table}.parquet" for table in
                    ("fields", "actors", "net_guids", "export_groups", "export_fields"))


def _imports(name):
    """The tools/ modules that `name` imports anywhere, including inside a function.

    A pattern costs a tenth of parsing the file. test_domain_report.py
    compares it to the syntax tree of every module here.
    """
    text = (TOOLS / name).read_text(encoding="utf-8")
    modules = {module.split()[0] for source, listed in _IMPORT.findall(text)
               for module in (listed.split(",") if listed else (source,))}
    return [file for file in (f"{module}.py" for module in modules) if is_file(TOOLS / file)]


@cache
def source_files(script):
    """`script` and every tools/ module it can reach through imports, sorted by name.

    Read from the import statements: a receipt hashing a hand-kept list
    stays the same when a module missing from that list changes the output.
    """
    found, pending = set(), [Path(script).name]
    while pending:
        name = pending.pop()
        if name not in found:
            found.add(name)
            pending.extend(_imports(name))
    return tuple(sorted(found))


def artifact_hashes(stage, script, streams, *reports, sources_key="tools_sha256"):
    """Hash the named streams and the receipts of their nested reports."""
    outputs = [*(f"{name}/receipt.json" for name in reports),
               *(f"{name}.ndjson" for name in streams)]
    hashes = report_hashes(stage, source_files(script), outputs=outputs)
    return {"artifacts_sha256": hashes["output_sha256"], sources_key: hashes["source_sha256"]}


def stream_hashes(stage, script, *streams, **aliases):
    """Preserve older flat receipts, using the same source digest for each alias."""
    outputs = (f"{name}.ndjson" for name in streams)
    hashes = report_hashes(stage, source_files(script), outputs=outputs)
    sources = hashes["source_sha256"]
    return {"source_sha256": sources,
            **{f"{name}_sha256": hashes["output_sha256"][f"{name}.ndjson"] for name in streams},
            **{f"{key}_sha256": sources[filename] for key, filename in aliases.items()}}


def closed_counts(counts, names):
    """`counts` in the order of `names`, or ValueError for a counter the summary would never print."""
    if stray := sorted(set(counts) - set(names)):
        raise ValueError(f"counters missing from COUNT_KEYS: {stray}")
    return {name: counts[name] for name in names}


class Report:
    """The open streams of one report, its zero-inclusive counts and its rejections."""

    def __init__(self, files, names):
        self.files = files
        self.names = tuple(names)
        self.counts = Counter(dict.fromkeys(self.names, 0))
        self.reasons = Counter()

    def reject(self, reason, number=1):
        self.reasons[reason] += number
        self.counts["rejected"] += number

    def emit(self, name, row):
        """Count and write one row. A status other than `decoded` also rejects it."""
        if (status := row.get("status", "decoded")) != "decoded":
            self.reject(status)
        self.counts[name] += 1
        write_line(self.files[name], row)

    def receipt(self, stage, sources, build, *, rejection_keys=("rejected",), **details):
        """Check the counter vocabulary and rejection tally after closing the streams."""
        if sum(self.counts[key] for key in rejection_keys) != self.reasons.total():
            raise ValueError("inconsistent rejection tally")
        return dict(schema_version=1, replay_build=build, counts=closed_counts(self.counts, self.names),
                    rejection_reasons=self.reasons, **details, **report_hashes(stage, sources))
