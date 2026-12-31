"""Bind controller parameter pairs to the preceding state and slot observations."""
from __future__ import annotations

from collections import Counter, defaultdict

from ..wire import (ACTOR_COORDINATES, GROUP_COORDINATES, WireError,
                    has_other_typed, is_u32, raw_hex, require_u32_keys, valid_window)
from .hold_interactions import SPAWN
from .input_event import BUILDS, decode
from .inventory_slots import SLOT_FIELDS, InventoryState, row_reference
from .player_identity import PLAYER_STATE_GROUPS
from .reader import match_labels

CONTROLLER = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C_ClassNetCache"
CAPTURE = "ClientReplayReceiveInputEventProcessingCapture"
ARGS = "/Script/ShooterGame.ReplayPlayerController:" + CAPTURE
PLAYER, DATA = CAPTURE + ".PlayerID", CAPTURE + ".InputEventData"
ID_CRC, DATA_CRC = 2396673102, 2690731358
NAMES = {PLAYER, DATA, "PlayerId", SPAWN, *(name for _, name in SLOT_FIELDS)}


def _classes(source):
    result = {}
    rows = source.records("actors", ("event", "actor_net_guid", "class_path"),
                          select=match_labels("event", ["open"]), text=("event", "class_path"))
    for i, row in rows:
        require_u32_keys(i, row, "actors", "actor_net_guid")
        actor, path = row["actor_net_guid"], row["class_path"]
        if result.setdefault(actor, path) != path:
            result[actor] = None
    return result


def _player(row):
    if not valid_window(row["raw_bits"], row["bit_count"]):
        raise WireError("invalid_window")
    if row["bit_count"] != 32 or not is_u32(row["compatible_checksum"]) or row["compatible_checksum"] != ID_CRC:
        raise WireError("player_id_identity")
    number = int.from_bytes(row["raw_bits"], "little", signed=True)
    typed = row["value_i64"]
    if has_other_typed(row) or typed is not None and (type(typed) is not int or typed != number):
        raise WireError("player_id_disagreement")
    return number


def _identity(pair):
    if not pair:
        return None
    ordinal, row = pair
    return dict(physical_row_ordinal=ordinal, handle=row["handle"], compatible_checksum=row["compatible_checksum"],
                bit_count=row["bit_count"], raw_bits_hex=raw_hex(row["raw_bits"]))


class Characters:
    def __init__(self):
        self.claims = defaultdict(dict)
        self.identifiers, self.characters = {}, {}

    def observe(self, ordinal, row):
        actor, is_id = row["actor_net_guid"], row["field_name"] == "PlayerId"
        if is_id:
            if actor in self.identifiers:
                del self.claims[self.identifiers.pop(actor)][actor]
        else:
            self.characters.pop(actor, None)
        if not actor or row["object_net_guid"] is not None or not all(is_u32(row[k]) for k in ACTOR_COORDINATES):
            raise WireError("state_coordinates")
        clock = row["time_ms"], row["packet_id"]
        if is_id:
            if not is_u32(row["handle"]) or row["handle"] != 14:
                raise WireError("state_id_handle")
            number = self.identifiers[actor] = _player(row)
            self.claims[number][actor] = ordinal, clock
        else:
            if (not is_u32(row["handle"]) or not is_u32(row["compatible_checksum"])
                    or (row["handle"], row["compatible_checksum"]) != (198, 1413303948)):
                raise WireError("spawn_identity")
            if has_other_typed(row):
                raise WireError("reference_disagreement")
            self.characters[actor] = ordinal, clock, row_reference(row)

    def lookup(self, number, row):
        def precedes(clock):
            return clock[0] <= row["time_ms"] and clock[1] <= row["packet_id"]

        claims = self.claims.get(number)
        if not claims:
            return dict(status="unknown_player_id")
        if len(claims) > 1:
            return dict(status="ambiguous_player_id")
        (actor, (i, clock)), = claims.items()
        if not precedes(clock):
            return dict(status="unknown_player_id")
        result = dict(state_net_guid=actor, state_id_row_ordinal=i)
        body = self.characters.get(actor)
        if not body or not precedes(body[1]):
            return dict(result, status="no_character_observed")
        return dict(result, character_net_guid=body[2], spawn_row_ordinal=body[0],
                    status="mapped" if body[2] else "cleared")


class Inputs:
    def __init__(self, source, declared):
        self.source = source
        self.valid = (declared.get(CONTROLLER, {}).get(0) == (CAPTURE, 1158893449)
                      and declared.get(ARGS, {}).get(0) == ("PlayerID", ID_CRC)
                      and declared.get(ARGS, {}).get(1) == ("InputEventData", DATA_CRC))
        self.classes = _classes(source)
        self.actors, self.inventory = Characters(), InventoryState()
        self.errors = Counter()
        self.calls = 0

    def _decode(self, player, data):
        if self.source.build not in BUILDS:
            raise WireError("unvalidated_build")
        if not self.valid:
            raise WireError("rpc_declaration")
        if (player["group_path"] != CONTROLLER
                or type(player["handle"]) is not int or player["handle"] != 0
                or type(data["handle"]) is not int or data["handle"] != 0
                or not is_u32(data["compatible_checksum"]) or data["compatible_checksum"] != DATA_CRC):
            raise WireError("route_identity")
        obj = player["object_net_guid"]
        if (not is_u32(player["time_ms"]) or not is_u32(player["packet_id"])
                or not is_u32(player["channel_index"]) or not is_u32(player["actor_net_guid"])
                or obj is not None and not is_u32(obj)
                or obj and obj == player["actor_net_guid"]):
            raise WireError("capture_coordinates")
        number = _player(player)
        if (data["value_i64"] is not None or data["value_f64"] is not None
                or data["value_bool"] is not None or data["value_str"] is not None):
            raise WireError("input_data_overlay")
        return number, decode(data["raw_bits"], data["bit_count"], self.source.build)

    def _associate(self, player, number, action):
        link = self.actors.lookup(number, player)
        slot = None
        if action["tag"] in (4, 8):
            item = action["item_net_guid"]
            action["item_class"] = self.classes.get(item) if item else None
        if action["tag"] == 1 and link["status"] == "mapped":
            slot = self.inventory.lookup(link["character_net_guid"], action["slot"], action["item_index"],
                                         at=(player["time_ms"], player["packet_id"]))
            item = slot.get("item_net_guid")
            slot["item_class"] = self.classes.get(item) if item else None
        return link, slot

    def _call(self, player, data, want=None):
        self.calls += 1
        row = (player or data)[1]
        try:
            if player is None:
                raise WireError("missing_player_id")
            if data is None:
                raise WireError("missing_data")
            number, action = self._decode(player[1], data[1])
            if want is not None and not want(action):
                return None
            link, slot = self._associate(player[1], number, action)
            status = "decoded"
        except WireError as exc:
            status = str(exc)
            number = link = action = slot = None
        return dict(identity={k: row[k] for k in GROUP_COORDINATES}, player_parameter=_identity(player),
                    data_parameter=_identity(data), player_id=number, association=link,
                    input=action, slot_observation=slot, status=status)

    def records(self, selected=None, *, want=None):
        """Validate and count every call. Join only requested actions, plus all refusals."""
        pending = None
        for ordinal, row in self.source.fields(NAMES) if selected is None else selected:
            name, path = row["field_name"], row["group_path"]
            if pending is not None:
                first, pending = pending, None
                if (name == DATA and first[0] + 1 == ordinal
                        and all(row[k] == first[1][k] for k in GROUP_COORDINATES)):
                    call = self._call(first, (ordinal, row), want)
                    if call is not None:
                        yield call
                    continue
                yield self._call(first, None)
            if name == PLAYER:
                pending = ordinal, row
            elif name == DATA:
                yield self._call(None, (ordinal, row))
            elif self.source.build in BUILDS:
                try:
                    if name in ("PlayerId", SPAWN) and path in PLAYER_STATE_GROUPS:
                        self.actors.observe(ordinal, row)
                    elif (path, name) in SLOT_FIELDS:
                        self.inventory.observe(ordinal, row, self.source.build)
                except WireError as exc:
                    self.errors[str(exc)] += 1
        if pending:
            yield self._call(pending, None)
