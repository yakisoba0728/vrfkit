"""Check prior round and inventory evidence before comparing ability outcomes."""
from __future__ import annotations

from bisect import bisect_left
from collections import defaultdict

from combat_reports import _typed
from effect_links import witness
from export_scan import is_u32
from extract_kill_ledger import validate_event_payload
from inventory_slots import INVENTORY, MULTI, InventoryState
from reload_evidence import ORDER, _prior
from wire_bits import WireError, column_records, read_parquet

ROUND_NAME = "EReplayEventGroup::RoundStart"
EVENTS = ["group", "word0", "word1", "payload_tag", "payload_size", "payload_name", "time1",
          "payload_seconds", "raw_payload"]


def event_rows(export):
    """Read the full event evidence in physical order for round and body joins."""
    return column_records(read_parquet(export / "events.parquet", columns=EVENTS))


class Rounds:
    """The round counter and the original event ordinal, without cross-stream tie breaking."""

    def __init__(self, events):
        self.starts = []
        for i, row in enumerate(events):
            if row["group"] != "roundStarted" and row.get("payload_name") != ROUND_NAME:
                continue
            if (row["group"] != "roundStarted" or validate_event_payload(row, 1, 2, ROUND_NAME)
                    or row["word0"] != len(self.starts)
                    or self.starts and row["time1"] <= self.starts[-1]["time_ms"]):
                raise WireError("ability_round")
            self.starts.append({"event_row_ordinal": i, "time_ms": row["time1"], "round": row["word0"]})
        if not self.starts:
            raise WireError("ability_no_round")

    def at(self, time_ms):
        pos = bisect_left(self.starts, time_ms, key=lambda s: s["time_ms"])
        if pos == 0 or (pos < len(self.starts) and self.starts[pos]["time_ms"] == time_ms):
            return None
        return self.starts[pos - 1]


class Loadout:
    """Snapshot each changed reference, preserving unwritten multi-item origins.

    ItemSlots selects a slot object. Its Contents can have been written
    earlier. Never assume one item per slot or infer a slot from a name.
    """

    def __init__(self, roster):
        self.roster = roster
        self.current = InventoryState()
        self.slots = defaultdict(lambda: defaultdict(list))
        self.contents = defaultdict(list)

    def _check(self, row):
        a, obj, group = row["actor_net_guid"], row["object_net_guid"], row["group_path"]
        opened = self.roster.actors.at(a, row)
        if (not opened or a & 1 or not opened["class_path"].endswith("_PC_C")
                or not is_u32(row["channel_index"]) or row["channel_index"] != opened["channel_index"]
                or not is_u32(obj) or not obj or obj & 1 or obj == a):
            raise WireError("loadout_actor")
        if group == INVENTORY and self.roster.registry.get(obj) != ("InventoryComponent", a):
            raise WireError("loadout_component")
        fields = self.roster.declared.get(group, {})
        if (fields.get(row["handle"]) != (row["field_name"], row["compatible_checksum"])
                or group == MULTI and fields.get(2) != ("MultiContents", 31807053)):
            raise WireError("loadout_declaration")
        _typed(row, None if group == MULTI else "value_i64")

    def observe(self, i, row):
        a, obj = row["actor_net_guid"], row["object_net_guid"]
        slot = row["group_path"] == INVENTORY
        if slot:
            if not is_u32(row["handle"]):
                self.current.discard(row)
                record = dict(witness(row, i, None), status="slot_identity")
                for history in self.slots.get(a, {}).values():
                    history.append(record)
                return record
            key = a, row["handle"] - 2
            stream, state = self.slots[a][key[1]], self.current.slots
        else:
            key = a, obj
            stream, state = self.contents[key], self.current.items
        try:
            self._check(row)
            self.current.observe(i, row, self.roster.build)
            value, status = state[key][2], "decoded"
        except WireError as exc:
            state.pop(key, None)
            value, status = None, str(exc)
        record = dict(witness(row, i, value), status=status)
        stream.append(record)
        return record

    def find(self, actor, item, row, i):
        if not is_u32(item) or not item or item & 1 or not self.roster.actors.at(actor, row):
            return None
        at = {"physical_row_ordinal": i, "time_ms": row["time_ms"], "packet_id": row["packet_id"]}
        result = None
        for index, history in self.slots.get(actor, {}).items():
            binding = _prior(history, at)
            if not binding:
                continue
            slot = binding["value"]
            contents = _prior(self.contents.get((actor, slot), ()), at)
            if not contents:
                continue
            for j, (origin, guid) in enumerate(contents["value"]):
                if guid != item:
                    continue
                if result is not None:
                    return None
                result = {"slot": index, "item_index": j, "inventory_net_guid": binding["object_net_guid"],
                          "slot_net_guid": slot, "item_net_guid": guid, "slot_row_ordinal": ORDER(binding),
                          "contents_update_ordinal": ORDER(contents), "contents_row_ordinal": origin}
        return result
