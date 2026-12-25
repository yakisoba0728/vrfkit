"""Read one main field stream for effects, communication and spike records.

A dispatch decision only selects candidate rows. Every consumer checks
its own declarations, actors, channel, packet and raw windows.
"""
from __future__ import annotations

from collections import defaultdict
from contextlib import closing
from functools import partial
from itertools import groupby

import pyarrow as pa
import pyarrow.compute as pc

import charge_fields as charge
import combat_actors
import communication_calls as voice
import continuous_effects as effects
import controlled_pawns
import effect_sources as src
import effect_snapshots as snapshots
from movement_evidence import checkpoint_registries
from reload_evidence import CURRENT, EQUIP
from replication_schema import read_declarations
import spike_calls as spike
import team_state as teams
from wire_bits import iter_selected, text_mask

BODY = ("PlayerState", combat_actors.SPAWN)
HISTORY = ("Owner", "Instigator", EQUIP, *BODY, *teams.BASE_NAMES, *teams.GAME_NAMES,
           "AssignedTeamState", "TeamState")
CALL_NAMES = (*voice.ROUTES, *spike.ARGS, spike.STOP)
CALL_PATTERN = "^(" + "|".join(CALL_NAMES) + r")(\.|$)"
_COMMANDS = frozenset(src.FUNCTIONS)
CHECKPOINTS = ("checkpoint_fields.parquet", "checkpoint_net_guids.parquet", "checkpoint_actors.parquet",
               "checkpoint_export_groups.parquet", "checkpoint_export_fields.parquet")


def _declared(members):
    """Use slot identity too, including inherited calls on many concrete classes."""
    calls = {**dict.fromkeys(src.FUNCTIONS, "commands"), **dict.fromkeys(voice.ROUTES, "communications")}
    return {(path, h): calls[name] for path, slots in members.items() if path.endswith(effects.SUFFIX)
            for h, (name, _) in slots.items() if name in calls}


def _mask(routes, items, characters):
    by_slot = defaultdict(list)
    for group, h in routes:
        by_slot[h].append(group)
    caches = [(h, pa.array(names)) for h, names in by_slot.items()]
    groups = pa.array([*spike.SLOTS, spike.CACHE, teams.TEAM, charge.CACHE, charge.ZONE])
    names = pa.array(sorted(set(HISTORY)))
    charged = pa.array(sorted(items), pa.uint32())
    players = pa.array(sorted(characters), pa.uint32())
    charge_names = pa.array([CURRENT, *(n for _, n in charge.SCALARS)])

    def mask(batch):
        keep = src.selected(batch, checkpoint=False)
        keep = pc.or_kleene(keep, text_mask(batch, "group_path",
                                            pc.is_in, groups))
        keep = pc.or_kleene(keep, text_mask(batch, "field_name", lambda name: pc.or_kleene(
            pc.is_in(name, names), pc.match_substring_regex(name, CALL_PATTERN))))
        for h, paths in caches:
            keep = pc.or_kleene(keep, pc.and_(
                pc.equal(batch.column("handle"), h),
                text_mask(batch, "group_path", pc.is_in, paths)))
        actor = batch.column("actor_net_guid")
        if len(charged):
            keep = pc.or_kleene(keep, pc.and_(
                pc.is_in(actor, charged),
                text_mask(batch, "field_name", pc.is_in, charge_names)))
        keep = pc.or_kleene(keep, pc.and_(
            text_mask(batch, "group_path", pc.equal, charge.CHARACTER),
            text_mask(batch, "field_name", pc.equal, charge.TIME)))
        if len(players):
            keep = pc.or_kleene(keep, pc.and_(
                pc.is_in(actor, players),
                text_mask(batch, "group_path", pc.equal, charge.STATS)))
        return keep
    return mask


def _route(row, routes, reader):
    name = row["field_name"] or ""
    fn = name.partition(".")[0]
    group, h = row["group_path"], row["handle"]
    if src.is_snapshot(row):
        return "snapshots"
    if fn in _COMMANDS or h in src.COMMAND_SLOTS.get(group, ()):
        return "commands"
    if fn in voice.ROUTES:
        return "communications"
    if (group, h) in routes:
        return routes[group, h]
    if spike.relevant(row) or fn in spike.ARGS or fn == spike.STOP:
        return "spike"
    if teams.relevant(row):
        return "team"
    if controlled_pawns.relevant(row):
        return "pawn"
    if name in BODY and combat_actors.relevant(row):
        return "roster"
    if reader.relevant(row):
        return "charge"
    if name in ("Owner", "Instigator", EQUIP) or (name == CURRENT and row["actor_net_guid"] in reader.items):
        return "equipment"
    return None


def main(export, reader):
    routes = _declared(reader.declared)
    mask = _mask(routes, reader.items, reader.characters)
    # Main-stream commands have no checkpoint scope. _route has already
    # separated all snapshot rows, including malformed children.
    split = {"commands": partial(effects.split_calls, heads=src.command_heads(reader.build)),
             "snapshots": partial(src.groups, build=reader.build),
             "communications": voice.grouped, "spike": spike.grouped}
    with closing(iter_selected(export / "fields.parquet", src.COLUMNS, mask)) as stream:
        for kind, block in groupby(stream, key=lambda pair: _route(pair[1], routes, reader)):
            if kind in split:
                for rows in split[kind](block):
                    yield kind, rows
            elif kind is not None:
                for pair in block:
                    yield kind, [pair]


def plants(export):
    for i, row in iter_selected(export / "events.parquet", ["group", "time1"],
                                lambda b: text_mask(b, "group", pc.equal, "spikePlanted")):
        yield i, row["time1"]


def checkpoints(export, manifest):
    """Read the component state in each checkpoint using only its own declarations."""
    build = manifest["replay_build"]
    scopes = read_declarations(export, manifest, {effects.BASE, effects.TAGS})
    cols = [*src.COLUMNS, "checkpoint_index", "checkpoint_id"]
    source = list(iter_selected(export / "checkpoint_fields.parquet", cols, partial(src.selected, checkpoint=True)))
    keys = {row["checkpoint_index"] for _, row in source}
    registry, actors = checkpoint_registries(export, keys, include_static=True)
    readers = {i: snapshots.Decoder(build, scopes[i].members, registry[i], actors[i], checkpoint_index=i,
                                    declared_slots=scopes[i].slots.get(effects.BASE))
               for i in keys if i is not None and i in scopes}
    for rows in src.groups(source, build):
        yield readers.get(rows[0][1]["checkpoint_index"]), rows
