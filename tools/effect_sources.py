"""Select continuous effects in physical order and delimit their raw windows."""
from __future__ import annotations

import pyarrow as pa
import pyarrow.compute as pc

import continuous_effects as effects
from effect_snapshots import ROOT
from effect_updates import LOCATION, RECORD, UPDATE
import location_effects as location
from wire_bits import text_mask

FUNCTIONS = (*effects.ROUTES, *location.ROUTES, UPDATE, RECORD)
FUNCTION_PATTERN = "^(" + "|".join(FUNCTIONS) + r")(\.|$)"
COMMAND_SLOTS = {effects.CNC: (0, 2, 3, 4), location.CNC: (0, 2), LOCATION: (8,)}
_COMMAND_ROUTES = tuple((group, pa.array(slots)) for group, slots in COMMAND_SLOTS.items())
COLUMNS = [*effects.COORDINATES, "field_name", "compatible_checksum", "bit_count",
           "raw_bits", "value_i64", "value_f64", "value_bool", "value_str"]


def selected(batch, *, checkpoint):
    base = text_mask(batch, "group_path", pc.equal, effects.BASE)
    if checkpoint:
        field = text_mask(batch, "field_name", pc.starts_with, ROOT)
        return pc.or_kleene(base, field)
    field = text_mask(batch, "field_name", lambda name: pc.or_kleene(
        pc.starts_with(name, ROOT), pc.match_substring_regex(name, FUNCTION_PATTERN)))
    mask = pc.or_kleene(base, field)
    for group, slots in _COMMAND_ROUTES:
        routed = pc.and_(text_mask(batch, "group_path", pc.equal, group),
                         pc.is_in(batch.column("handle"), slots))
        mask = pc.or_kleene(mask, routed)
    return mask


def is_snapshot(row):
    return row["group_path"] == effects.BASE or (row["field_name"] or "").startswith(ROOT)


def command_heads(build):
    """A repeated first argument starts a new command in the same packet."""
    first_id = ".SourceID" if build in effects.SOURCE_FIRST else ".EffectID"
    heads = {fn + ".EffectContainer" for fn in (effects.PLAY, location.PLAY, RECORD)}
    heads.update(fn + first_id for fn in (effects.STOP, location.STOP, UPDATE))
    heads.add(effects.CLIENT + ".EffectManagerComponent")
    return heads


def groups(source, build):
    """Keep checkpoint scopes separate and end a snapshot at its parent."""
    heads = command_heads(build)
    previous, rows, last = None, [], None
    for i, row in source:
        name = row["field_name"] or ""
        typ = ROOT if is_snapshot(row) else name.partition(".")[0]
        key = row.get("checkpoint_index"), typ
        if rows and (i != last + 1 or key != previous or name in heads):
            yield rows
            rows = []
        rows.append((i, row))
        previous, last = key, i
        if name == ROOT:
            yield rows
            rows = []
    if rows:
        yield rows
