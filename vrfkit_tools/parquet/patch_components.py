"""Patch actor lifetimes, measured owner layouts and component prefix witnesses."""
from __future__ import annotations

from dataclasses import dataclass, field
from itertools import pairwise

from ..wire import (InputError, WireError, check_typed_column, is_u32, parse_array,
                    require_vector_double, same_coordinates, valid_window)
from .ability_classes import ABILITY_CLASSES
from .export_scan import RELEASE_PREFIX, release_builds
from .field_projection import check_json
from .ground_cells import COMPONENT
from .inventory_slots import reference
from .movement_evidence import Actors
from .parameters import witness
from .table_delta import check_delta

BOX = "Patch_Pandemic_X_Circular_C"
SLOW = "Patch_Thorne_4_SlowField_Production_C"
DEADEYE = "Patch_Deadeye_E_Slow_Large_C"
EARLY = frozenset("11.06 11.07 11.08 11.09".split())
MIDDLE = frozenset("11.10 11.11 12.00 12.01 12.02 12.03 12.04".split())
RECENT = "13.01 13.02 13.04 13.05 13.10 13.11"
CHINA = RECENT + " china-13.11"
INITIAL = "11.06 11.07 11.08 11.09 11.10 11.11"
MIDS = "12.00 12.01 12.02 12.03 12.04 12.05"
OWNER_BUILDS = {
    BOX: release_builds(f"12.09 {CHINA}"),
    SLOW: release_builds(f"11.06 11.08 11.09 11.10 11.11 {MIDS} 12.06 12.07 12.08 12.09 13.09 {CHINA}"),
    DEADEYE: release_builds(f"11.06 11.07 11.08 11.09 11.10 {MIDS} 12.06 12.07 12.09 13.06 13.08 {CHINA}"),
    "Patch_Cable_4_NetToss_C": release_builds(RECENT),
    "Patch_NetToss_C": release_builds("11.08 12.01 12.09"),
    "Patch_Pandemic_AcidMolotov_NewMolotov_C": release_builds(f"11.09 12.00 12.06 12.09 {CHINA}"),
    "Patch_Nox_BarbedWire_C": release_builds(f"11.07 11.09 12.01 12.04 12.08 {RECENT}"),
    "Patch_Sarge_Q_Molotov_Production_C": release_builds(f"11.06 11.08 11.10 12.03 12.04 12.05 12.07 12.08 13.06 {RECENT}"),
    "Patch_Aggrobot_C_ExplodeyPatch_C": release_builds(
        f"11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.06 12.07 13.08 {CHINA}"),
    "Patch_Phoenix_MolotovFire_C": release_builds(
        f"11.07 11.08 11.09 11.10 11.11 {MIDS} 12.08 12.09 13.06 13.08 {CHINA}"),
}
PATCHES = frozenset(path for path in ABILITY_CLASSES if path.rsplit(".", 1)[-1] in OWNER_BUILDS)
ACTOR_COLUMNS = ("actor_net_guid", "class_path", "event", "time_ms", "packet_id",
                 "channel_index", "spawn_x", "spawn_y", "spawn_z", "spawn_yaw")
ACTIVE = "bIsActive", 2967469237
FINAL = "FinalCount", 2642881703
CHILD = "AttachChildren", 204961225
SHAPE = "VolumeMaxExtentShape", 3308540791
PREFIX = {1: ACTIVE, 2: ("AttachParent", 4168371630), 4: ("AttachChildren", 810359350),
          9: ("RelativeScale3D", 2597833350), 14: ("bShouldBeAttached", 78135473)}


def members(owner, version):
    if owner == SLOW:
        return {2: PREFIX[2], 14: PREFIX[14], **({4: PREFIX[4]} if version in EARLY else {19: SHAPE})}
    if version in EARLY:
        return {**PREFIX, 20: ("Translation", 475238650), 21: ("Scale3D", 2542820640), 22: FINAL}
    result = {**PREFIX, 19: SHAPE, 20 if version in MIDDLE else 21: FINAL}
    if owner == BOX:
        del result[9]
    return result


@dataclass(slots=True)
class Patch:
    opening: dict
    close: dict | None
    wakes: list
    component: int | None = None
    prefix: dict = field(default_factory=dict)

    @property
    def actor(self):
        return self.opening["actor_net_guid"]

    @property
    def path(self):
        return self.opening["class_path"]

    @property
    def owner(self):
        return self.path.rsplit(".", 1)[-1]

    def channel(self, row):
        packet, time = row["packet_id"], row["time_ms"]
        if packet < self.opening["packet_id"] or self.close and packet > self.close["packet_id"]:
            return None
        for event in reversed(self.wakes):
            if event["packet_id"] <= packet and event["time_ms"] <= time:
                return event["channel_index"]
        return self.opening["channel_index"]

    def bind(self, row, build, registry):
        group, obj = row["group_path"], row["object_net_guid"]
        if build not in OWNER_BUILDS[self.owner] or (group == COMPONENT) != (self.owner == BOX):
            raise WireError("component_scope")
        time = row["time_ms"]
        if (row["actor_net_guid"] != self.actor or not is_u32(time) or time < self.opening["time_ms"]
                or self.close and time > self.close["time_ms"]):
            raise WireError("component_actor")
        label = "GroundVolume" if group == COMPONENT else "PatchVolume"
        if (group not in (COMPONENT, "PatchVolume") or not same_coordinates(row, row) or not obj or obj % 2
                or registry.get(obj) != (label, self.actor)):
            raise WireError("patch_prefix_identity")
        if self.component not in (None, obj):
            raise WireError("patch_component_conflict")
        self.component = obj


def read_patches(source):
    histories, observed = {}, set()
    for _, event in source.records("actors", ACTOR_COLUMNS, text=("event", "class_path")):
        actor = event["actor_net_guid"]
        if not is_u32(actor):
            raise WireError("patch_actor_identity")
        if actor not in histories and event["event"] == "open" and event["class_path"] in PATCHES:
            if actor in observed or actor == 0 or actor % 2:
                raise WireError("patch_actor_identity")
            histories[actor] = []
        if actor in histories:
            histories[actor].append(event)
        observed.add(actor)
    patches = {}
    for actor, history in histories.items():
        if (any(row["event"] == "close" for row in history[:-1])
                or any(not is_u32(r[k]) for r in history for k in ("packet_id", "time_ms", "channel_index"))
                or any(a[k] > b[k] for a, b in pairwise(history) for k in ("packet_id", "time_ms"))
                or Actors(history).conflicts):
            raise WireError("patch_actor_identity")
        close = history[-1] if history[-1]["event"] == "close" else None
        patches[actor] = Patch(history[0], close, [e for e in history[1:] if e["event"] == "open"])
    return patches


def _shape(patch, registry, raw, width):
    if width != 16:
        raise WireError("component_shape_width")
    value = reference(raw, width)
    label = "BoxComponent_0" if patch.owner == BOX else "CapsuleComponent_0"
    if value % 2 != 1 or registry.get(value) != (label, patch.component):
        raise WireError("component_shape")
    return value


def _value(patch, row, key, registry, declared):
    raw, width, h = row["raw_bits"], row["bit_count"], row["handle"]
    if key == ACTIVE or h == 14:
        if not valid_window(raw, width, 1) or raw[0] > 1:
            raise WireError("component_active_width" if key == ACTIVE else "component_attach_bit")
        return bool(raw[0]), "value_bool"
    if key == FINAL:
        if not valid_window(raw, width, 32):
            raise WireError("final_count_width")
        value = int.from_bytes(raw, "little", signed=True)
        if value < 0:
            raise WireError("final_count_range")
        return value, "value_i64"
    if h == 2:
        parent = reference(raw, width)
        if (width not in (16, 24) or parent % 2 or parent == patch.component
                or registry.get(parent) != ("SceneRoot", patch.actor)):
            raise WireError("component_parent")
        return parent, "value_i64"
    if key == SHAPE:
        return _shape(patch, registry, raw, width), "value_i64"
    if h == 4:
        if declared.get(5) != CHILD:
            raise WireError("component_child_declaration")
        try:
            array = parse_array(raw, width, {5}, canonical=True)
        except InputError as exc:
            raise WireError("component_child_array") from exc
        if width != 64 or array[:2] != (1, 1) or len(array.leaves) != 1 or array.leaves[0][:2] != (0, 5):
            raise WireError("component_child_count")
        child = array.leaves[0]
        value = _shape(patch, registry, child.payload, child.width)
        if row["group_path"] == COMPONENT:
            check_delta(row, array, lambda _: (CHILD[0], value), "component_overlay")
            return [value], "value_str"
        return [value], None
    return list(require_vector_double(raw, width, "component_vector_width", "component_vector_nonfinite")), None


def prefix(patch, ordinal, row, build, registry, declared):
    if not patch or not same_coordinates(row, row):
        raise WireError("component_actor")
    if patch.channel(row) != row["channel_index"]:
        raise WireError("component_prefix_channel")
    patch.bind(row, build, registry)
    handle = row["handle"]
    key = members(patch.owner, build.removeprefix(RELEASE_PREFIX)).get(handle)
    expected = key if row["group_path"] == COMPONENT else (None, None)
    if key is None or key != declared.get(handle) or expected != (row["field_name"], row["compatible_checksum"]):
        raise WireError("component_declaration")
    value, projection = _value(patch, row, key, registry, declared)
    if row["group_path"] == "PatchVolume" and projection is None:
        check_json(row, value, "component_overlay")
    else:
        check_typed_column(row, projection, "component_overlay", expected=None if projection == "value_str" else value)
    name = key[0]
    if name in patch.prefix:
        raise WireError("component_duplicate_member")
    item = dict(witness(ordinal, row, value), declaration=list(key), status="decoded")
    if handle == 4:
        item["element_declaration"] = list(CHILD)
    patch.prefix[name] = {k: item[k] for k in ("physical_row_ordinal", "time_ms", "packet_id", "value")}
    return item
