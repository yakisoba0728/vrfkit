"""Find direct patch causers in gameplay effects and damage RPCs.

Requires an export with checkpoints and a new output directory outside it.
The nested effects/ and ground/ reports preserve every input window. The
join is main-stream only. A movement sample and the preceding polygons can
describe a reference, never create or veto one. See docs/GROUND_VOLUMES.md.
"""
from __future__ import annotations

import argparse
from collections import Counter
from heapq import merge
from itertools import islice
import json
from operator import itemgetter
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import sha256_file as sha, staged_output
import extract_gameplay_effects as gas
import extract_ground_volumes as ground
from inventory_slots import BUILDS, reference
import patch_effects as patches
from replication_schema import registries
from wire_bits import WireError, iter_selected, read_parquet, text

INPUTS = sorted(set(ground.INPUTS) | set(gas.INPUTS) | {"movement.parquet"})
COUNTERS = (
    "patches", "patches_with_cells", "ground_windows", "changed_cells", "replacements",
    "final_counts", "final_counts_equal", "effects", "damage_references",
    "source_equals_instigator", "source_equals_associated_owner", "associated_equals_patch_owner",
    "with_position", "with_geometry", "tested_xy", "inside_xy", "rejected",
)


def write_line(output, value):
    output.write(json.dumps(value, separators=(",", ":"), allow_nan=False) + "\n")


def main_declarations(manifest):
    groups = {}
    for group in manifest["net_field_export_groups"]:
        path = group["path"]
        if path in groups:
            raise WireError("duplicate_group")
        groups[path] = {}
        for f in group["fields"]:
            h = f["handle"]
            if h in groups[path]:
                raise WireError("duplicate_field")
            groups[path][h] = (f["name"], f["compatible_checksum"])
    return groups


def effects(directory, actors):
    with (directory / "windows.ndjson").open(encoding="utf-8") as windows:
        for line in windows:
            window = json.loads(line)
            if window["population"] != "fields" or window["delta"] is None:
                continue
            for item in window["delta"]["changed_items"]:
                if item["context"]["causer_net_guid"] in actors:
                    yield window["physical_row_ordinal"], "effect", window["identity"], item


def volumes(directory):
    with (directory / "windows.ndjson").open(encoding="utf-8") as windows, \
            (directory / "items.ndjson").open(encoding="utf-8") as items:
        for line in windows:
            window = json.loads(line)
            size = sum(e["changed_items"] for e in window["entries"] or ())
            changes = [json.loads(s) for s in islice(items, size)]
            if len(changes) != size:
                raise WireError("ground_report_short")
            if window["population"] == "fields":
                yield window["physical_row_ordinal"], "volume", window["identity"], (window, changes)
        if next(items, None) is not None:
            raise WireError("ground_report_long")


def fields(export, actors, items):
    wanted = pa.array(sorted(set(actors) | items), type=pa.uint32())
    damage = patches.DAMAGE
    volumes = pa.array(list(ground.ROUTE_BY_GROUP))
    names = pa.array(list(patches.REFERENCES))

    def mask(batch):
        actor = pc.is_in(batch.column("actor_net_guid"), value_set=wanted)
        name, group = text(batch, "field_name"), text(batch, "group_path")
        detail = pc.or_(pc.is_in(name, value_set=names), pc.is_in(group, value_set=volumes))
        return pc.or_kleene(pc.equal(name, damage), pc.and_(actor, detail))

    for ordinal, row in iter_selected(export / "fields.parquet", [*ground.COLUMNS, "value_i64"], mask):
        name, actor = row["field_name"], row["actor_net_guid"]
        if name in ground.WINDOW_KINDS:
            continue
        if name == damage or actor in actors or name == "Owner":
            yield ordinal, "field", row, None


class Links:
    """Process writes before each observation, including within one packet."""

    def __init__(self, actors, declared, guids):
        self.actors, self.declared, self.guids = actors, declared, guids
        self.owners = {}
        self.observations = []

    def field(self, row, ordinal):
        actor, name = row["actor_net_guid"], row["field_name"]
        patch = self.actors.get(actor)
        if name == patches.DAMAGE:
            causer = reference(row["raw_bits"], row["bit_count"], row["value_i64"])
            if causer in self.actors:
                patches.damage_causer(row, self.declared, self.guids)
                self.observations.append(self.actors[causer].observation(row, ordinal))
        elif name in patches.REFERENCES:
            if name == "Owner":
                self.owners.pop(actor, None)
            if patch:
                patch.refs.pop(name, None)
                if row["group_path"] != patch.path or not patch.live(row["time_ms"]):
                    raise WireError("patch_actor_reference")
            value = patches.actor_ref(row, self.declared)
            write = patches.witness(row, ordinal, value)
            if name == "Owner":
                self.owners[actor] = write
            if patch:
                patch.refs[name] = write
                patch.writes.append(write)
        elif patch and row["group_path"] in ground.ROUTE_BY_GROUP:
            handle = row["handle"]
            identity = self.declared.get(patches.VOLUME, {}).get(handle)
            if handle == 1 or name == "bIsActive":
                expected = patches.COMPONENT_ACTIVE
            elif (name == "FinalCount" or identity == patches.FINAL_COUNT
                  or (handle in (20, 21, 22) and row["bit_count"] == 32)):
                # The older layouts also put two vectors at 20 and 21.
                expected = patches.FINAL_COUNT
            else:
                expected = None
            if expected:
                patch.prefix.pop(expected[0], None)
            if not patch.live(row["time_ms"]):
                raise WireError("patch_prefix_time")
            patch.bind(patches.prefix_component(row, self.guids))
            if expected is None:
                return
            if identity != expected:
                raise WireError("patch_prefix_declaration")
            value = patches.prefix_value(row, identity, self.guids)
            write = patches.witness(row, ordinal, value)
            write["declaration"] = identity
            patch.prefix[identity[0]] = write
            patch.writes.append(write)

    def apply(self, ordinal, kind, row, data):
        if kind == "field":
            self.field(row, ordinal)
        elif kind == "volume":
            patch = self.actors.get(row["actor_net_guid"])
            if patch is None:
                raise WireError("patch_missing_actor")
            patch.volume(*data)
        else:
            ctx = data["context"]
            patch = self.actors[ctx["causer_net_guid"]]
            owner = self.owners.get(ctx["associated_net_guid"])
            self.observations.append(patch.observation(row, ordinal, effect=data, item_owner=owner))


def summarize(record, counts):
    if record["kind"] == "effect":
        counts["effects"] += 1
        for field, role, key in (
                ("patch_instigator", "source", "source_equals_instigator"),
                ("associated_owner", "source", "source_equals_associated_owner"),
                ("patch_owner", "associated", "associated_equals_patch_owner")):
            witness = record[field]
            ref = record["context"][role + "_net_guid"]
            counts[key] += bool(ref and witness and witness["value"] == ref)
    else:
        counts["damage_references"] += 1
    counts["with_position"] += record["position"] is not None
    counts["with_geometry"] += bool(record["observed_cells"])
    counts["tested_xy"] += record["covering_cells"] is not None
    counts["inside_xy"] += bool(record["covering_cells"])


def write(export, stage):
    manifest = json.loads((export / "manifest.json").read_text(encoding="utf-8"))
    if manifest["replay_build"] not in BUILDS:
        raise WireError("unvalidated_build")
    a = gas.extract(export, stage / "effects")
    b = ground.extract(export, stage / "ground")
    records = read_parquet(export / "actors.parquet",
                           columns=["event", "actor_net_guid", "time_ms", "class_path"])
    actors = patches.actors(records.to_pylist())
    guids, _ = registries(export, False)
    links = Links(actors, main_declarations(manifest), guids[None])
    changes = list(effects(stage / "effects", actors))
    items = {item["context"]["associated_net_guid"] for _, _, _, item in changes}
    items.discard(None)
    sources = (fields(export, actors, items) if actors else (), changes, volumes(stage / "ground"))
    counts = Counter(dict.fromkeys(COUNTERS, 0))
    errors = Counter()
    with (stage / "rejections.ndjson").open("w", encoding="utf-8", newline="\n") as out:
        for ordinal, kind, row, data in merge(*sources, key=itemgetter(0)):
            try:
                links.apply(ordinal, kind, row, data)
            except WireError as exc:
                errors[str(exc)] += 1
                error = {"physical_row_ordinal": ordinal, "origin": kind, "reason": str(exc)}
                if kind == "field":
                    error["write"] = patches.witness(row, ordinal, None)
                write_line(out, error)
    counts["rejected"] = sum(errors.values()) + a["counts"]["rejected"] + b["counts"]["rejected"]
    with (stage / "patches.ndjson").open("w", encoding="utf-8", newline="\n") as out:
        for patch in actors.values():
            stats = patch.summary()
            counts["patches"] += 1
            counts["patches_with_cells"] += bool(stats["latest_cell_count"])
            for key in ("ground_windows", "changed_cells", "replacements"):
                counts[key] += stats[key]
            counts["final_counts"] += stats["final_count_matches"] is not None
            counts["final_counts_equal"] += stats["final_count_matches"] is True
            write_line(out, stats)
    queries = [(r["actor_net_guid"], r["packet_id"], r["time_ms"]) for r, _ in links.observations]
    with (stage / "observations.ndjson").open("w", encoding="utf-8", newline="\n") as out:
        for (record, cells), pos in zip(links.observations, patches.positions(export, queries), strict=True):
            record.update(position=pos, covering_cells=patches.covering(cells, pos))
            summarize(record, counts)
            write_line(out, record)
    return {
        "schema_version": 1, "replay_build": manifest["replay_build"],
        "counts": dict(counts), "join_rejections": dict(errors),
        "window_rejections": {"effects": a["rejection_reasons"], "ground": b["rejection_reasons"]},
        "artifacts_sha256": {name: sha(stage / name) for name in (
            "effects/receipt.json", "ground/receipt.json", "patches.ndjson",
            "observations.ndjson", "rejections.ndjson")},
        "tools_sha256": {name: sha(Path(__file__).with_name(name)) for name in (
            "extract_patch_effects.py", "patch_effects.py", "inventory_slots.py")},
        "scope": ("Main-stream causer references with preceding cell and actor state. "
                  f"Last movement at or before the packet, age 0 to {patches.AGE_MS} ms. "
                  "XY containment only. No inferred hits, damage totals or player credit."),
    }


def extract(export: Path, out: Path):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".patch-effects-")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    args = parser.parse_args()
    try:
        receipt = extract(args.export_dir, args.out_dir)
    except (OSError, ValueError, KeyError, TypeError, pa.ArrowException) as exc:
        print(f"patch-effects: {exc}", file=sys.stderr)
        return 1
    print(json.dumps(receipt["counts"], sort_keys=True))
    if receipt["join_rejections"]:
        print(json.dumps(receipt["join_rejections"], sort_keys=True), file=sys.stderr)
    return int(bool(receipt["counts"]["rejected"]))


if __name__ == "__main__":
    raise SystemExit(main())
