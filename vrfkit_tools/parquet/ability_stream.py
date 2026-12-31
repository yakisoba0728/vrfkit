"""Populate cast, clock, loadout and body evidence from one physical main-field scan."""
from __future__ import annotations

from collections import defaultdict

from ..wire import WireError, is_u32
from . import participants, phase_clocks, phase_samples, team_state
from .ability_updates import ARRAY, GROUP
from .combat_reports import grouped
from .hold_interactions import SPAWN
from .inventory_slots import INVENTORY, MULTI, SHIFTED, SINGLE, SLOT_FIELDS, InventoryState
from .parameters import witness
from .player_identity import PLAYER_STATE_GROUPS
from .reader import group_slots
from .respawns import typed
from .roster import PLAYER_STATE, UNIQUE
from .tactical_signals import FORMS

NAMES = {SPAWN, PLAYER_STATE, UNIQUE, "Owner", "Instigator", *phase_clocks.NAMES, *phase_samples.CLOCKS,
         *(key for _, key in SLOT_FIELDS)}


class Loadout:
    def __init__(self, roster):
        self.roster, self.current = roster, InventoryState()
        self.slots, self.contents = defaultdict(lambda: defaultdict(list)), defaultdict(list)

    def _check(self, row):
        a, obj, path = row["actor_net_guid"], row["object_net_guid"], row["group_path"]
        opened = self.roster.actors.on_channel(row)
        if (not opened or a & 1 or not opened["class_path"].endswith("_PC_C") or not is_u32(obj)
                or not obj or obj & 1 or obj == a):
            raise WireError("loadout_actor")
        if path == INVENTORY and self.roster.registry.get(obj) != ("InventoryComponent", a):
            raise WireError("loadout_component")
        entries = self.roster.declared.get(path, {})
        if (entries.get(row["handle"]) != (row["field_name"], row["compatible_checksum"])
                or path == MULTI and entries.get(2) != ("MultiContents", 31807053)):
            raise WireError("loadout_declaration")
        # InventoryState verifies each multi-item delta against its optional JSON.
        if path != MULTI:
            typed(row, "value_i64")

    def observe(self, i, row):
        actor, obj, h = row["actor_net_guid"], row["object_net_guid"], row["handle"]
        if row["group_path"] == INVENTORY:
            if not is_u32(h):
                self.current.discard(row)
                record = dict(witness(i, row, None), status="slot_identity")
                for history in self.slots.get(actor, {}).values():
                    history.append(record)
                return record
            key, state, stream = (actor, h - 2), self.current.slots, self.slots[actor][h - 2]
        else:
            key, state, stream = (actor, obj), self.current.items, self.contents[actor, obj]
        try:
            self._check(row)
            self.current.observe(i, row, self.roster.build)
            value, status = state[key].value, "decoded"
        except WireError as exc:
            state.pop(key, None)
            value, status = None, str(exc)
        entry = dict(witness(i, row, value), status=status)
        stream.append(entry)
        return entry

    def find(self, actor, item, row, i):
        if not is_u32(item) or not item or item & 1 or not self.roster.actors.at(actor, row):
            return None
        result = None
        for number, records in self.slots.get(actor, {}).items():
            slot = team_state.prior(records, row, i)
            if slot:
                values = team_state.prior(self.contents.get((actor, slot["value"]), ()), row, i)
                for j, (origin, guid) in enumerate(values["value"] if values else ()):
                    if guid == item:
                        if result is not None:
                            return None
                        result = dict(slot=number, item_index=j, inventory_net_guid=slot["object_net_guid"],
                                      slot_net_guid=slot["value"], item_net_guid=guid, slot_row_ordinal=team_state.ORDER(slot),
                                      contents_update_ordinal=team_state.ORDER(values), contents_row_ordinal=origin)
        return result


class Stream:
    def __init__(self, roster, *, teams=False):
        self.roster = roster
        self.people = participants.Participants(roster) if teams else None
        self.pawns = self.people.pawns if teams else participants.Possession(roster)
        self.slots = Loadout(roster)
        self.phase_decoder = phase_clocks.Decoder(roster)
        self.samples = phase_samples.Samples(roster)
        self.characters = {a for a, row in roster.actors.opens.items() if (row["class_path"] or "").endswith("_PC_C")}
        self.phase_rows, self.casts = [], []

    def _inventory(self, row):
        group, name, h = row["group_path"], row["field_name"], row["handle"]
        return (row["actor_net_guid"] in self.characters and
                ((group, name) in SLOT_FIELDS or group == SINGLE and h == 0 or group == MULTI and h == 1
                 or group == INVENTORY and is_u32(h) and 2 <= h < (19 if self.roster.build in SHIFTED else 18)))

    def records(self, source):
        names = set(NAMES)
        groups = {GROUP, INVENTORY, SINGLE, MULTI}
        if self.people:
            names.update(team_state.GAME_NAMES | {"AssignedTeamState"})
            groups.update((team_state.TEAM, team_state.BASE, team_state.INFO))
        routes = self.phase_decoder.routes.keys() | self.samples.routes.keys()
        probe = group_slots(set(PLAYER_STATE_GROUPS) | {g for g, _ in routes}, {20, *(h for _, h in routes)})
        for i, row in source.fields(names, prefixes=[ARRAY], groups=groups, mask=probe):
            group, key, h = row["group_path"], row["field_name"], row["handle"]
            if group == GROUP or (key or "").startswith(ARRAY):
                self.casts.append((i, row))
            elif group in PLAYER_STATE_GROUPS and (h == 20 or key == UNIQUE):
                yield "references", self.roster.observe(i, row)
            elif self.phase_decoder.relevant(row):
                record = self.phase_decoder.read(i, row)
                self.phase_rows.append(record)
                yield "phases", record
            elif self.samples.relevant(row):
                yield "clocks", self.samples.observe(i, row)
            elif self.people and team_state.relevant(row):
                yield "teams", self.people.teams.observe(i, row)
            elif self._inventory(row):
                yield "inventory", self.slots.observe(i, row)
            elif participants.relevant(row, forms=self.people is None):
                yield "references", self.pawns.observe(i, row)
            elif key == SPAWN and group in PLAYER_STATE_GROUPS or key == PLAYER_STATE and (group or "").endswith("_PC_C"):
                yield "references", self.roster.observe(i, row, role=key)

    def publish(self, source, starts, ledger):
        for name, entry in self.records(source):
            ledger.emit(name, entry)
        if self.phase_rows or starts:
            if all(item["status"] == "decoded" for item in self.phase_rows):
                try:
                    return phase_clocks.Timeline(self.phase_rows, starts)
                except WireError as exc:
                    ledger.reject(str(exc))
        return None

    def updates(self):
        return grouped(self.casts, ARRAY)

    def owner(self, row, i):
        a = row["actor_net_guid"]
        opened = self.roster.actors.at(a, row)
        if opened and opened["class_path"] in FORMS:
            link = self.pawns.resolve(a, row, i)
            return link and link["source_body"], link
        return self.roster.body(a, row, i), None
