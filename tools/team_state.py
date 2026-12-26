"""Team components, roster references and sparse role, score and loadout writes.

The pre-13.02 arrays refer to team components on the game state. Later
builds add a pair of team actors. The player's one-byte team code stays
on the BombTeam component in both layouts.
"""
from __future__ import annotations

from continuous_values import scalar, small
from export_scan import is_u32
from inventory_slots import BUILDS, LEGACY, reference
from player_identity import PLAYER_STATE_GROUPS
from wire_bits import InputError, WireError, check_typed_column, parse_array, same_coordinates

GAME = ("/Game/GameModes/Bomb/BombGameState.BombGameState_C",
        "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/"
        "Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C")
BASE = "/Script/ShooterGame.BaseTeamState"
INFO = "/Script/ShooterGame.TeamExclusiveTeamInfo"
TEAM = "/Script/ShooterGame.BombTeamComponent"
NAMES = ("RedTeam", "BlueTeam")
PREFIX = "++Ares-Core+release-"
EARLY = LEGACY | {PREFIX + s for s in ("12.04", "12.05")}
INLINE = EARLY | {PREFIX + s for s in ("12.06", "12.07", "12.08", "12.09", "12.10", "12.11", "13.00", "13.01")}
THIRD = {PREFIX + "12.10", PREFIX + "12.11"}
TRANSITION = PREFIX + "13.02"
BEFORE_POINTS = {TRANSITION, PREFIX + "13.04"}
ARRAYS = {
    "TeamComponents": (("241", 3093653748, "TeamComponent"), ("InitialRole", 3499119048, "InitialRole"),
                       ("TeamRole", 1663795092, "TeamRole"), ("Wins", 2082629650, "Wins"),
                       ("Points", 2410616530, "Points")),
    "TeamEconomy": (("241", 2657880584, "TeamComponent"), ("LoadoutValue", 2405257731, "LoadoutValue"),
                    ("AverageLoadoutValue", 2984060070, "AverageLoadoutValue")),
    "TeamStates": (("TeamStates", 3930476181, "TeamState"),),
    "TeamPlayerStates": (("TeamPlayerStates", 3871860030, "PlayerState"),),
}
COUNTERS = ("Wins", "Points", "WinningTeamPoints", "LoadoutValue", "AverageLoadoutValue")
BASE_SLOTS = {14: ("TeamPlayerStates", 980191012), 17: ("TeamComponent", 2617938597),
              18: ("InitialRole", 17080206), 19: ("TeamRole", 3396208747),
              20: ("Wins", 1645329855), 21: ("Points", 438473869)}
LOADOUT = (("LoadoutValue", 24429805), ("AverageLoadoutValue", 2482043809),
           ("TeamExclusiveTeamInfo", 2223100799))
INFO_SLOTS = {11: ("Owner", 1022089157), 14: ("TeamState", 3819052822)}
BASE_NAMES = {name for name, _ in (*BASE_SLOTS.values(), *LOADOUT)}
GAME_NAMES = {"TeamEconomy", "TeamComponents", "TeamStates", "WinningTeam", "WinningTeamPoints"}


def relevant(row):
    group, name = row["group_path"], row["field_name"]
    return (group == TEAM or (group in GAME and name in GAME_NAMES)
            or (group == BASE and name in BASE_NAMES) or (group == INFO and name in ("Owner", "TeamState"))
            or (group in PLAYER_STATE_GROUPS and name == "AssignedTeamState"))


def _extended_roster(capacity, fields):
    """The extra TeamPlayerStates writes seen on 13.02.

    Two replays initialize both teams at length eleven, then repeat
    each null suffix. The five or six distinct PlayerState references
    agree with AssignedTeamState. One state has no observed body.
    """
    if 11 <= capacity <= 13 and fields == [(capacity - 1, 15, 8, b"\0")]:
        return True
    if capacity != 11:
        return False
    for n in (5, 6):
        suffix = [(i, 15, 8, b"\0") for i in range(n, 11)]
        if fields == suffix:
            return True
        if fields[n:] == suffix:
            # parse_array already checked index bounds, handles, and
            # uniqueness. _scalar verifies each reference below.
            return (all(width == 16 for _, _, width, _ in fields[:n])
                    and len({raw for _, _, _, raw in fields[:n]}) == n)
    return False


def _slots(build):
    game = {50: ("WinningTeam", 2491438094)}
    slots = {g: game for g in GAME}
    slots[TEAM] = {3 if build in THIRD else 2: ("241", 965928656)}
    if build in INLINE:
        first = 52 if build in EARLY else 55
        game.update({first: ("TeamEconomy", 338800366), first + 5: ("TeamComponents", 3860219720)})
    else:
        game[52 if build == TRANSITION else 53] = ("TeamStates", 929598027)
        if build != TRANSITION:
            game[51] = ("WinningTeamPoints", 4138790570)
        slots.update({ps: {26: ("AssignedTeamState", 2746033454)} for ps in PLAYER_STATE_GROUPS})
        slots[BASE] = BASE_SLOTS | dict(enumerate(LOADOUT, 22 if build in BEFORE_POINTS else 23))
        slots[INFO] = INFO_SLOTS
    return slots


class Decoder:
    def __init__(self, build, declared, registry, actors):
        self.build, self.declared, self.registry, self.actors = build, declared, registry, actors
        self.slots = _slots(build)

    def component(self, guid):
        if not is_u32(guid) or not guid or guid & 1:
            raise WireError("team_component")
        name, parent = self.registry.get(guid, (None, None))
        game = self.actors.opens.get(parent)
        if (name not in NAMES or not is_u32(parent) or not parent or parent & 1 or parent == guid
                or not game or parent in self.actors.conflicts or game["class_path"] not in GAME):
            raise WireError("team_component")
        return name, parent

    def _scalar(self, row, name, index=None):
        if name in COUNTERS:
            value = scalar(row, "<i", "value_i64")
            if value < 0:
                raise WireError("team_counter")
            return value
        if name in ("InitialRole", "TeamRole", "241"):
            code = name == "241"
            value = small(row, 8 if code else 3, "value_i64")
            if value not in ((0, 1) if code else (1, 2)):
                raise WireError("team_code")
            return value
        value = reference(row["raw_bits"], row["bit_count"], row["value_i64"])
        if value & 1 or value == row["actor_net_guid"]:
            raise WireError("team_reference")
        if name in ("TeamComponent", "WinningTeam"):
            label, game = self.component(value)
            if ((index is not None and label != NAMES[index])
                    or (row["group_path"] in GAME and game != row["actor_net_guid"])):
                raise WireError("team_game")
        return value

    def _array(self, row, declared):
        h, name = row["handle"], row["field_name"]
        known = dict(enumerate(ARRAYS[name], h + 1))
        try:
            capacity, count, fields = parse_array(row["raw_bits"], row["bit_count"], set(known), canonical=True)
        except InputError as exc:
            raise WireError("team_array") from exc
        if name == "TeamPlayerStates":
            valid_size = 1 <= capacity <= 10 or (
                self.build == TRANSITION and _extended_roster(capacity, fields))
        else:
            valid_size = capacity == 2
        if row["value_i64"] is not None or not valid_size or not count:
            raise WireError("team_size")
        items = {}
        last = (-1, -1)
        for index, slot, width, raw in fields:
            field, checksum, key = known[slot]
            if last >= (index, slot) or declared.get(slot) != (field, checksum):
                raise WireError("team_member")
            last = index, slot
            leaf = {**row, "raw_bits": raw, "bit_count": width}
            items.setdefault(index, {"index": index})[key] = self._scalar(leaf, key, index)
        if len(items) != count:
            raise WireError("team_empty_member")
        if name == "TeamStates":
            targets = {item["TeamState"] for item in items.values()}
            if len(targets) != 2 or 0 in targets:
                raise WireError("team_states")
        return {"length": capacity, "items": list(items.values())}

    def decode(self, row):
        if not same_coordinates(row, row):
            raise WireError("team_coordinates")
        group, h, name = row["group_path"], row["handle"], row["field_name"]
        actor, obj = row["actor_net_guid"], row["object_net_guid"]
        opened = self.actors.on_channel(row)
        if not opened or actor & 1 or self.build not in BUILDS:
            raise WireError("team_actor")
        if group == TEAM:
            if (not obj or obj & 1 or self.registry.get(obj) != ("BombTeam", actor)
                    or opened["class_path"] not in PLAYER_STATE_GROUPS):
                raise WireError("team_player")
        elif opened["class_path"] != group or obj is not None:
            raise WireError("team_origin")
        actual = name, row["compatible_checksum"]
        declared = self.declared.get(group, {})
        if self.slots.get(group, {}).get(h) != actual or declared.get(h) != actual:
            raise WireError("team_declaration")
        check_typed_column(row, "value_i64", "team_columns")
        return self._array(row, declared) if name in ARRAYS else self._scalar(row, name)
