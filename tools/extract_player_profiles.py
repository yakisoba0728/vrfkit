#!/usr/bin/env python3
"""Derive player_profiles.json from an export: who each player is and how the match felt.

Per player (manifest `players`, so a player with nothing replicated still
appears with nulls): the cosmetic loadout from the manifest's
`game_specific_data.playerLoadouts` (opaque asset ids; no names are invented),
and from BombPlayerState the competitive tier, the crosshair profile (last
replicated value per member), ultimate points and activations, ping and the
players they spectated. Also: callout regions visited (CalloutRegionTrackingComponent
`CurrentRegion` ids), every ForceModuleManagerComponent apply/remove RPC with
its module and source resolved through net_guids, and the server frame-time
distribution from BombGameState (and Swiftplay's game state)
`MulticastUpdateServerPerformanceInfo`.

Missing values are null. A typed value must occupy its expected column alone
and agree with any independently decodable raw window. Missing or malformed
raw evidence leaves a valid typed value usable. Untyped frame times use a
32-bit little-endian float and untyped flags such as `bUseCustomColor` use a
single bit. The report counts these fallbacks and unreadable values.
"""

from __future__ import annotations

import math
import re
import statistics
import struct
from collections import Counter, defaultdict
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, path_exists, run_json_cli, strict_json_loads
from player_identity import PLAYER_STATE_GROUPS, load_player_bodies
from wire_bits import (VALUE_COLUMNS, InputError, WireError, check_typed_column, exact_ref, iter_selected,
                       load_net_guids, read_parquet, same_number, text_mask, valid_window, vector_double)

SCHEMA_VERSION = 1
PLAYER_STATE = PLAYER_STATE_GROUPS[0]  # Swiftplay replays name their player state otherwise
CALLOUT_SUFFIX = "CalloutRegionTrackingComponent"
FORCE_SUFFIX = "ForceModuleManagerComponent_ClassNetCache"
GAME_STATE_SUFFIXES = (
    "BombGameState.BombGameState_C_ClassNetCache",
    "Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C_ClassNetCache",
)
FRAME_TIME = "MulticastUpdateServerPerformanceInfo.ServerFrameTimeMs"
FIELD_SUFFIX = r"_\d+_[0-9A-F]{32}$"
_FIELD_SUFFIX = re.compile(FIELD_SUFFIX)
APPLY = "NetMulticastApplyForceModule."
REMOVE = "NetMulticastRemoveForceModule."
CROSSHAIR_FLOATS = (
    "CenterDotOpacity", "CenterDotSize", "FiringErrorScale", "LineLength", "LineLengthVertical",
    "LineOffset", "LineThickness", "MovementErrorScale", "Opacity", "OutlineOpacity",
    "OutlineThickness")
CROSSHAIR_FLAGS = (
    "bAllowVertScaling", "bDisplayCenterDot", "bFadeCrosshairWithFiringError",
    "bFixMinErrorAcrossWeapons", "bHasOutline", "bShowLines", "bShowMinError",
    "bShowMovementError", "bShowShootingError", "bShowSpectatedPlayerCrosshair",
    "bUseAdvancedOptions", "bUseCustomCenterDotColor", "bUseCustomColor",
    "bUseCustomCrosshairOnAllPrimary", "bUsePrimaryCrosshairForADS")
STATE_FIELDS = (*CROSSHAIR_FLOATS, *CROSSHAIR_FLAGS, "CompetitiveTier", "NumUltimatePoints",
                "TotalAcquiredUltimatePoints", "bUltimateActive", "Ping", "SpectatedPlayer")
_TYPED_COLUMNS = {
    **dict.fromkeys((*CROSSHAIR_FLAGS, "bUltimateActive"), "value_bool"),
    **dict.fromkeys((*CROSSHAIR_FLOATS, FRAME_TIME, "Duration", "NetTimestamp"), "value_f64"),
    "SourceLocation": "value_str",
}
_FORCE_MEMBERS = {"Character", "Module", "ModuleType", "Source", "SourceLocation",
                  "Duration", "HandleNumber", "NetTimestamp"}
_COLUMNS = ["time_ms", "packet_id", "actor_net_guid", "group_path", "field_name", "bit_count",
            "raw_bits", *VALUE_COLUMNS]
COUNT_KEYS = (
    "game_specific_data entries", "game_specific_data entries that did not parse",
    "loadouts", "loadouts without a subject", "loadouts of players not in the manifest",
    "manifest players without a loadout",
    "player state rows", "player state rows of players not in the manifest",
    "untyped one-bit rows read from the bit", "rows with no usable value",
    "callout rows", "callout rows of actors that are not a player body", "force module applies",
    "force module applies sharing a packet", "force module applies with an unnamed module",
    "force module applies with an unnamed source", "force module removes", "frame times typed", "frame times read from 32 raw bits",
    "frame times unreadable", "frame times not finite",
)


def _section(parent, key, kind=dict):
    """Missing or null sections are optional. A different shape is malformed."""
    if not isinstance(parent, dict):
        raise ValueError("expected a loadout object")
    value = parent.get(key)
    if value is None:
        return kind()
    if not isinstance(value, kind):
        raise ValueError(f"unexpected shape for {key}")
    return value


def _loadout(entry: dict) -> dict:
    loadout = _section(entry, "loadout")
    expressions = _section(_section(loadout, "expressions"), "aESSelections", list)
    if not all(isinstance(expression, dict) for expression in expressions):
        raise ValueError("expected expression objects")
    items = []
    for key, item in sorted(_section(loadout, "items").items()):
        sockets = []
        for socket_key, socket in sorted(_section(item, "sockets").items()):
            slot = _section(socket, "item")
            sockets.append({"socket_id": socket_key, "item_id": slot.get("iD"),
                            "item_type_id": slot.get("typeId")})
        items.append({"id": item.get("iD", key), "type_id": item.get("typeId"), "sockets": sockets})
    return {"subject": entry.get("subject"), "character_id": entry.get("characterId"),
            "spray_selections": _section(_section(loadout, "sprays"), "spraySelections", list),
            "expressions": [{"asset_id": e.get("assetId"), "type_id": e.get("typeId")}
                            for e in expressions],
            "items": items, "dynamic_options": loadout.get("dynamicOptions")}


def read_loadouts(manifest: dict, counts: Counter) -> dict:
    """Apply loadouts only after the entire game_specific_data entry has parsed."""
    loadouts = {}
    for raw in manifest.get("game_specific_data") or ():
        counts["game_specific_data entries"] += 1
        try:
            entry = strict_json_loads(raw) if isinstance(raw, str) else raw
            players = _section(entry, "playerLoadouts", list)
            parsed = []
            for player in players:
                subject = player.get("subject") if isinstance(player, dict) else None
                if isinstance(subject, str) and subject:
                    parsed.append((subject, _loadout(player)))
        except (ValueError, RecursionError):
            counts["game_specific_data entries that did not parse"] += 1
            continue
        counts["loadouts"] += len(players)
        counts["loadouts without a subject"] += len(players) - len(parsed)
        loadouts.update(parsed)
    return loadouts


def _raw_value(field, column, raw, bits):
    """Return independent evidence only when the complete window decodes."""
    if not valid_window(raw, bits):
        return None
    if column == "value_bool":
        return bool(raw[0] & 1) if bits == 1 else None
    if column == "value_f64":
        return struct.unpack("<f", raw)[0] if bits == 32 else None
    if field == "Ping":
        return int.from_bytes(raw, "little") if bits == 16 else None
    if field == "ModuleType":
        return raw[0] & ((1 << bits) - 1) if 1 <= bits <= 8 else None
    if field in ("Character", "Module", "Source", "SpectatedPlayer", "CurrentRegion"):
        try:
            return exact_ref(raw, bits)
        except InputError:
            return None
    if bits == 32:
        return int.from_bytes(raw, "little", signed=field != "HandleNumber")
    return None


def _checked_value(row, field, column):
    """Check typed data against complete raw windows, allowing legacy omissions."""
    check_typed_column(row, column, "profile_overlay")
    value = row[column]
    raw, bits = row.get("raw_bits"), row.get("bit_count")
    if field == "SourceLocation":
        if value is None:
            return None
        xyz, _ = vector_double(value, raw if valid_window(raw, bits, 192) else None, bits)
        return xyz
    if value is None:
        if field == FRAME_TIME or column == "value_bool":
            return _raw_value(field, column, raw, bits)
        return None
    if column == "value_f64" and not math.isfinite(value):
        return value  # Preserve the separate count for non-finite frame times.
    decoded = _raw_value(field, column, raw, bits)
    if decoded is not None and not same_number(value, decoded):
        raise WireError("profile_overlay")
    return value


def _value(row, field, counts, *, optional=False):
    column = _TYPED_COLUMNS.get(field, "value_i64")
    try:
        value = _checked_value(row, field, column)
    except WireError:
        value = None
    else:
        if value is None and optional and field != "SourceLocation":
            return None  # Unpopulated scalar members of a force apply are optional.
    if field == FRAME_TIME:
        if value is None:
            counts["frame times unreadable"] += 1
            return None
        counts["frame times typed" if row[column] is not None else "frame times read from 32 raw bits"] += 1
        if not math.isfinite(value):
            counts["frame times not finite"] += 1
            return None
    elif value is None or (column == "value_f64" and not math.isfinite(value)):
        counts["rows with no usable value"] += 1
        return None
    elif row[column] is None:
        counts["untyped one-bit rows read from the bit"] += 1
    return value


def _distribution(values):
    """count/min/median/p99/max with p99 the nearest rank, or None for an empty list."""
    if not values:
        return None
    ordered = sorted(values)
    return {"count": len(ordered), "min": ordered[0], "median": statistics.median(ordered),
            "p99": ordered[max(math.ceil(0.99 * len(ordered)) - 1, 0)], "max": ordered[-1]}


def _resolver(export: Path):
    names = {}
    path = export / "net_guids.parquet"
    if path_exists(path):
        names = {guid: name for guid, name in load_net_guids(export, "path").items() if name}
    classes = {}
    path = export / "actors.parquet"
    if path_exists(path):
        table = read_parquet(path, columns=["actor_net_guid", "class_path"])
        seen = defaultdict(set)
        for guid, class_path in zip(table.column("actor_net_guid").to_pylist(),
                                    table.column("class_path").to_pylist()):
            if class_path:
                seen[guid].add(class_path)
        classes = {guid: next(iter(paths)) for guid, paths in seen.items() if len(paths) == 1}

    def name(guid):
        if not guid:
            return None
        path = names.get(guid) or classes.get(guid)
        return path.rsplit("/", 1)[-1].rsplit(".", 1)[-1] if path else None

    return name


def _field_names(column):
    """Strip property GUID suffixes once per name, including in plain exports."""
    if isinstance(column, pa.ChunkedArray):
        return pa.chunked_array([_field_names(chunk) for chunk in column.chunks], type=pa.string())
    if not pa.types.is_dictionary(column.type) or not pa.types.is_string(column.type.value_type):
        column = pc.dictionary_encode(pc.cast(column, pa.string()))
    names = pc.replace_substring_regex(column.dictionary, FIELD_SUFFIX, "")
    return names.take(column.indices)


def _mask(batch):
    state_group = text_mask(batch, "group_path", pc.is_in, pa.array(PLAYER_STATE_GROUPS))
    field = _field_names(batch.column("field_name"))
    state = pc.and_(state_group, pc.is_in(field, pa.array(STATE_FIELDS)))
    callout = pc.and_(text_mask(batch, "group_path", pc.ends_with, CALLOUT_SUFFIX),
                      pc.equal(field, "CurrentRegion"))
    force = pc.and_(text_mask(batch, "group_path", pc.ends_with, FORCE_SUFFIX),
                    pc.starts_with(field, "NetMulticast"))
    game_state = text_mask(batch, "group_path", lambda g: pc.or_(
        *[pc.ends_with(g, suffix) for suffix in GAME_STATE_SUFFIXES]))
    server = pc.and_(game_state, pc.equal(field, FRAME_TIME))
    return pc.or_(pc.or_(state, callout), pc.or_(force, server))


def build(export: Path) -> dict:
    manifest = load_manifest(export)
    counts = Counter(dict.fromkeys(COUNT_KEYS, 0))
    loadouts = read_loadouts(manifest, counts)
    players = {p["actor_net_guid"]: p["subject"] for p in manifest.get("players", ())
               if p.get("actor_net_guid") is not None and p.get("subject")}
    bodies = load_player_bodies(export, manifest).subjects
    name_of = _resolver(export)

    state = defaultdict(lambda: defaultdict(list))  # player state -> field -> [value, ...]
    regions = defaultdict(list)
    applies, removes, frames = defaultdict(list), Counter(), []
    for _, row in iter_selected(export / "fields.parquet", _COLUMNS, _mask):
        if len(row) < len(_COLUMNS):
            row = dict.fromkeys(VALUE_COLUMNS) | row  # Legacy exports may omit typed columns.
        group, field = row["group_path"], row["field_name"]
        field = _FIELD_SUFFIX.sub("", field)
        if group in PLAYER_STATE_GROUPS:
            counts["player state rows"] += 1
            if row["actor_net_guid"] not in players:
                counts["player state rows of players not in the manifest"] += 1
                continue
            state[row["actor_net_guid"]][field].append(_value(row, field, counts))
        elif group.endswith(CALLOUT_SUFFIX):
            counts["callout rows"] += 1
            subject = bodies.get(row["actor_net_guid"])
            if subject is None:
                counts["callout rows of actors that are not a player body"] += 1
            elif (region := _value(row, field, counts)) is not None:
                regions[subject].append(region)
        elif group.endswith(FORCE_SUFFIX):
            key = (row["actor_net_guid"], row["packet_id"], row["time_ms"])
            if field.startswith(APPLY):
                member_name = field[len(APPLY):]
                packet_applies = applies[key]
                if not packet_applies or member_name in packet_applies[-1]:
                    if packet_applies:
                        counts["force module applies sharing a packet"] += 1
                    packet_applies.append({})
                # Repetition of even an unused member starts a new invocation.
                packet_applies[-1][member_name] = (_value(row, member_name, counts, optional=True)
                                                   if member_name in _FORCE_MEMBERS else None)
            elif field == REMOVE + "ModuleType":
                counts["force module removes"] += 1
                if (kind := _value(row, "ModuleType", counts)) is not None:
                    removes[kind] += 1
        else:
            value = _value(row, FRAME_TIME, counts)
            if value is not None:
                frames.append(value)

    force_modules = []
    for (_, _, time_ms), packet_applies in sorted(applies.items(), key=lambda kv: (kv[0][2], kv[0][1], kv[0][0])):
        for members in packet_applies:
            counts["force module applies"] += 1
            character = members.get("Character")
            module = name_of(members.get("Module"))
            source_guid = members.get("Source")
            source = name_of(source_guid)
            counts["force module applies with an unnamed module"] += int(module is None)
            counts["force module applies with an unnamed source"] += int(source_guid is not None and source is None)
            x, y, z = members.get("SourceLocation") or (None,) * 3
            force_modules.append({
                "time_ms": time_ms, "character_net_guid": character, "subject": bodies.get(character),
                "module": module, "module_type": members.get("ModuleType"), "source": source,
                "source_net_guid": source_guid, "duration": members.get("Duration"),
                "handle_number": members.get("HandleNumber"), "net_timestamp": members.get("NetTimestamp"),
                "source_x": x, "source_y": y, "source_z": z})

    profiles = []
    for guid, subject in sorted(players.items(), key=lambda kv: kv[1]):
        fields = state.get(guid, {})

        def last(name):
            values = [v for v in fields.get(name, ()) if v is not None]
            return values[-1] if values else None

        ping = [v for v in fields.get("Ping", ()) if v is not None]
        spectated = [v for v in fields.get("SpectatedPlayer", ()) if v is not None]
        targets = [t for t in spectated if t]
        switches = sum(1 for a, b in zip([None, *targets], targets) if a != b)
        active = fields.get("bUltimateActive", ())
        visits = regions.get(subject, [])
        loadout = loadouts.get(subject)
        profiles.append({
            "subject": subject, "player_state_net_guid": guid,
            "loadout": loadout,
            "competitive_tier": last("CompetitiveTier"),
            "competitive_tiers_seen": sorted({v for v in fields.get("CompetitiveTier", ()) if v is not None}),
            "crosshair": {name: last(name) for name in (*CROSSHAIR_FLOATS, *CROSSHAIR_FLAGS)},
            "ultimate": {"points_peak": max((v for v in fields.get("NumUltimatePoints", ()) if v is not None),
                                            default=None),
                         "points_last": last("NumUltimatePoints"),
                         "total_acquired_last": last("TotalAcquiredUltimatePoints"),
                         "activations": sum(1 for a, b in zip([False, *active], active)
                                            if b is True and a is not True)},
            "ping_ms": _distribution(ping),
            "spectating": {"switches": switches,
                           "subjects": dict(sorted(Counter(players.get(t, "unknown") for t in targets).items()))},
            "callout_regions": {"transitions": sum(1 for a, b in zip([None, *visits], visits) if a != b),
                                "distinct": len(set(visits)),
                                "visits": dict(sorted(Counter(visits).items()))},
        })
        counts["manifest players without a loadout"] += loadout is None
    counts["loadouts of players not in the manifest"] = sum(s not in set(players.values()) for s in loadouts)

    modules = Counter(f["module"] for f in force_modules)
    summary = {
        "players": len(profiles), "loadouts_joined": sum(p["loadout"] is not None for p in profiles),
        "competitive_tiers": dict(sorted(Counter(p["competitive_tier"] for p in profiles).items(),
                                         key=lambda kv: (kv[0] is None, kv[0]))),
        "crosshair_profiles": sum(any(v is not None for v in p["crosshair"].values()) for p in profiles),
        "force_modules_by_module": dict(sorted(modules.items(), key=lambda kv: (-kv[1], str(kv[0])))),
        "force_module_removes_by_type": dict(sorted(removes.items(), key=lambda kv: str(kv[0]))),
        "server_frame_time_ms": _distribution(frames),
    }
    return {"schema_version": SCHEMA_VERSION, "build": manifest.get("replay_build"),
            "players": profiles, "force_modules": force_modules, "summary": summary,
            "counts": {k: counts[k] for k in COUNT_KEYS}}


def summarize(document: dict, out: Path):
    s = document["summary"]
    yield (f"{s['players']} player(s): {s['loadouts_joined']} loadout(s), {s['crosshair_profiles']} "
           f"crosshair profile(s), {len(document['force_modules'])} force module apply(ies)")
    for key, value in document["counts"].items():
        yield f"  {key}: {value}"
    yield f"  competitive tiers: {s['competitive_tiers']}"
    yield f"  server frame time ms: {s['server_frame_time_ms']}"
    yield f"wrote {out}"


def main(argv=None) -> int:
    return run_json_cli(__doc__, build, summarize, argv, sources=[Path(__file__)],
                        allow_nan=False)


if __name__ == "__main__":
    raise SystemExit(main())
