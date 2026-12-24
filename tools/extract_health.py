"""Read damage, healing, decay and section broadcasts in physical order.

Use one main export. Retain each raw window and preserve missing source
parameters. Compare consecutive balances and clocks without changing a
reported amount. A rejection is recorded and makes the command exit 1.
"""
from __future__ import annotations

import argparse
from collections import Counter
from contextlib import ExitStack
import json
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import sha256_file as sha, staged_output
import combat_stream as stream
from continuous_effects import split_calls
import damage_calls as damage
from effect_links import write_line
from extract_section_observations import FIELDS
import health_calls as health
from health_history import Intervals, Sections
from health_sources import BODY, TIME, Sources
from wire_bits import WireError, iter_selected, text

INPUTS = stream.INPUTS
SOURCES = (*stream.SOURCES, "extract_health.py", "health_calls.py", "health_history.py", "health_sources.py",
           "reload_evidence.py")
OUTPUTS = ("calls", "history", "links", "balances", "sweeps", "intervals")
COUNTS = (*OUTPUTS, "selected_rows", "rejected", "call_rows", "placed_heals",
          "compared_amounts", "different_amounts", "recipients", "senders", "controllers", "origins",
          "unique_clocks", "alternating_clocks", "ambiguous_clocks", "missing_clocks",
          "prior_sections", "balanced", "opposite_balanced", "older_sections", "older_balanced",
          "complete_sweeps", "changing_sweeps")
FUNCTIONS = (*damage.CALLS, *health.CALLS)
HEADS = health.FIRST | {fn + ".DamageTaken" for fn in damage.CALLS}
EPSILON = 0.00002


def _slots(roster):
    cache = roster.declared.get(health.CNC, {})
    known = set(health.routes(roster.build)) | {h for h, _ in damage.CALLS.values()}
    known.update(h for h, (name, _) in cache.items() if name in FUNCTIONS)
    return known


def _groups(export, roster):
    # Collect by either route or name. Dropping an unrecognised parameter
    # could turn a corrupt call into a convincing shorter call.
    slots = pa.array(sorted(_slots(roster)), pa.uint32())
    pattern = "^(" + "|".join(FUNCTIONS) + r")(\.|$)"

    def mask(batch):
        route = pc.and_(pc.equal(text(batch, "group_path"), health.CNC), pc.is_in(batch.column("handle"), slots))
        return pc.or_kleene(route, pc.match_substring_regex(text(batch, "field_name"), pattern))

    yield from split_calls(iter_selected(export / "fields.parquet", FIELDS, mask), HEADS)


def _history(export, reader):
    if not reader.calls:
        return
    names = pa.array([*BODY, "Owner", "Instigator"])
    slots = _slots(reader.roster)
    actors = pa.array(sorted(reader.characters | reader.owners), pa.uint32())
    times = pa.array(sorted({t for _, t in reader.calls if t is not None}), pa.uint32())

    def mask(batch):
        name = text(batch, "field_name")
        refs = pc.and_(pc.is_in(name, names), pc.is_in(batch.column("actor_net_guid"), actors))
        clocks = pc.and_(pc.equal(name, TIME), pc.is_in(batch.column("time_ms"), times))
        return pc.or_kleene(refs, clocks)

    for i, row in iter_selected(export / "fields.parquet", FIELDS, mask):
        # An invalid call member can have a property name. Its raw window
        # already appears in calls and must not become a second observation.
        if row["group_path"] == health.CNC and row["handle"] in slots:
            continue
        if row["field_name"] == TIME and (row["actor_net_guid"], row["time_ms"]) not in reader.calls:
            continue
        if reader.relevant(row):
            yield reader.observe(i, row)


def _windows(rows, call):
    if call["status"] != "decoded":
        return stream.windows(rows, call)
    return [{"physical_row_ordinal": i, "raw_bits_hex": r["raw_bits"].hex(),
             **{k: r[k] for k in ("handle", "field_name", "bit_count", "compatible_checksum")}} for i, r in rows]


def _call(rows, component, hits):
    i, first = rows[0]
    fn = (first["field_name"] or "").partition(".")[0]
    item = {"first_row_ordinal": i, "last_row_ordinal": rows[-1][0], "amount_residual": None,
            **{k: first[k] for k in (*stream.COORDS, "group_path", "handle")}}
    try:
        if fn in damage.CALLS:
            params = hits.decode(rows)
            item.update(parameters=params, function=fn)
            if changes := params.get("LifeChangeEvents"):
                item["amount_residual"] = params["DamageTaken"] + sum(e["DeltaLife"] for e in changes)
        else:
            item.update(component.decode(rows))
            if fn in (health.HEAL, health.DECAY):
                params = item["parameters"]
                amount = params["HealTaken" if fn == health.HEAL else "DecayApplied"]
                item["amount_residual"] = amount - sum(e["DeltaLife"] for e in params[health.BY_SECTION])
    except WireError as error:
        return dict(item, function=None, parameters=None, status=str(error))
    return dict(item, status="decoded")


class Health:
    def __init__(self, roster, files):
        self.roster, self.files = roster, files
        self.counts = Counter(dict.fromkeys(COUNTS, 0))
        self.functions = Counter(dict.fromkeys(FUNCTIONS, 0))
        self.reasons = Counter()
        self.sections = Sections(roster.registry)
        self.intervals = Intervals()

    def emit(self, name, item):
        self.counts[name] += 1
        if item.get("status", "decoded") != "decoded":
            self.reasons[item["status"]] += 1
            self.counts["rejected"] += 1
        write_line(self.files[name], item)

    def _read(self, export):
        args = self.roster.build, self.roster.declared, self.roster.registry, self.roster.actors
        component, hits = health.Decoder(*args), damage.Decoder(*args)
        for rows in _groups(export, self.roster):
            call = _call(rows, component, hits)
            self.counts["call_rows"] += len(rows)
            self.emit("calls", dict(call, windows=_windows(rows, call)))
            if call["status"] == "decoded":
                self.functions[call["function"]] += 1
                self.counts["placed_heals"] += "placed_actor" in call
                if call["amount_residual"] is not None:
                    self.counts["compared_amounts"] += 1
                    self.counts["different_amounts"] += abs(call["amount_residual"]) > EPSILON
            yield call

    def _compare(self, record):
        for ref, total, matches in (("residual", "prior_sections", "balanced"),
                                    ("prior_to_previous_residual", "older_sections", "older_balanced")):
            if record[ref] is not None:
                self.counts[total] += 1
                self.counts[matches] += abs(record[ref]) <= EPSILON
        if record["opposite_residual"] is not None:
            self.counts["opposite_balanced"] += abs(record["opposite_residual"]) <= EPSILON
        self.emit("balances", record)

    def _link(self, call, proof, balances):
        for key in ("recipient", "sender", "controller", "origin"):
            self.counts[key + "s"] += proof[key] is not None
        basis = proof["clock_basis"]
        if not basis:
            basis = "ambiguous" if len(proof["clock_rows"]) > 1 else "missing"
        self.counts[basis + "_clocks"] += 1
        self.emit("links", proof)
        diff = self.intervals.observe(call, proof["transform_time"], balances)
        if diff:
            self.emit("intervals", diff)

    def run(self, export):
        calls = list(self._read(export))
        reader = Sources(self.roster, (x for x in calls if x["function"] not in damage.CALLS))
        for item in _history(export, reader):
            self.emit("history", item)
        for call in calls:
            records = self.sections.observe(call)
            for record in records:
                self._compare(record)
            if call["function"] in health.CALLS:
                self._link(call, reader.describe(call), records)
        for group in self.sections.sweeps():
            self.counts["complete_sweeps"] += group["complete"]
            self.counts["changing_sweeps"] += not group["same_balances"]
            self.emit("sweeps", group)
        self.counts["selected_rows"] = self.counts["history"] + self.counts["call_rows"]


def write(export, stage):
    roster = stream.roster(export)
    with ExitStack() as stack:
        files = {name: stack.enter_context((stage / (name + ".ndjson")).open("w", encoding="utf-8", newline="\n"))
                 for name in OUTPUTS}
        report = Health(roster, files)
        report.run(export)
    return {"schema_version": 1, "replay_build": roster.build, "counts": report.counts,
            "rejection_reasons": report.reasons, "decoded_functions": report.functions, "balance_tolerance": EPSILON,
            "output_sha256": {p.name: sha(p) for p in stage.glob("*.ndjson")},
            "source_sha256": {name: sha(Path(__file__).with_name(name)) for name in SOURCES}}


def extract(export, out):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".health-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", required=True, type=Path)
    parser.add_argument("--out-dir", required=True, type=Path)
    args = parser.parse_args(argv)
    try:
        doc = extract(args.export_dir, args.out_dir)
    except (OSError, KeyError, TypeError, ValueError, pa.ArrowException) as error:
        print(f"health input or output failed ({type(error).__name__})", file=sys.stderr)
        return 1
    for key in ("counts", "rejection_reasons"):
        print(json.dumps(doc[key], sort_keys=True))
    return int(bool(doc["rejection_reasons"]))


if __name__ == "__main__":
    raise SystemExit(main())
