"""Resolve independent game-state, sighting, ceremony and kill notification evidence."""
from __future__ import annotations

import struct
from collections.abc import Iterable, Iterator

from ..core.economy_projection import check_array
from ..wire import (PROPERTY_SUFFIX, InputError, WireError, check_typed_column, parse_array,
                    require_u32_keys, same_coordinates)
from .ability_classes import CHARACTER_CLASSES
from .export_scan import RELEASE_PREFIX, SAMPLED_12_10_TO_13_00, character_asset
from .hold_interactions import ACTIVE, state_routes
from .inventory_slots import BUILDS
from .parameters import CACHE, Run, parameters, ref, scalar, small, split_calls, transform
from .player_identity import GAME, PLAYER_STATE_GROUPS
from .roster import Roster
from .table_delta import check_delta

OBSERVED = BUILDS - SAMPLED_12_10_TO_13_00
DIRECT = frozenset(CHARACTER_CLASSES)
FORMS = {character_asset(key) for key in (
    "Smonk/Smonk_PostDeath_PC", "Rift/S0/Ability_X/WorldTargeting/Rift_TargetingForm_PC")}
PAWNS = FORMS | {character_asset(key) for key in (
    "Hunter/S0/Ability_E/Drone/Pawn_Hunter_E_Drone", "Guide/S0/Ability_Q/Pawn_Guide_Q_PossessableScout",
    "Gumshoe/S0/Ability_Q/Pawn_Gumshoe_Q_PossessableCamera", "Gumshoe/S0/Ability_E/Pawn_Gumshoe_E_PossessableCamera",
    "Cashew/S0/Ability_4/Pawn_Cashew_4_Spider_LockOn", "AggroBot/S0/Ability_X/Pawn_Aggrobot_RollyPolly")}
BODY_CLASSES = {path: character_asset(agent + "/" + agent + "_PC")
                for path in PAWNS for agent in [path.split("/")[3]]}
SCORE = "/Script/ShooterGame.PlayerScoreComponent"
CLUTCH = tuple(f"/Game/{part}ClutchCeremony.ClutchCeremony_C" for part in ("", "Ceremonies/"))
KILL, ALARM = "MulticastNotifyKilledEnemy", "SoundTheAlarm"
END, PHASE = "MulticastEndRound", "MulticastSetPhase"
SIGHTINGS = "SpottedCharactersOnDeath"
CALLER = ALARM + ".CallingCharacter"
SCOPE = "/Script/ShooterGame.ShooterGameState:"
PARAMETERS = {
    PHASE: (SCOPE + PHASE, {0: ("NewPhase", 3954716686)}),
    END: (SCOPE + END, {0: ("NewRoundNumber", 4009389030), 1: ("Type", 3239582843),
                        2: ("TeamsOnMatchPoint", 3749552011)}),
    KILL: ("/Script/ShooterGame.ShooterCharacter:" + KILL,
           {0: ("KillerCharacter", 2200017198), 1: ("KilledCharacter", 2683740638), 2: ("MultikillLevel", 3473214547)}),
    ALARM: (GAME[0] + ":" + ALARM, {0: (SIGHTINGS, 3592556648), 4: ("CallingCharacter", 2073560626)}),
}
PROPERTIES = {
    "Score": ((SCORE,), (2,), 2734335126),
    "PlayerScoreComponent": (PLAYER_STATE_GROUPS, (34, 37), 2775027286),
    ACTIVE: (PLAYER_STATE_GROUPS, (197, 200, 212), 451234599),
    "bShouldDisplayCeremony": (CLUTCH, (14,), 2636440541),
    "ClutchPlayer": (CLUTCH, (15,), 829915424),
    "ChosenCeremonyForRound": (GAME, (89, 96, 107, 108, 115, 116, 119, 122), 821289304),
}
SPOTTED = {1: ("SpottedCharacter", 2283422916), 2: ("CharacterPosition", 18986202)}
HEADS = {key + "." + slots[0][0] for key, (_, slots) in PARAMETERS.items() if key != ALARM}


def calls(rows: Iterable[tuple[int, dict]]) -> Iterator[Run]:
    for run in split_calls(rows, HEADS):
        part = []
        for i, row in run:
            name = row["field_name"] or ""
            part.append((i, row))
            if name == CALLER or name.partition(".")[0] not in PARAMETERS:
                yield part
                part = []
        if part:
            yield part


def typed(row, key):
    if key is not None and row.get(key) is None:
        raise WireError("report_columns")
    check_typed_column(row, key, "report_columns")
    return row


def _number(row):
    value = scalar(typed(row, "value_i64"), "i")
    if value < 0:
        raise WireError("negative_number")
    return value


def _actor(roster, row):
    opened = roster.actors.on_channel(row)
    if not opened or row["actor_net_guid"] & 1:
        raise WireError("actor")
    return opened["class_path"]


def _character(roster, row):
    value = ref(typed(row, "value_i64"))
    opened = roster.actors.at(value, row)
    if not opened or value & 1 or opened["class_path"] not in DIRECT:
        raise WireError("character")
    return value


def route(roster, row, name, slot, checksum):
    opened = roster.actors.on_channel(row)
    group = row["group_path"]
    if (not opened or not row["actor_net_guid"] or row["actor_net_guid"] & 1
            or opened["class_path"] not in GAME or row["object_net_guid"] is not None
            or group != opened["class_path"] + CACHE or row["handle"] != slot
            or roster.declared.get(group, {}).get(slot) != (name, checksum)):
        raise WireError("life_route")
    return opened["physical_row_ordinal"]


def _property(roster, row):
    key, slot, owner = row["field_name"], row["handle"], row["actor_net_guid"]
    group, obj = row["group_path"], row["object_net_guid"]
    groups, slots, checksum = PROPERTIES[key]
    if (group not in groups or slot not in slots or row["compatible_checksum"] != checksum
            or roster.declared.get(group, {}).get(slot) != (key, checksum)):
        raise WireError("declaration")
    opened = _actor(roster, row)
    if key != "Score" and (group != opened or obj is not None):
        raise WireError("property_owner")
    if key == ACTIVE and (owner not in roster.states or roster.build not in OBSERVED
                          or slot != state_routes(roster.build)[ACTIVE][0]):
        raise WireError("ultimate_slot")
    if key in {ACTIVE, "bShouldDisplayCeremony"}:
        return dict(value=small(typed(row, "value_bool"), 1, boolean=True))
    if key in {"Score", "PlayerScoreComponent"}:
        guid = obj if key == "Score" else ref(typed(row, "value_i64"))
        if (opened not in PLAYER_STATE_GROUPS or not guid or guid & 1 or owner == guid
                or roster.registry.get(guid) != ("PlayerScoreComponent", owner)):
            raise WireError("score_owner")
        return dict(value=_number(row) if key == "Score" else guid, component_net_guid=guid)
    guid = ref(typed(row, "value_i64"))
    if guid:
        target = roster.actors.at(guid, row)
        if not target or guid & 1 or key == "ClutchPlayer" and guid not in roster.states:
            raise WireError("ceremony_actor")
        if key == "ChosenCeremonyForRound":
            if not target["class_path"].endswith("Ceremony_C"):
                raise WireError("ceremony_class")
            return dict(value=guid, ceremony=target["class_path"].split(".")[-1])
    return dict(value=guid)


def _full_delta(row, allowed):
    try:
        delta = parse_array(row["raw_bits"], row["bit_count"], allowed, canonical=True)
    except InputError as exc:
        raise WireError("array") from exc
    if delta.elements != delta.capacity or len(delta.leaves) != delta.capacity * len(allowed):
        raise WireError("array_size")
    return delta


def _sightings(roster, declared, parent, children):
    for h, (name, crc) in SPOTTED.items():
        label, actual = declared.get(h, ("", None))
        if crc != actual or not label.startswith(name) or not PROPERTY_SUFFIX.fullmatch(label[len(name):]):
            raise WireError("sighting_declaration")
    window = _full_delta(parent, SPOTTED)
    leaves = window.leaves
    if len(children) != len(leaves):
        raise WireError("sighting_rows")
    found, values = set(), []
    for k, (leaf, (ordinal, row)) in enumerate(zip(leaves, children, strict=True)):
        index, delta = divmod(k, 2)
        key = SPOTTED[1 + delta][0]
        if (leaf.index != index or leaf.handle != 1 + delta or row["compatible_checksum"] is not None
                or row["field_name"] != f"{ALARM}.{SIGHTINGS}[{index}].{key}"
                or not same_coordinates(row, parent) or leaf.payload != row["raw_bits"]
                or leaf.width != row["bit_count"]):
            raise WireError("sighting_child")
        if delta:
            values[-1].update(position=transform(typed(row, "value_str")), position_row_ordinal=ordinal)
        else:
            target = _character(roster, row)
            if target in found:
                raise WireError("repeated_sighting")
            found.add(target)
            values.append(dict(character_net_guid=target, character_row_ordinal=ordinal))

    def member(leaf):
        key = "character_net_guid" if leaf.handle == 1 else "position"
        return declared[leaf.handle][0], values[leaf.index][key]

    check_delta(parent, window, member, "report_columns")
    return values


def _rpc(roster, name, run):
    path, slots = PARAMETERS[name]
    declared = roster.declared.get(path, {})
    first = run[0][1]

    def args(*needed):
        return parameters(run[-2:] if name == ALARM else run, name, slots, declared, needed)

    if name == PHASE:
        version = roster.build.removeprefix(RELEASE_PREFIX)
        route(roster, first, PHASE, 23 if version <= "11.09" else 25, 1520891497)
        return dict(value=small(typed(args("NewPhase")["NewPhase"], "value_i64"), 8))
    if name == END:
        route(roster, first, END, 14, 838897005)
        values = args("NewRoundNumber")
        kind = small(values["Type"], 3) if "Type" in values else None
        teams = None
        if "TeamsOnMatchPoint" in values:
            if declared.get(3) != ("TeamsOnMatchPoint", 3383395063):
                raise WireError("match_point_declaration")
            teams = []
            check_array(values["TeamsOnMatchPoint"], "report_columns")
            for leaf in _full_delta(values["TeamsOnMatchPoint"], {3}).leaves:
                if leaf.index != len(teams) or leaf.width != 32:
                    raise WireError("match_point_member")
                teams.append(struct.unpack("<i", leaf.payload)[0])
        return dict(new_round_number=_number(values["NewRoundNumber"]), type_code=kind, teams_on_match_point=teams)
    if name == ALARM:
        route(roster, first, name, 4, 2360888472)
        values = args("CallingCharacter")
        seen = _sightings(roster, declared, values[SIGHTINGS], run[:-2]) if SIGHTINGS in values else None
        return dict(caller_net_guid=_character(roster, values["CallingCharacter"]), sightings=seen)
    sender = _actor(roster, first)
    group, slot = first["group_path"], first["handle"]
    if (sender not in DIRECT | PAWNS or sender + CACHE != group or slot not in range(8, 12)
            or first["object_net_guid"] is not None or roster.declared.get(group, {}).get(slot) != (KILL, 3815993089)):
        raise WireError("notification_route")
    values = args("KillerCharacter", "KilledCharacter")
    killer = ref(typed(values["KillerCharacter"], "value_i64"))
    if killer != first["actor_net_guid"]:
        raise WireError("notification_killer")
    level = _number(values["MultikillLevel"]) if "MultikillLevel" in values else None
    return dict(killer_net_guid=killer, killed_net_guid=_character(roster, values["KilledCharacter"]),
                multikill_level=level, controlled_pawn=sender in PAWNS)


def decode(roster: Roster, rows: Run) -> dict:
    start, head = rows[0]
    name = (head["field_name"] or "").partition(".")[0]
    for expected, (i, row) in enumerate(rows, start):
        require_u32_keys(i, row, "fields", "time_ms", "packet_id", "actor_net_guid", "channel_index", "handle", "bit_count")
        for key in ("object_net_guid", "compatible_checksum"):
            if row.get(key) is not None:
                require_u32_keys(i, row, "fields", key)
        if expected != i:
            raise WireError("scope")
    if roster.build not in BUILDS or name in (KILL, ALARM) and roster.build not in OBSERVED:
        raise WireError("scope")
    if name in PROPERTIES and len(rows) == 1 and head["field_name"] == name:
        result = _property(roster, head)
    elif name in PARAMETERS:
        result = _rpc(roster, name, rows)
    else:
        raise WireError("signal")
    return dict(first_row_ordinal=start, last_row_ordinal=rows[-1][0], name=name, time_ms=head["time_ms"],
                packet_id=head["packet_id"], actor_net_guid=head["actor_net_guid"], **result)
