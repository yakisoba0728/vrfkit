"""Bind RoundInfos to preceding PlayerState.PlayerInfo writes in the main stream."""
from __future__ import annotations

from bisect import bisect_left
from collections import defaultdict
from operator import itemgetter
from typing import NamedTuple

from atomic_io import is_file, load_manifest
from export_scan import SAMPLED_29, release_builds
from inventory_slots import LEGACY, row_reference
from movement_evidence import Actors
from player_identity import PLAYER_STATE_GROUPS
from replication_schema import main_declarations
from wire_bits import WireError, check_typed_column

GROUP = "/Script/ShooterGame.OwnerExclusivePlayerInfo"
FIELD = "PlayerInfo"
MEMBER = (FIELD, 2773443645)
EARLY = LEGACY | release_builds("12.04 12.05")
EXTRAS = ("channel_index", "handle", "compatible_checksum")


class Link(NamedTuple):
    player: int | None
    source: str
    direct: int | None
    controller: int | None
    ordinals: list[int]
    controller_candidates: list[int]


def reconcile(controller, observations, *, witnesses=()):
    """A partial history can contradict a link even when it cannot establish one."""
    states = {state for matches in observations for state in matches}
    direct = next(iter(states)) if len(states) == 1 and all(observations) else None
    ordinals = sorted({i for matches in observations for i in matches.values()})
    known = set(witnesses)
    if controller:
        known.add(controller)
    if len(states | known) > 1:
        player, source = None, "conflict"
    elif direct:
        player, source = direct, "both" if controller else "player_info"
    else:
        player, source = controller, "controller" if controller else "unknown"
    return Link(player, source, direct, controller, ordinals, sorted(known))


class Bindings:
    def __init__(self, actors=None):
        self.actors = actors
        self.writes = defaultdict(list)

    @classmethod
    def read(cls, export, pending, manifest=None):
        if not pending or not is_file(export / "actors.parquet"):
            return cls()
        if manifest is None:
            if not is_file(export / "manifest.json"):
                return cls()
            manifest = load_manifest(export)
        build = manifest.get("replay_build")
        if build not in SAMPLED_29 or not manifest.get("net_field_export_groups"):
            return cls()
        declarations = main_declarations(manifest, paths=PLAYER_STATE_GROUPS)
        handle = 26 if build in EARLY else 29
        groups = {g for g, members in declarations.items() if members.get(handle) == MEMBER}
        if not groups:
            return cls()
        result = cls(Actors.read(export))
        for i, row in pending:
            result.observe(i, row, groups, handle)
        return result

    def observe(self, ordinal, row, groups, handle):
        state, group = row["actor_net_guid"], row["group_path"]
        opened = self.actors.on_channel(row)
        value = None
        if (opened and opened["class_path"] == group and group in groups and row["object_net_guid"] is None
                and (row["handle"], row["field_name"], row["compatible_checksum"]) == (handle, *MEMBER)):
            try:
                check_typed_column(row, "value_i64", "player_info_projection")
                value = row_reference(row)
            except WireError:
                pass
        # A clear or rejected write ends the preceding association.
        self.writes[state].append((ordinal, row["packet_id"], row["time_ms"], value))

    def prior(self, ordinal, row):
        """The target may open after the reference. Require it at the consuming row."""
        if not self.writes:
            return {}
        opened = self.actors.on_channel(row)
        if not opened or opened["class_path"] != GROUP or row["object_net_guid"] is not None:
            return {}
        result = {}
        for state, history in self.writes.items():
            index = bisect_left(history, ordinal, key=itemgetter(0))
            if index:
                i, packet, time, value = history[index - 1]
                if (value == row["actor_net_guid"] and packet <= row["packet_id"]
                        and time <= row["time_ms"] and self.actors.at(state, row)):
                    result[state] = i
        return result
