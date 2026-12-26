"""Select entire grid, pulse and asset-scoped footstep RPCs in physical order.

One-shot calls can share a packet or straddle Arrow batches. Find their
container rows first, then gather parameters up to the next call or gap.
A typed container disagreement still reaches the raw decoder.
"""
from __future__ import annotations

from collections import defaultdict

import pyarrow as pa
import pyarrow.compute as pc

import cellular_footsteps as steps
import cellular_grid as grid
import continuous_effects as effects
from wire_bits import WireError, iter_selected, packed_guid, require_text_columns, require_u32_keys, text_mask

COLUMNS = [*effects.COORDINATES, "field_name", "compatible_checksum", "bit_count", "raw_bits",
           "value_bool", "value_i64", "value_f64", "value_str"]


def checkpoints(export):
    def wanted(batch):
        require_text_columns(batch.schema, "path")
        return text_mask(batch, "path", pc.equal, steps.FOOT)

    ids = defaultdict(set)
    cols = ["checkpoint_index", "path", "net_guid"]
    for i, row in iter_selected(export / "checkpoint_net_guids.parquet", cols, wanted):
        require_u32_keys(i, row, "checkpoint_net_guids", "checkpoint_index", "net_guid")
        ids[row["checkpoint_index"]].add(row["net_guid"])
    return ids


def _mask(ids):
    values = pa.array(sorted(ids), pa.int64())
    blobs = pa.array([packed_guid(v) for v in ids], pa.binary())

    def mask(batch):
        handle = batch.column("handle")
        selected = text_mask(batch, "field_name", lambda n: pc.or_kleene(
            pc.starts_with(n, grid.GRID), pc.starts_with(n, steps.PULSE)))
        for owner, slot in grid.SLOTS.items():
            slots = [0, slot] if owner == grid.THORNE else [slot]
            cache = pc.and_(text_mask(batch, "group_path", pc.equal, owner + grid.CNC), pc.is_in(handle, pa.array(slots)))
            selected = pc.or_kleene(selected, cache)
        if ids:
            by_slot = pc.and_(text_mask(batch, "group_path", pc.equal, effects.CNC), pc.equal(handle, 1))
            is_asset = pc.equal(batch.column("compatible_checksum"), steps.SLOTS[0][1])
            head = pc.or_kleene(text_mask(batch, "field_name", pc.equal, steps.CONTAINER), pc.and_(by_slot, is_asset))
            ref = pc.or_kleene(pc.is_in(batch.column("value_i64"), values),
                               pc.is_in(batch.column("raw_bits"), blobs))
            selected = pc.or_kleene(selected, pc.and_(head, ref))
        return selected

    return mask


def _is_patch(row):
    name = row["field_name"] or ""
    if name.startswith(steps.PULSE):
        return "pulses"
    if name.startswith(grid.GRID):
        return "grids"
    for owner, slot in grid.SLOTS.items():
        if row["group_path"] == owner + grid.CNC:
            if owner == grid.THORNE and row["handle"] == 0:
                return "pulses"
            if row["handle"] == slot:
                return "grids"
    return None


def _shots(path, columns, heads):
    packets = pa.array(sorted(set(heads.values())), pa.uint32())

    def mask(batch):
        by_slot = pc.and_(text_mask(batch, "group_path", pc.equal, effects.CNC), pc.equal(batch.column("handle"), 1))
        called = pc.or_kleene(text_mask(batch, "field_name", pc.starts_with, steps.SHOT + "."), by_slot)
        return pc.and_(pc.is_in(batch.column("packet_id"), packets), called)

    call = []
    seen = set()
    for i, row in iter_selected(path, columns, mask):
        if "checkpoint_index" in row:
            require_u32_keys(i, row, "checkpoint_fields", "checkpoint_index")
        if call and (i in heads or row["field_name"] == steps.CONTAINER or i != call[-1][0] + 1
                     or row.get("checkpoint_index") != call[0][1].get("checkpoint_index")):
            yield "footsteps", call
            call = []
        if i in heads:
            seen.add(i)
        if call or i in heads:
            call.append((i, row))
    if call:
        yield "footsteps", call
    if seen != heads.keys():
        raise WireError("cellular_footstep_boundary")


def groups(export, population, targets, *, collect=()):
    """Yield patch calls, then all selected one-shots, in order within each kind."""
    columns = COLUMNS if population == "fields" else [*COLUMNS, "checkpoint_index", "checkpoint_id"]
    path = export / (population + ".parquet")
    encoded = {k: {packed_guid(v) for v in ids} for k, ids in targets.items()}
    mask = _mask(set().union(*targets.values()))
    current, heads = [], {}
    for i, row in iter_selected(path, columns, mask, collect=collect):
        if population != "fields":
            require_u32_keys(i, row, population, "checkpoint_index")
        kind = _is_patch(row)
        scope = row.get("checkpoint_index")
        if current:
            last, prior = current[-1]
            if (kind != "grids" or i != last + 1 or prior.get("checkpoint_index") != scope
                    or prior["group_path"] != row["group_path"]
                    or prior["field_name"] == grid.GRID + ".LineSize" and row["field_name"] == grid.GRID + ".X"):
                yield "grids", current
                current = []
        if kind == "grids":
            current.append((i, row))
        elif kind == "pulses":
            yield "pulses", [(i, row)]
        elif (row["value_i64"] in targets.get(scope, ()) or row["raw_bits"] in encoded.get(scope, ())):
            heads[i] = row["packet_id"]
    if current:
        yield "grids", current
    if heads:
        yield from _shots(path, columns, heads)
