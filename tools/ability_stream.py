"""Gather main-stream evidence before replaying sparse cast updates.

Keep cast rows in memory only until decoding. Both the player child and
the raw parent can contain an account identifier, even on a failed decode.
"""
from __future__ import annotations

import pyarrow as pa
import pyarrow.compute as pc

from ability_bindings import Loadout
from ability_updates import ARRAY, GROUP
import combat_actors
from combat_reports import grouped
import controlled_pawns
from extract_section_observations import FIELDS
from hold_interactions import SPAWN
from inventory_slots import INVENTORY, MULTI, SINGLE, SLOT_FIELDS, SHIFTED
import phase_clocks
import phase_samples
from player_identity import PLAYER_STATE_GROUPS
import team_state
from wire_bits import iter_selected, text

FORMS = {p for p in controlled_pawns.PAWNS if p.endswith("_PC_C")}
OWNERS = set(PLAYER_STATE_GROUPS) | {controlled_pawns.PAWNS[k] for k in FORMS}
BODIES = ("PlayerState", SPAWN)
NAMES = (*BODIES, "Owner", "Instigator", "UniqueId", *(f for _, f in SLOT_FIELDS), *phase_clocks.NAMES,
         *phase_samples.CLOCKS)


def _mask(with_teams=False):
    names = pa.array(sorted(NAMES))
    extra = (team_state.TEAM, team_state.BASE, team_state.INFO) if with_teams else ()
    groups = pa.array([GROUP, INVENTORY, SINGLE, MULTI, *PLAYER_STATE_GROUPS, *phase_clocks.GAME,
                       *(g + phase_clocks.CNC for g in (*phase_clocks.GAME, phase_clocks.JANUS, phase_clocks.REPLAY)),
                       *extra])

    def keep(batch):
        name, path = text(batch, "field_name"), text(batch, "group_path")
        common = pc.or_kleene(pc.is_in(name, names), pc.is_in(path, groups))
        return pc.or_kleene(common, pc.starts_with(name, ARRAY))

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

    def records(self, export):
        for i, row in iter_selected(export / "fields.parquet", FIELDS, _mask(self.people is not None)):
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
