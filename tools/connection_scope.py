"""Resolve original connection-array members in one replication population.

The account strings only join a slot to a PlayerState. No output or
error from the counts-only checker includes the strings or actor IDs.
"""
from __future__ import annotations

import check_unique_ids as identity
import connection_windows as wire
from export_scan import is_u32
from hold_interactions import SPAWN, state_value
from inventory_slots import BUILDS, LEGACY, reference
from player_identity import PLAYER_STATE_GROUPS
from wire_bits import WireError, check_typed_column

OWNER = "/Script/ShooterGame.OwnerExclusivePlayerInfo"
JANUS = "/Game/GameModes/Common/BaseJanusPlayerState.BaseJanusPlayerState_C"
BASE = "/Game/GameModes/Common/BaseReplayPlayerState.BaseReplayPlayerState_C"
OBSERVER = identity.OBSERVER
GROUPS = (OWNER, JANUS, BASE, *identity.GROUPS)
ARRAY = "AllPlayersObfuscatedPlayerInformation"
MEMBERS = ((ARRAY, 1349268968), ("SubjectUniqueId", 436080552),
           ("bIsAfk", 2128726062), ("ConnectionStatus", 2394924769))
OWNER_FIELD = ("Owner", 1022089157)
PREFIX = "++Ares-Core+release-"


def routes(build):
    """Measured zero-based parent handles for one exact replay build."""
    if build not in BUILDS:
        raise WireError("connection_build")
    version = build.removeprefix(PREFIX)
    if build in LEGACY:
        return {OWNER: 50, JANUS: 26}
    if version in ("12.04", "12.05", "12.06"):
        return {OWNER: 47, JANUS: 29 if version == "12.06" else 26}
    if version in ("12.10", "12.11", "13.00"):
        return {OWNER: 47}
    if version == "13.04":
        return {OWNER: 47, BASE: 29, OBSERVER: 29}
    return {OWNER: 47, BASE: 29}


def _actor(value):
    return type(value) is int and 0 < value < 1 << 32 and not value & 1


def roster(players):
    """Manifest order is also the order used for the rotated control."""
    result = {}
    for item in players:
        actor, account = item["actor_net_guid"], item["subject"]
        if (not _actor(actor) or actor in result or not wire.is_account(account)
                or account in result.values()):
            raise WireError("connection_roster")
        result[actor] = account
    if not 1 <= len(result) <= 11:
        raise WireError("connection_roster")
    return result


class Scope:
    """Check actors, declarations and identities in main or one checkpoint.

    Matching two Owner references uses the entire scope. A PlayerState
    can arrive later within the same checkpoint. The chronological reader
    tracks prior writes separately.
    """
    def __init__(self, build, index, declarations, actors, players, fields):
        self.routes = routes(build)
        self.build, self.index, self.actors = build, index, actors
        if (index is not None and not is_u32(index)) or index not in declarations:
            raise WireError("connection_scope")
        self.declared = declarations[index].members
        self.players = players
        self.observer = None
        self.controllers = {}
        self.clears = []
        self._accounts = {}
        unique, subjects = {}, {}
        writers = set()
        for field in fields:
            group, name = field["group_path"], field["field_name"]
            if name in identity.FIELDS and group in identity.GROUPS:
                self._origin(field)
                key = field["actor_net_guid"], group
                entries = unique if name == "UniqueId" else subjects
                if key in entries:
                    raise WireError("connection_repeated_id")
                if name == "UniqueId":
                    identity._identity(field, declarations)
                    check_typed_column(field, "value_str", "connection_id_columns")
                    entries[key] = identity.decode_checked(field["raw_bits"], field["bit_count"], field["value_str"])
                else:
                    entries[key] = identity._subject(field, declarations)
            elif name == "Owner" and group in GROUPS:
                guid = self.reference(field)
                if guid and group in PLAYER_STATE_GROUPS:
                    actor = field["actor_net_guid"]
                    prior = self.controllers.setdefault(guid, actor)
                    if prior != actor or actor not in players:
                        raise WireError("connection_controller")
            elif name == SPAWN and group in PLAYER_STATE_GROUPS:
                if field["actor_net_guid"] not in players:
                    raise WireError("connection_spawn")
                if not self.reference(field):
                    self.clears.append((field["time_ms"], field["actor_net_guid"]))
            elif name != ARRAY:
                continue
            writers.add(field["actor_net_guid"])
        # A view can precede its controller assignment within the same checkpoint.
        if writers.intersection(self.controllers):
            raise WireError("connection_controller")
        if unique != subjects:
            raise WireError("connection_identity")
        for (state, group), account in unique.items():
            if account in self._accounts:
                raise WireError("connection_duplicate")
            if group == OBSERVER:
                if (build not in identity.OBSERVER_BUILDS or self.observer is not None
                        or state in players or account in players.values()):
                    raise WireError("connection_observer")
                self.observer = account
            elif players.get(state) != account:
                raise WireError("connection_player")
            self._accounts[account] = state
        if any(self._accounts.get(s) != a for a, s in players.items()):
            raise WireError("connection_missing_player")

    def _origin(self, row):
        actor = row["actor_net_guid"]
        index = row.get("checkpoint_index")
        if (not _actor(actor) or index != self.index or (index is not None and not is_u32(index))
                or row["object_net_guid"] is not None
                or any(not is_u32(row[k]) for k in
                       ("packet_id", "time_ms", "channel_index", "handle", "compatible_checksum", "bit_count"))):
            raise WireError("connection_origin")
        opened = self.actors.on_channel(row)
        if not opened or opened["class_path"] != row["group_path"]:
            raise WireError("connection_actor")
        if actor in self.controllers:
            raise WireError("connection_controller")

    def reference(self, row):
        self._origin(row)
        typed = row["value_i64"]
        if (any(row[k] is not None for k in ("value_bool", "value_str", "value_f64"))
                or typed is not None and type(typed) is not int or row["bit_count"] not in (8, 16, 24)):
            raise WireError("connection_reference")
        if row["field_name"] == SPAWN:
            guid = state_value(row, self.declared, self.build)
        else:
            if ((row["field_name"], row["compatible_checksum"]) != OWNER_FIELD or row["handle"] != 11
                    or self.declared.get(row["group_path"], {}).get(11) != OWNER_FIELD):
                raise WireError("connection_owner")
            guid = reference(row["raw_bits"], row["bit_count"], typed)
        if guid & 1:
            raise WireError("connection_static")
        return guid

    def decode(self, row):
        """Verify the parent before returning only local actor references."""
        self._origin(row)
        group, h = row["group_path"], row["handle"]
        if (h != self.routes.get(group) or (row["field_name"], row["compatible_checksum"]) != MEMBERS[0]
                or any(row[k] is not None for k in ("value_bool", "value_f64", "value_i64", "value_str"))):
            raise WireError("connection_parent")
        declared = self.declared.get(group, {})
        for offset, member in enumerate(MEMBERS):
            if group == OBSERVER and offset in (1, 2):
                if h + offset in declared:
                    raise WireError("connection_observer_declaration")
            elif declared.get(h + offset) != member:
                raise WireError("connection_declaration")
        args = row["raw_bits"], row["bit_count"], h
        if self.observer is not None:
            size, changes = wire.decode_with_observer(*args, self.build, self.observer)
        elif len(self.players) == 11:
            size, changes = wire.decode_with_roster(*args, self.build, tuple(self.players.values()))
        else:
            size, changes = wire.decode(*args)
        if group == OBSERVER:
            # A lone status is present on one observer checkpoint. No
            # player identity is implied by this array position.
            if (self.index is None or self.observer is None or row["actor_net_guid"] != self._accounts[self.observer]
                    or size != 11 or changes != [dict(index=5, subject=None, afk=None, status=2)]):
                raise WireError("connection_observer_window")
        for change in changes:
            subject = change.pop("subject")
            if subject is not None and subject not in self._accounts:
                raise WireError("connection_unknown_subject")
            if (subject is not None and change["afk"] is not None and change["status"] is None
                    and (group != BASE or self.build != PREFIX + "13.05" or self.index is not None)):
                raise WireError("connection_unmeasured_members")
            change["player"] = self._accounts.get(subject)
        return size, changes
