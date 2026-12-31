"""Team codes, sparse team deltas and fully witnessed roster membership."""
from __future__ import annotations

from bisect import bisect_left
from collections import defaultdict
from operator import itemgetter

from ..core.economy_projection import check_array
from ..wire import InputError, WireError, check_typed_column, is_u32, parse_array, same_coordinates
from .export_scan import RELEASE_PREFIX, release_builds
from .inventory_slots import BUILDS, LEGACY
from .parameters import ref, scalar, small, witness
from .player_identity import GAME, PLAYER_STATE_GROUPS
from .table_delta import check_delta

BASE = "/Script/ShooterGame.BaseTeamState"
INFO = "/Script/ShooterGame.TeamExclusiveTeamInfo"
TEAM = "/Script/ShooterGame.BombTeamComponent"
NAMES = ("RedTeam", "BlueTeam")
EARLY = LEGACY | release_builds("12.04 12.05")
INLINE = EARLY | release_builds("12.06 12.07 12.08 12.09 12.10 12.11 13.00 13.01")
THIRD = release_builds("12.10 12.11")
TRANSITION = RELEASE_PREFIX + "13.02"
BEFORE_POINTS = release_builds("13.02 13.04")
ROLES = {1: "attacker", 2: "defender"}
COST = ("LoadoutValue", "AverageLoadoutValue")
FACTS = ("InitialRole", "TeamRole", "Wins", "Points", *COST)
COUNTERS = {"Wins", "Points", "WinningTeamPoints", *COST}
ARRAYS = {
    "TeamStates": (("TeamStates", 3930476181, "TeamState"),),
    "TeamPlayerStates": (("TeamPlayerStates", 3871860030, "PlayerState"),),
    "TeamEconomy": (("241", 2657880584, "TeamComponent"), ("LoadoutValue", 2405257731, "LoadoutValue"),
                    ("AverageLoadoutValue", 2984060070, "AverageLoadoutValue")),
    "TeamComponents": (("241", 3093653748, "TeamComponent"), ("InitialRole", 3499119048, "InitialRole"),
                       ("TeamRole", 1663795092, "TeamRole"), ("Wins", 2082629650, "Wins"),
                       ("Points", 2410616530, "Points")),
}
BASE_SLOTS = {14: ("TeamPlayerStates", 980191012), 17: ("TeamComponent", 2617938597),
              18: ("InitialRole", 17080206), 19: ("TeamRole", 3396208747),
              20: ("Wins", 1645329855), 21: ("Points", 438473869)}
LOADOUT = (("LoadoutValue", 24429805), ("AverageLoadoutValue", 2482043809), ("TeamExclusiveTeamInfo", 2223100799))
INFO_SLOTS = {11: ("Owner", 1022089157), 14: ("TeamState", 3819052822)}
BASE_NAMES = {name for name, _ in (*BASE_SLOTS.values(), *LOADOUT)}
GAME_NAMES = {"WinningTeam", "TeamComponents", "TeamEconomy", "WinningTeamPoints", "TeamStates"}
ORDER = itemgetter("physical_row_ordinal")


def relevant(row):
    group, key = row["group_path"], row["field_name"]
    return (group == TEAM or group in GAME and key in GAME_NAMES or group == BASE and key in BASE_NAMES
            or group in PLAYER_STATE_GROUPS and key == "AssignedTeamState" or group == INFO and key in ("TeamState", "Owner"))


def _slots(build):
    game = {50: ("WinningTeam", 2491438094)}
    schema = {group: game for group in GAME}
    schema[TEAM] = {3 if build in THIRD else 2: ("241", 965928656)}
    if build in INLINE:
        offset = 52 if build in EARLY else 55
        game[offset] = "TeamEconomy", 338800366
        game[offset + 5] = "TeamComponents", 3860219720
    else:
        game[52 if build == TRANSITION else 53] = "TeamStates", 929598027
        if build != TRANSITION:
            game[51] = "WinningTeamPoints", 4138790570
        for path in PLAYER_STATE_GROUPS:
            schema[path] = {26: ("AssignedTeamState", 2746033454)}
        schema[BASE] = BASE_SLOTS | dict(enumerate(LOADOUT, 22 if build in BEFORE_POINTS else 23))
        schema[INFO] = INFO_SLOTS
    return schema


def _extended(length, leaves):
    if 11 <= length <= 13 and leaves == [(length - 1, 15, 8, b"\0")]:
        return True
    if length == 11:
        for n in (5, 6):
            nulls = [(i, 15, 8, b"\0") for i in range(n, length)]
            if leaves == nulls or (leaves[n:] == nulls and len({x.payload for x in leaves[:n] if x.width == 16}) == n):
                return True
    return False


class Decoder:
    def __init__(self, build, declared, registry, actors):
        self.build, self.declared, self.actors, self.registry = build, declared, actors, registry
        self.slots = _slots(build)

    def component(self, guid):
        name, outer = self.registry.get(guid, (None, None))
        opened = self.actors.opens.get(outer)
        if (not guid or not is_u32(guid) or guid & 1 or name not in NAMES or not outer or not is_u32(outer)
                or outer & 1 or outer == guid or outer in self.actors.conflicts or not opened or opened["class_path"] not in GAME):
            raise WireError("team_component")
        return name, outer

    def _read(self, row, key, index=None):
        if key in COUNTERS:
            result = scalar(row, "i")
            if result < 0:
                raise WireError("team_counter")
            return result
        if key in ("241", "TeamRole", "InitialRole"):
            code = key == "241"
            result = small(row, 8 if code else 3)
            if result not in ((0, 1) if code else ROLES):
                raise WireError("team_code")
            return result
        link = ref(row)
        if link & 1 or link == row["actor_net_guid"]:
            raise WireError("team_reference")
        if key in ("TeamComponent", "WinningTeam"):
            team, game = self.component(link)
            if (index is not None and team != NAMES[index]) or (row["group_path"] in GAME and game != row["actor_net_guid"]):
                raise WireError("team_game")
        return link

    def _array(self, row, slots):
        label = row["field_name"]
        layout = dict(enumerate(ARRAYS[label], row["handle"] + 1))
        try:
            delta = parse_array(row["raw_bits"], row["bit_count"], layout, canonical=True)
        except InputError as exc:
            raise WireError("team_array") from exc
        length, n, values = delta
        allowed = length == 2
        if label == "TeamPlayerStates":
            allowed = 1 <= length <= 10 or self.build == TRANSITION and _extended(length, values)
        if row.get("value_i64") is not None or not n or not allowed:
            raise WireError("team_size")
        result = {}
        prior = (-1, -1)
        for item in values:
            name, checksum, key = layout[item.handle]
            if item[:2] <= prior or slots.get(item.handle) != (name, checksum):
                raise WireError("team_member")
            prior = item[:2]
            leaf = dict(row, bit_count=item.width, raw_bits=item.payload, value_str=None)
            result.setdefault(item.index, {"index": item.index})[key] = self._read(leaf, key, item.index)
        if n != len(result):
            raise WireError("team_empty_member")
        if label != "TeamPlayerStates":
            def member(item):
                name, _, key = layout[item.handle]
                return name, result[item.index][key]

            check_delta(row, delta, member, "team_columns")
        if label == "TeamStates" and len({entry["TeamState"] for entry in result.values()} - {0}) != 2:
            raise WireError("team_states")
        return dict(length=length, items=list(result.values()))

    def decode(self, row):
        if not same_coordinates(row, row):
            raise WireError("team_coordinates")
        actor, component = row["actor_net_guid"], row["object_net_guid"]
        group, key, slot = row["group_path"], row["field_name"], row["handle"]
        origin = self.actors.on_channel(row)
        if self.build not in BUILDS or not origin or actor & 1:
            raise WireError("team_actor")
        if group == TEAM:
            if (not component or component & 1 or self.registry.get(component) != ("BombTeam", actor)
                    or origin["class_path"] not in PLAYER_STATE_GROUPS):
                raise WireError("team_player")
        elif component is not None or group != origin["class_path"]:
            raise WireError("team_origin")
        if key == "TeamPlayerStates":
            check_array(row, "team_columns")
            row = dict(row, value_str=None)
        declared = self.declared.get(group, {})
        if not (self.slots.get(group, {}).get(slot) == (key, row["compatible_checksum"]) == declared.get(slot)):
            raise WireError("team_declaration")
        if key not in ARRAYS or key == "TeamPlayerStates":
            check_typed_column(row, "value_i64", "team_columns")
        return self._array(row, declared) if key in ARRAYS else self._read(row, key)


def prior(series, row, i):
    index = bisect_left(series, i, key=ORDER)
    if index:
        item = series[index - 1]
        if item["value"] is not None and item["time_ms"] <= row["time_ms"] and item["packet_id"] <= row["packet_id"]:
            return item
    return None


class History:
    """Reconstruct sparse assignments using only writes preceding the requested field."""
    def __init__(self, decoder):
        self.decoder = decoder
        self.actors = decoder.actors
        self.games = [k for k, v in self.actors.opens.items() if v["class_path"] in GAME]
        self.fields, self.members = defaultdict(list), defaultdict(list)

    def observe(self, i, row):
        try:
            value, status = self.decoder.decode(row), "decoded"
        except WireError as exc:
            value, status = None, str(exc)
        entry = dict(witness(i, row, value), status=status)
        actor = row["actor_net_guid"]
        key = "241" if row["group_path"] == TEAM else row["field_name"]
        if key == "TeamPlayerStates":
            series = self.members[actor]
            states = {}
            if value:
                previous = prior(series, row, i)
                if previous:
                    states = {k: v for k, v in previous["value"].items() if k < value["length"]}
                states.update((x["index"], (x["PlayerState"], i)) for x in value["items"])
            series.append(dict(entry, value=states, length=value and value["length"]))
        elif key in ("TeamEconomy", "TeamComponents"):
            if value:
                for element in value["items"]:
                    for member, number in element.items():
                        if member != "index":
                            self.fields[actor, key, element["index"], member].append(dict(entry, value=number))
            else:
                for team in (0, 1):
                    for _, _, member in ARRAYS[key]:
                        self.fields[actor, key, team, member].append(entry)
        else:
            self.fields[actor, key].append(entry)
        return entry

    def _get(self, row, i, *key):
        value = prior(self.fields.get(key, ()), row, i)
        return (value["value"], ORDER(value)) if value else (None, None)

    def player_code(self, state, hit):
        entries = self.fields.get((state, "241"), ())
        if len({e["value"] for e in entries if e["value"] is not None}) != 1 or not self.actors.at(state, hit):
            return None
        item = prior(entries, hit, hit["first_row_ordinal"])
        return dict(row_ordinal=ORDER(item), code=item["value"]) if item else None

    def team(self, code, row, i):
        games = [actor for actor in self.games if self.actors.at(actor, row)]
        if len(games) != 1 or code not in (0, 1):
            return None
        game, state, rows = games[0], None, {}
        if self.decoder.build in INLINE:
            core, loadout = (game, "TeamComponents", code), (game, "TeamEconomy", code)
            cost, rows["EconomyComponent"] = self._get(row, i, *loadout, "TeamComponent")
        else:
            states, rows["TeamStates"] = self._get(row, i, game, "TeamStates")
            if not states:
                return None
            state = states["items"][code]["TeamState"]
            opened = self.actors.at(state, row)
            if not opened or opened["class_path"] != BASE:
                return None
            core = loadout = (state,)
        component, rows["TeamComponent"] = self._get(row, i, *core, "TeamComponent")
        if component is None or self.decoder.registry.get(component) != (NAMES[code], game):
            return None
        values = {}
        for name in FACTS:
            if name in COST and state is None and cost != component:
                values[name] = rows[name] = None
            else:
                path = loadout if name in COST else core
                values[name], rows[name] = self._get(row, i, *path, name)
        return dict(name=NAMES[code].removesuffix("Team"), role=ROLES.get(values["TeamRole"]),
                    team_component_net_guid=component, team_state_net_guid=state,
                    game_state_net_guid=game, rows=rows, **values)

    def _roster(self, state, team, row, i):
        refs, _ = self._get(row, i, team["game_state_net_guid"], "TeamStates")
        claims = []
        for target in refs["items"]:
            group = target["TeamState"]
            snapshot = prior(self.members.get(group, ()), row, i)
            if not snapshot or len(snapshot["value"]) != snapshot["length"]:
                return None
            claims.extend((group, n) for pawn, n in snapshot["value"].values() if pawn == state)
        if len(claims) == 1 and claims[0][0] == team["team_state_net_guid"]:
            return claims[0][1]
        return None

    def player(self, state, row, i):
        code, witness_row = self._get(row, i, state, "241")
        if code is None or not self.actors.at(state, row):
            return None
        group = self.team(code, row, i)
        assigned, assignment = self._get(row, i, state, "AssignedTeamState")
        member = None
        if group and self.decoder.build not in INLINE:
            member = self._roster(state, group, row, i)
            if member is None or group["team_state_net_guid"] != assigned:
                group = None
        return dict(player_state_net_guid=state, code=code, code_row_ordinal=witness_row, team=group,
                    assignment_row_ordinal=assignment, membership_row_ordinal=member,
                    basis="unresolved" if not group else "roster" if member is not None else "component")
