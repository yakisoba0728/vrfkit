"""Bound prior player/body references to a unique pair of live actors."""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import defaultdict
from typing import NamedTuple
from operator import itemgetter

from ..wire import InputError, WireError, require_u32_keys, same_coordinates
from .hold_interactions import SPAWN, state_routes, state_value
from .inventory_slots import BUILDS, actor_ref
from .movement_evidence import Actors
from .parameters import ref, scalar, witness
from .player_identity import PLAYER_STATE_GROUPS
from .replication_schema import main_declarations
from .subjects import account
from . import team_state

PLAYER_STATE = "PlayerState"
OWNER = "/Script/ShooterGame.OwnerExclusivePlayerInfo"
UNIQUE = "UniqueId"
STATE_SLOT = (14, 3964024390)
SCORES = "/Script/ShooterGame.BasicCombatStatsComponent"
COUNTERS = {"AggregateKills": (2, 1809942570), "AggregateDeaths": (3, 2265733878),
            "AggregateAssists": (4, 4072814933)}


class Body(NamedTuple):
    actor: int
    state: int
    state_row: int
    spawn_row: int

    @classmethod
    def read(cls, link):
        if link:
            return cls(link["character_net_guid"], link["player_state_net_guid"],
                       link["player_state_row_ordinal"], link["spawned_row_ordinal"])
        return None

    @property
    def pawn(self):
        return self.actor

    @property
    def player(self):
        return self.state

    def record(self):
        return dict(character_net_guid=self.actor, player_state_net_guid=self.state,
                    player_state_row_ordinal=self.state_row, spawned_row_ordinal=self.spawn_row)


class Roster:
    def __init__(self, build, declared, registry, actors):
        self.build, self.declared = build, declared
        self.registry, self.actors = registry, actors
        self.states = {guid for guid, row in actors.opens.items() if row["class_path"] in PLAYER_STATE_GROUPS}
        self.history = defaultdict(list)
        self.counters = defaultdict(list)
        self.teams = team_state.History(team_state.Decoder(build, declared, registry, actors))

    @classmethod
    def read(cls, source):
        return cls(source.build, main_declarations(source.info), source.registry(), Actors.read(source, include_static=True))

    def role(self, row):
        group, h, key = row.get("group_path") or "", row["handle"], row["field_name"]
        if group in PLAYER_STATE_GROUPS and (key == SPAWN or h == state_routes(self.build)[SPAWN][0]):
            return SPAWN
        if group.endswith("_PC_C") and (key == PLAYER_STATE or h == STATE_SLOT[0]):
            return PLAYER_STATE
        return None

    def _decode(self, row, key):
        actor, obj, path = row["actor_net_guid"], row["object_net_guid"], row["group_path"]
        live = self.actors.on_channel(row)
        if (not live or actor & 1 or self.build not in BUILDS or not same_coordinates(row, row)
                or row["field_name"] != key):
            raise WireError("combat_actor")
        if key in COUNTERS:
            if (actor not in self.states or not obj or obj & 1 or path != SCORES
                    or self.registry.get(obj) != ("BasicCombatStatsComponent", actor)):
                raise WireError("combat_component")
        elif live["class_path"] != path or obj is not None:
            raise WireError("combat_reference")
        if key == SPAWN:
            return state_value(row, self.declared, self.build)
        if key in ("Owner", "Instigator"):
            return actor_ref(row, self.declared)
        route = {PLAYER_STATE: STATE_SLOT, UNIQUE: (20, 1496955607), "PlayerId": (14, 2396673102), **COUNTERS}.get(key)
        if (not route or route != (row["handle"], row["compatible_checksum"])
                or self.declared.get(path, {}).get(route[0]) != (key, route[1])):
            raise WireError("combat_declaration")
        if key == UNIQUE:
            return account(row, unique=True, reason="combat_identity_columns")
        return ref(row) if key == PLAYER_STATE else scalar(row, "i")

    def observe(self, ordinal, row, *, role=None):
        key, actor = role or self.role(row) or row["field_name"], row["actor_net_guid"]
        require_u32_keys(ordinal, row, "fields", "time_ms", "packet_id")
        if row["group_path"] == team_state.TEAM:
            return self.teams.observe(ordinal, row)
        try:
            if row["group_path"] in PLAYER_STATE_GROUPS and row["handle"] == 20 and key != UNIQUE:
                self.history[actor, UNIQUE].append((ordinal, row["time_ms"], row["packet_id"], None))
                raise WireError("combat_identity_name")
            value = self._decode(row, key)
            status = "decoded"
        except WireError as exc:
            value, status = None, str(exc)
        sample = witness(ordinal, row, value)
        sample["status"] = status
        if key in COUNTERS:
            if value is not None:
                self.counters[actor, key, row["time_ms"]].append(sample)
        else:
            entries = self.history[actor, key]
            if entries and entries[-1][0] >= ordinal:
                raise InputError("reference stream out of order")
            entries.append((ordinal, row["time_ms"], row["packet_id"], value))
        return sample

    def scan(self, source):
        for i, row in source.fields([SPAWN, PLAYER_STATE], groups=PLAYER_STATE_GROUPS):
            if key := self.role(row):
                self.observe(i, row, role=key)
        return self

    def prior(self, actor, name, row, index, *, expected=None):
        history = self.history.get((actor, name), ())
        end = bisect_left(history, (index,))
        if end:
            ordinal, t, packet, value = history[end - 1]
            if (value is not None and (expected is None or value == expected)
                    and t <= row["time_ms"] and packet <= row["packet_id"]
                    and self.actors.at(actor, row)):
                return value, ordinal
        return None, None

    def single(self, target, key, row, index):
        if not target:
            return None, None
        claim = None
        for state in self.states:
            value, ordinal = self.prior(state, key, row, index, expected=target)
            if value is not None:
                if claim is not None:
                    return None, None
                claim = state, ordinal
        return claim or (None, None)

    def resolve(self, subject, row, i):
        state, ordinal = self.single(subject, UNIQUE, row, i)
        return dict(player_state_net_guid=state, identity_row_ordinal=ordinal) if state is not None else None

    def player_id(self, state, row, i):
        return self.prior(state, "PlayerId", row, i)[0]

    def pawn_state(self, pawn, hit):
        state, ordinal = self.prior(pawn, PLAYER_STATE, hit, hit["first_row_ordinal"])
        if state in self.states and self.actors.at(state, hit):
            return state, ordinal
        return None, None

    def reporter(self, actor, row, i):
        owner, owner_row = self.prior(actor, "Owner", row, i)
        state, player_row = self.single(owner, "Owner", row, i)
        if state is not None:
            return dict(controller_net_guid=owner, owner_row_ordinal=owner_row, player_state_net_guid=state,
                        player_owner_row_ordinal=player_row)
        return None

    def link(self, pawn, row, index) -> Body | None:
        state, first = self.prior(pawn, PLAYER_STATE, row, index)
        if state:
            owner, second = self.single(pawn, SPAWN, row, index)
            if state == owner:
                return Body(pawn, state, first, second)
        return None

    def body(self, pawn, row, index):
        value = self.link(pawn, row, index)
        return value.record() if value else None

    def current_body(self, state, row, index):
        pawn, _ = self.prior(state, SPAWN, row, index)
        value = self.link(pawn, row, index) if pawn else None
        return value.record() if value and value.state == state else None

    def at_event(self, pawn, ms) -> Body | None:
        """A same-millisecond change is unordered with respect to the event table."""
        def live(guid):
            opened, close = self.actors.opens.get(guid), self.actors.closes.get(guid)
            return (opened and guid not in self.actors.conflicts and opened["time_ms"] <= ms
                    and (not close or close["time_ms"] > ms))

        def around(guid, key):
            values = self.history.get((guid, key), ())
            left = bisect_left(values, ms, key=itemgetter(1))
            right = bisect_right(values, ms, key=itemgetter(1))
            return values[left - 1] if left else None, [item[3] for item in values[left:right]]

        if not live(pawn):
            return None
        previous, tied = around(pawn, PLAYER_STATE)
        if not previous or previous[3] not in self.states or any(x != previous[3] for x in tied):
            return None
        state = previous[3]
        spawn, touched = around(state, SPAWN)
        if not live(state) or not spawn or spawn[3] != pawn or any(x != pawn for x in touched):
            return None
        for other in self.states - {state}:
            if live(other):
                prior, changes = around(other, SPAWN)
                if (prior and prior[3] == pawn) or pawn in changes:
                    return None
        return Body(pawn, state, previous[0], spawn[0])
