"""Read ActiveGameplayEffects updates and main-stream item histories.

Requires a vrfkit export with checkpoints. The output directory must be new
and outside the export. windows.ndjson retains the exact input on success or
rejection. histories.ndjson tracks observed main-stream replication IDs and
explicit deletions, with no extrapolation to ability casts or player credit.
"""
from __future__ import annotations

from collections import Counter, defaultdict
from contextlib import closing
from pathlib import Path

import pyarrow.compute as pc

from atomic_io import load_manifest, run_report_cli, sha256_file as sha, staged_output, write_line
from domain_report import source_files
from export_scan import is_u32
from check_checksum_types import chain_checksum
from gameplay_effects import ACTIVE, CNC, CNC_SLOTS, COMPONENT, Schema, decode
from replication_schema import read_declarations, registries
from wire_bits import VALUE_COLUMNS, InputError, PendingTuples, WireError, iter_selected, raw_hex, text

BARE = "AbilitiesAndBuffsComponent"
SYSTEM = "AresAbilitySystem"
TRAP = "AbilitySystemComp"
TRAP_CLASS = "/Game/Characters/Nox/S0/Ability_Q/GameObject_Nox_WallTrap.GameObject_Nox_WallTrap_C"
ATTRIBUTES = "/Script/ShooterGame.AresAttributeSet"
TAIL = "__vrfkit_unparsed_rep_layout_tail__"
UNRESOLVED = "__vrfkit_unresolved_class_net_cache_payload__"
ROUTES = {
    (BARE, "_cnc_h1"): "cnc_h1",
    (COMPONENT, "__vrfkit_chained_cnc_h1__"): "chained_cnc_h1",
    (COMPONENT, TAIL): "rep_layout_tail",
    (CNC, ACTIVE[0]): "named",
    (TRAP, UNRESOLVED): "trap_cnc",
    (TRAP, TAIL): "trap_tail",
}
WRAPPED = {"rep_layout_tail": 0, "trap_cnc": 0xffffffff, "trap_tail": 0}
STREAMS = ("fields", "checkpoint_fields")
INPUTS = ("manifest.json", "checkpoint_export_groups.parquet", "checkpoint_export_fields.parquet",
          *(f"{prefix}{table}.parquet" for prefix in ("", "checkpoint_")
            for table in ("fields", "actors", "net_guids")))
PROJECTION = ("projected", VALUE_COLUMNS)
COLUMNS = ["time_ms", "packet_id", "actor_net_guid", "object_net_guid", "channel_index",
           "group_path", "field_name", "handle", "compatible_checksum", "bit_count", "raw_bits"]


def _builds(*versions):
    return frozenset(f"++Ares-Core+release-{v}" for v in versions)


_COMMON = _builds("11.06", "11.07", "11.08", "11.09", "11.10", "11.11", "12.00", "12.01",
                  "12.02", "12.03", "12.04", "12.05", "12.06", "12.07", "12.08", "12.09",
                  "13.01", "13.02", "13.04", "13.05", "13.06", "13.08", "13.09", "13.10",
                  "13.11", "china-13.11")
_ALL = _COMMON | _builds("12.10", "12.11", "13.00")
ACCEPTED = {
    ("fields", "cnc_h1"): _COMMON | _builds("13.00"),
    ("fields", "chained_cnc_h1"): _ALL,
    ("fields", "rep_layout_tail"): _COMMON,
    ("fields", "named"): _COMMON,
    ("fields", "trap_cnc"): _builds("11.07", "11.09", "12.01", "12.04", "12.08", "13.01",
                                   "13.02", "13.04", "13.05", "13.10", "13.11"),
    ("fields", "trap_tail"): _builds("13.05"),
    ("checkpoint_fields", "chained_cnc_h1"): _ALL,
    ("checkpoint_fields", "rep_layout_tail"): _builds("12.05", "13.01", "13.02", "13.04",
                                                     "13.05", "13.10", "13.11", "china-13.11"),
}
METRICS = ("windows", "decoded", "rejected", "changed_items", "deleted_items")
COUNTERS = (
    *METRICS, "modified_attributes", "evaluated_magnitudes", "unresolved_definitions",
    "unresolved_attribute_owners", "key_gaps", "definition_conflicts", "orphan_deletions",
    "first_observations", "repeated_updates", "start_time_changes", "deleted_histories",
    "interrupted_histories", "open_at_stream_end", "attribute_declaration_pairs",
    *(f"{role}_{kind}" for role in ("source", "causer", "associated")
      for kind in ("references", "unresolved")),
)


def schemas(export, manifest):
    """Keep each checkpoint separate. The main manifest lacks slot counts,
    so use the common measured CNC count only if the snapshots agree."""
    declared = read_declarations(export, manifest, {COMPONENT, CNC, ATTRIBUTES})
    slots = {d.slots[CNC] for i, d in declared.items() if i is not None and CNC in d.slots}
    main_count = CNC_SLOTS if slots == {CNC_SLOTS} else None
    effects = {
        i: Schema(d.members[COMPONENT], d.members.get(CNC, {}).get(1),
                  d.slots.get(CNC) if i is not None else main_count)
        for i, d in declared.items()
        if COMPONENT in d.members and (i is None or d.slots.get(COMPONENT) == 63)
    }
    return effects, {i: d.members.get(ATTRIBUTES, {}) for i, d in declared.items()}


def attribute_bindings(declared, observed):
    """Link a witnessed name to both declared FGameplayAttributeData leaves.
    These are schema links. An individual effect's magnitude can differ from
    the attribute's resulting value and need not arrive at the same time."""
    for scope, names in observed.items():
        handles = defaultdict(list)
        for handle, identity in declared.get(scope, {}).items():
            handles[identity].append(handle)
        candidates = defaultdict(list)
        for name in sorted(names):
            if not name.isascii():
                continue
            leaves = {}
            for leaf in ("BaseValue", "CurrentValue"):
                checksum = chain_checksum(((name, "FGameplayAttributeData"), (leaf, "float")))
                hits = handles.get((leaf, checksum), [])
                if len(hits) == 1:
                    leaves[leaf] = {"handle": hits[0], "compatible_checksum": checksum}
            if len(leaves) == 2 and leaves["CurrentValue"]["handle"] == leaves["BaseValue"]["handle"] + 1:
                candidates[leaves["BaseValue"]["handle"]].append((name, leaves))
        for options in candidates.values():
            if len(options) == 1:
                name, leaves = options[0]
                yield {"population": "fields" if scope is None else "checkpoint_fields",
                       "checkpoint_index": scope, "group_path": ATTRIBUTES,
                       "attribute_name": name, "leaves": leaves}


def _mask(batch):
    groups, names = text(batch, "group_path"), text(batch, "field_name")
    result = None
    for group, name in ROUTES:
        pair = pc.and_(pc.equal(groups, group), pc.equal(names, name))
        result = pair if result is None else pc.or_(result, pair)
    return result


def _columns(stream):
    return COLUMNS if stream == "fields" else [*COLUMNS, "checkpoint_index", "checkpoint_id"]


def selected_rows(export, stream):
    return iter_selected(export / f"{stream}.parquet", _columns(stream), _mask, presence=PROJECTION)


def _pending(stream, limit_bytes):
    return PendingTuples(_mask, _columns(stream), limit_bytes=limit_bytes, presence=PROJECTION)


def check_window(row, stream):
    """Both preserved windows and decoded deltas require exact coordinates and no projections."""
    if row.get("projected"):
        raise WireError("effect_projection")
    if (not all(is_u32(row[key]) for key in ("actor_net_guid", "time_ms", "packet_id", "channel_index"))
            or row["object_net_guid"] is not None and not is_u32(row["object_net_guid"])):
        raise WireError("window_coordinates")
    if stream == "checkpoint_fields" and not is_u32(row["checkpoint_index"]):
        raise WireError("missing_checkpoint")
    if not is_u32(row["handle"]):
        raise WireError("route_identity")


def observation(row, ordinal, stream, build, schema, guids, actors):
    route = ROUTES[(row["group_path"], row["field_name"])]
    info = {k: v for k, v in row.items() if k not in ("raw_bits", "projected")}
    raw = row["raw_bits"]
    record = {"population": stream, "physical_row_ordinal": ordinal, "route": route,
              "identity": info, "raw_bits_hex": raw_hex(raw),
              "target_class": None, "delta": None}
    try:
        check_window(row, stream)
        record["target_class"] = actors.get(row["actor_net_guid"])
        accepted = ACCEPTED.get((stream, route))
        if not accepted:
            raise WireError("unvalidated_stream")
        if build not in accepted:
            raise WireError("unvalidated_build")
        if row["handle"] != WRAPPED.get(route, 1) or row["compatible_checksum"] is not None:
            raise WireError("route_identity")
        expected = BARE if route in ("cnc_h1", "chained_cnc_h1") else SYSTEM
        if row["group_path"] == TRAP:
            if record["target_class"] != TRAP_CLASS:
                raise WireError("trap_actor")
            expected = TRAP
        if (not row["actor_net_guid"] or not row["object_net_guid"]
                or guids.get(row["object_net_guid"]) != (expected, row["actor_net_guid"])):
            raise WireError("component_identity")
        if schema is None:
            raise WireError("missing_or_conflicting_schema")
        delta = decode(raw, row["bit_count"], schema, wrapped=route in WRAPPED)
        for item in delta["changed_items"]:
            item["definition_path"] = guids.get(item["definition_net_guid"], (None,))[0]
            for attr in item["modified_attributes"]:
                attr["owner_path"] = guids.get(attr["owner_net_guid"], (None,))[0]
            context = item["context"]
            for role in ("source", "causer", "associated"):
                ref = context[f"{role}_net_guid"]
                context[f"{role}_class"] = actors.get(ref) if ref else None
                if ref and ref & 1:
                    context[f"{role}_path"] = guids.get(ref, (None,))[0]
        record["delta"] = delta
        record["status"] = "decoded"
    except WireError as error:
        record["status"] = str(error)
    return record


class Histories:
    """Join only continuous main-stream deltas on the same component."""

    def __init__(self, counts, output):
        self.counts = counts
        self.output = output
        self.keys, self.clocks = {}, {}
        self.open = defaultdict(dict)

    def close(self, item, reason, record=None):
        item["end_reason"] = reason
        item["delete_time_ms"] = record["identity"]["time_ms"] if record else None
        item["delete_row_ordinal"] = record["physical_row_ordinal"] if record else None
        write_line(self.output, item)
        self.counts[{"deleted": "deleted_histories", "stream_end": "open_at_stream_end"}.get(
            reason, "interrupted_histories")] += 1

    def update(self, record):
        meta, delta = record["identity"], record["delta"]
        key = (meta["actor_net_guid"], meta["object_net_guid"])
        if delta is not None:
            previous = self.clocks.get(key)
            now = meta["time_ms"], meta["packet_id"]
            if previous and (now[0] < previous[0] or now[1] < previous[1]):
                raise InputError("gameplay effect updates out of order")
            self.clocks[key] = now
        active = self.open[key]
        if delta is None or self.keys.get(key, 0) != delta["base_replication_key"]:
            if delta is not None:
                self.counts["key_gaps"] += 1
            for item in active.values():
                self.close(item, "rejected_window" if delta is None else "key_gap")
            active.clear()
            self.keys.pop(key, None)
        if delta is None:
            return
        self.keys[key] = delta["array_replication_key"]
        for rid in delta["deleted_replication_ids"]:
            item = active.pop(rid, None)
            if item is None:
                self.counts["orphan_deletions"] += 1
            else:
                self.close(item, "deleted", record)
        ordinal, time = record["physical_row_ordinal"], meta["time_ms"]
        for change in delta["changed_items"]:
            rid, definition = change["replication_id"], change["definition_net_guid"]
            item = active.get(rid)
            if item is not None and item["definition_net_guid"] != definition:
                self.counts["definition_conflicts"] += 1
                self.close(item, "definition_conflict")
                item = None
            if item is None:
                self.counts["first_observations"] += 1
                item = active[rid] = {
                    "actor_net_guid": key[0], "object_net_guid": key[1], "replication_id": rid,
                    "definition_net_guid": definition, "definition_path": change["definition_path"],
                    "first_time_ms": time, "first_row_ordinal": ordinal, "observations": 0,
                    "start_time_changes": 0,
                }
            else:
                self.counts["repeated_updates"] += 1
                if change["start_server_world_time"] != item["last_start_server_world_time"]:
                    item["start_time_changes"] += 1
                    self.counts["start_time_changes"] += 1
            item.update(last_time_ms=time, last_row_ordinal=ordinal,
                        last_start_server_world_time=change["start_server_world_time"],
                        last_duration=change["duration"], last_stack_count=change["stack_count"])
            item["observations"] += 1

    def finish(self):
        for active in self.open.values():
            for item in active.values():
                self.close(item, "stream_end")


def _tally(counts, record):
    counts["windows"] += 1
    delta = record["delta"]
    if delta is None:
        counts["rejected"] += 1
    else:
        counts["decoded"] += 1
        counts["changed_items"] += len(delta["changed_items"])
        counts["deleted_items"] += len(delta["deleted_replication_ids"])


def write(export, stage):
    return _write(export, stage, None)


def _write(export, stage, pending):
    manifest = load_manifest(export)
    build = manifest["replay_build"]
    declared, attributes = schemas(export, manifest)
    observed = defaultdict(set)
    counts = Counter(dict.fromkeys(COUNTERS, 0))
    routes = {s: {r: Counter(dict.fromkeys(METRICS, 0)) for r in ROUTES.values()} for s in STREAMS}
    reasons = Counter()
    with (stage / "windows.ndjson").open("w", encoding="utf-8", newline="\n") as windows, \
            (stage / "histories.ndjson").open("w", encoding="utf-8", newline="\n") as output:
        histories = Histories(counts, output)
        for stream in STREAMS:
            guids, actors = registries(export, stream == "checkpoint_fields")
            selection = None if pending is None else pending.get(stream)
            rows = (selected_rows(export, stream) if selection is None
                    else selection.dict_rows(export / f"{stream}.parquet"))
            with closing(rows):
                for ordinal, row in rows:
                    i = row.get("checkpoint_index")
                    record = observation(row, ordinal, stream, build, declared.get(i), guids[i], actors[i])
                    write_line(windows, record)
                    _tally(counts, record)
                    _tally(routes[stream][record["route"]], record)
                    if record["delta"] is None:
                        reasons[record["status"]] += 1
                    else:
                        for item in record["delta"]["changed_items"]:
                            counts["unresolved_definitions"] += item["definition_path"] is None
                            counts["evaluated_magnitudes"] += len(item["evaluated_magnitudes"])
                            counts["modified_attributes"] += len(item["modified_attributes"])
                            counts["unresolved_attribute_owners"] += sum(
                                a["owner_path"] is None for a in item["modified_attributes"])
                            for attr in item["modified_attributes"]:
                                if attr["owner_path"] == "AresAttributeSet":
                                    observed[i].add(attr["name"])
                            context = item["context"]
                            for role in ("source", "causer", "associated"):
                                if context[f"{role}_net_guid"] is not None:
                                    counts[f"{role}_references"] += 1
                                    counts[f"{role}_unresolved"] += not (
                                        context[f"{role}_class"] or context.get(f"{role}_path"))
                    if stream == "fields":
                        histories.update(record)
        histories.finish()
    bindings = list(attribute_bindings(attributes, observed))
    counts["attribute_declaration_pairs"] = len(bindings)
    return {
        "schema_version": 1, "replay_build": build, "counts": dict(counts), "routes": routes,
        "attribute_bindings": bindings,
        "rejection_reasons": dict(reasons),
        "source_sha256": {name: sha(Path(__file__).with_name(name)) for name in source_files(__file__)},
        "extractor_sha256": sha(Path(__file__)),
        "decoder_sha256": sha(Path(__file__).with_name("gameplay_effects.py")),
        "schema_reader_sha256": sha(Path(__file__).with_name("replication_schema.py")),
        "checksum_reader_sha256": sha(Path(__file__).with_name("check_checksum_types.py")),
        "wire_bits_sha256": sha(Path(__file__).with_name("wire_bits.py")),
        "windows_sha256": sha(stage / "windows.ndjson"),
        "histories_sha256": sha(stage / "histories.ndjson"),
        "scope": ("FastArray observations and main-stream item histories. Only an explicit deletion "
                  "closes an observed item. No cast counts, player credit or inferred expiry."),
    }


def extract(export: Path, out: Path):
    return _extract(export, out, None)


def _extract(export: Path, out: Path, pending):
    return staged_output(export, out, INPUTS, lambda stage: _write(export, stage, pending),
                         prefix=".gameplay-effects-")


def main():
    return run_report_cli(
        __doc__, extract, "gameplay-effects",
        summaries=("counts", "routes", "rejection_reasons"),
        error_detail=True, failure=lambda r: r["counts"]["rejected"])


if __name__ == "__main__":
    raise SystemExit(main())
