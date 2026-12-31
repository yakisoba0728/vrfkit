"""Group arena assignments and manager pools without treating them as player attribution."""
from __future__ import annotations

from operator import attrgetter
from typing import NamedTuple

from ..core.economy_projection import check_array
from ..parquet.property_ids import repeated_array_element
from ..parquet.export_scan import character_asset
from ..parquet.inventory_slots import SHIFTED
from ..parquet.movement_evidence import Position
from ..parquet.parameters import ref
from ..parquet.player_identity import GAME
from ..parquet.table_delta import check_delta
from ..wire import InputError, WireError, check_typed_column, exact_ref, parse_array, same_coordinates

MANAGER = character_asset("Paprika/S0/Ability_X/GameObject_Paprika_X_ForceProxyManager")
PROXY = character_asset("Paprika/S0/Ability_X/Actor_Paprika_X_ForceModuleProxy")
ARENA = character_asset("Sequoia/S0/Ability_X/Actor_Sequoia_X_StandardArena")
SPACE = "/Script/ShooterGame.PlayspaceComponent"
SPACE_FIELD, ASSIGNED, POOL = "AuthPlayspaces", "AssignedPlayspace", "Proxies"
LABELS = {f"Playspace_Sequoia_X_ArenaPlayspace{i}_C" for i in (1, 2)}


class Infrastructure(NamedTuple):
    kind: str
    at: Position
    parent: int
    witnesses: tuple[Position, ...]
    members: tuple[int, ...]


class World:
    def __init__(self, roster):
        self.roster = roster
        self.samples = {}
        self.invalid = set()
        self.last = None

    def _check(self, row, h, key, crc, column=None):
        group = row["group_path"]
        declared = self.roster.declared.get(group, {})
        if (not self.roster.actors.on_channel(row) or not same_coordinates(row, row)
                or row["handle"] != h or row["field_name"] != key or row["compatible_checksum"] != crc
                or declared.get(h) != (key, crc)):
            raise WireError("ability_declaration")
        check_typed_column(row, column, "ability_column")
        return declared

    def _pool(self, row):
        declared = self._check(row, 14, POOL, 3196290948, "value_str")
        if (self.roster.build not in SHIFTED or row["group_path"] != MANAGER or row["object_net_guid"] is not None
                or not repeated_array_element(declared, 14, "AActor_Paprika_X_ForceModuleProxy_C*")):
            raise WireError("ability_proxy_allocator")
        delta = parse_array(row["raw_bits"], row["bit_count"], {15}, canonical=True)
        if delta.capacity != 20 or delta.elements != 20 or len(delta.leaves) != 20:
            raise WireError("array_count")
        values = []
        for i, leaf in enumerate(delta.leaves):
            value = exact_ref(leaf.payload, leaf.width)
            if leaf.index != i or not value or value & 1 or value in values:
                raise WireError("array_reference")
            values.append(value)
        check_delta(row, delta, lambda leaf: (POOL, values[leaf.index]), "ability_column")
        return tuple(values)

    def _assigned(self, row):
        self._check(row, 14, ASSIGNED, 2379229353, "value_i64")
        key = ref(row)
        name, outer = self.roster.registry.get(key, (None, None))
        if (not key & 1 or not outer or not outer & 1 or row["group_path"] != ARENA or name not in LABELS
                or self.roster.registry.get(outer) != ("/Game/Characters/Sequoia/S0/Ability_X/" + name[:-2], None)):
            raise WireError("ability_playspace_class")
        return key

    def _space(self, i, row):
        members = self._check(row, 2, SPACE_FIELD, 3019321445, "value_str")
        check_array(row, "ability_column")
        obj = row["object_net_guid"]
        if (not obj or obj & 1 or not self.last or members.get(3) != (SPACE_FIELD, 2423962200)
                or self.roster.registry.get(obj) != ("Playspace", row["actor_net_guid"])):
            raise WireError("ability_playspace_component")
        j, child = self.last
        size, n, values = parse_array(row["raw_bits"], row["bit_count"], {3}, canonical=True)
        if (j + 1 != i or size != 1 or n != 1 or values != [(0, 3, child["bit_count"], child["raw_bits"])]
                or child["compatible_checksum"] is not None or child["handle"] != 3
                or not same_coordinates(child, row, same_handle=False)
                or child["field_name"] != f"{SPACE_FIELD}[0].{SPACE_FIELD}"):
            raise WireError("ability_playspace_child")
        return ref(child)

    def observe(self, path, index, row):
        actor, h, name = row["actor_net_guid"], row["handle"], row["field_name"]
        if path not in (ARENA, MANAGER) or row["object_net_guid"] is not None and row["group_path"] != SPACE:
            return
        try:
            if path == MANAGER and (h == 14 or name == POOL):
                label, value = POOL, self._pool(row)
            elif path == ARENA and row["group_path"] == SPACE:
                if h != 2 and name != SPACE_FIELD:
                    self.last = index, row
                    return
                label, value = SPACE_FIELD, self._space(index, row)
                self.last = index, row
            elif path == ARENA and (h == 14 or name == ASSIGNED):
                label, value = ASSIGNED, self._assigned(row)
            else:
                return
            if (actor, label) in self.samples:
                raise WireError("ability_duplicate_descriptor")
            self.samples[actor, label] = Position.read(index, row), value
        except InputError:
            self.invalid.add(actor)
            raise

    def resolve(self, life, refs):
        actor, kind = life.actor, life.path
        if actor in self.invalid:
            return None
        if kind == MANAGER and not refs and (pool := self.samples.get((actor, POOL))):
            return Infrastructure("manager", pool[0], actor, (pool[0],), pool[1])
        if len(refs) != 1 or refs[0].role != "Owner" or not refs[0].value:
            return None
        parent, point = refs[0].value, refs[0].at
        if kind == PROXY and parent not in self.invalid:
            pool = self.samples.get((parent, POOL))
            if not pool or actor not in pool[1]:
                return None
            label, witnesses, members = "proxy", (pool[0], point), ()
        elif kind == ARENA:
            a, b = (self.samples.get((actor, key)) for key in (ASSIGNED, SPACE_FIELD))
            if not a or not b or a[1] != b[1]:
                return None
            label, witnesses, members = "arena", (point, a[0], b[0]), (a[1],)
        else:
            return None
        latest = max(witnesses, key=attrgetter("row"))
        opened = self.roster.actors.at(parent, latest.clock())
        if opened and (kind != ARENA or opened["class_path"] in GAME) and self.roster.actors.at(actor, latest.clock()):
            return Infrastructure(label, latest, parent, witnesses, members)
        return None
