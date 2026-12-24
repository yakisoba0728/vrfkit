"""Main-stream damage candidates shared by the combat and firing readers."""
from __future__ import annotations

import pyarrow.compute as pc

from atomic_io import strict_json_loads
from combat_actors import Roster
import damage_calls as damage
from effect_links import witness
from movement_evidence import Actors
from replication_schema import main_declarations
from wire_bits import WireError, load_net_guids, text_mask

COORDS = ("time_ms", "packet_id", "actor_net_guid", "channel_index", "object_net_guid")
INPUTS = ("manifest.json", "fields.parquet", "net_guids.parquet", "actors.parquet")
SOURCES = ("combat_stream.py", "combat_actors.py", "combat_reports.py", "damage_calls.py", "damage_arrays.py",
           "force_damage.py", "continuous_effects.py", "continuous_values.py", "check_unique_ids.py",
           "effect_links.py", "extract_section_observations.py", "extract_kill_observations.py",
           "hold_interactions.py", "inventory_slots.py", "movement_evidence.py", "player_identity.py",
           "replication_schema.py", "wire_bits.py", "atomic_io.py")


def roster(export):
    manifest = strict_json_loads((export / "manifest.json").read_bytes())
    return Roster(manifest["replay_build"], main_declarations(manifest),
                  load_net_guids(export, "path", "outer_net_guid"), Actors.read(export, include_static=True))


def damage_mask(batch):
    # An invalid header must still reach the decoder when the route or name
    # alone identifies it. An ordinal gap also splits a call after filtering.
    group = text_mask(batch, "group_path", lambda s: pc.equal(s, damage.CNC))
    route = pc.and_(group, pc.less_equal(batch.column("handle"), 1))
    name = text_mask(batch, "field_name", lambda s: pc.or_(
        pc.starts_with(s, damage.POINT + "."), pc.starts_with(s, damage.DIRECT + ".")))
    return pc.or_kleene(route, name)


def selected(row):
    return ((row["group_path"] == damage.CNC and row["handle"] in (0, 1))
            or (row["field_name"] or "").partition(".")[0] in damage.CALLS)


def hit(rows, decoder, actors):
    """Return the complete call or a rejection. Never retain partial parameters."""
    start, first = rows[0]
    item = {"first_row_ordinal": start, "last_row_ordinal": rows[-1][0],
            **{key: first[key] for key in COORDS}, "function": None, "victim": None, "parameters": None}
    try:
        values = decoder.decode(rows)
    except WireError as error:
        return dict(item, status=str(error))
    victim = actors.body(first["actor_net_guid"], first, start)
    life = values.get("LifeChangeEvents")
    residual = values["DamageTaken"] + sum(e["DeltaLife"] for e in life) if life else None
    return dict(item, status="decoded", function=first["field_name"].partition(".")[0],
                victim=victim, parameters=values, life_residual=residual)


def windows(rows, item):
    if item["status"] != "decoded":
        return [witness(row, i, None) for i, row in rows]
    # The validated child windows are fully contained in the life array.
    return [{"physical_row_ordinal": i, "name": row["field_name"].partition(".")[2],
             "bit_count": row["bit_count"], "raw_bits_hex": row["raw_bits"].hex(),
             "compatible_checksum": row["compatible_checksum"]}
            for i, row in rows if "[" not in row["field_name"]]
