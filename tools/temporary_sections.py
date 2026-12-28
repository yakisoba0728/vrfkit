"""Read temporary-death section windows, including the earlier unexpanded arrays."""
from __future__ import annotations

import math
import struct

from armor_wire import ITEMS
import damage_arrays
from force_damage import LATE
from inventory_slots import reference
from wire_bits import WireError

NAMES = ("ChangedComponent", "LifeResult", "DeltaLife", "bAliveAfterChange")
BASE_BUILDS = {"13.01", "13.04", "13.05", "13.11"}
TWO = {"11.11", "13.01", "13.02", "13.04", "13.05", "13.11"}


def _raw(row, slot):
    # Most versions emit only the parent. These are still complete
    # RepLayout windows with their own index, handle and width prefixes.
    for fields in damage_arrays._items(row, slot, NAMES):
        comp, result, delta, flag = fields.values()
        if comp[1] not in (16, 24) or result[1] != 32 or delta[1] != 32 or flag[1] != 1:
            raise WireError("down_section_width")
        yield dict(ChangedComponent=reference(*comp), LifeResult=struct.unpack("<f", result[0])[0],
                   DeltaLife=struct.unpack("<f", delta[0])[0], bAliveAfterChange=flag[0] == b"\1")


def read(row, fn, slot, version, children, *, point):
    if not point and version not in BASE_BUILDS:
        raise WireError("down_array_scope")
    if point and version in LATE:
        values = damage_arrays.life(row, fn, slot, NAMES, children)
    elif children:
        raise WireError("down_unexpected_children")
    else:
        values = list(_raw(row, slot))
    if len(values) != 3 and not (len(values) == 2 and point and version in TWO):
        raise WireError("down_section_count")
    for item in values:
        life, delta = item["LifeResult"], item["DeltaLife"]
        ref = item["ChangedComponent"]
        if (not 128 <= ref < 1 << 21 or ref & 1 or not item["bAliveAfterChange"]
                or not math.isfinite(life) or life < 0 or not math.isfinite(delta) or delta > 0):
            raise WireError("down_section_value")
    if values[-1]["LifeResult"] not in (0., 100.) or values[-1]["DeltaLife"] >= 0:
        raise WireError("down_health")
    return values


def identify(roster, first, target, changes):
    """Resolve by component and outer. Shield and armor can exchange positions."""
    seen, result = set(), []
    for item in changes:
        guid = item["ChangedComponent"]
        name, outer = roster.registry.get(guid, (None, None))
        if name in seen:
            raise WireError("down_duplicate_section")
        seen.add(name)
        record = dict(component_net_guid=guid, path=name, outer_net_guid=outer)
        if name == "AttachedDamageSection":
            armor = roster.actors.at(outer, first)
            if not armor or outer & 1 or armor["class_path"] not in ITEMS:
                raise WireError("down_armor")
            record.update(armor_path=armor["class_path"], armor_open_ordinal=armor["physical_row_ordinal"])
        elif outer != target or name not in ("ShieldDamageSection", "HealthDamageSection"):
            raise WireError("down_target_section")
        result.append(record)
    if result[-1]["path"] != "HealthDamageSection" or "ShieldDamageSection" not in seen:
        raise WireError("down_section_order")
    return result
