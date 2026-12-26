"""Read AresInventory.SlotModifiers from main and checkpoint fields.

Write modifiers.ndjson with the raw parent, observed target and compatibility
indices, slot objects and source row ordinals. The legacy component lookup
requires a matching Inventory back-reference within the same actor, packet
and snapshot. Missing compatibility stays null. See docs/INPUT_EVENTS.md.
"""
from __future__ import annotations

from collections import Counter, defaultdict
from contextlib import closing
from itertools import groupby
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, run_report_cli, sha256_file as sha, staged_output, write_line
from domain_report import source_files
from inventory_slots import (
    BUILDS, INVENTORY, LEGACY, MODIFIER, MODIFIER_FIELDS, SHIFTED, reference, slot_modifiers, slot_value,
)
from replication_schema import read_declarations
from wire_bits import Bits, WireError, iter_selected, raw_hex, require_u32_keys, text

INPUTS = ("manifest.json", "fields.parquet", "checkpoint_fields.parquet",
          "checkpoint_export_groups.parquet", "checkpoint_export_fields.parquet")
COLUMNS = ["time_ms", "packet_id", "actor_net_guid", "object_net_guid", "channel_index",
           "group_path", "field_name", "handle", "compatible_checksum", "bit_count", "raw_bits", "value_i64"]
COMPONENTS = {2: ("TargetSlot", 1595458491), 3: ("AddedCompatibility", 916064802),
              4: ("Inventory", 1959830)}
COUNTERS = ("windows", "decoded", "rejected", "elements", "legacy_components",
            "inventory_back_references", "bound_targets", "observed_compatibilities",
            "unreported_compatibilities")


def _validate_layout(declared, build):
    if build not in BUILDS:
        raise WireError("unvalidated_build")
    if declared is None:
        raise WireError("missing_or_conflicting_schema")
    h = 26 if build in SHIFTED else 25
    expected = {h: ("SlotModifiers", 94312920)}
    if build in LEGACY:
        expected[h + 1] = ("SlotModifiers", 92768346)
    else:
        expected[h + 1] = ("TargetSlot", 117149320)
        expected[h + 2] = ("AddedCompatibility", 615017706)
    group = declared.members.get(INVENTORY, {})
    if any(group.get(handle) != identity for handle, identity in expected.items()):
        raise WireError("modifier_declaration")
    if build in LEGACY:
        group = declared.members.get(MODIFIER, {})
        if any(group.get(handle) != identity for handle, identity in COMPONENTS.items()):
            raise WireError("component_declaration")


def _component(rows, inventory, index):
    values, ordinals = {}, {}
    for ordinal, row in rows:
        h, name = row["handle"], row["field_name"]
        if name in values or COMPONENTS.get(h) != (name, row["compatible_checksum"]):
            raise WireError("component_member")
        raw, width = row["raw_bits"], row["bit_count"]
        if row.get("other_typed") or name != "Inventory" and row["value_i64"] is not None:
            raise WireError("component_overlay")
        if name == "Inventory":
            values[name] = reference(raw, width, row["value_i64"])
        elif width == 8:
            values[name] = Bits(raw, width).read(8)
        else:
            raise WireError("component_width")
        ordinals[name] = ordinal
    if values.get("Inventory") != inventory:
        raise WireError("inventory_back_reference")
    # The first element never sent AddedCompatibility in the measured legacy
    # layout. Its absence is observable, its value is unknown.
    if (values.get("TargetSlot"), values.get("AddedCompatibility")) != ((14, None), (15, 1))[index]:
        raise WireError("component_pair")
    return {"target_slot": values["TargetSlot"], "added_compatibility": values.get("AddedCompatibility"),
            "component_row_ordinals": ordinals}


def _binding(rows, build, declared):
    if len(rows) != 1:
        raise WireError("missing_or_ambiguous_slot")
    ordinal, row = rows[0]
    identity = ("ItemSlots", row["compatible_checksum"])
    if declared.members[INVENTORY].get(row["handle"]) != identity:
        raise WireError("slot_declaration")
    _, guid = slot_value(row, build)
    if not guid or guid & 1:
        raise WireError("slot_reference")
    return {"slot_net_guid": guid, "slot_row_ordinal": ordinal}


def _packet(rows, stream, build, declarations):
    bindings, components = defaultdict(list), defaultdict(list)
    parents = []
    for ordinal, row in rows:
        if stream == "checkpoint_fields":
            require_u32_keys(ordinal, row, stream, "checkpoint_index")
        require_u32_keys(ordinal, row, stream, "time_ms", "packet_id", "actor_net_guid", "object_net_guid",
                         "channel_index", "handle", "compatible_checksum")
        key = row["actor_net_guid"], row["channel_index"], row["object_net_guid"]
        if row["group_path"] == MODIFIER:
            components[key].append((ordinal, row))
        elif row["field_name"] == "ItemSlots":
            bindings[key, row["handle"] - 2].append((ordinal, row))
        else:
            parents.append((ordinal, row, key))
    for ordinal, row, key in parents:
        identity = {k: v for k, v in row.items() if k not in ("raw_bits", "value_i64", "other_typed")}
        record = {"population": stream, "physical_row_ordinal": ordinal, "identity": identity,
                  "raw_bits_hex": raw_hex(row["raw_bits"]), "elements": None}
        try:
            declared = declarations.get(row.get("checkpoint_index"))
            _validate_layout(declared, build)
            if not row["actor_net_guid"] or not row["object_net_guid"]:
                raise WireError("missing_inventory")
            elements = slot_modifiers(row, build)
            for index, element in enumerate(elements):
                if build in LEGACY:
                    component = (*key[:2], element["component_net_guid"])
                    element.update(_component(components[component], key[2], index))
                target, added = element["target_slot"], element["added_compatibility"]
                element["target_binding"] = _binding(bindings[key, target], build, declared)
                element["compatibility_binding"] = (
                    None if added is None else _binding(bindings[key, added], build, declared))
            record.update(elements=elements, status="decoded")
        except WireError as error:
            record["status"] = str(error)
        yield record


def observations(export, stream, build, declarations):
    selected = MODIFIER_FIELDS | {(INVENTORY, "ItemSlots")}
    inventory_names = pa.array(sorted(n for g, n in selected if g == INVENTORY))
    component_names = pa.array(sorted(n for g, n in selected if g == MODIFIER))

    def mask(batch):
        groups, names = text(batch, "group_path"), text(batch, "field_name")
        return pc.or_(pc.and_(pc.equal(groups, INVENTORY), pc.is_in(names, inventory_names)),
                      pc.and_(pc.equal(groups, MODIFIER), pc.is_in(names, component_names)))

    def packet(pair):
        row = pair[1]
        return row.get("checkpoint_index"), row["packet_id"], row["time_ms"]

    columns = COLUMNS if stream == "fields" else [*COLUMNS, "checkpoint_index", "checkpoint_id"]
    presence = ("other_typed", ("value_f64", "value_bool", "value_str"))
    with closing(iter_selected(export / f"{stream}.parquet", columns, mask, presence=presence)) as rows:
        for _, entries in groupby(rows, packet):
            yield from _packet(entries, stream, build, declarations)


def write(export, stage):
    manifest = load_manifest(export)
    build = manifest["replay_build"]
    declared = read_declarations(export, manifest, {INVENTORY, MODIFIER})
    totals = {}
    reasons = Counter()
    out = stage / "modifiers.ndjson"
    with out.open("w", encoding="utf-8", newline="\n") as handle:
        for stream in ("fields", "checkpoint_fields"):
            counts = totals[stream] = Counter(dict.fromkeys(COUNTERS, 0))
            for record in observations(export, stream, build, declared):
                counts["windows"] += 1
                write_line(handle, record)
                if record["elements"] is None:
                    counts["rejected"] += 1
                    reasons[record["status"]] += 1
                    continue
                counts["decoded"] += 1
                for item in record["elements"]:
                    counts["elements"] += 1
                    counts["legacy_components"] += "component_net_guid" in item
                    counts["inventory_back_references"] += "component_row_ordinals" in item
                    counts["bound_targets"] += item["target_binding"] is not None
                    counts["observed_compatibilities"] += item["added_compatibility"] is not None
                    counts["unreported_compatibilities"] += item["added_compatibility"] is None
    return {"schema_version": 1, "replay_build": build, "populations": totals,
            "rejection_reasons": reasons, "modifiers_sha256": sha(out),
            "source_sha256": {name: sha(Path(__file__).with_name(name)) for name in source_files(__file__)}}


def extract(export: Path, out: Path):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".slot-modifiers-")


def main():
    return run_report_cli(__doc__, extract, "slot-modifiers",
                          summaries=("populations", "rejection_reasons"), error_detail=True)


if __name__ == "__main__":
    raise SystemExit(main())
