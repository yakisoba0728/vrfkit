"""Main-stream RepLayout prefixes of measured ground components.

Resolve unnamed rows against the same replay's declared component. Never
substitute a cell's bIsActive for the independently declared component bit.
"""
from __future__ import annotations

import math
import struct

from effect_links import witness
from inventory_slots import BUILDS, reference
from patch_effects import (
    CLASSES, COMPONENT_ACTIVE, FINAL_COUNT, VOLUME, prefix_component, prefix_value,
)
from wire_bits import InputError, WireError, parse_array, valid_window

# Owner classes are checked by full path first. Entries below are the build
# suffixes with prefix writes for that class, including components without cells.
PIT = "Patch_Pandemic_X_Circular_C"
THORNE = "Patch_Thorne_4_SlowField_Production_C"
OWNERS = {
    "Patch_Aggrobot_C_ExplodeyPatch_C": (
        "11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.06 12.07 "
        "13.01 13.02 13.04 13.05 13.08 13.10 13.11 china-13.11"),
    "Patch_Cable_4_NetToss_C": "13.01 13.02 13.04 13.05 13.10 13.11",
    "Patch_Deadeye_E_Slow_Large_C": (
        "11.06 11.07 11.08 11.09 11.10 12.00 12.01 12.02 12.03 12.04 12.05 "
        "12.06 12.07 12.09 13.01 13.02 13.04 13.05 13.06 13.08 13.10 13.11 china-13.11"),
    "Patch_NetToss_C": "11.08 12.01 12.09",
    "Patch_Nox_BarbedWire_C": "11.07 11.09 12.01 12.04 12.08 13.01 13.02 13.04 13.05 13.10 13.11",
    "Patch_Pandemic_AcidMolotov_NewMolotov_C": (
        "11.09 12.00 12.06 12.09 13.01 13.02 13.04 13.05 13.10 china-13.11"),
    "Patch_Phoenix_MolotovFire_C": (
        "11.07 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05 "
        "12.08 12.09 13.01 13.02 13.04 13.05 13.06 13.08 13.10 13.11 china-13.11"),
    PIT: "12.09 13.01 13.02 13.04 13.05 13.10 china-13.11",
    "Patch_Sarge_Q_Molotov_Production_C": (
        "11.06 11.08 11.10 12.03 12.04 12.05 12.07 12.08 13.01 13.02 13.04 13.05 13.06 13.10 13.11"),
    THORNE: (
        "11.06 11.08 11.09 11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05 "
        "12.06 12.07 12.08 12.09 13.01 13.02 13.04 13.05 13.09 13.10 13.11 china-13.11"),
}
EARLY = {"11.06", "11.07", "11.08", "11.09"}
MIDDLE = {"11.10", "11.11", "12.00", "12.01", "12.02", "12.03", "12.04"}
COMMON = {1: COMPONENT_ACTIVE, 2: ("AttachParent", 4168371630), 4: ("AttachChildren", 810359350),
          9: ("RelativeScale3D", 2597833350), 14: ("bShouldBeAttached", 78135473)}
CHILD = ("AttachChildren", 204961225)
LEGACY = {20: ("Translation", 475238650), 21: ("Scale3D", 2542820640)}
SHAPE = ("VolumeMaxExtentShape", 3308540791)


def layout(build, patch, row, guids):
    """Check the channel and component route for both prefixes and deltas."""
    actor, obj = row["actor_net_guid"], row["object_net_guid"]
    version = build.removeprefix("++Ares-Core+release-")
    owner = patch.path.rsplit(".", 1)[-1]
    if (build not in BUILDS or patch.path not in CLASSES or version not in OWNERS[owner].split()
            or (row["group_path"] == VOLUME) != (owner == PIT)):
        raise WireError("component_scope")
    if (not actor or actor != patch.actor or not obj or obj & 1 or obj == actor
            or not patch.live(row["time_ms"])):
        raise WireError("component_actor")
    patch.bind(prefix_component(row, guids))
    return owner, version


def members(owner, version):
    if owner == THORNE:
        return {2: COMMON[2], 14: COMMON[14], **({4: COMMON[4]} if version in EARLY else {19: SHAPE})}
    if version in EARLY:
        return {**COMMON, **LEGACY, 22: FINAL_COUNT}
    table = {**COMMON, 19: SHAPE, (20 if version in MIDDLE else 21): FINAL_COUNT}
    if owner == PIT:
        del table[9]
    return table


def _shape(raw, width, owner, obj, guids):
    if width != 16:
        raise WireError("component_shape_width")
    guid = reference(raw, width)
    name = "BoxComponent_0" if owner == PIT else "CapsuleComponent_0"
    if not guid & 1 or guids.get(guid) != (name, obj):
        raise WireError("component_shape")
    return guid


def _child(raw, width, owner, obj, guids):
    try:
        n, used, leaves = parse_array(raw, width, {5}, canonical=True)
    except InputError as exc:
        raise WireError("component_child_array") from exc
    if width != 64 or n != 1 or used != 1 or len(leaves) != 1 or leaves[0][:2] != (0, 5):
        raise WireError("component_child_count")
    _, _, bits, payload = leaves[0]
    return [_shape(payload, bits, owner, obj, guids)]


def decode(build, patch, row, ordinal, declared, guids):
    owner, version = layout(build, patch, row, guids)
    h = row["handle"]
    identity = members(owner, version).get(h)
    bare = row["group_path"] == "PatchVolume"
    if (identity is None or declared.get(h) != identity
            or (row["field_name"], row["compatible_checksum"]) != ((None, None) if bare else identity)):
        raise WireError("component_declaration")
    raw, width = row["raw_bits"], row["bit_count"]
    obj = row["object_net_guid"]
    typed = None
    if identity in (COMPONENT_ACTIVE, FINAL_COUNT):
        value = prefix_value(row, identity, guids)
        typed = "value_bool" if identity == COMPONENT_ACTIVE else "value_i64"
    elif h == 14:
        if not valid_window(raw, width, 1) or raw[0] > 1:
            raise WireError("component_attach_bit")
        value, typed = bool(raw[0]), "value_bool"
    elif h == 2:
        value = reference(raw, width)
        if (width not in (16, 24) or value & 1 or value == obj
                or guids.get(value) != ("SceneRoot", patch.actor)):
            raise WireError("component_parent")
        typed = "value_i64"
    elif h == 19:
        value = _shape(raw, width, owner, obj, guids)
    elif h == 4:
        if declared.get(5) != CHILD:
            raise WireError("component_child_declaration")
        value = _child(raw, width, owner, obj, guids)
    else:
        if not valid_window(raw, width, 192):
            raise WireError("component_vector_width")
        value = list(struct.unpack("<ddd", raw))
        if not all(math.isfinite(x) for x in value):
            raise WireError("component_vector_nonfinite")
    for column in ("value_i64", "value_f64", "value_bool", "value_str"):
        if row[column] is not None and (column != typed or row[column] != value):
            raise WireError("component_overlay")
    record = witness(row, ordinal, value)
    record["declaration"] = identity
    if h == 4:
        record["element_declaration"] = CHILD
    return record
