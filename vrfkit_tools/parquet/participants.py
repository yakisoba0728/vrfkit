"""Prior owner, instigator, spawned-body and player-state proof for a controlled pawn."""
from __future__ import annotations

from collections import defaultdict

from ..wire import WireError, check_typed_column, same_coordinates
from .inventory_slots import BUILDS, actor_ref, row_reference
from .parameters import witness
from .player_identity import PLAYER_STATE_GROUPS
from .tactical_signals import BODY_CLASSES, FORMS
from .team_state import ORDER, prior

OWNERS = set(BODY_CLASSES.values()) | set(PLAYER_STATE_GROUPS)
FORM_OWNERS = {BODY_CLASSES[p] for p in FORMS} | set(PLAYER_STATE_GROUPS)


def relevant(row, *, forms=False):
    path, key = row["group_path"], row["field_name"]
    if path in (FORMS if forms else BODY_CLASSES):
        return key in ("PlayerState", "Owner", "Instigator")
    return key == "Owner" and path in (FORM_OWNERS if forms else OWNERS)


class Possession:
    def __init__(self, roster):
        self.roster, self.history = roster, defaultdict(list)

    def _reference(self, row):
        opened = self.roster.actors.on_channel(row)
        group = row["group_path"]
        if (self.roster.build not in BUILDS or not opened or row["actor_net_guid"] & 1 or not relevant(row)
                or not same_coordinates(row, row) or opened["class_path"] != group):
            raise WireError("pawn_actor")
        check_typed_column(row, "value_i64", "pawn_reference")
        if row["field_name"] == "PlayerState":
            if (row["handle"] != 14 or row["object_net_guid"] is not None or row["compatible_checksum"] != 3964024390
                    or self.roster.declared.get(group, {}).get(14) != ("PlayerState", 3964024390)):
                raise WireError("pawn_state")
            guid = row_reference(row)
        else:
            guid = actor_ref(row, self.roster.declared)
        if guid & 1:
            raise WireError("pawn_reference")
        return guid

    def observe(self, i, row):
        try:
            value, status = self._reference(row), "decoded"
        except WireError as exc:
            value, status = None, str(exc)
        record = dict(witness(i, row, value), status=status)
        self.history[row["actor_net_guid"], row["field_name"]].append(record)
        return record

    def resolve(self, guid, row, i):
        opened = self.roster.actors.at(guid, row)
        if not opened or opened["class_path"] not in BODY_CLASSES:
            return None

        def lookup(actor, key):
            return prior(self.history.get((actor, key), ()), row, i)

        origin, identity = lookup(guid, "Instigator"), lookup(guid, "PlayerState")
        if not origin or not identity or not identity["value"]:
            return None
        pawn, state = origin["value"], identity["value"]
        source = self.roster.actors.at(pawn, row)
        if not source or source["class_path"] != BODY_CLASSES[opened["class_path"]]:
            return None
        body = self.roster.body(pawn, row, i)
        if not body or body["player_state_net_guid"] != state:
            return None
        owners = [lookup(actor, "Owner") for actor in (guid, pawn, state)]
        if any(not v for v in owners):
            return None
        shared = owners[0]["value"]
        if shared in (0, guid, pawn, state) or any(item["value"] != shared for item in owners):
            return None
        return dict(pawn_net_guid=guid, pawn_class=opened["class_path"], pawn_open_ordinal=opened["physical_row_ordinal"],
                    source_body=body, pawn_player_state_row_ordinal=ORDER(identity), instigator_row_ordinal=ORDER(origin),
                    shared_owner_net_guid=shared, pawn_owner_row_ordinal=ORDER(owners[0]),
                    body_owner_row_ordinal=ORDER(owners[1]), state_owner_row_ordinal=ORDER(owners[2]))


class Participants:
    def __init__(self, roster):
        self.roster, self.teams, self.pawns = roster, roster.teams, Possession(roster)

    def find(self, actor, row, i):
        if actor:
            pawn = self.pawns.resolve(actor, row, i)
            body = pawn["source_body"] if pawn else self.roster.body(actor, row, i)
            if body:
                team = self.teams.player(body["player_state_net_guid"], row, i)
                return dict(body=body, assignment=team, controlled_pawn=pawn)
        return None
