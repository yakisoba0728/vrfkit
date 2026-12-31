"""Measure holds only on declared user/target components, including overlap checks."""
from __future__ import annotations

from dataclasses import dataclass
from functools import lru_cache
from types import MappingProxyType

from ..wire import InputError, WireError, exact_ref, is_u32, parse_array, same_coordinates
from .export_scan import RELEASE_PREFIX, SAMPLED_12_10_TO_13_00
from .inventory_slots import BUILDS
from .parameters import ref, scalar, small
from .table_delta import check_delta

USER = "/Script/ShooterGame.InteractableUserComponent"
USABLE = "/Script/ShooterGame.UsableComponent"
AUTH = "AuthUsingCharacters"
CHILD = AUTH + "[0].User"
TIME = "ReplayLastTransformUpdateTimeStamp"
SPAWN, ACTIVE = "SpawnedCharacter", "bUltimateActive"
POINTS = "NumUltimatePoints", "TotalAcquiredUltimatePoints"
START = tuple(range(2, 9))
SPARSE_START = (2, *range(4, 9))
REWRITE, CHANGES = (4, 5, 7), ((4,), (3, 4))
RESET = -float.fromhex("0x1.fffffep+127")
USER_FIELDS = dict(enumerate((
    ("CurrentUsingComponent", 2976205367, "ref"), ("UseFinishType", 985368745, "finish"),
    ("ChangeId", 3631242266, "int"), ("CurrentUsingStartTime", 2319860043, "float"),
    ("Character", 1771532671, "ref"), ("NetTimestamp", 1526373506, "float"),
    ("RespawnNumber", 1804051860, "int")), 2))


def _declared(row, declarations, slot, name, checksum):
    if (not is_u32(row["handle"]) or not is_u32(row["compatible_checksum"])
            or (row["handle"], row["field_name"], row["compatible_checksum"]) != (slot, name, checksum)
            or declarations.get(row["group_path"], {}).get(slot) != (name, checksum)):
        raise WireError("field_identity")


def _value(row, kind):
    if kind == "ref":
        return ref(row)
    if kind == "finish":
        value = small(row, 2)
        if value > 2:
            raise WireError("finish_value")
        return value
    return scalar(row, "f" if kind == "float" else "i")


def _check(rows, registry, build, key):
    if (build not in BUILDS or (build in SAMPLED_12_10_TO_13_00
                                and (key != USER or build != RELEASE_PREFIX + "13.00"))):
        raise WireError("unvalidated_build")
    i, first = rows[0]
    owner, obj = first["actor_net_guid"], first["object_net_guid"]
    component = "Usable" if key == USABLE else "InteractableUser"
    if (not is_u32(owner) or not owner or not is_u32(obj) or not obj or first["group_path"] != key
            or registry.get(obj) != (component, owner)):
        raise WireError("component_identity")
    for expected, (ordinal, row) in enumerate(rows, i):
        if expected != ordinal or not same_coordinates(row, first, same_handle=False):
            raise WireError("packet_coordinates")


def user_values(rows, declared, guids, build):
    _check(rows, guids, build, USER)
    sequence = tuple(row["handle"] for _, row in rows)
    if sequence not in CHANGES and build in SAMPLED_12_10_TO_13_00:
        raise WireError("unvalidated_build")
    if sequence not in (*CHANGES, START, SPARSE_START, REWRITE):
        raise WireError("user_members")
    result = {}
    for _, row in rows:
        handle = row["handle"]
        name, checksum, kind = USER_FIELDS[handle]
        _declared(row, declared, handle, name, checksum)
        result[name] = _value(row, kind)
    if result["ChangeId"] <= 0:
        raise WireError("change_id")
    if sequence in CHANGES:
        return result
    clock, stamp = result["CurrentUsingStartTime"], result["NetTimestamp"]
    if sequence == REWRITE:
        if min(clock, stamp) < 0:
            raise WireError("rewrite_clock")
        return result
    target, finish = result["CurrentUsingComponent"], result.get("UseFinishType")
    if target:
        label, outer = guids.get(target, (None, None))
        actor = rows[0][1]["actor_net_guid"]
        if not outer or outer == actor or label != "Usable":
            raise WireError("target_identity")
        if finish not in (0, None) or result["Character"] != actor or min(clock, stamp, result["RespawnNumber"]) < 0:
            raise WireError("start_values")
    elif (finish not in (1, 2) or result["Character"] or result["RespawnNumber"] != -1 or clock != -1 or stamp != RESET):
        raise WireError("clear_values")
    return result


def target_user(rows, declared, guids, build):
    _check(rows, guids, build, USABLE)
    parent = rows[-1][1]
    _declared(parent, declared, 5, AUTH, 2354322982)
    try:
        delta = parse_array(parent["raw_bits"], parent["bit_count"], {6},
                            canonical=parent.get("value_str") is not None)
    except InputError as exc:
        raise WireError("auth_array") from exc
    check_delta(parent, delta, lambda leaf: ("User", exact_ref(leaf.payload, leaf.width)), "typed_disagreement")
    if delta.capacity == 0 and parent["bit_count"] == 16 and len(rows) == 1:
        return 0
    if delta.capacity != 1 or len(delta.leaves) != 1 or len(rows) != 2:
        raise WireError("auth_shape")
    leaf = delta.leaves[0]
    child = rows[0][1]
    if (declared[USABLE].get(6) != ("User", 467255569) or child["handle"] != 6
            or child["field_name"] != CHILD or child["compatible_checksum"] is not None
            or parent["bit_count"] != leaf.width + 48 or child["bit_count"] != leaf.width
            or child["raw_bits"] != leaf.payload):
        raise WireError("auth_child")
    user = ref(child)
    name, owner = guids.get(user, (None, None))
    if not user or not owner or name != "InteractableUser":
        raise WireError("auth_user")
    return user


def progress(row, declared, guids, build):
    _check([(0, row)], guids, build, USABLE)
    _declared(row, declared, 4, "HighestProgress", 3565224348)
    value = scalar(row, "f")
    if value < 0:
        raise WireError("negative_progress")
    return value


def transform_time(row, declared, actors):
    _declared(row, declared, 26, TIME, 1381193882)
    if row["object_net_guid"] is not None or actors.get(row["actor_net_guid"]) != row["group_path"]:
        raise WireError("clock_actor")
    return scalar(row, "f")


@lru_cache(maxsize=32)
def state_routes(build):
    if build not in BUILDS:
        raise WireError("state_identity")
    branch = build.removeprefix(RELEASE_PREFIX)
    slot = 210 if branch <= "11.10" else 195 if branch <= "12.05" else 198
    return MappingProxyType({SPAWN: (slot, 1413303948), ACTIVE: (slot + 2, 451234599),
                             POINTS[0]: (slot + 3, 3828482062), POINTS[1]: (slot + 4, 256783480)})


def state_value(row, declared, build):
    key = row["field_name"]
    if row["object_net_guid"] is not None or key not in (*POINTS, SPAWN):
        raise WireError("state_identity")
    h, checksum = state_routes(build)[key]
    _declared(row, declared, h, key, checksum)
    return ref(row) if key == SPAWN else scalar(row, "i")


@dataclass(frozen=True, slots=True)
class Update:
    first: int
    last: int
    row: dict
    kind: str
    values: dict

    @classmethod
    def read(cls, run, roster):
        i, row = run[0]
        if not roster.actors.on_channel(row):
            raise WireError("user_owner")
        values = user_values(run, roster.declared, roster.registry, roster.build)
        if "CurrentUsingComponent" in values:
            kind = "start" if values["CurrentUsingComponent"] else "clear"
        else:
            kind = "rewrite" if "NetTimestamp" in values else "change_only"
        return cls(i, run[-1][0], row, kind, values)


@dataclass(slots=True)
class Span:
    start: Update
    binding: Update
    stop: Update | None = None
    status: str = "open_at_end"


def spans(updates):
    """Retain interrupted spans and carry a target only across a verified clock rewrite."""
    result, active = [], {}
    for item in updates:
        row = item.row
        key = row["actor_net_guid"], row["object_net_guid"]
        before = active.pop(key, None)
        advance = None
        if before:
            prior = before.start.row
            if (item.values and row["channel_index"] == prior["channel_index"]
                    and all(row[k] >= prior[k] for k in ("packet_id", "time_ms"))):
                advance = item.values["ChangeId"] - before.start.values["ChangeId"]
            if (item.kind, advance) in {("clear", 1), ("rewrite", 2)}:
                before.stop = item
                before.status = "closed" if advance == 1 else "clock_replaced"
            else:
                before.status = "interrupted"
        if item.kind == "start" or item.kind == "rewrite" and advance == 2:
            binding = before.binding if item.kind == "rewrite" else item
            active[key] = Span(item, binding)
            result.append(active[key])
    return result


def target_confirmation(auth, user, original, start):
    matches = [sample for sample in auth if sample["time_ms"] == original]
    if (len(matches) == 1 and matches[0]["user_net_guid"] == user
            and not any(original < item["time_ms"] <= start for item in auth)):
        return matches[0]
    return None


def progress_summary(series, start, end, offset=None):
    elapsed = [sample for sample in series if start < sample["time_ms"] <= end]
    if any(item["value"] is None for item in elapsed):
        return None
    positive = [sample for sample in elapsed if sample["value"] > 0]
    if positive:
        error = None
        if offset is not None:
            error = max(abs(item["value"] - (offset + (item["time_ms"] - start) / 1000)) for item in positive)
        return dict(positive_samples=len(positive), zero_samples=len(elapsed) - len(positive), first=positive[0],
                    last=positive[-1], peak=max(positive, key=lambda row: row["value"]), max_absolute_error_seconds=error)
    return None
