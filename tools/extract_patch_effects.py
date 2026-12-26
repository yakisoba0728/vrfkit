"""Find direct patch causers in gameplay effects and damage RPCs.

Requires an export with checkpoints and a new output directory outside it.
The nested effects/ and ground/ reports preserve every input window. The
join is main-stream only. A movement sample and the preceding polygons can
describe a reference, never create or veto one. See docs/GROUND_VOLUMES.md.
"""
from __future__ import annotations

from collections import Counter
from contextlib import closing, nullcontext
from heapq import merge
from itertools import islice
import json
from operator import itemgetter
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import (load_manifest, run_report_cli, sha256_file as sha, source_hashes,
                       staged_output, write_line)
from domain_report import source_files
from effect_links import REFERENCES, actor_ref, witness
import extract_gameplay_effects as gas
import extract_ground_volumes as ground
from inventory_slots import BUILDS, reference
import patch_effects as patches
from replication_schema import main_declarations, registries
from wire_bits import (VALUE_COLUMNS, PendingTuples, WireError, check_typed_column, column_records, read_parquet,
                       same_coordinates, text_mask)

PENDING_LIMIT = 16 << 20

INPUTS = sorted(set(ground.INPUTS) | set(gas.INPUTS) | {"movement.parquet"})
COUNTERS = (
    "patches", "patches_with_cells", "ground_windows", "changed_cells", "replacements",
    "final_counts", "final_counts_equal", "effects", "damage_references",
    "source_equals_instigator", "source_equals_associated_owner", "associated_equals_patch_owner",
    "with_position", "with_geometry", "tested_xy", "inside_xy", "rejected", "actor_wakes",
)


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


def _pending_fields(actors, items):
    wanted = pa.array(sorted(set(actors) | items), type=pa.uint32())
    damage = patches.DAMAGE
    volumes = pa.array(list(ground.ROUTE_BY_GROUP))
    names = pa.array(list(REFERENCES))

    def mask(batch):
        actor = pc.is_in(batch.column("actor_net_guid"), value_set=wanted)
        detail = pc.or_(text_mask(batch, "field_name", pc.is_in, names),
                        text_mask(batch, "group_path", pc.is_in, volumes))
        return pc.or_kleene(text_mask(batch, "field_name", pc.equal, damage), pc.and_(actor, detail))

    return PendingTuples(mask, [*ground.COLUMNS, *VALUE_COLUMNS], limit_bytes=PENDING_LIMIT)


def fields(export, actors, pending):
    with closing(pending.dict_rows(export / "fields.parquet")) as rows:
        for ordinal, row in rows:
            name, actor = row["field_name"], row["actor_net_guid"]
            if name in ground.WINDOW_KINDS:
                continue
            if name == patches.DAMAGE or actor in actors or name == "Owner":
                for column in VALUE_COLUMNS:
                    row.setdefault(column, None)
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
        elif name in REFERENCES:
            if name == "Owner":
                self.owners.pop(actor, None)
            if patch:
                patch.refs.pop(name, None)
                if row["group_path"] != patch.path or not patch.live(row["time_ms"]):
                    raise WireError("patch_actor_reference")
            if not same_coordinates(row, row):
                raise WireError("patch_actor_reference")
            check_typed_column(row, "value_i64", "actor_reference_identity")
            value = actor_ref(row, self.declared)
            write = witness(row, ordinal, value)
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
            write = witness(row, ordinal, value)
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
    manifest = load_manifest(export)
    if manifest["replay_build"] not in BUILDS:
        raise WireError("unvalidated_build")
    a = gas.extract(export, stage / "effects")
    records = read_parquet(export / "actors.parquet",
                           columns=["event", "actor_net_guid", "time_ms", "class_path"])
    actors = patches.actors(column_records(records))
    del records
    guids, _ = registries(export, False)
    links = Links(actors, main_declarations(manifest), guids[None])
    changes = list(effects(stage / "effects", actors))
    items = {item["context"]["associated_net_guid"] for _, _, _, item in changes}
    items.discard(None)
    # The effect report determines which owners to collect with the ground windows.
    pending = _pending_fields(actors, items) if actors else None
    b = ground._extract(export, stage / "ground", {"fields": pending})
    source = closing(fields(export, actors, pending)) if actors else nullcontext(())
    counts = Counter(dict.fromkeys(COUNTERS, 0))
    counts["actor_wakes"] = sum(len(p.woken) for p in actors.values())
    errors = Counter()
    twice = 0  # windows the ground report already counts as rejected
    with (source as writes, closing(volumes(stage / "ground")) as windows,
          (stage / "rejections.ndjson").open("w", encoding="utf-8", newline="\n") as out):
        for ordinal, kind, row, data in merge(writes, changes, windows, key=itemgetter(0)):
            try:
                links.apply(ordinal, kind, row, data)
            except WireError as exc:
                errors[str(exc)] += 1
                twice += kind == "volume" and data[0]["status"] != "decoded_exact"
                error = {"physical_row_ordinal": ordinal, "origin": kind, "reason": str(exc)}
                if kind == "field":
                    error["write"] = witness(row, ordinal, None)
                write_line(out, error)
    counts["rejected"] = sum(errors.values()) - twice + a["counts"]["rejected"] + b["counts"]["rejected"]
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
        "tools_sha256": source_hashes(source_files(__file__)),
        "scope": ("Main-stream causer references with preceding cell and actor state. "
                  f"Last movement at or before the packet, age 0 to {patches.AGE_MS} ms. "
                  "XY containment only. No inferred hits, damage totals or player credit."),
    }


def extract(export: Path, out: Path):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".patch-effects-")


def report_failures(receipt):
    if receipt["join_rejections"]:
        print(json.dumps(receipt["join_rejections"], sort_keys=True), file=sys.stderr)
    if any(receipt["window_rejections"].values()):
        print(json.dumps(receipt["window_rejections"], sort_keys=True), file=sys.stderr)
    return receipt["counts"]["rejected"]


def main():
    return run_report_cli(__doc__, extract, "patch-effects", summaries=("counts",),
                          error_detail=True, failure=report_failures)


if __name__ == "__main__":
    raise SystemExit(main())
