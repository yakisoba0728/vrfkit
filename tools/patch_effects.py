"""Join named patch references to preceding ground cells and movement samples.

No geometry or timing heuristic can create a source association. A cell
flag, vertical range, or position outside the polygon never suppresses an
observed causer. All coordinates are the raw export's world coordinates.
"""
from __future__ import annotations

from collections import defaultdict
import math

import pyarrow as pa
import pyarrow.compute as pc

from inventory_slots import reference
from wire_bits import WireError, iter_selected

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
REFERENCES = {"Owner": (11, 1022089157), "Instigator": (13, 220456479)}
AGE_MS = 50


def actor_ref(row, declared):
    name = row["field_name"]
    h, checksum = REFERENCES[name]
    if (row["object_net_guid"] is not None or row["handle"] != h
            or row["compatible_checksum"] != checksum
            or declared.get(row["group_path"], {}).get(h) != (name, checksum)):
        raise WireError("actor_reference_identity")
    return reference(row["raw_bits"], row["bit_count"], row["value_i64"])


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
        actor = pc.cast(batch.column("character_net_guid"), pa.uint64())
        age = pc.divide(pc.cast(batch.column("time_ms"), pa.uint64()), pa.scalar(AGE_MS, pa.uint64()))
        key = pc.add(pc.shift_left(actor, pa.scalar(32, pa.uint64())), age)
        return pc.is_in(key, value_set=wanted)

    rows = defaultdict(list)
    columns = ["time_ms", "packet_id", "character_net_guid", "pos_x", "pos_y", "pos_z"]
    for i, row in iter_selected(export / "movement.parquet", columns, mask):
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
        if not all(v is not None and math.isfinite(v) for v in xyz):
            return None
        return {"physical_row_ordinal": i, "packet_id": p, "time_ms": row["time_ms"],
                "age_ms": time_ms - row["time_ms"], **dict(zip("xyz", xyz))}

    return [preceding(*q) for q in queries]


class Patch:
    """One unambiguous patch actor. Cell state advances in field row order."""

    def __init__(self, actor, path, opened, closed):
        self.actor, self.path = actor, path
        self.opened, self.closed = opened, closed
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

    def live(self, time_ms):
        return self.opened <= time_ms and (self.closed is None or time_ms <= self.closed)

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
                if (not item["complete"] or item["fields"].get("Status") not in range(4)
                        or type(item["fields"].get("bIsActive")) is not bool or not hull
                        or len(hull["points_xy"]) < 3
                        or not all(x is not None and math.isfinite(x) for x in (hull["floor"], hull["ceiling"]))
                        or not all(math.isfinite(v) for point in hull["points_xy"] for v in point)):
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


def witness(row, ordinal, value):
    """Self-contained main-stream write. Preserve a literal null reference (0)."""
    return {"physical_row_ordinal": ordinal, "value": value,
            "raw_bits_hex": row["raw_bits"].hex() if row["raw_bits"] is not None else None,
            **{k: row[k] for k in ("time_ms", "packet_id", "channel_index", "actor_net_guid",
                                  "object_net_guid", "group_path", "field_name", "handle",
                                  "compatible_checksum", "bit_count")}}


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
    if (not actor or not obj or row["group_path"] != DAMAGE_CNC or row["field_name"] != DAMAGE
            or row["handle"] != 0 or row["compatible_checksum"] != DAMAGE_PARAM[1]
            or declared.get(DAMAGE_CNC, {}).get(0) != DAMAGE_CALL
            or declared.get(DAMAGE_ARGS, {}).get(5) != DAMAGE_PARAM
            or guids.get(obj) not in (("DamageHandlerComponent", actor), ("Damageable", actor))):
        raise WireError("damage_identity")
    return reference(row["raw_bits"], row["bit_count"], row["value_i64"])


def prefix_component(row, guids):
    actor, obj, group = row["actor_net_guid"], row["object_net_guid"], row["group_path"]
    if (group not in ("PatchVolume", VOLUME)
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
        if row["handle"] != 1 or width != 1 or raw not in (bytes(1), bytes([1])):
            raise WireError("component_active_width")
        return bool(raw[0])
    if row["handle"] not in (20, 21, 22) or width != 32 or not raw or len(raw) != 4:
        raise WireError("final_count_width")
    count = int.from_bytes(raw, "little", signed=True)
    if count < 0:
        raise WireError("final_count_range")
    return count


def actors(records):
    """Build an actor index only for the ten measured classes."""
    opened, closed = {}, {}
    candidates, conflicts = set(), set()
    for r in records:
        guid, path = r["actor_net_guid"], r["class_path"]
        if r["event"] == "open":
            if path in CLASSES:
                candidates.add(guid)
            if guid in opened:
                conflicts.add(guid)
            opened[guid] = (path, r["time_ms"])
        elif r["event"] == "close":
            if guid in closed:
                conflicts.add(guid)
            closed[guid] = r["time_ms"]
    patches = {}
    for actor, (path, time) in opened.items():
        if actor in candidates:
            if actor in conflicts or not actor or actor & 1 or closed.get(actor, time) < time:
                raise WireError("patch_actor_identity")
            patches[actor] = Patch(actor, path, time, closed.get(actor))
    return patches
