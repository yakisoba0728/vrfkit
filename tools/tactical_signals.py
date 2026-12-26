"""Decode main-stream kill notifications, death sightings and round transitions.

A notification, a damage call and a death event have separate identities.
These readers retain physical row ranges so a downstream join can leave
every candidate visible, including unmatched and simultaneous calls.
"""
from __future__ import annotations

import struct

from combat_reports import _typed
from continuous_effects import SUFFIX, parameters, same_coordinates, signature
from continuous_values import scalar, small, transform
from controlled_pawns import PAWNS
from export_scan import release_builds
from inventory_slots import BUILDS, row_reference
from life_calls import EARLY, route
from player_identity import PLAYER_STATE_GROUPS
from resource_respawns import DIRECT, OBSERVED
from team_state import GAME
from wire_bits import PROPERTY_SUFFIX, InputError, WireError, parse_array, require_field_clock, require_u32_keys

KILL = "MulticastNotifyKilledEnemy"
ALARM = "SoundTheAlarm"
END = "MulticastEndRound"
PHASE = "MulticastSetPhase"
SIGHTINGS = "SpottedCharactersOnDeath"
ACTIVE = "bUltimateActive"
_ACTIVE_212 = release_builds("11.06 11.07 11.08 11.09 11.10")
_ACTIVE_197 = release_builds("11.11 12.00 12.01 12.02 12.03 12.04 12.05")
CALLER = ALARM + ".CallingCharacter"
SCORE = "/Script/ShooterGame.PlayerScoreComponent"
CLUTCH = ("/Game/ClutchCeremony.ClutchCeremony_C", "/Game/Ceremonies/ClutchCeremony.ClutchCeremony_C")
PARAMETERS = {
    KILL: ("/Script/ShooterGame.ShooterCharacter:" + KILL,
           {0: ("KillerCharacter", 2200017198), 1: ("KilledCharacter", 2683740638),
            2: ("MultikillLevel", 3473214547)}),
    # Swiftplay declares the same parameters on the Bomb game state.
    ALARM: (GAME[0] + ":" + ALARM, {0: (SIGHTINGS, 3592556648), 4: ("CallingCharacter", 2073560626)}),
    END: ("/Script/ShooterGame.ShooterGameState:" + END,
          {0: ("NewRoundNumber", 4009389030), 1: ("Type", 3239582843), 2: ("TeamsOnMatchPoint", 3749552011)}),
    PHASE: ("/Script/ShooterGame.ShooterGameState:" + PHASE, {0: ("NewPhase", 3954716686)}),
}
SPOTTED = {1: ("SpottedCharacter", 2283422916), 2: ("CharacterPosition", 18986202)}
PROPERTIES = {
    ACTIVE: (PLAYER_STATE_GROUPS, (197, 200, 212), 451234599),
    "PlayerScoreComponent": (PLAYER_STATE_GROUPS, (34, 37), 2775027286),
    "Score": ((SCORE,), (2,), 2734335126),
    "ChosenCeremonyForRound": (GAME, (89, 96, 107, 108, 115, 116, 119, 122), 821289304),
    "ClutchPlayer": (CLUTCH, (15,), 829915424),
    "bShouldDisplayCeremony": (CLUTCH, (14,), 2636440541),
}
HEADS = {KILL + ".KillerCharacter", END + ".NewRoundNumber", PHASE + ".NewPhase"}


def calls(rows):
    """CallingCharacter terminates the call even when its optional array is absent."""
    group, previous = [], None
    for i, row in rows:
        name = row["field_name"] or ""
        kind = name.partition(".")[0]
        if group and (i != group[-1][0] + 1 or kind != previous or name in HEADS):
            yield group
            group = []
        group.append((i, row))
        previous = kind
        if kind not in PARAMETERS or name == CALLER:
            yield group
            group = []
    if group:
        yield group


def _ref(row):
    _typed(row, "value_i64")
    return row_reference(row)


def _number(row):
    _typed(row, "value_i64")
    value = scalar(row, "<i", "value_i64")
    if value < 0:
        raise WireError("negative_number")
    return value


def _actor(roster, row):
    actor = row["actor_net_guid"]
    opened = roster.actors.on_channel(row)
    if not opened or actor & 1:
        raise WireError("actor")
    return opened["class_path"]


def _character(roster, row):
    actor = _ref(row)
    opened = roster.actors.at(actor, row)
    if not opened or actor & 1 or opened["class_path"] not in DIRECT:
        raise WireError("character")
    return actor


def _property(roster, name, row):
    actor = row["actor_net_guid"]
    group, h, obj = row["group_path"], row["handle"], row["object_net_guid"]
    groups, handles, crc = PROPERTIES[name]
    if (group not in groups or h not in handles or row["compatible_checksum"] != crc
            or roster.declared.get(group, {}).get(h) != (name, crc)):
        raise WireError("declaration")
    path = _actor(roster, row)
    if name != "Score" and (path != group or obj is not None):
        raise WireError("property_owner")
    if name == ACTIVE:
        slot = 212 if roster.build in _ACTIVE_212 else 197 if roster.build in _ACTIVE_197 else 200
        if roster.build not in OBSERVED or h != slot or actor not in roster.states:
            raise WireError("ultimate_slot")
    if name in ("bShouldDisplayCeremony", ACTIVE):
        _typed(row, "value_bool")
        return {"value": bool(small(row, 1, "value_bool"))}
    if name in ("Score", "PlayerScoreComponent"):
        component = obj if name == "Score" else _ref(row)
        if (path not in PLAYER_STATE_GROUPS or not component or component & 1 or component == actor
                or roster.registry.get(component) != ("PlayerScoreComponent", actor)):
            raise WireError("score_owner")
        return {"component_net_guid": component, "value": _number(row) if name == "Score" else component}
    value = _ref(row)
    if value:
        target = roster.actors.at(value, row)
        if not target or value & 1 or (name == "ClutchPlayer" and value not in roster.states):
            raise WireError("ceremony_actor")
        if name == "ChosenCeremonyForRound":
            path = target["class_path"]
            if not path.endswith("Ceremony_C"):
                raise WireError("ceremony_class")
            return {"value": value, "ceremony": path.rsplit(".", 1)[-1]}
    return {"value": value}


def _array(row, allowed):
    _typed(row, None)
    try:
        n, entries, leaves = parse_array(row["raw_bits"], row["bit_count"], allowed, canonical=True)
    except InputError as exc:
        raise WireError("array") from exc
    if n != entries or len(leaves) != n * len(allowed):
        raise WireError("array_size")
    return leaves


def _spots(roster, children, parent, declared):
    for h, (label, crc) in SPOTTED.items():
        rendered, checksum = declared.get(h, ("", None))
        if checksum != crc or not rendered.startswith(label) or not PROPERTY_SUFFIX.fullmatch(rendered[len(label):]):
            raise WireError("sighting_declaration")
    leaves = _array(parent, SPOTTED)
    if len(leaves) != len(children):
        raise WireError("sighting_rows")
    seen, result = set(), []
    for k, ((ordinal, row), (index, h, width, raw)) in enumerate(zip(children, leaves)):
        name = "SpottedCharacter" if h == 1 else "CharacterPosition"
        expected = f"{ALARM}.{SIGHTINGS}[{index}].{name}"
        if ((index, h) != (k // 2, 1 + k % 2) or row["field_name"] != expected
                or row["compatible_checksum"] is not None or not same_coordinates(row, parent)
                or row["bit_count"] != width or row["raw_bits"] != raw):
            raise WireError("sighting_child")
        if h == 1:
            character = _character(roster, row)
            if character in seen:
                raise WireError("repeated_sighting")
            seen.add(character)
            result.append({"character_net_guid": character, "character_row_ordinal": ordinal})
        else:
            _typed(row, "value_str")
            result[-1].update(position=transform(row), position_row_ordinal=ordinal)
    return result


def _alarm(roster, rows, sig, declared):
    route(roster, rows[0][1], ALARM, 4, 2360888472)
    args = parameters(rows[-2:], sig, {"CallingCharacter"})
    spots = None
    if SIGHTINGS in args:
        spots = _spots(roster, rows[:-2], args[SIGHTINGS], declared)
    return {"caller_net_guid": _character(roster, args["CallingCharacter"]), "sightings": spots}


def _notification(roster, rows, sig):
    first = rows[0][1]
    path = _actor(roster, first)
    group, h = first["group_path"], first["handle"]
    if (path not in DIRECT and path not in PAWNS or group != path + SUFFIX or h not in (8, 9, 10, 11)
            or roster.declared.get(group, {}).get(h) != (KILL, 3815993089)
            or first["object_net_guid"] is not None):
        raise WireError("notification_route")
    args = parameters(rows, sig, {"KillerCharacter", "KilledCharacter"})
    # A controlled pawn or Clove's post-death form can send this RPC.
    # Only the independent damage record supplies player kill credit.
    killer = _ref(args["KillerCharacter"])
    if killer != first["actor_net_guid"]:
        raise WireError("notification_killer")
    return {"killer_net_guid": killer, "controlled_pawn": path in PAWNS,
            "killed_net_guid": _character(roster, args["KilledCharacter"]),
            "multikill_level": _number(args["MultikillLevel"]) if "MultikillLevel" in args else None}


def _transition(roster, rows, sig, declared):
    route(roster, rows[0][1], END, 14, 838897005)
    args = parameters(rows, sig, {"NewRoundNumber"})
    kind = teams = None
    if "Type" in args:
        _typed(args["Type"], None)
        kind = small(args["Type"], 3, "value_i64")
    if "TeamsOnMatchPoint" in args:
        if declared.get(3) != ("TeamsOnMatchPoint", 3383395063):
            raise WireError("match_point_declaration")
        teams = []
        for index, _, width, raw in _array(args["TeamsOnMatchPoint"], {3}):
            if index != len(teams) or width != 32:
                raise WireError("match_point_member")
            teams.append(struct.unpack("<i", raw)[0])
    return {"new_round_number": _number(args["NewRoundNumber"]), "type_code": kind,
            "teams_on_match_point": teams}


def decode(roster, rows):
    """One complete main-stream observation. Unknown layouts reject the entire window."""
    start, first = rows[0]
    for i, row in rows:
        require_field_clock(i, row)
        require_u32_keys(i, row, "fields", "actor_net_guid", "channel_index", "handle", "bit_count")
        for key in ("object_net_guid", "compatible_checksum"):
            if row[key] is not None:
                require_u32_keys(i, row, "fields", key)
    name = (first["field_name"] or "").partition(".")[0]
    if (roster.build not in BUILDS or name in (KILL, ALARM) and roster.build not in OBSERVED
            or any(i != start + k for k, (i, _) in enumerate(rows))):
        raise WireError("scope")
    if name in PROPERTIES and len(rows) == 1 and first["field_name"] == name:
        values = _property(roster, name, first)
    elif name in PARAMETERS:
        path, expected = PARAMETERS[name]
        declared = roster.declared.get(path, {})
        sig = signature(name, expected, declared)
        if name == PHASE:
            handle = 23 if roster.build.removeprefix("++Ares-Core+release-") in EARLY else 25
            route(roster, first, PHASE, handle, 1520891497)
            phase = parameters(rows, sig, {"NewPhase"})["NewPhase"]
            _typed(phase, "value_i64")
            values = {"value": small(phase, 8, "value_i64")}
        elif name == END:
            values = _transition(roster, rows, sig, declared)
        elif name == KILL:
            values = _notification(roster, rows, sig)
        else:
            values = _alarm(roster, rows, sig, declared)
    else:
        raise WireError("signal")
    return {"first_row_ordinal": start, "last_row_ordinal": rows[-1][0], "name": name,
            "time_ms": first["time_ms"], "packet_id": first["packet_id"],
            "actor_net_guid": first["actor_net_guid"], **values}
