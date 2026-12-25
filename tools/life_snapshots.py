"""Check each saved inventory counter using only its checkpoint's declarations."""
from __future__ import annotations

from types import SimpleNamespace

import pyarrow.compute as pc

from effect_links import witness
from extract_section_observations import CP_FIELDS
from inventory_slots import INVENTORY, LEGACY, SHIFTED
from movement_evidence import checkpoint_registries
from replication_schema import read_declarations
from resource_respawns import BodySignals, LIFE
from wire_bits import WireError, iter_selected, text_mask


def _matches(roster, actor, path, t):
    opened = roster.actors.opens.get(actor)
    closed = roster.actors.closes.get(actor)
    return (actor not in roster.actors.conflicts and opened and opened["class_path"] == path
            and opened["time_ms"] < t and (not closed or t < closed["time_ms"]))


def read(export, manifest, main, history):
    build = manifest["replay_build"]
    handle = 25 if build in SHIFTED else 24
    slots = 34 if build in SHIFTED else 32 if build in LEGACY else 33

    def mask(batch):
        group = text_mask(batch, "group_path", pc.equal, INVENTORY)
        name = text_mask(batch, "field_name", pc.equal, LIFE[0])
        route = pc.and_kleene(group, pc.or_kleene(name, pc.equal(batch.column("handle"), handle)))
        return pc.or_kleene(route, pc.equal(batch.column("compatible_checksum"), LIFE[1]))

    rows = list(iter_selected(export / "checkpoint_fields.parquet", CP_FIELDS, mask,
                              probe_columns=["group_path", "field_name", "handle", "compatible_checksum"]))
    indices = {row["checkpoint_index"] for _, row in rows}
    if not indices:
        return
    if None in indices:
        raise WireError("life_snapshot_index")
    declarations = read_declarations(export, manifest, {INVENTORY})
    registries, actors = checkpoint_registries(export, indices)
    readers = {}
    for i, row in rows:
        scope = row["checkpoint_index"]
        actor, obj, t = row["actor_net_guid"], row["object_net_guid"], row["time_ms"]
        try:
            if scope not in readers:
                dec = declarations.get(scope)
                if not dec or dec.slots.get(INVENTORY) != slots:
                    raise WireError("life_snapshot_layout")
                readers[scope] = BodySignals(SimpleNamespace(build=build, declared=dec.members,
                                                             actors=actors[scope], registry=registries[scope]))
            value = readers[scope]._value(row)
        except WireError as error:
            record = dict(witness(row, i, None), status=str(error), raw_bits_hex=None, main=None)
        else:
            opening = actors[scope].opens[actor]
            comparable = _matches(main, actor, opening["class_path"], t)
            record = dict(witness(row, i, value), status="decoded", actor_open_ordinal=opening["physical_row_ordinal"],
                          main=history.snapshot(actor, obj, t, value) if comparable else None)
        yield dict(record, checkpoint_index=scope)
