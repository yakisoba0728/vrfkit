"""Reconcile direct PlayerInfo ownership with independent controller histories."""
from __future__ import annotations

from bisect import bisect_left
from collections import defaultdict
from operator import itemgetter
from typing import NamedTuple

from ..wire import WireError, check_typed_column
from .inventory_slots import BUILDS, row_reference
from .movement_evidence import Actors
from .player_identity import PLAYER_STATE_GROUPS
from .replication_schema import main_declarations
from .team_state import EARLY

GROUP = "/Script/ShooterGame.OwnerExclusivePlayerInfo"
FIELD = "PlayerInfo"
MEMBER = (FIELD, 2773443645)
EXTRAS = ("channel_index", "handle", "compatible_checksum")


class Link(NamedTuple):
    player: int | None
    source: str
    direct: int | None
    controller: int | None
    ordinals: list[int]
    controller_candidates: list[int]


def reconcile(controller, observations, *, witnesses=()) -> Link:
    covered = set().union(*observations)
    indirect = set(witnesses)
    if controller:
        indirect.add(controller)
    direct = next(iter(covered)) if len(covered) == 1 and all(observations) else None
    if len(covered | indirect) > 1:
        source, player = "conflict", None
    elif direct:
        source, player = ("both" if controller else "player_info"), direct
    else:
        source, player = ("controller" if controller else "unknown"), controller
    rows = sorted({i for matches in observations for i in matches.values()})
    return Link(player, source, direct, controller, rows, sorted(indirect))


class Bindings:
    def __init__(self, actors=None):
        self.actors = actors
        self.writes = defaultdict(list)

    @classmethod
    def read(cls, source, pending):
        if not (pending and source.has("actors") and source.info.get("replay_build") in BUILDS
                and source.info.get("net_field_export_groups")):
            return cls()
        schema = main_declarations(source.info, paths=PLAYER_STATE_GROUPS)
        slot = 26 if source.build in EARLY else 29
        valid = {name for name, members in schema.items() if members.get(slot) == MEMBER}
        if not valid:
            return cls()
        result = cls(Actors.read(source))
        for i, row in pending:
            path = row["group_path"]
            actor = result.actors.on_channel(row)
            target = None
            if (path in valid and actor and actor["class_path"] == path and row["object_net_guid"] is None
                    and (row["handle"], row["field_name"], row["compatible_checksum"]) == (slot, *MEMBER)):
                try:
                    check_typed_column(row, "value_i64", "player_info_projection")
                    target = row_reference(row)
                except WireError:
                    target = None
            result.writes[row["actor_net_guid"]].append((i, row["time_ms"], row["packet_id"], target))
        return result

    def prior(self, ordinal, row):
        opened = self.actors.on_channel(row) if self.writes else None
        if not opened or opened["class_path"] != GROUP or row["object_net_guid"] is not None:
            return {}
        states = {}
        for player, changes in self.writes.items():
            earlier = bisect_left(changes, ordinal, key=itemgetter(0))
            if earlier:
                i, time, packet, target = changes[earlier - 1]
                if (target == row["actor_net_guid"] and time <= row["time_ms"] and packet <= row["packet_id"]
                        and self.actors.at(player, row)):
                    states[player] = i
        return states
