"""Strict independent lookup over measured NewCurrentEquippable writes."""
from __future__ import annotations

from bisect import bisect_left
from collections import deque

import pyarrow as pa
import pyarrow.compute as pc

from combat_actors import Roster
from controlled_pawns import FORMS, Possession
from effect_links import REFERENCES, actor_ref
from export_scan import is_u32
from inventory_slots import (BUILDS, INVENTORY, MULTI, SHIFTED, SINGLE, InventoryState,
                             reference, row_reference)
from player_identity import PLAYER_STATE_GROUPS
from wire_bits import WireError, check_typed_column, same_coordinates, text_mask

EQUIP = "NewCurrentEquippable"
CHECKSUM = 3387035138
COMPONENT = "InventoryComponent"

BUILD = "input_equipment_build"
DECLARATION = "input_equipment_declaration"
IDENTITY = "input_equipment_identity"
COLUMNS = "input_equipment_columns"
ORDER = "input_equipment_order"
ROW = "input_equipment_row"
ACTOR = "input_equipment_actor"
COMPONENT_ID = "input_equipment_component"
REFERENCE = "input_equipment_reference"
MONOTONIC = "input_equipment_monotonic"


class Equipment:
    """Validate every candidate write and retain per-actor physical order."""

    def __init__(self, build, declared, actors, registry, rows):
        if not isinstance(build, str) or build not in BUILDS:
            raise WireError(BUILD)
        handle = 22 if build in SHIFTED else 21
        try:
            declared_ok = declared.get(INVENTORY, {}).get(handle) == (EQUIP, CHECKSUM)
        except (AttributeError, TypeError):
            raise WireError(DECLARATION) from None
        if not declared_ok:
            raise WireError(DECLARATION)

        series = {}
        clears = total = 0
        previous = None
        last = {}
        for item in rows:
            try:
                ordinal, row = item
            except (TypeError, ValueError):
                raise WireError(ROW) from None
            if type(ordinal) is not int or ordinal < 0:
                raise WireError(ORDER)
            if previous is not None and ordinal <= previous:
                raise WireError(ORDER)
            previous = ordinal
            if not isinstance(row, dict):
                raise WireError(ROW)

            value = row.get("value_i64")
            if value is not None and type(value) is not int:
                raise WireError(COLUMNS)
            if any(row.get(col) is not None for col in ("value_f64", "value_bool", "value_str")):
                raise WireError(COLUMNS)

            group, name = row.get("group_path"), row.get("field_name")
            row_handle, checksum = row.get("handle"), row.get("compatible_checksum")
            if (type(group) is not str or type(name) is not str or type(row_handle) is not int
                    or type(checksum) is not int or group != INVENTORY or name != EQUIP
                    or row_handle != handle or checksum != CHECKSUM):
                raise WireError(IDENTITY)

            actor = row.get("actor_net_guid")
            if not is_u32(actor) or not actor or actor & 1:
                raise WireError(ACTOR)
            time_ms, packet_id = row.get("time_ms"), row.get("packet_id")
            channel = row.get("channel_index")
            if not is_u32(time_ms) or not is_u32(packet_id) or not is_u32(channel):
                raise WireError(ROW)
            if not actors.on_channel(row):
                raise WireError(ACTOR)

            obj = row.get("object_net_guid")
            if not is_u32(obj) or not obj or obj & 1 or obj == actor:
                raise WireError(COMPONENT_ID)
            try:
                registration = registry.get(obj)
            except AttributeError:
                raise WireError(COMPONENT_ID) from None
            if registration != (COMPONENT, actor):
                raise WireError(COMPONENT_ID)

            raw, width = row.get("raw_bits"), row.get("bit_count")
            if type(raw) is not bytes or type(width) is not int or width <= 0:
                raise WireError(REFERENCE)
            try:
                item_guid = reference(raw, width, value)
            except (WireError, TypeError, ValueError):
                raise WireError(REFERENCE) from None
            if item_guid & 1 or width not in ((16, 24) if item_guid else (8,)):
                raise WireError(REFERENCE)

            prior = last.get(actor)
            if prior is not None and (time_ms < prior[0] or packet_id < prior[1]):
                raise WireError(MONOTONIC)
            last[actor] = (time_ms, packet_id)

            ordinals, writes = series.setdefault(actor, ([], []))
            ordinals.append(ordinal)
            writes.append({
                "physical_row_ordinal": ordinal,
                "time_ms": time_ms,
                "packet_id": packet_id,
                "actor_net_guid": actor,
                "object_net_guid": obj,
                "item_net_guid": item_guid,
                "raw_bits_hex": raw.hex(),
                "bit_count": width,
            })
            total += 1
            clears += item_guid == 0

        self.count = total
        self.clears = clears
        self._series = series

    def bracket(self, actor, ordinal):
        entry = self._series.get(actor)
        if not entry:
            return None, None
        ordinals, writes = entry
        i = bisect_left(ordinals, ordinal)
        before = writes[i - 1] if i else None
        if i < len(ordinals) and ordinals[i] == ordinal:
            i += 1
        after = writes[i] if i < len(ordinals) else None
        return before, after


POSSESSED = "PossessedCharacter"
BODY = "SpawnedCharacter"
PLAYER = "PlayerState"
SLOT_NAMES = {SINGLE: "Contents", MULTI: "MultiContents", INVENTORY: "ItemSlots"}
REF_HANDLES = {11: "Owner", 13: "Instigator", 14: PLAYER, 198: BODY, 199: POSSESSED}


class AlternateInventory:
    """Strictly preceding references on the two player-controlled forms."""

    def __init__(self, build, declared, actors, registry):
        self.roster = Roster(build, declared, registry, actors)
        self.pawns = Possession(self.roster)
        self.forms = {a for a, opened in actors.opens.items() if opened["class_path"] in FORMS}
        self.slots = InventoryState()
        self.pending = deque()
        self.cutoff = -1
        self._ids = pa.array(sorted(self.forms), pa.uint32())
        self._handles = pa.array(list(REF_HANDLES), pa.uint32())
        self._names = pa.array(list(REF_HANDLES.values()))
        self._groups = pa.array(list(SLOT_NAMES))
        self._classes = pa.array(sorted({r["class_path"] for r in actors.opens.values() if r["class_path"]}),
                                 pa.string())

    def mask(self, batch):
        form = pc.is_in(batch.column("actor_net_guid"), self._ids)
        slot = pc.and_(form, text_mask(batch, "group_path", pc.is_in, self._groups))
        reference = pc.or_(pc.is_in(batch.column("handle"), self._handles),
                           text_mask(batch, "field_name", pc.is_in, self._names))
        direct = text_mask(batch, "group_path", pc.is_in, self._classes)
        return pc.or_(slot, pc.and_(direct, reference))

    def _reference(self, row, key):
        group = row["group_path"]
        opened = self.roster.actors.on_channel(row)
        if (not opened or opened["class_path"] != group or row["field_name"] != key
                or not same_coordinates(row, row) or row["object_net_guid"] is not None):
            raise WireError("item_actor")
        if key in REFERENCES:
            return actor_ref(row, self.roster.declared)
        if (key != POSSESSED or group not in PLAYER_STATE_GROUPS or row["handle"] != 199
                or row["compatible_checksum"] != 338293695
                or self.roster.declared.get(group, {}).get(199) != (POSSESSED, 338293695)):
            raise WireError("item_possession")
        check_typed_column(row, "value_i64", "item_reference")
        return row_reference(row)

    def observe(self, i, row):
        """A damaged reference or slot supersedes its previous value."""
        actor, group, name = (row[k] for k in ("actor_net_guid", "group_path", "field_name"))
        if group in SLOT_NAMES:
            if actor in self.forms and (name == SLOT_NAMES[group] or self._slot_handle(row)):
                self.pending.append((i, row))
            return
        opened = self.roster.actors.opens.get(actor)
        if not opened:
            return
        path = opened["class_path"]
        for key in {name, REF_HANDLES.get(row["handle"])}:
            if key is None:
                continue
            if ((path in FORMS and key in ("Owner", "Instigator", PLAYER))
                    or ((path in FORMS.values() or actor in self.roster.states) and key == "Owner")):
                if key == name:
                    self.pawns.observe(i, row)
                else:
                    self.pawns.history[actor, key].append(dict(physical_row_ordinal=i, value=None))
            elif (path in FORMS.values() and key == PLAYER) or (actor in self.roster.states and key == BODY):
                if key == name:
                    self.roster.observe(i, row)
                else:
                    self.roster.history[actor, key].append((i, row["time_ms"], row["packet_id"], None))
            elif key in REFERENCES or (actor in self.roster.states and key == POSSESSED):
                try:
                    value = self._reference(row, key)
                except WireError:
                    value = None
                self.roster.history[actor, key].append((i, row["time_ms"], row["packet_id"], value))

    def _slot_handle(self, row):
        h = row["handle"]
        if row["group_path"] == INVENTORY:
            return is_u32(h) and 2 <= h < (19 if self.roster.build in SHIFTED else 18)
        return h == (0 if row["group_path"] == SINGLE else 1)

    def _advance(self, i):
        if i < self.cutoff:
            raise WireError("item_follow_order")
        self.cutoff = i
        while self.pending and self.pending[0][0] < i:
            ordinal, row = self.pending.popleft()
            g, h = row["group_path"], row["handle"]
            decl = self.roster.declared.get(g, {}).get(h)
            if (not same_coordinates(row, row) or not self.roster.actors.on_channel(row)
                    or decl != (row["field_name"], row["compatible_checksum"])
                    or (g == INVENTORY and self.roster.registry.get(row["object_net_guid"])
                        != (COMPONENT, row["actor_net_guid"]))):
                self.slots.discard(row)
                continue
            try:
                self.slots.observe(ordinal, row, self.roster.build)
            except WireError:
                self.slots.discard(row)

    def match(self, gear, row, i, first, state, body, item):
        """Corroborate alternate equipment at a same-item trailer-zero follow-up."""
        pawn, possessed = self.roster._prior(state, POSSESSED, row, i)
        if pawn not in self.forms:
            return None
        owner, owner_i = self.roster._prior(item, "Owner", row, i)
        instigator, inst_i = self.roster._prior(item, "Instigator", row, i)
        if owner != pawn or instigator != pawn:
            return None
        link = self.pawns.resolve(pawn, row, i)
        if (not link or link["source_body"]["character_net_guid"] != body
                or link["source_body"]["player_state_net_guid"] != state):
            return None
        prior, after = gear.bracket(pawn, i)
        if (prior and prior["physical_row_ordinal"] > first and prior["item_net_guid"] == item
                and prior["time_ms"] <= row["time_ms"] and prior["packet_id"] <= row["packet_id"]):
            mode, write = "alternate_between", prior
        elif (after and after["item_net_guid"] == item and after["time_ms"] == row["time_ms"]
              and after["packet_id"] >= row["packet_id"]):
            mode, write = "alternate_same_ms", after
        else:
            return None
        self._advance(i)
        slot = self.slots.unique_item(pawn, write["object_net_guid"], item, at=(row["time_ms"], row["packet_id"]))
        if slot:
            return dict(mode=mode, equipment_row_ordinal=write["physical_row_ordinal"],
                        possession=link, possessed_row_ordinal=possessed,
                        item_owner_row_ordinal=owner_i, item_instigator_row_ordinal=inst_i, slot=slot)
        return None
