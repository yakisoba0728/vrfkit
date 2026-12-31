"""Conservative Arrow selection and physical windows shared by damage consumers."""
from __future__ import annotations

from ..wire import OBJECT_COORDINATES, WireError
from . import damage_calls as damage, team_state
from .hold_interactions import SPAWN
from .parameters import witness
from .player_identity import PLAYER_STATE_GROUPS
from .reader import group_slots, match_labels, union
from .roster import COUNTERS, OWNER, PLAYER_STATE, SCORES, UNIQUE

HISTORY = (*COUNTERS, "Owner", UNIQUE, "PlayerId", SPAWN, PLAYER_STATE)
DAMAGE_SLOTS = (0, 1)
DAMAGE_PREFIXES = tuple(key + "." for key in damage.CALLS)


def damage_mask():
    return union(group_slots([damage.CNC], DAMAGE_SLOTS), match_labels("field_name", prefixes=DAMAGE_PREFIXES))


def selected(row, *, function=None):
    if function is None:
        function = (row.get("field_name") or "").partition(".")[0]
    return function in damage.CALLS or row["group_path"] == damage.CNC and row["handle"] in DAMAGE_SLOTS


def history(row):
    path, name = row["group_path"] or "", row["field_name"]
    return (path == team_state.TEAM or path == OWNER and name == "Owner" or name in COUNTERS and path == SCORES
            or path in PLAYER_STATE_GROUPS and name in ("Owner", "PlayerId", UNIQUE, SPAWN)
            or name == PLAYER_STATE and path.endswith("_PC_C"))


def extent(run):
    i, end = run[-1]
    return dict(first_row_ordinal=run[0][0], last_row_ordinal=i, last_bit_count=end["bit_count"],
                **{key: end[key] for key in OBJECT_COORDINATES})


def hit(run, decoder, roster):
    start, row = run[0]
    result = dict(first_row_ordinal=start, last_row_ordinal=run[-1][0], function=None, victim=None, parameters=None,
                  **{key: row[key] for key in OBJECT_COORDINATES})
    try:
        values = decoder.decode(run)
    except WireError as exc:
        return dict(result, status=str(exc))
    life = values.get("LifeChangeEvents")
    residual = values["DamageTaken"] + sum(entry["DeltaLife"] for entry in life) if life else None
    return dict(result, function=row["field_name"].partition(".")[0], parameters=values, life_residual=residual,
                victim=roster.body(row["actor_net_guid"], row, start), status="decoded")


def windows(run, item):
    if item["status"] != "decoded":
        return [witness(i, row, None) for i, row in run]
    return [dict(physical_row_ordinal=i, name=row["field_name"].partition(".")[2], bit_count=row["bit_count"],
                 raw_bits_hex=row["raw_bits"].hex(), compatible_checksum=row["compatible_checksum"])
            for i, row in run if "[" not in row["field_name"]]


def decoder(roster):
    return damage.Decoder(roster.build, roster.declared, roster.registry, roster.actors)


def hits(export, roster):
    reader = decoder(roster)
    for rows in damage.grouped(export.fields(mask=damage_mask())):
        yield hit(rows, reader, roster)
