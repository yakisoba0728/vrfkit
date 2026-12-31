"""Observed effect openings and their independently measured movement samples."""
from __future__ import annotations

import math
import re
import struct
from collections import Counter, defaultdict
from functools import lru_cache
from typing import NamedTuple

from ..parquet import Export, match_labels
from ..parquet._io import loads
from ..parquet.ability_classes import ABILITY_CLASSES, AbilityClass, ability_segment
from ..parquet.movement_evidence import boundaries
from ..wire import InputError, check_typed_column, finite_measurements, finite_vector_text, require_u32_keys
from ._model import Table

LAYOUT = ("actor_net_guid:l class_path:s effect_type:s actor_kind:s agent:s spawn_x:f spawn_y:f spawn_z:f "
          "open_ms:l close_ms:l duration_ms:l ability_slot:s actor_category:s ability_name:s")
TRACK_LAYOUT = "time_ms:l packet_id:l actor_net_guid:l class_name:s source:s x:d y:d z:d vx:d vy:d vz:d yaw:d"
ULT_ORB = "/Game/GameObjects/CollectibleOrbs/UltPointOrb.UltPointOrb_C"
TRACK_FIELDS = ("ReplicatedMovement", "MulticastAddSmokeScreenPoint.Translation")
TRACK_SOURCES = {name: name.partition(".")[0] for name in TRACK_FIELDS}
# Validate the entire rotation even though only yaw is in the projection.
TRACK_AXES = (
    ("location", (("x", "x"), ("y", "y"), ("z", "z"))),
    ("linear_velocity", (("x", "vx"), ("y", "vy"), ("z", "vz"))),
    ("rotation", (("pitch", None), ("yaw", "yaw"), ("roll", None))),
)
SPAWN = ("spawn_x", "spawn_y", "spawn_z")
KEYWORDS = {
    "smoke": ("smoke", "pandemic_x_circular"),
    "wall": ("wall", "barrier", "toxicscreen"),
    "slow": ("slow", "patch_cable_4_nettoss", "patch_nettoss"),
    "trap": ("trap", "cage", "tripwire"),
    "damage_zone": ("molotov", "fire", "decay", "nanoswarm", "orbitalstrike", "c_explodeypatch", "patch_nox_barbedwire"),
    "orb": ("orb",),
    "recon": ("drone", "scout", "recon", "alarmbot", "sonarbolt", "sonarping", "revealbolt"),
}
CANDIDATES = (set(k for terms in KEYWORDS.values() for k in terms) - {"decay"}) | {"decayexplosion", "decaynade"}


def _tokens(path):
    return path.rsplit("/", 1)[-1].lower().replace("throughwall", "").replace("tripwire_secondwire", "")


def is_effect_class(path: str | None) -> bool:
    if not path:
        return False
    if path == ULT_ORB:
        return True
    if path in ABILITY_CLASSES:
        return ABILITY_CLASSES[path].effect_type is not None
    leaf = _tokens(path)
    return bool(ability_segment(path) and not leaf.startswith(("ability_", "gun_"))
                and any(token in leaf for token in CANDIDATES))


def classify(path):
    if known := ABILITY_CLASSES.get(path):
        return known.effect_type or "other"
    leaf = _tokens(path)
    return next((kind for kind, terms in KEYWORDS.items() if any(token in leaf for token in terms)), "other")


def actor_kind(path):
    head = path.rsplit("/", 1)[-1].split(".")[0].partition("_")[0].lower()
    if head == "gameobject":
        return "game_object"
    return head if head in {"projectile", "zone", "patch", "pawn"} else "other"


class _ClassInfo(NamedTuple):
    effect_type: str | None = None
    kind: str = ""
    agent: str = ""
    label: AbilityClass | None = None
    endpoint: bool = False
    skipped: str | None = None


def _class_info(path):
    if is_effect_class(path):
        character = re.search(r"/Game/Characters/(\w+)/", path)
        return _ClassInfo(classify(path), actor_kind(path), character[1] if character else "",
                          ABILITY_CLASSES.get(path))
    if path:
        leaf = path.rsplit("/", 1)[-1].split(".")[-1]
        if "tripwire_secondwire" in leaf.lower():
            return _ClassInfo(endpoint=True)
        if path not in ABILITY_CLASSES and leaf.startswith(("GameObject_", "Patch_", "Projectile_", "Zone_")):
            return _ClassInfo(skipped=leaf)
    return _ClassInfo()


def _instance(opened, info, closed):
    path, start = opened["class_path"], opened["time_ms"]
    location = tuple(opened[k] for k in SPAWN)
    if any(value is not None for value in location):
        if not finite_measurements(location) or struct.unpack("<3f", struct.pack("<3f", *location)) != location:
            raise InputError("invalid effect spawn")
    label = info.label
    return dict(actor_net_guid=opened["actor_net_guid"], class_path=path, effect_type=info.effect_type,
                actor_kind=info.kind, agent=info.agent,
                ability_slot=label and label.ability_slot, actor_category=label and label.actor_category,
                ability_name=label and label.ability_name, open_ms=start, close_ms=closed,
                duration_ms=None if closed is None else closed - start, **dict(zip(SPAWN, location, strict=True)))


def build(source: Export) -> Table:
    # Cache only class-level data, scoped to this export. Every spawn is validated.
    describe = lru_cache(maxsize=1024)(_class_info)
    active = {}
    dormant, endpoints = set(), set()
    result, counts = [], Counter(went_dormant=0, closes_without_open=0)
    skipped = defaultdict(set)
    for guid, (time, _, _), edge in boundaries(source, *SPAWN):
        event, path = edge["event"], edge["class_path"]
        if event == "dormant":
            if guid in active and guid not in dormant:
                counts["went_dormant"] += 1
                dormant.add(guid)
            continue
        dormant.discard(guid)
        previous = active.pop(guid, None)
        if previous:
            result.append(_instance(*previous, time if event == "close" else None))
        info = describe(path)
        if info.effect_type is not None:
            if event == "open":
                active[guid] = edge, info
            elif not previous:
                counts["closes_without_open"] += 1
        elif info.endpoint:
            endpoints.add(guid)
        elif info.skipped:
            skipped[info.skipped].add(guid)
    result.extend(_instance(row, info, None) for row, info in active.values())
    result.sort(key=lambda r: (r["open_ms"], r["actor_net_guid"]))
    counts["companion_ends"] = len(endpoints)
    counts["keyword_candidates"] = sum(r["actor_category"] is None and r["class_path"] != ULT_ORB for r in result)
    return Table(LAYOUT, result, dict(counts, skipped={key: len(hits) for key, hits in skipped.items()}))


def _coordinates(name, value):
    if name != TRACK_FIELDS[0]:
        point = finite_vector_text(value)
        if point is None:
            raise InputError("no smoke point")
        return tuple(zip("xyz", point, strict=True))
    data = loads(value, preserve_negative_zero=True)
    if type(data) is not dict:
        raise InputError("invalid movement")
    out = []
    for key, axes in TRACK_AXES:
        component = data.get(key)
        if component is not None:
            if not isinstance(component, dict):
                raise InputError("incomplete movement")
            for axis, column in axes:
                value = component.get(axis)
                if type(value) is int:
                    number = float(value)
                    if number != value:
                        raise InputError("movement loses precision")
                elif type(value) is float and math.isfinite(value):
                    number = value
                else:
                    raise InputError("incomplete movement")
                if column is not None:
                    out.append((column, number))
    return tuple(out)


def _measurements(record, decode=_coordinates):
    check_typed_column(record, "value_str", "invalid movement projection")
    value = record.get("value_str")
    if record.get("object_net_guid") is not None or not isinstance(value, str):
        raise InputError("no actor track")
    if len(value) > 512:
        decode = _coordinates
    return decode(record["field_name"], value)


def tracks(source: Export) -> Table:
    @lru_cache(maxsize=1024)
    def group_label(path):
        return path.rpartition(".")[2].removesuffix("_ClassNetCache")

    # A repeated short projection can reuse its immutable coordinate pairs.
    # Actor ownership and typed-column exclusivity are still checked per row.
    decode = lru_cache(maxsize=128)(_coordinates)
    output, missing = [], Counter()
    required = ("time_ms", "packet_id", "actor_net_guid", "group_path", "field_name", "value_str")
    optional = ("value_f64", "value_bool", "value_i64", "object_net_guid")
    selected = source.records("fields", (*required, *optional), required=required, text=("field_name", "group_path"),
                              select=match_labels("field_name", TRACK_FIELDS), batch_size=65536)
    for index, row in selected:
        require_u32_keys(index, row, "fields", *required[:3])
        if not isinstance(row["group_path"], str):
            raise InputError("missing actor track group")
        label = group_label(row["group_path"])
        record = {"x": None, "y": None, "z": None, "vx": None, "vy": None, "vz": None, "yaw": None,
                  "time_ms": row["time_ms"], "packet_id": row["packet_id"], "actor_net_guid": row["actor_net_guid"],
                  "class_name": label, "source": TRACK_SOURCES[row["field_name"]]}
        try:
            record.update(_measurements(row, decode))
        except (ValueError, OverflowError):
            missing[label] += 1
        output.append(record)
    return Table(TRACK_LAYOUT, output, missing)
