"""Extract versioned KillData serialized-update snapshots from one vrfkit export.

The output is an observation stream, not a deduplicated kill ledger. Missing
members remain null and all three serialized clocks remain independent.
"""

from __future__ import annotations
from collections import defaultdict
from contextlib import closing
import hashlib
import math
from pathlib import Path
import struct

import pyarrow.compute as pc

from atomic_io import count_lines, load_manifest, run_json_cli, sha256_file as sha
from domain_report import TOOLS, source_files
from export_scan import declaration_members, grouped_declarations, is_u32
from wire_bits import (InputError, checkpoint_groups, column_values, exact_ref, field_scope, iter_selected,
                       parse_array, read_parquet, remember_checkpoint, text_mask, uint32_column, valid_window,
                       weapon_theme)

SCHEMA_VERSION = 1
SOURCES = [TOOLS / name for name in source_files(__file__)]
GROUP = "/Script/ShooterGame.PlayerMatchStatsComponent"
PARENT = ("KillData", 1493759848)
#: Builds whose KillData identities and values were measured (not the parser's
#: supported builds): any other build fails in declarations() before a row is
#: read, even when its names and checksums agree.
MEASURED_BUILDS = frozenset(f"++Ares-Core+release-{suffix}" for suffix in (
    "11.06", "11.07", "11.08", "11.09", "11.10", "11.11", "12.00", "12.01", "12.02", "12.03",
    "12.04", "12.05", "12.06", "12.07", "12.08", "12.09", "13.01", "13.02", "13.04", "13.05",
    "13.06", "13.08", "13.09", "13.10", "13.11", "china-13.11",
))
DECL = {
    3: ("Victim", 3990035472),
    4: ("KillingEquippableClass", 2071131011),
    5: ("WeaponTheme", 1839952321),
    6: ("AssistingPlayers", 1689463717),
    7: ("AssistingPlayers", 1417448159),
    9: ("DamageType", 2992423760),
    10: ("DamageTaken", 2001471495),
    11: ("DamageRegion", 3229265809),
    12: ("GameTimeElapsed", 3684431363),
    13: ("RoundTimestamp", 2328473242),
    14: ("RoundNumber", 843024485),
    15: ("bDidKillTriggerFinisher", 2795684046),
}
MEMBERS = {
    3: "victim_ref",
    4: "killing_equippable_class_ref",
    5: "weapon_theme",
    9: "damage_type_ref",
    10: "damage_taken",
    11: "damage_region",
    12: "game_time_elapsed",
    13: "round_timestamp",
    14: "round_number",
    15: "did_kill_trigger_finisher",
}
#: Raw members a complete (non-partial) element update carries.
REQUIRED = {DECL[handle][0] for handle in MEMBERS}


def declarations(export):
    manifest = load_manifest(export)
    out = {}
    if manifest.get("replay_build") not in MEASURED_BUILDS:
        raise InputError(
            f"replay build is outside the measured KillData set: {manifest.get('replay_build')!r}"
        )
    groups = grouped_declarations(manifest)[GROUP]
    if len(groups) != 1:
        raise InputError("expected exactly one main KillData declaration group")
    main = {}
    for handle, name, checksum in declaration_members(groups[0], partial=True):
        if handle is None:
            raise InputError("missing main declaration handle")
        if handle in main:
            raise InputError("duplicate main declaration handle")
        main[handle] = (name, checksum)
    if PARENT not in main.values() or any(
        main.get(h) != identity for h, identity in DECL.items()
    ):
        raise InputError("main KillData declarations differ from measured identities")
    out[None] = main
    groups, conflicts = checkpoint_groups(export, lambda path: path == GROUP,
                                           optional_key="path_name_index")
    if conflicts:
        raise InputError("conflicting checkpoint declaration groups")
    for group in groups:
        if group.scope in out:
            raise InputError("duplicate checkpoint declaration group")
        target = out[group.scope] = {}
        for handle, name, checksum in group.fields:
            if handle in target:
                raise InputError("duplicate checkpoint declaration handle")
            target[handle] = (name, checksum)
    return manifest, out


def scoped_refs(export, table):
    """Resolve only exact integer references in the field's own population."""
    prefix = "checkpoint_" if table == "checkpoint_fields" else ""
    out = defaultdict(lambda: (set(), set()))
    for i, (source, name) in enumerate((("actors", "actor_net_guid"), ("net_guids", "net_guid"))):
        stem = prefix + source
        columns = ["checkpoint_index", name] if prefix else [name]
        data = read_parquet(export / f"{stem}.parquet", columns=columns)
        ids = column_values(uint32_column(data[name], name, stem))
        if not prefix:
            out[None][i].update(ids)
            continue
        scopes = uint32_column(data["checkpoint_index"], "checkpoint_index", stem)
        if scopes.null_count:
            raise InputError(f"{stem}: null checkpoint_index")
        for scope, value in zip(column_values(scopes), ids, strict=True):
            out[scope][i].add(value)
    return out


def selected(path):
    def mask(batch):
        # A corrupted label must not remove an entire serialized update.
        named = text_mask(batch, "field_name", pc.starts_with, "KillData")
        return pc.or_kleene(named, pc.equal(batch["compatible_checksum"], PARENT[1]))

    return iter_selected(path, None, mask, probe_columns=["field_name", "compatible_checksum"],
                         batch_size=16384)


#: Typed column of each directly decoded member; handle 6 (the assistant
#: container) has none.
COLUMN = {3: "value_i64", 4: "value_i64", 9: "value_i64", 11: "value_i64", 14: "value_i64",
          10: "value_f64", 12: "value_f64", 13: "value_f64", 15: "value_bool", 5: "value_str"}
PRIMITIVE = {"value_i64": int, "value_f64": float, "value_bool": bool, "value_str": str}


def value(row, handle):
    return row[COLUMN[handle]] if handle in COLUMN else None


def decode_direct(handle, raw, width):
    """The value a directly decoded KillData leaf's raw bits encode."""
    if handle in (3, 4, 9):
        return exact_ref(raw, width)
    if handle in (10, 12, 13):
        if width != 32:
            raise InputError(f"KillData handle {handle} float width differs")
        value = float(struct.unpack("<f", raw)[0])
        if not math.isfinite(value):
            raise InputError(f"KillData handle {handle} is non-finite")
        return value
    if handle == 11:
        if width != 8:
            raise InputError("DamageRegion byte width differs")
        return raw[0]
    if handle == 14:
        if width != 32:
            raise InputError("RoundNumber Int32 width differs")
        return int.from_bytes(raw, "little", signed=True)
    if handle == 15:
        if width != 1:
            raise InputError("finisher bool width differs")
        return bool(raw[0] & 1)
    if handle == 5:
        return weapon_theme(raw, width)
    raise InputError(f"KillData handle {handle} has no direct value")


def validate_direct(row, handle, raw, width):
    column = COLUMN.get(handle)
    if {name for name in PRIMITIVE if row[name] is not None} != ({column} if column else set()):
        raise InputError(f"KillData handle {handle} populated wrong typed columns")
    if column is None:
        return
    actual = row[column]
    if type(actual) is not PRIMITIVE[column]:
        raise InputError(f"KillData handle {handle} populated the wrong primitive type")
    expected = decode_direct(handle, raw, width)
    if column == "value_f64":
        matches = struct.pack("<d", actual) == struct.pack("<d", expected)
    else:
        matches = actual == expected
    if not matches:
        raise InputError(f"KillData handle {handle} typed value differs from raw")


def extract_table(export, table, declared, refs):
    with closing(selected(export / f"{table}.parquet")) as rows:
        return extract_rows(rows, table, declared, refs)


def assistant_leaves(raw, width):
    """An observed assistant list is complete and ordered, even when empty."""
    size, _, leaves = parse_array(raw, width, {7}, canonical=True)
    if len(leaves) != size or any(i != j for j, (i, _, _, _) in enumerate(leaves)):
        raise InputError("KillData assistant order differs from raw array")
    return leaves


def _leaves(parent, declaration, table):
    _, count, parts = parse_array(parent["raw_bits"], parent["bit_count"], canonical=True)
    if len({index for index, *_ in parts}) != count:
        raise InputError(f"{table}: empty KillData element")
    for index, handle, width, raw in parts:
        if handle == 7 or handle not in DECL:
            raise InputError(f"{table}: unexpected KillData handle {handle}")
        if declaration.get(handle) != DECL[handle]:
            raise InputError(f"{table}: declaration mismatch for observed handle {handle}")
        name = f"KillData[{index}].{DECL[handle][0]}"
        yield index, handle, width, raw, name, None
        if handle == 6:
            if declaration.get(7) != DECL[7]:
                raise InputError(f"{table}: nested declaration mismatch")
            for j, h, w, data in assistant_leaves(raw, width):
                yield index, h, w, data, f"{name}[{j}].AssistingPlayers", j


# The ledger retains untimed observations as unmatched. Validate every present
# coordinate before comparing it, including optional clocks and channel numbers.
_COORDS = ("time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid",
           "checkpoint_index", "checkpoint_id")


def _coordinates(row, table):
    scope = row.get("checkpoint_index")
    if ((scope is None) != (table == "fields") or not field_scope(row, scope) or row["group_path"] != GROUP
            or not is_u32(row["handle"]) or not is_u32(row["actor_net_guid"]) or not is_u32(row["object_net_guid"])
            or (row["object_net_guid"] and row["object_net_guid"] == row["actor_net_guid"])
            or any(row[k] is not None and not is_u32(row[k]) for k in ("time_ms", "packet_id", "channel_index"))):
        raise InputError(f"{table}: invalid KillData scope/coordinates")
    return tuple(row.get(k) for k in _COORDS)


def _members(pending, ordinal, parent, declaration, table, refs, counts):
    expected = list(_leaves(parent, declaration, table))
    if len(pending) != len(expected):
        raise InputError(f"{table}: child count before parent differs from raw array")
    first = ordinal - len(expected)
    coordinates = _coordinates(parent, table)
    elements = {}
    for offset, ((j, actual), (index, handle, width, raw, name, nested)) in enumerate(
            zip(pending, expected, strict=True)):
        if j != first + offset:
            raise InputError(f"{table}: child is not physically adjacent to parent")
        if (actual["field_name"] != name or actual["handle"] != handle or actual["compatible_checksum"] is not None
                or not valid_window(actual["raw_bits"], actual["bit_count"], width) or actual["raw_bits"] != raw):
            raise InputError(f"{table}: emitted child differs from parent raw window")
        if _coordinates(actual, table) != coordinates:
            raise InputError(f"{table}: child scope/coordinates differ from parent")
        if index not in elements:
            elements[index] = (dict.fromkeys(MEMBERS.values()), {}, [])
        item, windows, assistants = elements[index]
        if nested is None:
            validate_direct(actual, handle, raw, width)
            item[MEMBERS.get(handle, "assisting_players_raw")] = value(actual, handle)
            windows[DECL[handle][0]] = {"handle": handle, "bit_count": width, "raw_bits_hex": raw.hex()}
        else:
            ref = exact_ref(raw, width)
            if (type(actual["value_i64"]) is not int or actual["value_i64"] != ref
                    or any(actual[x] is not None for x in ("value_f64", "value_bool", "value_str"))):
                raise InputError(f"{table}: assistant ObjectNetGuid typing mismatch")
            assistants.append({"element_index": nested, "ref": ref, "actor_resolution": resolve(ref, refs[0], "actor"),
                               "raw_bits_hex": raw.hex(), "bit_count": width})
            counts["assistant_refs"] += 1
            counts["unresolved_actor_refs"] += ref != 0 and ref not in refs[0]
    for index, (item, windows, assistants) in elements.items():
        for key, known, kind, counter in (
                ("victim_ref", refs[0], "actor", "unresolved_actor_refs"),
                ("killing_equippable_class_ref", refs[1], "net_guid", "unresolved_guid_refs"),
                ("damage_type_ref", refs[1], "net_guid", "unresolved_guid_refs")):
            ref = item[key]
            item[key + "_resolution"] = resolve(ref, known, kind)
            counts[counter] += ref not in (None, 0) and ref not in known
        item["assisting_players"] = assistants if "assisting_players_raw" in item else None
        item["raw_members"] = windows
        yield index, item, windows.keys() >= REQUIRED


def extract_rows(rows, table, declared, refs):
    """Validate ordered physical rows, including the children before each parent."""
    observations, pending, labels = [], [], {}
    counts = dict.fromkeys(("parent_rows", "element_updates", "partial_updates", "assistant_refs",
                            "unresolved_actor_refs", "unresolved_guid_refs"), 0)
    previous = -1
    for ordinal, row in rows:
        if type(ordinal) is not int or not previous < ordinal < 1 << 64:
            raise InputError(f"{table}: invalid physical row ordinal")
        previous = ordinal
        if row["field_name"] != "KillData":
            pending.append((ordinal, row))
            continue
        _coordinates(row, table)
        scope = row.get("checkpoint_index")
        if scope is not None and not remember_checkpoint(labels, row):
            raise InputError(f"{table}: conflicting checkpoint IDs at index {scope}")
        declaration = declared.get(scope)
        if (not declaration or declaration.get(row["handle"]) != PARENT or not is_u32(row["compatible_checksum"])
                or row["compatible_checksum"] != PARENT[1] or any(row[key] is not None for key in PRIMITIVE)):
            raise InputError(f"{table}: parent declaration or projection mismatch in scope {scope}")
        for index, item, complete in _members(pending, ordinal, row, declaration, table, refs[scope], counts):
            counts["partial_updates"] += not complete
            counts["element_updates"] += 1
            observations.append({
                "schema_version": SCHEMA_VERSION, "kind": "killdata_serialized_update", "source_table": table,
                "checkpoint_index": scope, "checkpoint_id": row.get("checkpoint_id"),
                "physical_parent_row_ordinal": ordinal, "element_index": index,
                "time_ms": row["time_ms"], "packet_id": row["packet_id"], "channel_index": row["channel_index"],
                "actor_net_guid": row["actor_net_guid"], "object_net_guid": row["object_net_guid"],
                "parent_raw_sha256": hashlib.sha256(row["raw_bits"]).hexdigest(),
                "members_complete": complete, "members": item,
            })
        counts["parent_rows"] += 1
        pending.clear()
    if pending:
        raise InputError(f"{table}: unlinked KillData child rows")
    return observations, counts


def resolve(ref, known, kind):
    if ref is None:
        return "missing"
    if ref == 0:
        return "null"
    return f"resolved_{kind}" if ref in known else f"unresolved_{kind}"


def extract(export, *, hashes=None):
    """`hashes=(input_sha256, manifest_sha256)` is for a caller that already
    hashed these inputs before the call and re-checks them after it: they are
    recorded as provenance and not hashed a second and third time here."""
    inputs = (
        "fields",
        "checkpoint_fields",
        "actors",
        "net_guids",
        "checkpoint_actors",
        "checkpoint_net_guids",
        "checkpoint_export_groups",
        "checkpoint_export_fields",
    )
    if hashes is None:
        input_before = {f"{t}.parquet": sha(export / f"{t}.parquet") for t in inputs}
        manifest_before = sha(export / "manifest.json")
    else:
        input_before = {f"{t}.parquet": hashes[0][f"{t}.parquet"] for t in inputs}
        manifest_before = hashes[1]
    manifest, declared = declarations(export)
    tables = {}
    counts = {}
    for table in ("fields", "checkpoint_fields"):
        tables[table], counts[table] = extract_table(
            export, table, declared, scoped_refs(export, table)
        )
    if hashes is None:
        input_after = {f"{t}.parquet": sha(export / f"{t}.parquet") for t in inputs}
        manifest_after = sha(export / "manifest.json")
    else:
        input_after, manifest_after = input_before, manifest_before
    if input_after != input_before or manifest_after != manifest_before:
        raise InputError("source export changed while it was being read")
    sources = {p.name: sha(p) for p in SOURCES}
    return {
        "schema_version": SCHEMA_VERSION,
        "kind": "vrfkit_killdata_observation_export",
        "provenance": {
            "export_id": export.name,
            "replay_build": manifest["replay_build"],
            "manifest_sha256": manifest_before,
            "input_sha256": input_before,
            "source_sha256": sources,
            "extractor_sha256": sources[Path(__file__).name],
            "wire_bits_sha256": sources["wire_bits.py"],
        },
        "counts": counts,
        "observations": tables["fields"] + tables["checkpoint_fields"],
    }


def summarize(document, out):
    yield f"wrote {out}: {len(document['observations'])} serialized updates"
    yield from count_lines(document["counts"], nested=True)


def main(argv=None):
    return run_json_cli(__doc__, extract, summarize,
        argv, sources=SOURCES, ensure_ascii=True, separators=(",", ":"), allow_nan=False)


if __name__ == "__main__":
    raise SystemExit(main())
