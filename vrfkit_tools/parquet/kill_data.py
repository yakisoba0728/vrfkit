"""Read a KillData delta and check its entire flattened projection in physical order."""
from __future__ import annotations

import hashlib
import math
import struct
from collections import Counter, defaultdict
from copy import deepcopy
from dataclasses import dataclass, field

from ..wire import (OBJECT_COORDINATES, InputError, WireError, check_typed_column, exact_ref,
                    field_scope, is_u32, parse_array, same_coordinates, same_number, weapon_theme)
from .export_scan import SAMPLED_26
from .replication_schema import checkpoint_groups, declaration_index, main_declarations, snapshot_index
from .table_delta import Float32, check_delta, delta_value

GROUP = "/Script/ShooterGame.PlayerMatchStatsComponent"
PARENT = "KillData", 1493759848
# The assistant container and its references are the only nested handles.
DECL = {
    3: ("Victim", 3990035472), 4: ("KillingEquippableClass", 2071131011),
    5: ("WeaponTheme", 1839952321), 6: ("AssistingPlayers", 1689463717),
    7: ("AssistingPlayers", 1417448159), 9: ("DamageType", 2992423760),
    10: ("DamageTaken", 2001471495), 11: ("DamageRegion", 3229265809),
    12: ("GameTimeElapsed", 3684431363), 13: ("RoundTimestamp", 2328473242),
    14: ("RoundNumber", 843024485), 15: ("bDidKillTriggerFinisher", 2795684046),
}
KEYS = {3: "victim_ref", 4: "killing_equippable_class_ref", 5: "weapon_theme", 9: "damage_type_ref",
        10: "damage_taken", 11: "damage_region", 12: "game_time_elapsed", 13: "round_timestamp",
        14: "round_number", 15: "did_kill_trigger_finisher"}
REQUIRED = frozenset(DECL[h][0] for h in KEYS)
ORIGIN = ("checkpoint_index", "checkpoint_id", *OBJECT_COORDINATES)
COLUMNS = {int: "value_i64", float: "value_f64", str: "value_str", bool: "value_bool"}
COUNTERS = ("element_updates", "partial_updates", "parent_rows", "assistant_refs",
            "unresolved_actor_refs", "unresolved_guid_refs")


def _resolution(value, kind, known, counts):
    if value is None:
        return "missing"
    if value == 0:
        return "null"
    if value in known:
        return "resolved_" + kind
    counts["unresolved_actor_refs" if kind == "actor" else "unresolved_guid_refs"] += 1
    return "unresolved_" + kind


def _direct(leaf):
    _, h, size, raw = leaf
    if h in (3, 4, 7, 9):
        return exact_ref(raw, size)
    if h == 5:
        return weapon_theme(raw, size)
    if h == 6:
        return None
    if h == 11 and size == 8:
        return raw[0]
    if h == 15 and size == 1:
        return bool(raw[0])
    if h == 14 and size == 32:
        return int.from_bytes(raw, "little", signed=True)
    if h in (10, 12, 13) and size == 32:
        value, = struct.unpack("<f", raw)
        if math.isfinite(value):
            return value
    raise InputError("invalid KillData member width or value")


def _origin(row, saved):
    obj = row["object_net_guid"]
    if (saved != (row.get("checkpoint_index") is not None) or not field_scope(row, row.get("checkpoint_index"))
            or row["group_path"] != GROUP or not is_u32(row["handle"]) or not is_u32(obj)
            or not is_u32(row["actor_net_guid"]) or obj and obj == row["actor_net_guid"]
            or any(row[k] is not None and not is_u32(row[k]) for k in OBJECT_COORDINATES)):
        raise InputError("invalid KillData coordinates")
    return {key: row.get(key) for key in ORIGIN}


def _edits(row):
    change = parse_array(row["raw_bits"], row["bit_count"], KEYS.keys() | {6}, canonical=True)
    if change.elements != len({x.index for x in change.leaves}):
        raise InputError("empty KillData element")
    nested = {}
    for leaf in change.leaves:
        if leaf.handle == 6:
            assistants = parse_array(leaf.payload, leaf.width, {7}, canonical=True)
            if [part.index for part in assistants.leaves] != list(range(assistants.capacity)):
                raise InputError("invalid assistant list")
            nested[leaf.index] = assistants

    def member(leaf):
        value = delta_value(nested[leaf.index], member) if leaf.handle == 6 else _direct(leaf)
        if leaf.handle in (10, 12, 13):
            value = Float32(value)
        return DECL[leaf.handle][0], value

    check_delta(row, change, member, "typed KillData parent")
    return change, nested


def _flatten(change, nested):
    for leaf in change.leaves:
        prefix = f"KillData[{leaf.index}].{DECL[leaf.handle][0]}"
        yield leaf.index, prefix, leaf
        if leaf.handle == 6:
            for part in nested[leaf.index].leaves:
                yield leaf.index, f"{prefix}[{part.index}].AssistingPlayers", part


@dataclass(slots=True)
class Update:
    data: dict = field(default_factory=lambda: dict.fromkeys(KEYS.values()))
    raw: dict = field(default_factory=dict)
    assistants: list | None = None

    def add(self, leaf, value, refs, counts):
        _, h, width, raw = leaf
        window = dict(bit_count=width, raw_bits_hex=raw.hex())
        if h == 7:
            self.assistants.append(dict(window, element_index=leaf.index, ref=value,
                                        actor_resolution=_resolution(value, "actor", refs[0], counts)))
            counts["assistant_refs"] += 1
            return
        self.raw[DECL[h][0]] = dict(window, handle=h)
        if h == 6:
            self.assistants = []
        self.data[KEYS.get(h, "assisting_players_raw")] = value

    def finish(self, refs, counts):
        for handle in (3, 4, 9):
            key = KEYS[handle]
            kind, known = ("actor", refs[0]) if handle == 3 else ("net_guid", refs[1])
            self.data[key + "_resolution"] = _resolution(self.data[key], kind, known, counts)
        complete = self.raw.keys() >= REQUIRED
        counts["element_updates"] += 1
        counts["partial_updates"] += not complete
        return dict(members_complete=complete,
                    members=dict(self.data, assisting_players=self.assistants, raw_members=self.raw))


def _decode(parent, children, declaration, refs, table, counts):
    index, row = parent
    saved = table == "checkpoint_fields"
    origin = _origin(row, saved)
    if (declaration.get(row["handle"]) != PARENT or row["compatible_checksum"] != PARENT[1]
            or row["field_name"] != PARENT[0]):
        raise InputError("invalid KillData declaration")
    change, nested = _edits(row)
    changes = {}
    stream = iter(children)
    for offset, (element, label, leaf) in enumerate(_flatten(change, nested)):
        h = leaf.handle
        ordinal, child = next(stream, (None, None))
        if (declaration.get(h) != DECL[h] or h == 6 and declaration.get(7) != DECL[7]
                or ordinal != index - len(children) + offset or _origin(child, saved) != origin
                or child["compatible_checksum"] is not None or child["handle"] != h or child["field_name"] != label
                or child["raw_bits"] != leaf.payload or child["bit_count"] != leaf.width):
            raise InputError("KillData child, declaration or physical coordinates differ")
        value = _direct(leaf)
        column = COLUMNS.get(type(value))
        if h == 6:
            check_delta(child, nested[element], lambda part: (DECL[7][0], _direct(part)),
                        "invalid KillData typed projection")
        else:
            check_typed_column(child, column, "invalid KillData typed projection", expected=value)
        if column and (child[column] is None or isinstance(value, float) and not same_number(child[column], value)):
            raise InputError("missing or inconsistent KillData value")
        if element not in changes:
            changes[element] = Update()
        changes[element].add(leaf, value, refs, counts)
    if next(stream, None) is not None:
        raise InputError("unexpected KillData child")
    counts["parent_rows"] += 1
    context = dict(origin, source_table=table, schema_version=1, kind="killdata_serialized_update",
                   physical_parent_row_ordinal=index, parent_raw_sha256=hashlib.sha256(row["raw_bits"]).hexdigest())
    return [dict(context, element_index=element, **value.finish(refs, counts)) for element, value in changes.items()]


def decode(rows, roster):
    """Combat accepts only declared writes on a player's live match-stats component."""
    if not rows or roster.build not in SAMPLED_26:
        raise WireError("kill_scope")
    row = rows[-1][1]
    actor, obj = row["actor_net_guid"], row["object_net_guid"]
    if (not same_coordinates(row, row) or not roster.actors.on_channel(row) or actor not in roster.states
            or not obj or obj & 1 or roster.registry.get(obj) != ("PlayerMatchStatsComponent", actor)
            or row["handle"] != 2 or row["group_path"] != GROUP
            or (row["field_name"], row["compatible_checksum"]) != PARENT):
        raise WireError("kill_source")
    try:
        return _decode(rows[-1], rows[:-1], roster.declared.get(GROUP, {}), (roster.actors.opens, roster.registry),
                       "fields", Counter())
    except InputError as exc:
        raise WireError("kill_array") from exc


def _refs(export, saved):
    out = defaultdict(lambda: (set(), set()))
    for n, (table, key) in enumerate((("actors", "actor_net_guid"), ("net_guids", "net_guid"))):
        keys = [key]
        if saved:
            table = "checkpoint_" + table
            keys.append("checkpoint_index")
        for _, row in export.records(table, keys):
            if any(not is_u32(row[k]) for k in keys):
                raise InputError("invalid KillData reference population")
            out[row.get("checkpoint_index")][n].add(row[key])
    return out


def observations(export):
    import pyarrow.compute as pc

    main = main_declarations(export.info, paths=[GROUP]).get(GROUP, {})
    if export.build not in SAMPLED_26 or PARENT not in main.values() or not DECL.items() <= main.items():
        raise InputError("unmeasured KillData declarations")
    declarations, labels = {None: main}, {}
    for checkpoint, name, _, members in checkpoint_groups(export, labels=labels):
        if name == GROUP:
            if checkpoint in declarations:
                raise InputError("ambiguous KillData checkpoint group")
            declarations[checkpoint] = declaration_index(members)
    counts, records = {}, []
    for saved, table in enumerate(("fields", "checkpoint_fields")):
        refs = _refs(export, saved)
        stats = counts[table] = dict.fromkeys(COUNTERS, 0)
        pending = []
        for ordinal, row in export.fields(prefixes=["KillData"], checkpoint=saved,
                                           mask=lambda batch: pc.equal(batch["compatible_checksum"], PARENT[1])):
            if row["field_name"] != "KillData":
                pending.append((ordinal, row))
                continue
            scope = snapshot_index(row, labels) if saved else None
            records.extend(_decode((ordinal, row), pending, declarations.get(scope, {}), refs[scope], table, stats))
            pending.clear()
        if pending:
            raise InputError("orphan KillData children")
    return records, counts


def _state(item, i):
    data = deepcopy(item["members"])
    raw = data.pop("raw_members")
    source = {key: item[key] for key in (*ORIGIN, "source_table", "physical_parent_row_ordinal",
                                         "element_index", "parent_raw_sha256")}
    return dict(members=data, raw_members=raw, source=dict(source, source_index=i))


def _revise(entity, state, counts):
    if entity is None:
        raise InputError("missing complete base for KillData revision")
    member = KEYS[15]
    update = deepcopy(entity["latest"])
    value = state["members"][member]
    changed = update["members"][member] != value
    update["members"][member] = value
    update["raw_members"].update(state["raw_members"])
    update["source"] = state["source"]
    revisions = entity["revisions"]
    revisions.append(dict(deepcopy(update), revision_index=len(revisions) + 1, changed=changed,
                          changed_fields=[member] if changed else [], present_raw_members=list(state["raw_members"])))
    entity["latest"] = update
    counts["main_partial"] += 1
    counts["main_revisions"] += 1
    counts["main_revisions_changed" if changed else "main_revisions_unchanged"] += 1


def project(records, provenance):
    """Only a main finisher delta may change a base. Snapshots compare to every version."""
    names = ("entities", "main_complete", "main_partial", "main_revisions", "main_revisions_changed",
             "main_revisions_unchanged", "checkpoint_observations", "checkpoint_matches", "checkpoint_unresolved")
    counts = dict.fromkeys(names, 0)
    counts["input_observations"] = len(records)
    reasons = dict.fromkeys(("incomplete_checkpoint", "no_main_entity", "state_signature_unmatched"), 0)
    owners, entities, matches, unresolved = {}, {}, [], []

    def order(pair):
        row = pair[1]
        scope = row["checkpoint_index"]
        return -1 if scope is None else scope, row["physical_parent_row_ordinal"], row["element_index"]

    for i, item in sorted(enumerate(records), key=order):
        actor, obj = item["actor_net_guid"], item["object_net_guid"]
        if owners.setdefault(obj, actor) != actor:
            raise InputError("KillData component owner changed")
        key = obj, item["element_index"]
        label = dict(export_id=provenance["export_id"], object_net_guid=obj, element_index=key[1])
        state, complete = _state(item, i), item["members_complete"]
        if not complete and state["raw_members"].keys() != {DECL[15][0]}:
            raise InputError("unmeasured partial KillData update")
        if item["source_table"] == "fields":
            if complete:
                if key in entities:
                    raise InputError("duplicate complete KillData element")
                entities[key] = dict(key=label, actor_net_guid=actor, base=state, latest=deepcopy(state), revisions=[])
                counts["main_complete"] += 1
            else:
                _revise(entities.get(key), state, counts)
            continue
        counts["checkpoint_observations"] += 1
        if not complete:
            reason = "incomplete_checkpoint"
        elif key not in entities:
            reason = "no_main_entity"
        else:
            item = entities[key]
            versions = [item["base"], *item["revisions"]]
            same = [j for j, v in enumerate(versions) if v["raw_members"] == state["raw_members"]]
            if same:
                different = [j for j in same if versions[j]["members"] != state["members"]]
                matches.append(dict(key=label, snapshot=state, matched_revision_indices=same,
                                    resolution_difference_revision_indices=different))
                counts["checkpoint_matches"] += 1
                continue
            reason = "state_signature_unmatched"
        reasons[reason] += 1
        counts["checkpoint_unresolved"] += 1
        unresolved.append(dict(key=label, snapshot=state, reason=reason))
    counts["entities"] = len(entities)
    return dict(schema_version=1, kind="vrfkit_killdata_state_projection", provenance=deepcopy(provenance),
                counts=counts, entities=list(entities.values()),
                checkpoint_snapshots=dict(matches=matches, unresolved=unresolved, unresolved_by_reason=reasons))
