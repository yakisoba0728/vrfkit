#!/usr/bin/env python3
"""Derive player_profiles.json from an export: who each player is and how the match felt.

Per player (manifest `players`, so a player with nothing replicated still
appears with nulls): the cosmetic loadout from the manifest's
`game_specific_data.playerLoadouts` (opaque asset ids; no names are invented),
and from BombPlayerState the competitive tier, the crosshair profile (last
replicated value per member), ultimate points and activations, ping and the
players they spectated. Also: callout regions visited (CalloutRegionTrackingComponent
`CurrentRegion` references; the null one is no region, counted and not a visit), every
ForceModuleManagerComponent apply/remove RPC with its module and source resolved
through net_guids (the end-of-life cleanup lists are only counted), and the server frame-time
distribution from BombGameState (and Swiftplay's game state)
`MulticastUpdateServerPerformanceInfo`.

Missing values are null. An ultimate activation is a True that follows a False,
ignoring writes that could not be read. A typed value must occupy its expected column alone
and agree with any independently decodable raw window. Missing or malformed
raw evidence leaves a valid typed value usable. Untyped frame times use a
32-bit little-endian float and untyped flags such as `bUseCustomColor` use a
single bit. Force apply members with no typed value require a complete raw
window. Only an absent row is an omitted member. The report counts all
fallbacks and unreadable writes. A failed last write clears the current
measurement but leaves earlier readings in historical summaries.
"""

from __future__ import annotations

import math
import statistics
import struct
from collections import Counter, defaultdict
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, path_exists, run_json_cli, strict_json_loads
from domain_report import closed_counts
from export_scan import is_u32
from levitation_force import CNC as FORCE_GROUP
from player_identity import PLAYER_STATE_GROUPS, load_player_bodies, manifest_subjects, pending_bodies
from team_state import GAME
from wire_bits import (PROPERTY_SUFFIX, VALUE_COLUMNS, InputError, WireError, actor_class_names,
                       check_typed_column, exact_ref, iter_selected, load_net_guids,
                       require_selected_keys, require_text_columns, same_number, text_mask,
                       valid_window, vector_double)

SCHEMA_VERSION = 1
PLAYER_STATE = PLAYER_STATE_GROUPS[0]  # Swiftplay replays name their player state otherwise
CALLOUT_GROUP = "/Script/ShooterGame.CalloutRegionTrackingComponent"
GAME_GROUPS = pa.array([path + "_ClassNetCache" for path in GAME])
FRAME_TIME = "MulticastUpdateServerPerformanceInfo.ServerFrameTimeMs"
APPLY = "NetMulticastApplyForceModule."
REMOVE = "NetMulticastRemoveForceModule."
CLEANUP = "NetMulticastEnforceEndOfLifeCleanup.ModulesCleanedUpByServer"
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
_COLUMNS = ["time_ms", "packet_id", "actor_net_guid", "object_net_guid", "channel_index",
            "group_path", "field_name", "bit_count", "raw_bits", *VALUE_COLUMNS]
_REFERENCE_FIELDS = {"Character", "Module", "Source", "SpectatedPlayer", "CurrentRegion"}
_INTEGER_LIMITS = {"Ping": (0, 1 << 16), "ModuleType": (0, 1 << 8),
                   **dict.fromkeys(_REFERENCE_FIELDS | {"HandleNumber"}, (0, 1 << 32))}
COUNT_KEYS = (
    "game_specific_data entries", "game_specific_data entries that did not parse",
    "loadouts", "loadouts without a subject", "loadouts of players not in the manifest",
    "manifest players without a loadout",
    "player state rows", "player state rows of players not in the manifest",
    "untyped one-bit rows read from the bit", "rows with no usable value",
    "callout rows", "callout rows of actors that are not a player body", "callout rows naming no region",
    "force module applies", "force apply members without typed values",
    "force apply members read from raw bits",
    "force module applies sharing a packet", "force module applies with an unnamed module",
    "force module applies with an unnamed source", "force module removes",
    "force module end-of-life cleanup rows", "frame times typed", "frame times read from 32 raw bits",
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
    for raw in _section(manifest, "game_specific_data", list):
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
    if field in _REFERENCE_FIELDS:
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


def _in_range(field, value):
    low, high = _INTEGER_LIMITS.get(field, (-(1 << 31), 1 << 31))
    return low <= value < high


def _value(row, field, counts, *, force_apply=False):
    column = _TYPED_COLUMNS.get(field, "value_i64")
    untyped = force_apply and all(row[key] is None for key in VALUE_COLUMNS)
    if untyped:
        counts["force apply members without typed values"] += 1
    try:
        value = _checked_value(row, field, column)
        if untyped and field != "SourceLocation":
            value = _raw_value(field, column, row.get("raw_bits"), row.get("bit_count"))
    except WireError:
        value = None
    if field == FRAME_TIME:
        if value is None:
            counts["frame times unreadable"] += 1
            return None
        counts["frame times typed" if row[column] is not None else "frame times read from 32 raw bits"] += 1
        if not math.isfinite(value):
            counts["frame times not finite"] += 1
            return None
    elif (value is None or (column == "value_f64" and not math.isfinite(value))
          or (column == "value_i64" and not _in_range(field, value))):
        counts["rows with no usable value"] += 1
        return None
    elif untyped:
        counts["force apply members read from raw bits"] += 1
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
    classes = actor_class_names(export)[0] if path_exists(export / "actors.parquet") else {}

    def name(guid):
        if not guid:
            return None
        path = names.get(guid) or classes.get(guid)
        return path.rsplit("/", 1)[-1].rsplit(".", 1)[-1] if path else None

    return name


def _mask(batch):
    require_text_columns(batch.schema, "group_path", "field_name")

    def route(groups, predicate, *args):
        group = text_mask(batch, "group_path", pc.is_in, groups)
        names = text_mask(batch, "field_name", lambda n: predicate(
            pc.replace_substring_regex(n, PROPERTY_SUFFIX.pattern, ""), *args))
        return pc.and_(group, names)

    state = route(pa.array(PLAYER_STATE_GROUPS), pc.is_in, pa.array(STATE_FIELDS))
    callout = route(pa.array([CALLOUT_GROUP]), pc.equal, "CurrentRegion")
    force = pc.and_(text_mask(batch, "group_path", pc.equal, FORCE_GROUP),
                    text_mask(batch, "field_name", pc.starts_with, "NetMulticast"))
    server = route(GAME_GROUPS, pc.equal, FRAME_TIME)
    return pc.or_(pc.or_(state, callout), pc.or_(force, server))


class _Scan:
    """What the selected fields.parquet rows say."""

    def __init__(self):
        self.state = defaultdict(lambda: defaultdict(list))  # player state -> field -> [value, ...]
        self.regions = defaultdict(list)  # subject -> [region id, ...]
        self.callouts = []  # (actor, optional region) in wire order
        self.applies, self.removes, self.frames = defaultdict(list), Counter(), []
        self.next_member = None


def _add_force(scan: _Scan, ordinal: int, row: dict, field: str, counts: Counter) -> None:
    if field.startswith(APPLY):
        member_name = field[len(APPLY):]
        key = row["actor_net_guid"], row["packet_id"], row["time_ms"]
        component = key, row["object_net_guid"], row.get("channel_index")
        packet_applies = scan.applies[key]
        if scan.next_member != (ordinal, component) or member_name in packet_applies[-1]:
            if packet_applies:
                counts["force module applies sharing a packet"] += 1
            packet_applies.append({})
        scan.next_member = ordinal + 1, component
        # Repetition of even an unused member starts a new invocation.
        packet_applies[-1][member_name] = (_value(row, member_name, counts, force_apply=True)
                                           if member_name in _FORCE_MEMBERS else None)
    elif field == REMOVE + "ModuleType":
        counts["force module removes"] += 1
        if (kind := _value(row, "ModuleType", counts)) is not None:
            scan.removes[kind] += 1
    elif field == CLEANUP:
        counts["force module end-of-life cleanup rows"] += 1


def _regions(scan: _Scan, bodies: dict, counts: Counter) -> None:
    """Resolve in file order after the complete SpawnedCharacter history."""
    counts["callout rows"] = len(scan.callouts)
    for actor, region in scan.callouts:
        subject = bodies.get(actor)
        if subject is None:
            counts["callout rows of actors that are not a player body"] += 1
        elif region is None:
            counts["rows with no usable value"] += 1
        elif region:
            scan.regions[subject].append(region)
        else:
            counts["callout rows naming no region"] += 1
    scan.callouts.clear()


def _scan(export: Path, players: dict, pending, counts: Counter) -> _Scan:
    def selected(batch):
        mask = _mask(batch)
        optional = ("object_net_guid", "channel_index") if "channel_index" in batch.schema.names else ("object_net_guid",)
        require_selected_keys(batch, mask, _COLUMNS[:3], optional)
        return mask

    scan = _Scan()
    for ordinal, row in iter_selected(export / "fields.parquet", _COLUMNS, selected, collect=(pending,)):
        if len(row) < len(_COLUMNS):
            row = dict.fromkeys(VALUE_COLUMNS) | row  # Legacy exports may omit typed columns.
        group, field = row["group_path"], PROPERTY_SUFFIX.sub("", row["field_name"])
        if group in PLAYER_STATE_GROUPS:
            counts["player state rows"] += 1
            if row["actor_net_guid"] not in players:
                counts["player state rows of players not in the manifest"] += 1
                continue
            scan.state[row["actor_net_guid"]][field].append(_value(row, field, counts))
        elif group == CALLOUT_GROUP:
            try:
                value = _checked_value(row, field, "value_i64")
            except WireError:
                value = None
            scan.callouts.append((row["actor_net_guid"], value if is_u32(value) else None))
        elif group == FORCE_GROUP:
            _add_force(scan, ordinal, row, field, counts)
        elif (value := _value(row, FRAME_TIME, counts)) is not None:
            scan.frames.append(value)
    return scan


def _force_module(time_ms: int, members: dict, name_of, bodies: dict, counts: Counter) -> dict:
    counts["force module applies"] += 1
    character = members.get("Character")
    module = name_of(members.get("Module"))
    source_guid = members.get("Source")
    source = name_of(source_guid)
    counts["force module applies with an unnamed module"] += int(module is None)
    counts["force module applies with an unnamed source"] += int(source_guid is not None and source is None)
    x, y, z = members.get("SourceLocation") or (None,) * 3
    return {"time_ms": time_ms, "character_net_guid": character, "subject": bodies.get(character),
            "module": module, "module_type": members.get("ModuleType"), "source": source,
            "source_net_guid": source_guid, "duration": members.get("Duration"),
            "handle_number": members.get("HandleNumber"), "net_timestamp": members.get("NetTimestamp"),
            "source_x": x, "source_y": y, "source_z": z}


def _force_modules(applies: dict, name_of, bodies: dict, counts: Counter) -> list:
    """One row per apply invocation, by time and packet."""
    ordered = sorted(applies.items(), key=lambda kv: (kv[0][2], kv[0][1], kv[0][0]))
    return [_force_module(time_ms, members, name_of, bodies, counts)
            for (_, _, time_ms), packet_applies in ordered for members in packet_applies]


def _sent(fields: dict, name: str) -> list:
    """The readable values a player state member was written, in order."""
    return [v for v in fields.get(name, ()) if v is not None]


def _spectating(fields: dict, players: dict) -> dict:
    targets = [t for t in _sent(fields, "SpectatedPlayer") if t]
    return {"switches": sum(1 for a, b in zip([None, *targets], targets) if a != b),
            "subjects": dict(sorted(Counter(players.get(t, "unknown") for t in targets).items()))}


def _last(fields: dict, name: str):
    values = fields.get(name)
    return values[-1] if values else None


def _ultimate(fields: dict) -> dict:
    points = _sent(fields, "NumUltimatePoints")
    active = _sent(fields, "bUltimateActive")
    return {"points_peak": max(points, default=None), "points_last": _last(fields, "NumUltimatePoints"),
            "total_acquired_last": _last(fields, "TotalAcquiredUltimatePoints"),
            "activations": sum(1 for a, b in zip([False, *active], active) if b is True and a is not True)}


def _profile(fields: dict, visits: list, players: dict) -> dict:
    """The player-state, spectating and callout members of one profile."""
    return {"competitive_tier": _last(fields, "CompetitiveTier"),
            "competitive_tiers_seen": sorted(set(_sent(fields, "CompetitiveTier"))),
            "crosshair": {name: _last(fields, name) for name in (*CROSSHAIR_FLOATS, *CROSSHAIR_FLAGS)},
            "ultimate": _ultimate(fields),
            "ping_ms": _distribution(_sent(fields, "Ping")),
            "spectating": _spectating(fields, players),
            "callout_regions": {"transitions": sum(1 for a, b in zip([None, *visits], visits) if a != b),
                                "distinct": len(set(visits)),
                                "visits": dict(sorted(Counter(visits).items()))}}


def _summary(profiles: list, force_modules: list, scan: _Scan) -> dict:
    modules = Counter(f["module"] for f in force_modules)
    return {
        "players": len(profiles), "loadouts_joined": sum(p["loadout"] is not None for p in profiles),
        "competitive_tiers": dict(sorted(Counter(p["competitive_tier"] for p in profiles).items(),
                                         key=lambda kv: (kv[0] is None, kv[0]))),
        "crosshair_profiles": sum(any(v is not None for v in p["crosshair"].values()) for p in profiles),
        "force_modules_by_module": dict(sorted(modules.items(), key=lambda kv: (-kv[1], str(kv[0])))),
        "force_module_removes_by_type": dict(sorted(scan.removes.items(), key=lambda kv: str(kv[0]))),
        "server_frame_time_ms": _distribution(scan.frames),
    }


def build(export: Path) -> dict:
    manifest = load_manifest(export)
    counts = Counter(dict.fromkeys(COUNT_KEYS, 0))
    loadouts = read_loadouts(manifest, counts)
    players = {state: subject for state, subject in manifest_subjects(manifest).items() if subject}
    pending = pending_bodies()
    name_of = _resolver(export)
    scan = _scan(export, players, pending, counts)
    bodies = load_player_bodies(export, manifest, pending=pending).subjects
    _regions(scan, bodies, counts)
    force_modules = _force_modules(scan.applies, name_of, bodies, counts)
    profiles = []
    for guid, subject in sorted(players.items(), key=lambda kv: kv[1]):
        loadout = loadouts.get(subject)
        profiles.append({"subject": subject, "player_state_net_guid": guid, "loadout": loadout,
                         **_profile(scan.state.get(guid, {}), scan.regions.get(subject, []), players)})
        counts["manifest players without a loadout"] += loadout is None
    counts["loadouts of players not in the manifest"] = len(loadouts.keys() - players.values())
    return {"schema_version": SCHEMA_VERSION, "build": manifest.get("replay_build"),
            "players": profiles, "force_modules": force_modules,
            "summary": _summary(profiles, force_modules, scan), "counts": closed_counts(counts, COUNT_KEYS)}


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
