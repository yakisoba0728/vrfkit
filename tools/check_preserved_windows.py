"""Account for each original whole ClassNetCache payload and RepLayout tail.

Run on a vrfkit --checkpoints export. The three readers must partition the
physical source rows and reconcile with the exporter in each stream. Also
compare the additive _cnc_h1 rows against their full parent bit windows. The
audit emits only counts, reason codes and the first failing row per reason.
"""
from __future__ import annotations

import argparse
from collections import Counter
import json
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc

import extract_gameplay_effects as gas
import extract_ground_volumes as ground
import extract_recovered_rpcs as rpc
from atomic_io import load_manifest
from export_scan import is_u32
from replication_schema import registries
from wire_bits import ExactBits, WireError, iter_selected, remember_checkpoint, text_mask

CHILD = "_cnc_h1"
COUNTERS = (
    # Both routes report StreamKind::Rpc. Every skipped bit must be present
    # in one of the two primary windows for this audit to succeed.
    ("net", "unresolved_rpc_payloads_preserved", "windows"),
    ("net", "rpc_stream_failures", "windows"),
    ("net", "skipped_bits", "input_bits"),
    ("sink", "rep_layout_cnc_tails_preserved", "tails"),
    ("sink", "cnc_bruteforce_payloads_attempted", "abilities_parents"),
    ("sink", "cnc_bruteforce_payloads_unwalked", None),
)


def _mask(batch):
    primary = text_mask(batch, "field_name",
                        lambda name: pc.or_(pc.equal(name, gas.UNRESOLVED), pc.equal(name, gas.TAIL)))
    child = pc.and_(text_mask(batch, "field_name", pc.equal, CHILD),
                    text_mask(batch, "group_path", pc.equal, gas.BARE))
    return pc.or_kleene(primary, child)


def selected(export, stream):
    columns = gas.COLUMNS
    probe = None
    if stream == "checkpoint_fields":
        columns = [*columns, "checkpoint_index", "checkpoint_id"]
        # Snapshots often have no windows. Main-stream groups are dense.
        probe = ["group_path", "field_name"]
    return iter_selected(export / f"{stream}.parquet", columns, _mask, probe_columns=probe, presence=gas.PROJECTION)


def paired(rows):
    """Keep the next primary even when its predecessor has a missing child."""
    pending = None
    for ordinal, row in rows:
        if pending is not None:
            if row["field_name"] == CHILD and ordinal == pending[0] + 1:
                yield *pending, row
                pending = None
                continue
            yield *pending, None
            pending = None
        if (row["group_path"], row["field_name"]) == (gas.BARE, gas.UNRESOLVED):
            pending = (ordinal, row)
        else:
            yield ordinal, row, None
    if pending is not None:
        yield *pending, None


def window(row):
    bits = ExactBits(row["raw_bits"], row["bit_count"])
    if not bits.end or (bits.end % 8 and bits.raw[-1] >> (bits.end % 8)):
        raise WireError("empty_or_nonzero_padding")
    return bits


def require_child(row, bits, child, schema):
    if child is None:
        raise WireError("missing_child")
    if schema is None:
        raise WireError("missing_schema")
    schema.check()
    for key in row.keys() - {"field_name", "handle", "bit_count", "raw_bits"}:
        if row[key] != child[key]:
            raise WireError("child_coordinates")
    inner = window(child)
    if (bits.serialize_int(schema.slots) != 1 or bits.packed() != inner.end
            or bits.take_bytes(inner.end) != inner.raw):
        raise WireError("child_mismatch")
    bits.finish()


def classify(row, ordinal, child, call, stream, build, effects, volume, guids, actors):
    leaf, name = row["group_path"], row["field_name"]
    gas.check_window(row, stream)
    whole = name == gas.UNRESOLVED
    if row["handle"] != (0xffffffff if whole else 0) or row["compatible_checksum"] is not None:
        raise WireError("route_identity")
    bits = window(row)
    scope = row.get("checkpoint_index")
    schema = effects.get(scope)
    if leaf == gas.BARE and whole:
        require_child(row, bits, child, schema)
        row, ordinal, route = child, ordinal + 1, "abilities_parent"
    elif (leaf, name) in gas.ROUTES:
        route = gas.ROUTES[leaf, name]
    elif leaf in ground.ROUTE_BY_GROUP:
        if call is not None:
            raise WireError("overlap")
        record, _, _ = ground.window_record(row, ordinal, stream, build, volume)
        if record["status"] != "decoded_exact":
            raise WireError(record["status"])
        return "patch_cnc" if whole else "patch_tail"
    else:
        if call is None or not whole:
            raise WireError("unclassified")
        identity = {k: v for k, v in row.items() if k not in ("raw_bits", "projected")}
        if (call["identity"] != identity or call["raw_bits_hex"] != bits.raw.hex()
                or any(type(call["identity"][k]) is not type(v) for k, v in identity.items())):
            raise WireError("rpc_source_mismatch")
        if call["status"] != "decoded" or call["call"] is None:
            raise WireError("rpc_rejected")
        return "rpc"
    if call is not None:
        raise WireError("overlap")
    record = gas.observation(row, ordinal, stream, build, schema, guids[scope], actors[scope])
    if record["status"] != "decoded":
        raise WireError(record["status"])
    return route


def audit_stream(export, stream, build, quality, effects, volume, records, labels):
    checkpoint = stream == "checkpoint_fields"
    guids, actors = registries(export, checkpoint, labels=labels)
    counts = Counter(dict.fromkeys(("windows", "whole", "tails", "abilities_parents", "paired_children",
                                    "input_bits", "decoded", "rejected"), 0))
    routes, route_bits, errors, first = Counter(), Counter(), Counter(), {}

    def reject(ordinal, reason):
        errors[reason] += 1
        first.setdefault(reason, ordinal)

    calls = {}
    if not checkpoint:
        if records is None:
            records = rpc.observations(export, rpc.schema_for(export), guids[None], actors[None])
        for record in records:
            ordinal = record["physical_row_ordinal"]
            if type(ordinal) is not int or ordinal < 0:
                reject(None, "invalid_rpc_ordinal")
                continue
            if ordinal in calls:
                reject(ordinal, "duplicate_rpc")
            calls[ordinal] = record

    for ordinal, row, child in paired(selected(export, stream)):
        if row["field_name"] == CHILD:
            reject(ordinal, "orphan_child")
            continue
        whole = row["field_name"] == gas.UNRESOLVED
        counts["windows"] += 1
        counts["whole" if whole else "tails"] += 1
        if is_u32(row["bit_count"]):
            counts["input_bits"] += row["bit_count"]
        if whole and row["group_path"] == gas.BARE:
            counts["abilities_parents"] += 1
        try:
            if checkpoint and not remember_checkpoint(labels, row):
                raise WireError("checkpoint_identity")
            route = classify(row, ordinal, child, calls.pop(ordinal, None), stream, build,
                             effects, volume, guids, actors)
        except WireError as error:
            reject(ordinal, str(error))
            counts["rejected"] += 1
            continue
        counts["decoded"] += 1
        routes[route] += 1
        route_bits[route] += row["bit_count"]
        if child is not None:
            counts["paired_children"] += 1
    for ordinal in calls:
        reject(ordinal, "extra_rpc")
    mismatches = {}
    for owner, name, key in COUNTERS:
        counters = quality.get(owner, {})
        if not isinstance(counters, dict):
            raise ValueError("invalid quality counters")
        reported = counters.get(name)
        expected = counts[key] if key else 0
        if type(reported) is not int or reported != expected:
            mismatches[name] = {"expected": expected, "reported": reported}
    return {"ok": not errors and not mismatches, "counts": counts, "routes": routes,
            "route_bits": route_bits, "errors": errors, "first_error_ordinal": first,
            "mismatches": mismatches}


def check(export, *, records=None):
    """Optionally reuse rpc.observations from this same export in a joint scan."""
    manifest = load_manifest(export)
    build = manifest["replay_build"]
    labels = {}
    effects, _ = gas.schemas(export, manifest, labels=labels)
    volume = ground.load_schema(export, manifest)
    result = {"replay_build": build, "ok": True}
    for stream in gas.STREAMS:
        quality = manifest["quality"]
        if stream == "checkpoint_fields":
            quality = quality["checkpoints"]
        if not isinstance(quality, dict):
            raise ValueError("invalid quality section")
        result[stream] = audit_stream(export, stream, build, quality, effects, volume, records, labels)
        result["ok"] &= result[stream]["ok"]
    return result


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        result = check(args.export_dir)
    except (KeyError, OSError, ValueError, TypeError, pa.ArrowException) as error:
        print(f"preserved-windows: invalid export ({type(error).__name__})", file=sys.stderr)
        return 1
    print(json.dumps(result, sort_keys=True))
    return int(not result["ok"])


if __name__ == "__main__":
    raise SystemExit(main())
