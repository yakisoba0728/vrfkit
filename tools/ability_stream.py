"""Gather main-stream evidence before replaying sparse cast updates.

Keep cast rows in memory only until decoding. Both the player child and
the raw parent can contain an account identifier, even on a failed decode.
"""
from __future__ import annotations

from contextlib import closing

import pyarrow as pa
import pyarrow.compute as pc

from ability_bindings import Loadout
from ability_updates import ARRAY, GROUP
import combat_actors
from combat_reports import grouped
import controlled_pawns
from hold_interactions import SPAWN
from inventory_slots import INVENTORY, MULTI, SINGLE, SLOT_FIELDS, SHIFTED
import phase_clocks
import phase_samples
from player_identity import PLAYER_STATE_GROUPS
import team_state
from wire_bits import FIELDS, iter_selected, text_mask

FORMS = {p for p in controlled_pawns.PAWNS if p.endswith("_PC_C")}
OWNERS = set(PLAYER_STATE_GROUPS) | {controlled_pawns.PAWNS[k] for k in FORMS}
BODIES = ("PlayerState", SPAWN)
NAMES = (*BODIES, "Owner", "Instigator", "UniqueId", *(f for _, f in SLOT_FIELDS), *phase_clocks.NAMES,
         *phase_samples.CLOCKS)


def _mask(routes, with_teams):
    # A controller also carries movement and input calls. Select its phase
    # slots even with damaged names, without materializing every other call.
    names = set(NAMES)
    whole = {GROUP, INVENTORY, SINGLE, MULTI}
    if with_teams:
        whole.update((team_state.TEAM, team_state.BASE, team_state.INFO))
        names.update(team_state.GAME_NAMES)
        names.add("AssignedTeamState")
    paths = set(PLAYER_STATE_GROUPS)
    handles = {combat_actors.FIELDS["UniqueId"][0]}
    for path, handle in routes:
        if type(handle) is int and 0 <= handle <= 0xffffffff:
            paths.add(path)
            handles.add(handle)
        else:
            # Leave malformed declarations for the existing decoder to assess.
            whole.add(path)
    fields, groups = pa.array(sorted(names)), pa.array(sorted(whole))
    routed, slots = pa.array(sorted(paths)), pa.array(sorted(handles), pa.uint32())

    def keep(batch):
        named = text_mask(batch, "field_name", lambda n: pc.or_kleene(
            pc.is_in(n, fields), pc.starts_with(n, ARRAY)))
        direct = text_mask(batch, "group_path", pc.is_in, groups)
        # The cross product is a superset. _role checks the exact pair.
        by_path = text_mask(batch, "group_path", pc.is_in, routed)
        by_slot = pc.and_(by_path, pc.is_in(batch.column("handle"), slots))
        return pc.or_kleene(named, pc.or_(direct, by_slot))

    return keep


class Stream:
    def __init__(self, roster, *, people=None):
        self.roster = roster
        self.people = people
        self.pawns = people.pawns if people else controlled_pawns.Possession(roster)
        self.slots = Loadout(roster)
        self.phase_decoder = phase_clocks.Decoder(roster)
        self.samples = phase_samples.Samples(roster)
        self.characters = {a for a, o in roster.actors.opens.items() if (o["class_path"] or "").endswith("_PC_C")}
        self.phase_rows = []
        self.casts = []

    def _role(self, row):
        group, name, h = row["group_path"], row["field_name"], row["handle"]
        if group == GROUP or (name or "").startswith(ARRAY):
            return "cast"
        if group in PLAYER_STATE_GROUPS and (h == combat_actors.FIELDS["UniqueId"][0] or name == "UniqueId"):
            return "identity"
        if self.phase_decoder.relevant(row):
            return "phase"
        if self.samples.relevant(row):
            return "clock"
        if self.people and team_state.relevant(row):
            return "team"
        if row["actor_net_guid"] in self.characters:
            if ((group, name) in SLOT_FIELDS or group == SINGLE and h == 0 or group == MULTI and h == 1
                    or group == INVENTORY and 2 <= h < (19 if self.roster.build in SHIFTED else 18)):
                return "inventory"
        if ((self.people and controlled_pawns.relevant(row))
                or (group in FORMS and name in ("PlayerState", "Instigator", "Owner"))
                or (group in OWNERS and name == "Owner")):
            return "possession"
        if name in BODIES and combat_actors.relevant(row):
            return "body"
        return None

    def publish(self, export, emit, *collect):
        with closing(self.records(export, *collect)) as records:
            for name, row in records:
                emit(name, row)

    def records(self, export, *collect):
        routes = self.phase_decoder.routes.keys() | self.samples.routes.keys()
        mask = _mask(routes, self.people is not None)
        with closing(iter_selected(export / "fields.parquet", FIELDS, mask, collect=collect)) as rows:
            yield from self._records(rows)

    def _records(self, rows):
        for i, row in rows:
            role = self._role(row)
            if role == "cast":
                self.casts.append((i, row))
            elif role == "phase":
                record = self.phase_decoder.read(i, row)
                self.phase_rows.append(record)
                yield "phases", record
            elif role == "clock":
                yield "clocks", self.samples.observe(i, row)
            elif role == "inventory":
                yield "inventory", self.slots.observe(i, row)
            elif role == "team":
                yield "teams", self.people.teams.observe(i, row)
            elif role == "possession":
                yield "references", self.pawns.observe(i, row)
            elif role in ("identity", "body"):
                yield "references", self.roster.observe(i, row)

    def updates(self):
        yield from grouped(self.casts, ARRAY)

    def owner(self, row, i):
        a = row["actor_net_guid"]
        opening = self.roster.actors.at(a, row)
        if opening and opening["class_path"] in FORMS:
            link = self.pawns.resolve(a, row, i)
            return (link and link["source_body"]), link
        return self.roster.body(a, row, i), None
