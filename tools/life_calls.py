"""Exact game-state resets and resurrections with prior player bindings."""
from __future__ import annotations

import math

from combat_reports import _typed
from continuous_effects import PREFIX, SUFFIX, parameters, signature
from continuous_values import scalar, transform
from hold_interactions import SPAWN
from inventory_slots import BUILDS, reference
from resource_respawns import DIRECT, OBSERVED
from team_state import GAME
from wire_bits import WireError

RESET = "MulticastResetForRespawn"
RAISE = "MulticastReceivePlayerResurrectEvent"
EARLY = {"11.06", "11.07", "11.08", "11.09"}
BASE = "/Script/ShooterGame.ShooterGameState:"
ARGS = {RESET: "/Script/ShooterGame.AresGameStateBase:" + RESET, RAISE: BASE + RAISE}
SLOTS = {
    RESET: {0: ("ShooterCharacter", 3160740819), 1: ("249", 1874998526),
            2: ("Translation", 131504838), 3: ("Scale3D", 3357891630)},
    RAISE: {0: ("ResurrectorPlayer", 2881757195), 1: ("ResurrectedPlayer", 2839967083),
            2: ("KillNumberInRoundForResurrector", 3208007951), 3: ("KillNumberInRoundForResurrected", 2047129552)},
}
NEEDED = {fn: {key for h, (key, _) in slots.items() if fn == RESET or h < 2} for fn, slots in SLOTS.items()}


def route(roster, first, fn, slot, checksum):
    group = first["group_path"]
    game = first["actor_net_guid"]
    opened = roster.actors.at(game, first)
    if (not game or game & 1 or first["object_net_guid"] is not None
            or not opened or opened["channel_index"] != first["channel_index"]
            or opened["class_path"] not in GAME or group != opened["class_path"] + SUFFIX
            or first["handle"] != slot or roster.declared.get(group, {}).get(slot) != (fn, checksum)):
        raise WireError("life_route")
    return opened["physical_row_ordinal"]


def _body(roster, first, i, actor):
    current = roster.actors.at(actor, first)
    pair = roster.body(actor, first, i)
    if not pair or not current or actor & 1 or current["class_path"] not in DIRECT:
        raise WireError("life_body")
    state = pair["player_state_net_guid"]
    opening = roster.actors.at(state, first)
    if not opening or state & 1:
        raise WireError("life_state")
    return dict(pair, character_path=current["class_path"], character_open_ordinal=current["physical_row_ordinal"],
                player_state_open_ordinal=opening["physical_row_ordinal"])


def player(roster, first, i, row):
    _typed(row, "value_i64")
    state = reference(row["raw_bits"], row["bit_count"], row["value_i64"])
    if state not in roster.states or row["bit_count"] not in (8, 16):
        raise WireError("life_player")
    actor, _ = roster._prior(state, SPAWN, first, i)
    pair = _body(roster, first, i, actor)
    if state != pair["player_state_net_guid"]:
        raise WireError("life_player_link")
    return pair


def _reset(roster, first, i, args):
    row = args["ShooterCharacter"]
    _typed(row, "value_i64" if row["value_i64"] is not None else None)
    if row["bit_count"] not in (8, 16, 24):
        raise WireError("life_character_width")
    target = _body(roster, first, i, reference(row["raw_bits"], row["bit_count"], row["value_i64"]))
    for name in ("249", "Translation", "Scale3D"):
        _typed(args[name], "value_str")
    xyz, point, scale = (transform(args[k]) for k in ("249", "Translation", "Scale3D"))
    # The yaw-only interpretation of 249 was checked against the first
    # subsequent movement orientation. Do not extend it to arbitrary poses.
    if xyz[:2] != (0., 0.) or abs(xyz[2]) > 1 or scale != (1., 1., 1.):
        raise WireError("life_pose")
    yaw = math.degrees(2 * math.asin(xyz[2])) % 360
    if yaw == 360.:  # Very small negative angles round up at the wrap.
        yaw = 0.
    return dict(target=target, rotation_xyz=xyz, translation=point, scale=scale, yaw_degrees=yaw)


def _raise(roster, first, i, args):
    def kills(role):
        row = args.get("KillNumberInRoundFor" + role)
        if row is None:
            return None
        _typed(row, "value_i64")
        n = scalar(row, "<i", "value_i64")
        if n <= 0:
            raise WireError("life_kills")
        return n

    caster = player(roster, first, i, args["ResurrectorPlayer"])
    target = player(roster, first, i, args["ResurrectedPlayer"])
    return dict(caster=caster, target=target, self_revive=caster == target,
                caster_kills=kills("Resurrector"), target_kills=kills("Resurrected"))


def decode(roster, rows):
    if not rows or roster.build not in BUILDS:
        raise WireError("life_scope")
    i, first = rows[0]
    fn = (first["field_name"] or "").partition(".")[0]
    if fn == RESET:
        slot = 31 if roster.build.removeprefix(PREFIX) in EARLY else 33
        crc, read = 3355081948, _reset
    elif fn == RAISE and roster.build in OBSERVED:
        slot, crc, read = 19, 677580070, _raise
    else:
        raise WireError("life_call")
    opening = route(roster, first, fn, slot, crc)
    sig = signature(fn, SLOTS[fn], roster.declared.get(ARGS[fn], {}))
    values = read(roster, first, i, parameters(rows, sig, NEEDED[fn]))
    return dict(values, function=fn, game_open_ordinal=opening)
