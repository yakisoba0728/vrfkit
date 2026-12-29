"""Compare tag-4 item sequences with inventory, round and death observations.

Read one export on a measured input build. Write runs.ndjson plus a receipt
with counts for all tag-4 calls, including the trailer-zero controls. Separate
body equipment from independently verified inventory on an alternate form.
See docs/INPUT_EVENTS.md for the population and interpretation limits.
"""
from __future__ import annotations

from collections import Counter
from contextlib import closing

import pyarrow.compute as pc

from atomic_io import load_manifest, report_hashes, report_tool, write_line
from domain_report import source_files
import extract_input_actions as actions
from input_equipment import CHECKSUM, EQUIP, AlternateInventory, Equipment
from input_item_evidence import Evidence
from inventory_slots import INVENTORY, SHIFTED
from life_events import Events
from movement_evidence import Actors
from replication_schema import main_declarations
from wire_bits import WireError, iter_selected, load_net_guids

INPUTS = (*actions.INPUTS, "net_guids.parquet", "events.parquet")
SOURCES = source_files(__file__)


def _writes(export, build, *, collect=(), alternate=None):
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
        equipment = pc.or_kleene(named, scoped)
        return pc.or_kleene(equipment, alternate.mask(batch)) if alternate else equipment

    rows = iter_selected(export / "fields.parquet", actions.COLUMNS + extra, mask, collect=collect)
    with closing(rows):
        for i, row in rows:
            if (row["field_name"] == EQUIP or row["compatible_checksum"] == CHECKSUM
                    or (row["group_path"] == INVENTORY and row["handle"] == handle)):
                yield i, row
            elif alternate:
                alternate.observe(i, row)


def write(export, stage):
    manifest = load_manifest(export)
    build = manifest["replay_build"]
    if build not in actions.BUILDS:
        raise WireError("item_build")
    declared = main_declarations(manifest)
    if any(declared.get(group, {}).get(h) != expected for (group, h), expected in actions.DECLARATIONS.items()):
        raise WireError("item_declaration")
    actors = Actors.read(export)
    registry = load_net_guids(export, "path", "outer_net_guid")
    pending = actions.pending_rows()
    alternate = AlternateInventory(build, declared, actors, registry)
    if not alternate.forms:
        alternate = None
    with closing(_writes(export, build, collect=(pending,), alternate=alternate)) as rows:
        gear = Equipment(build, declared, actors, registry, rows)
    evidence = Evidence(gear, Events.read(export), alternate=alternate)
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
        **report_hashes(stage, SOURCES),
        "scope": "Main-stream body and alternate-form comparisons. No completed-action or causal inference.",
    }


extract, main = report_tool(
    __doc__, "items", INPUTS, write, prefix=".item-sequences-",
    summaries=("counts",), failure=lambda _: 0,
    error_message="Could not verify the input sequences or their inventory and event evidence.")


if __name__ == "__main__":
    raise SystemExit(main())
