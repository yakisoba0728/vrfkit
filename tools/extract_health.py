"""Read damage, healing, decay and section broadcasts in physical order.

Use one main export. Retain each raw window and preserve missing source
parameters. Compare consecutive balances and clocks without changing a
reported amount. A rejection is recorded and makes the command exit 1.
"""
from __future__ import annotations

from collections import Counter
from contextlib import closing

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import ndjson_files, report_hashes, run_report_cli, staged_output, write_line
from domain_report import source_files
import combat_stream as stream
from continuous_effects import split_calls
from damage_arrays import LIFE
import damage_calls as damage
from extract_section_observations import FIELDS
import health_calls as health
from health_history import Intervals, Sections
from health_sources import BODY, TIME, Sources
from wire_bits import PendingTuples, WireError, iter_selected, text_mask

INPUTS = stream.INPUTS
SOURCES = source_files(__file__)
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


def _call_mask(roster):
    # Collect by either route or name. Dropping an unrecognised parameter
    # could turn a corrupt call into a convincing shorter call.
    slots = pa.array(sorted(_slots(roster)), pa.uint32())
    pattern = "^(" + "|".join(FUNCTIONS) + r")(\.|$)"

    def mask(batch):
        group = text_mask(batch, "group_path", pc.equal, health.CNC)
        route = pc.and_(group, pc.is_in(batch.column("handle"), slots))
        return pc.or_kleene(route, text_mask(batch, "field_name",
                                             pc.match_substring_regex, pattern))

    return mask


def pending_calls(roster, limit_bytes):
    return PendingTuples(_call_mask(roster), FIELDS, limit_bytes=limit_bytes)


def _groups(export, roster, pending=None):
    path = export / "fields.parquet"
    rows = iter_selected(path, FIELDS, _call_mask(roster)) if pending is None else pending.dict_rows(path)
    with closing(rows):
        yield from split_calls(rows, HEADS)


def _history(export, reader):
    if not reader.calls:
        return
    names = pa.array([*BODY, "Owner", "Instigator"])
    slots = _slots(reader.roster)
    actors = pa.array(sorted(reader.characters | reader.owners), pa.uint32())
    times = pa.array(sorted({t for _, t in reader.calls if t is not None}), pa.uint32())

    def mask(batch):
        refs = pc.and_(text_mask(batch, "field_name", pc.is_in, names),
                       pc.is_in(batch.column("actor_net_guid"), actors))
        clocks = pc.and_(text_mask(batch, "field_name", pc.equal, TIME),
                         pc.is_in(batch.column("time_ms"), times))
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
             "handle": r["handle"], "field_name": r["field_name"], "bit_count": r["bit_count"],
             "compatible_checksum": r["compatible_checksum"]} for i, r in rows]


def _call(rows, component, hits):
    i, first = rows[0]
    fn = (first["field_name"] or "").partition(".")[0]
    item = {"first_row_ordinal": i, "last_row_ordinal": rows[-1][0], "amount_residual": None,
            **{k: first[k] for k in (*stream.COORDS, "group_path", "handle")}}
    try:
        if fn in damage.CALLS:
            params = hits.decode(rows)
            item.update(parameters=params, function=fn)
            if changes := params.get(LIFE):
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

    def _read(self, export, pending):
        args = self.roster.build, self.roster.declared, self.roster.registry, self.roster.actors
        component, hits = health.Decoder(*args), damage.Decoder(*args)
        for rows in _groups(export, self.roster, pending):
            call = _call(rows, component, hits)
            self.counts["call_rows"] += len(rows)
            self.emit("calls", dict(call, windows=_windows(rows, call)))
            if call["status"] == "decoded":
                self.functions[call["function"]] += 1
                self.counts["placed_heals"] += "placed_actor" in call
                if call["amount_residual"] is not None:
                    self.counts["compared_amounts"] += 1
                    self.counts["different_amounts"] += abs(call["amount_residual"]) > EPSILON
            balances = self.sections.observe(call)
            for record in balances:
                self._compare(record)
            if call["function"] in damage.CALLS:
                continue
            # The calls and balances are already on disk. Sweeps and links
            # need only scalar parameters. Rejections still veto clock ties.
            if params := call["parameters"]:
                params.pop(LIFE, None)
                params.pop(health.BY_SECTION, None)
            yield call, self.intervals.leading(balances)

    def _compare(self, record):
        for ref, total, matches in (("residual", "prior_sections", "balanced"),
                                    ("prior_to_previous_residual", "older_sections", "older_balanced")):
            if record[ref] is not None:
                self.counts[total] += 1
                self.counts[matches] += abs(record[ref]) <= EPSILON
        if record["opposite_residual"] is not None:
            self.counts["opposite_balanced"] += abs(record["opposite_residual"]) <= EPSILON
        self.emit("balances", record)

    def _link(self, call, proof, leading):
        for key in ("recipient", "sender", "controller", "origin"):
            self.counts[key + "s"] += proof[key] is not None
        basis = proof["clock_basis"]
        if not basis:
            basis = "ambiguous" if len(proof["clock_rows"]) > 1 else "missing"
        self.counts[basis + "_clocks"] += 1
        self.emit("links", proof)
        diff = self.intervals.link(call, proof["transform_time"], leading)
        if diff:
            self.emit("intervals", diff)

    def run(self, export, pending=None):
        calls = list(self._read(export, pending))
        reader = Sources(self.roster, (call for call, _ in calls))
        for item in _history(export, reader):
            self.emit("history", item)
        for call, leading in calls:
            if call["function"] in health.CALLS:
                self._link(call, reader.describe(call), leading)
        for group in self.sections.sweeps():
            self.counts["complete_sweeps"] += group["complete"]
            self.counts["changing_sweeps"] += not group["same_balances"]
            self.emit("sweeps", group)
        self.counts["selected_rows"] = self.counts["history"] + self.counts["call_rows"]


def write(export, stage, *, pending=None):
    roster = stream.roster(export)
    with ndjson_files(stage, OUTPUTS) as files:
        report = Health(roster, files)
        report.run(export, pending)
    return {"schema_version": 1, "replay_build": roster.build, "counts": report.counts,
            "rejection_reasons": report.reasons, "decoded_functions": report.functions, "balance_tolerance": EPSILON,
            **report_hashes(stage, SOURCES)}


def extract(export, out):
    return _extract(export, out, None)


def _extract(export, out, pending):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage, pending=pending), prefix=".health-")


def main(argv=None):
    return run_report_cli(__doc__, extract, "health", argv)


if __name__ == "__main__":
    raise SystemExit(main())
