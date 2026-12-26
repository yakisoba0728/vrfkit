"""Join named patch references to preceding ground cells and movement samples.

No geometry or timing heuristic can create a source association. A cell
flag, vertical range, or position outside the polygon never suppresses an
observed causer. All coordinates are the raw export's world coordinates.
"""
from __future__ import annotations

from collections import defaultdict
from contextlib import closing
from itertools import pairwise

import pyarrow as pa
import pyarrow.compute as pc

from domain_lifetimes import replay_openings
from effect_links import witness
from export_scan import is_u32
from inventory_slots import reference
from wire_bits import (WireError, check_typed_column, finite_measurements, iter_selected, movement_key, pack_u32_keys,
                       require_u32_keys, same_coordinates, valid_window)

# The measured owners, including those that only send the component prefix.
CLASSES = {
    f"/Game/Characters/{directory}/{name}.{name}_C" for directory, name in (
        ("Deadeye/S0/Ability_4", "Patch_Deadeye_E_Slow_Large"),
        ("Phoenix/S0/Ability_4/Production/NewMolotov", "Patch_Phoenix_MolotovFire"),
        ("Cable/S0/Ability_4", "Patch_Cable_4_NetToss"),
        ("Cable/S0/Ability_4", "Patch_NetToss"),
        ("AggroBot/S0/Ability_4", "Patch_Aggrobot_C_ExplodeyPatch"),
        ("Nox/S0/Ability_4", "Patch_Nox_BarbedWire"),
        ("Sarge/S0/Ability_Molotov", "Patch_Sarge_Q_Molotov_Production"),
        ("Pandemic/S0/Ability_Q", "Patch_Pandemic_AcidMolotov_NewMolotov"),
        ("Pandemic/S0/Ability_X", "Patch_Pandemic_X_Circular"),
        ("Thorne/S0/Ability_4", "Patch_Thorne_4_SlowField_Production"),
    )
}
AGE_MS = 50


def contains(points, x, y):
    """Even-odd XY containment with exact boundary hits included."""
    inside = False
    x0, y0 = points[-1]
    for x1, y1 in points:
        if (min(x0, x1) <= x <= max(x0, x1) and min(y0, y1) <= y <= max(y0, y1)
                and (x - x0) * (y1 - y0) == (y - y0) * (x1 - x0)):
            return True
        if (y0 > y) != (y1 > y) and x < (x1 - x0) * (y - y0) / (y1 - y0) + x0:
            inside = not inside
        x0, y0 = x1, y1
    return inside


def covering(cells, position):
    """None means the test was unavailable. [] means no polygon contained XY."""
    if not cells or position is None:
        return None
    hits = []
    x, y = position["x"], position["y"]
    for item in cells:
        hull = item["hull"]
        if contains(hull["points_xy"], x, y):
            hits.append({
                "physical_row_ordinal": item["physical_row_ordinal"], "entry_index": item["entry_index"],
                "item_index": item["item_index"], "item_id": item["item_id"],
                "cell_active": item["fields"]["bIsActive"], "status": item["fields"]["Status"],
                "status_name": item["status_name"], "floor": hull["floor"], "ceiling": hull["ceiling"],
                "height_above_floor": position["z"] - hull["floor"],
            })
    return hits


def positions(export, queries):
    """Latest preceding movement for each (target, packet, time) query.

    Filter by actor and time bins before materializing rows. The bin mask
    only accelerates the scan. Every result must also meet both exact limits.
    """
    if not queries:
        return []
    bins = set()
    for target, _, time_ms in queries:
        key = (target << 32) + time_ms // AGE_MS
        bins.add(key)
        if time_ms >= AGE_MS:
            bins.add(key - 1)
    wanted = pa.array(sorted(bins), type=pa.uint64())

    def mask(batch):
        actor = movement_key(batch, "character_net_guid")
        age = pc.divide(movement_key(batch, "time_ms"), pa.scalar(AGE_MS, pa.uint32()))
        return pc.is_in(pack_u32_keys(actor, age), value_set=wanted)

    rows = defaultdict(list)
    columns = ["time_ms", "packet_id", "character_net_guid", "pos_x", "pos_y", "pos_z"]
    with closing(iter_selected(export / "movement.parquet", columns, mask)) as samples:
        for i, row in samples:
            require_u32_keys(i, row, "movement", "packet_id")
            rows[row["character_net_guid"], row["time_ms"] // AGE_MS].append((row["packet_id"], i, row))

    def preceding(target, packet, time_ms):
        index = time_ms // AGE_MS
        entry = max((triplet for bucket in (index, index - 1) for triplet in rows[target, bucket]
                     if triplet[0] <= packet and 0 <= time_ms - triplet[2]["time_ms"] <= AGE_MS),
                    default=None)
        if entry is None:
            return None
        p, i, row = entry
        xyz = [row["pos_" + axis] for axis in "xyz"]
        if not finite_measurements(xyz):
            return None
        return {"physical_row_ordinal": i, "packet_id": p, "time_ms": row["time_ms"],
                "age_ms": time_ms - row["time_ms"], **dict(zip("xyz", xyz))}

    return [preceding(*q) for q in queries]


class Patch:
    """One unambiguous patch actor. Cell state advances in field row order."""

    def __init__(self, actor, path, opened, closed, woken=(), *, opening=None, close_packet=None):
        self.opening, self.close_packet = opening, close_packet
        self.actor, self.path = actor, path
        self.opened, self.closed = opened, closed
        self.woken = woken  # wake-up `open` rows, which continue the lifetime (domain_lifetimes)
        self.component = None
        self.key = 0
        self.cells = {}
        self._snapshot = None
        self.valid = True
        self.windows = self.changes = self.replacements = 0
        self.refs = {}
        self.prefix = {}
        self.writes = []
        self.effects = self.damage = 0

    def channel(self, row, opened=None):
        """The channel in force at the write, including the open and close packets."""
        opened = opened or self.opening
        packet = row["packet_id"]
        if (not is_u32(packet) or packet < opened["packet_id"]
                or self.close_packet is not None and packet > self.close_packet):
            return None
        for woke in reversed(self.woken):
            if woke["packet_id"] <= packet and woke["time_ms"] <= row["time_ms"]:
                return woke["channel_index"]
        return opened["channel_index"]

    def live(self, time_ms):
        return is_u32(time_ms) and self.opened <= time_ms and (self.closed is None or time_ms <= self.closed)

    def bind(self, component):
        if not component or self.component not in (None, component):
            raise WireError("patch_component_conflict")
        self.component = component

    def snapshot(self):
        """A subsequent re-send replaces a cell without editing an old view."""
        if not self.valid:
            return None
        if self._snapshot is None:
            self._snapshot = tuple(self.cells.values())
        return self._snapshot

    def volume(self, window, items):
        self.windows += 1
        self._snapshot = None
        try:
            self._apply(window, items)
        except WireError:
            self.valid = False
            self.cells.clear()
            raise

    def _apply(self, window, items):
        row = window["identity"]
        if (not self.valid or window["status"] != "decoded_exact" or not window["entries"]
                or row["actor_net_guid"] != self.actor or not self.live(row["time_ms"])):
            raise WireError("patch_window")
        self.bind(row["object_net_guid"])
        k = 0
        for i, entry in enumerate(window["entries"]):
            key = entry["array_replication_key"]
            if (self.key != entry["base_replication_key"] or key <= self.key
                    or entry["deleted_item_ids"] or not entry["changed_items"]):
                raise WireError("patch_history")
            self.key = key
            seen = set()
            for j in range(entry["changed_items"]):
                if k == len(items):
                    raise WireError("patch_item_count")
                item = items[k]
                k += 1
                if (item["physical_row_ordinal"] != window["physical_row_ordinal"]
                        or item["entry_index"] != i or item["item_index"] != j
                        or item["array_replication_key"] != key or item["item_id"] in seen
                        or item["object_net_guid"] != self.component or item["actor_net_guid"] != self.actor
                        or item["object_outer_net_guid"] != self.actor or item["owner_class_path"] != self.path
                        or item["object_path"] not in ("PatchVolume", "GroundVolume")):
                    raise WireError("patch_cell_identity")
                seen.add(item["item_id"])
                hull = item["hull"]
                status = item["fields"].get("Status")
                if (item["complete"] is not True or type(status) is not int or status not in range(4)
                        or type(item["fields"].get("bIsActive")) is not bool or not hull
                        or len(hull["points_xy"]) < 3
                        or not finite_measurements((hull["floor"], hull["ceiling"]))
                        or not all(finite_measurements(point, size=2) for point in hull["points_xy"])):
                    raise WireError("patch_cell_shape")
                self.changes += 1
                self.replacements += item["item_id"] in self.cells
                self.cells[item["item_id"]] = item
        if k != len(items):
            raise WireError("patch_item_count")

    def summary(self):
        final = self.prefix.get("FinalCount")
        cells = len(self.cells) if self.valid else None
        return {
            "patch_net_guid": self.actor, "patch_class": self.path, "component_net_guid": self.component,
            "open_ms": self.opened, "close_ms": self.closed, "writes": self.writes,
            "ground_windows": self.windows, "changed_cells": self.changes, "replacements": self.replacements,
            "latest_cell_count": cells, "final_count_matches": (
                cells == final["value"] if final is not None and self.valid else None),
            "effect_updates": self.effects, "damage_references": self.damage,
        }

    def observation(self, row, ordinal, *, effect=None, item_owner=None):
        if not self.live(row["time_ms"]):
            raise WireError("patch_actor_interval")
        cells = self.snapshot()
        out = {
            "kind": "effect" if effect is not None else "damage_causer", "physical_row_ordinal": ordinal,
            **{k: row[k] for k in ("time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid")},
            "patch_net_guid": self.actor, "patch_class": self.path, "component_net_guid": self.component,
            "patch_owner": self.refs.get("Owner"), "patch_instigator": self.refs.get("Instigator"),
            "component_active": self.prefix.get("bIsActive"), "final_count": self.prefix.get("FinalCount"),
            "cell_key": self.key if cells else None,
            "observed_cells": len(cells) if cells is not None else None,
            "active_cells": sum(c["fields"]["bIsActive"] for c in cells) if cells is not None else None,
        }
        if effect is None:
            self.damage += 1
            out["causer_write"] = witness(row, ordinal, self.actor)
        else:
            self.effects += 1
            out.update(replication_id=effect["replication_id"], definition_path=effect["definition_path"],
                       definition_net_guid=effect["definition_net_guid"], context=effect["context"],
                       associated_owner=item_owner)
        return out, cells


DAMAGE = "MulticastNotifyDamage_Base.DamageCauser"
DAMAGE_CLASS = "/Script/ShooterGame.DamageableComponent"
DAMAGE_CNC = DAMAGE_CLASS + "_ClassNetCache"
DAMAGE_ARGS = DAMAGE_CLASS + ":MulticastNotifyDamage_Base"
DAMAGE_CALL = ("MulticastNotifyDamage_Base", 3601293819)
DAMAGE_PARAM = ("DamageCauser", 2455349017)
VOLUME = "/Script/DynamicVolume.GroundVolumeComponent"
COMPONENT_ACTIVE = ("bIsActive", 2967469237)
FINAL_COUNT = ("FinalCount", 2642881703)


def damage_causer(row, declared, guids):
    actor, obj = row["actor_net_guid"], row["object_net_guid"]
    if (not same_coordinates(row, row) or not actor or not obj
            or row["group_path"] != DAMAGE_CNC or row["field_name"] != DAMAGE
            or row["handle"] != 0 or row["compatible_checksum"] != DAMAGE_PARAM[1]
            or declared.get(DAMAGE_CNC, {}).get(0) != DAMAGE_CALL
            or declared.get(DAMAGE_ARGS, {}).get(5) != DAMAGE_PARAM
            or guids.get(obj) not in (("DamageHandlerComponent", actor), ("Damageable", actor))):
        raise WireError("damage_identity")
    check_typed_column(row, "value_i64", "damage_overlay")
    return reference(row["raw_bits"], row["bit_count"], row["value_i64"])


def prefix_component(row, guids):
    actor, obj, group = row["actor_net_guid"], row["object_net_guid"], row["group_path"]
    if (not same_coordinates(row, row) or not actor or not obj or obj & 1 or obj == actor
            or group not in ("PatchVolume", VOLUME)
            or guids.get(obj) != ("PatchVolume" if group == "PatchVolume" else "GroundVolume", actor)):
        raise WireError("patch_prefix_identity")
    return obj


def prefix_value(row, identity, guids):
    """Resolve prefix members through this replay's ground declaration.
    The cell flag has a different checksum and cannot satisfy this reader."""
    prefix_component(row, guids)
    bare = row["group_path"] == "PatchVolume"
    if (identity not in (COMPONENT_ACTIVE, FINAL_COUNT)
            or (row["field_name"], row["compatible_checksum"]) != ((None, None) if bare else identity)):
        raise WireError("patch_prefix_identity")
    width, raw = row["bit_count"], row["raw_bits"]
    if identity == COMPONENT_ACTIVE:
        if row["handle"] != 1 or not valid_window(raw, width, 1) or raw[0] > 1:
            raise WireError("component_active_width")
        check_typed_column(row, "value_bool", "component_overlay", expected=bool(raw[0]))
        return bool(raw[0])
    if row["handle"] not in (20, 21, 22) or not valid_window(raw, width, 32):
        raise WireError("final_count_width")
    count = int.from_bytes(raw, "little", signed=True)
    if count < 0:
        raise WireError("final_count_range")
    check_typed_column(row, "value_i64", "component_overlay", expected=count)
    return count


def actors(records):
    """Only one continuous lifetime can supply a patch and its spawn record."""
    histories, seen = {}, set()
    for row in records:
        actor = row["actor_net_guid"]
        if not is_u32(actor):
            raise WireError("patch_actor_identity")
        if actor not in histories and row["event"] == "open" and row["class_path"] in CLASSES:
            if actor in seen:
                raise WireError("patch_actor_identity")
            histories[actor] = []
        seen.add(actor)
        if actor in histories:
            histories[actor].append(row)
    patches = {}
    for actor, rows in histories.items():
        first, last = rows[0], rows[-1]
        # The effects report only needs time. Geometry also needs packets and channels.
        keys = ("time_ms", *(k for k in ("packet_id", "channel_index") if k in first))
        if (not actor or actor & 1
                or any(row["event"] == "close" for row in rows[:-1])
                or any(not is_u32(row.get(key)) for row in rows for key in keys)
                or any(b[k] < a[k] for a, b in pairwise(rows) for k in keys if k != "channel_index")):
            raise WireError("patch_actor_identity")
        lifecycle = rows if "channel_index" in first else [dict(r, channel_index=None) for r in rows]
        _, _, conflict = replay_openings(lifecycle)
        if conflict:
            raise WireError("patch_actor_identity")
        closed = last["time_ms"] if last["event"] == "close" else None
        woken = tuple(r for r in rows[1:] if r["event"] == "open")
        patches[actor] = Patch(actor, first["class_path"], first["time_ms"], closed, woken, opening=first,
                               close_packet=last.get("packet_id") if closed is not None else None)
    return patches
