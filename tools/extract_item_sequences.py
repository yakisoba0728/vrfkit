"""Compare tag-4 item sequences with inventory, round and death observations.

Read one export on a measured input build. Write runs.ndjson plus a receipt
with counts for all tag-4 calls, including the trailer-zero controls.
See docs/INPUT_EVENTS.md for the population and interpretation limits.
"""
from __future__ import annotations

import argparse
from collections import Counter
from contextlib import closing
import json
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import sha256_file as sha, staged_output, strict_json_loads, write_line
import extract_input_actions as actions
from input_equipment import CHECKSUM, EQUIP, Equipment
from input_item_evidence import Evidence
from inventory_slots import INVENTORY, SHIFTED
from movement_evidence import Actors
from replication_schema import main_declarations
from wire_bits import WireError, column_records, iter_selected, load_net_guids, read_parquet

INPUTS = (*actions.INPUTS, "net_guids.parquet", "events.parquet")
EVENTS = ["group", "word0", "word1", "payload_tag", "payload_size", "payload_name", "time1",
          "payload_seconds", "raw_payload"]
SOURCES = (
    "extract_item_sequences.py", "input_equipment.py", "input_item_evidence.py", "input_item_runs.py",
    "extract_input_actions.py", "extract_input_events.py", "input_event.py", "inventory_slots.py",
    "replication_schema.py", "life_events.py", "ability_bindings.py", "extract_kill_ledger.py",
    "wire_bits.py", "atomic_io.py", "movement_evidence.py",
)


def _writes(export, build, *, collect=()):
    handle = 22 if build in SHIFTED else 21
    extra = ["value_f64", "value_bool", "value_str"]

    def mask(batch):
        name, group = batch.column("field_name"), batch.column("group_path")
        index, checksum = batch.column("handle"), batch.column("compatible_checksum")
        # Check the controller route independently of the action reader's
        # name selection. Even losing both parameter names must fail.
        route = pc.and_kleene(pc.equal(group, actions.CONTROLLER), pc.equal(index, 0))
        player = pc.equal(name, actions.PLAYER_ID)
        data = pc.equal(name, actions.EVENT_DATA)
        by_checksum = pc.equal(checksum, actions.DATA_CHECKSUM)
        candidate = pc.or_kleene(pc.or_kleene(player, data), pc.or_kleene(route, by_checksum))
        valid = pc.and_kleene(route, pc.or_kleene(player, data))
        valid = pc.and_kleene(valid, pc.or_kleene(player, pc.is_null(batch.column("value_i64"))))
        for key in extra:
            valid = pc.and_kleene(valid, pc.is_null(batch.column(key)))
        if pc.any(pc.and_kleene(candidate, pc.invert(pc.fill_null(valid, False)))).as_py():
            raise WireError("item_parameter")
        named = pc.or_kleene(pc.equal(name, EQUIP), pc.equal(checksum, CHECKSUM))
        scoped = pc.and_kleene(pc.equal(group, INVENTORY), pc.equal(index, handle))
        return pc.or_kleene(named, scoped)

    return iter_selected(export / "fields.parquet", actions.COLUMNS + extra, mask, collect=collect)


def write(export, stage):
    manifest = strict_json_loads((export / "manifest.json").read_bytes())
    build = manifest["replay_build"]
    if build not in actions.BUILDS:
        raise WireError("item_build")
    declared = main_declarations(manifest)
    if any(declared.get(group, {}).get(h) != expected for (group, h), expected in actions.DECLARATIONS.items()):
        raise WireError("item_declaration")
    actors = Actors.read(export)
    registry = load_net_guids(export, "path", "outer_net_guid")
    pending = actions.pending_rows()
    with closing(_writes(export, build, collect=(pending,))) as rows:
        gear = Equipment(build, declared, actors, registry, rows)
    events = read_parquet(export / "events.parquet", columns=EVENTS)
    evidence = Evidence(gear, list(column_records(events)))
    del events
    selected, errors = Counter(), Counter()
    records = actions.observations(export, manifest, selected, errors, collected=pending)
    path = stage / "runs.ndjson"
    with closing(records), path.open("w", encoding="utf-8", newline="\n") as handle:
        for run in evidence.sequences(records):
            write_line(handle, run)
    if errors or selected["parameter_rows"] != 2 * evidence.counts["calls"]:
        raise WireError("item_association")
    if evidence.counts["trailer1"] != sum(v["calls"] for v in evidence.runs.values()):
        raise WireError("item_coverage")
    return {
        "schema_version": 1, "replay_build": build, "counts": evidence.counts,
        "calls": evidence.calls, "runs": evidence.runs,
        "source_sha256": {name: sha(Path(__file__).with_name(name)) for name in SOURCES},
        "output_sha256": {path.name: sha(path)},
        "scope": "Same-character main-stream comparisons. No completed-action or causal inference.",
    }


def extract(export, out):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".item-sequences-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", required=True, type=Path)
    parser.add_argument("--out-dir", required=True, type=Path)
    args = parser.parse_args(argv)
    try:
        receipt = extract(args.export_dir, args.out_dir)
    except (OSError, ValueError, TypeError, KeyError, OverflowError, pa.ArrowException):
        print("Could not verify the input sequences or their inventory and event evidence.", file=sys.stderr)
        return 1
    print(json.dumps(receipt["counts"], sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
