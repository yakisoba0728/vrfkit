"""Publish section ownership, life, regeneration and damage witnesses."""
from __future__ import annotations

from collections import Counter, defaultdict

from ..parquet import Export, armor_sections as sections, armor_wire as wire
from ..parquet.armor_history import History
from ..parquet.movement_evidence import Actors, snapshot_evidence
from ..parquet.parameters import witness
from ..parquet.reader import match_labels
from ..parquet.recovered_rpcs import Schema
from ..wire import WireError, same_coordinates
from ._model import Report

OUTPUTS = ("observations", "damage", "ownership", "changes", "pool_steps", "markers")
COUNTS = """
main_rows snapshot_rows prevent_death_rows observations decoded rejected preserved blueprint_parameters
native_body native_parameters native_property property item_call clear_owner set_owner set_life omitted_life
owner instigator alive last_owner pool regen_start regen_end pool_depleted shield_depleted break force_pool
omitted_force_pool snapshot_life snapshot_native_property damage_rows damage_windows rejected_damage
damage_no_array other_sections null_elements armor_elements damage_sum_agrees damage_sum_different
ownership same_tick_command same_tick_pair plus_2s_command changes corroborated_changes pool_steps
pool_initial pool_agrees pool_different pool_no_life_write pool_unknown_prior pool_no_pool_write
multiple_life_writes echoes markers break_damage shield_depleted_damage plus_2s_break_damage
plus_2s_shield_depleted_damage
""".split()
PHOENIX = "/Game/Characters/Phoenix/Phoenix_PC.Phoenix_PC_C"


def _selected(source, checkpoint=False):
    import pyarrow as pa
    import pyarrow.compute as pc

    item = match_labels("group_path", wire.ITEMS)
    names = match_labels("field_name", ("Owner", "Instigator", "CurrentRegenPool"))
    damage = match_labels("field_name", sections.NAMES)
    handler = match_labels("group_path", [sections.CNC])
    slots = pa.array([11, 13, 14, 15], type=pa.uint32())

    def mask(batch):
        member = pc.or_kleene(names(batch), pc.is_in(batch["handle"], value_set=slots))
        selected = pc.and_kleene(item(batch), member)
        if not checkpoint:
            selected = pc.or_kleene(selected, pc.and_kleene(handler(batch), damage(batch)))
        return selected

    return source.fields(groups=wire.FIXED, mask=mask, checkpoint=checkpoint)


def _readers(source, saved):
    scopes, registry, actors = snapshot_evidence(source.root, source.info, wire.PATHS | sections.PATHS, saved)
    actors[None] = Actors.read(source)
    registry[None] = source.registry()
    measured = defaultdict(set)
    for k, declaration in scopes.items():
        if k is not None:
            for group, size in declaration.slots.items():
                measured[group].add(size)
    result = {}
    for k, table in registry.items():
        scope = scopes.get(k)
        sizes = {g: {n} for g, n in scope.slots.items()} if scope else {}
        schema = Schema(source.build, scope.members if scope else {}, sizes if k is not None else measured)
        result[k] = wire.Decoder(schema, table, actors[k], checkpoint=k is not None)
    return result


def _prevent(reader, row):
    if (row["group_path"] != wire.NATIVE or not same_coordinates(row, row)
            or reader.registry.get(row["object_net_guid"]) != (wire.PREVENT, row["actor_net_guid"])):
        return False
    actor = reader.actors.on_channel(row)
    return actor and actor["class_path"] == PHOENIX


def _count_damage(counts, event):
    counts["null_elements"] += event["null_element"] is not None
    if event["array_row_ordinal"] is None:
        counts["damage_no_array"] += 1
    elif event["armor"] is None:
        counts["other_sections"] += 1
    else:
        counts["armor_elements"] += 1
        delta = event["damage_residual"]
        if delta is not None:
            counts["damage_sum_agrees" if abs(delta) <= 1e-4 else "damage_sum_different"] += 1


def _count_observation(counts, event, saved):
    counts["decoded"] += 1
    kind, source = event["kind"], event["source"]
    if saved:
        counts["snapshot_life"] += kind == "life"
        counts["snapshot_native_property"] += source == "native_property"
        return
    counts[kind] += 1
    counts[source] += 1
    if event["value"] is None:
        if kind == "set_life":
            counts["omitted_life"] += 1
        if kind == "force_pool":
            counts["omitted_force_pool"] += 1


def _count_join(counts, name, row):
    counts[name] += 1
    if name == "ownership":
        counts["same_tick_command"] += bool(row["command_row_ordinals"])
        counts["plus_2s_command"] += bool(row["plus_2s_command_row_ordinals"])
        counts["same_tick_pair"] += bool(row["pairs"])
    elif name == "changes":
        counts["corroborated_changes"] += row["corroborated"]
    elif name == "pool_steps":
        counts["pool_" + row["status"]] += 1
        counts["multiple_life_writes"] += len(row["life_writes"]) > 1
        counts["echoes"] += sum(len(w["echo_row_ordinals"]) for w in row["life_writes"])
    elif row["kind"] in ("break", "shield_depleted"):
        for prefix in ("", "plus_2s_"):
            counts[prefix + row["kind"] + "_damage"] += bool(row[prefix + "depleting_damage_row_ordinals"])


def build(source: Export) -> Report:
    counts, reasons = Counter(dict.fromkeys(COUNTS, 0)), Counter()
    history, streams = History(), {name: [] for name in OUTPUTS}
    snapshots = list(_selected(source, True))
    readers = _readers(source, snapshots)
    damage = []

    def main():
        for i, row in _selected(source):
            if row["group_path"] == sections.CNC:
                damage.append((i, row))
            else:
                yield i, row

    for runs, is_damage in ((wire.grouped(main()), False), (wire.grouped(snapshots), False), (sections.grouped(damage), True)):
        previous = None
        for run in runs:
            i, first = run[0]
            k = first.get("checkpoint_index")
            reader = readers[k]
            if not is_damage and _prevent(reader, first):
                counts["prevent_death_rows"] += len(run)
                continue
            counts["damage_windows" if is_damage else "observations"] += 1
            counts["damage_rows" if is_damage else "main_rows" if k is None else "snapshot_rows"] += len(run)
            try:
                event = sections.decode(reader, run) if is_damage else reader.decode(run, previous=previous)
            except WireError as error:
                status, event = str(error), None
                counts["rejected_damage" if is_damage else "rejected"] += 1
                reasons[status] += 1
            else:
                status = "decoded"
                if is_damage:
                    _count_damage(counts, event)
                else:
                    _count_observation(counts, event, k is not None)
            previous = run[0] if not is_damage and event and event["kind"] == "force_pool" else None
            history.observe(run, event, damage=is_damage)
            streams["damage" if is_damage else "observations"].append(dict(
                physical_row_ordinal=i, population="fields" if k is None else "checkpoint_fields",
                checkpoint_index=k, checkpoint_id=first.get("checkpoint_id"), status=status, event=event,
                parameters=[witness(j, row, None) for j, row in run]))
    for name, row in history.reports():
        _count_join(counts, name, row)
        streams[name].append(row)
    return Report(streams, counts, dict(rejection_reasons=reasons), problems=tuple(sorted(reasons)))
