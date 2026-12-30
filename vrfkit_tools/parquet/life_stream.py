"""Game-state life messages checked against prior reciprocal body and player writes."""
from __future__ import annotations

import math

from ..wire import GROUP_COORDINATES, WireError, require_u32_keys
from .export_scan import SAMPLED_26, release_builds
from .hold_interactions import SPAWN
from .inventory_slots import BUILDS, row_reference
from .parameters import CACHE, parameters, scalar, transform
from .player_identity import GAME, PLAYER_STATE_GROUPS
from .reader import group_slots, union
from .respawns import DIRECT, typed
from .roster import OWNER, PLAYER_STATE

RESET = "MulticastResetForRespawn"
RAISE = "MulticastReceivePlayerResurrectEvent"
DOWN = "MulticastReceivePlayerTemporaryDeathEvent"
ROUTES = (RESET, RAISE, DOWN)
CACHES = {path + CACHE for path in GAME}
GAME_BASE = "/Script/ShooterGame.ShooterGameState:"
PARAMS = {RAISE: GAME_BASE + RAISE, RESET: "/Script/ShooterGame.AresGameStateBase:" + RESET}
EARLY = release_builds("11.06 11.07 11.08 11.09")
SLOTS = {
    RAISE: {0: ("ResurrectorPlayer", 2881757195), 1: ("ResurrectedPlayer", 2839967083),
            2: ("KillNumberInRoundForResurrector", 3208007951), 3: ("KillNumberInRoundForResurrected", 2047129552)},
    RESET: {0: ("ShooterCharacter", 3160740819), 1: ("249", 1874998526), 2: ("Translation", 131504838),
            3: ("Scale3D", 3357891630)},
}
REFERENCES = {SPAWN, PLAYER_STATE, "Owner"}


def route(roster, row, fn, slot, crc):
    game, group = row["actor_net_guid"], row["group_path"]
    opened = roster.actors.at(game, row)
    if (not game or game & 1 or not opened or row["object_net_guid"] is not None
            or opened["channel_index"] != row["channel_index"] or opened["class_path"] not in GAME
            or group != opened["class_path"] + CACHE or slot != row["handle"]
            or roster.declared.get(group, {}).get(slot) != (fn, crc)):
        raise WireError("life_route")
    return opened["physical_row_ordinal"]


def body(roster, row, index, pawn):
    opened = roster.actors.at(pawn, row)
    pair = roster.body(pawn, row, index)
    if not pair or not opened or pawn & 1 or opened["class_path"] not in DIRECT:
        raise WireError("life_body")
    state = pair["player_state_net_guid"]
    actor = roster.actors.at(state, row)
    if not actor or state & 1:
        raise WireError("life_state")
    return dict(pair, character_path=opened["class_path"], character_open_ordinal=opened["physical_row_ordinal"],
                player_state_open_ordinal=actor["physical_row_ordinal"])


def player(roster, first, i, row):
    typed(row, "value_i64")
    state = row_reference(row)
    if row["bit_count"] not in (8, 16) or state not in roster.states:
        raise WireError("life_player")
    pawn, _ = roster.prior(state, SPAWN, first, i)
    pair = body(roster, first, i, pawn)
    if pair["player_state_net_guid"] != state:
        raise WireError("life_player_link")
    return pair


def _reset(roster, row, index, args):
    pawn = args["ShooterCharacter"]
    typed(pawn, "value_i64" if pawn["value_i64"] is not None else None)
    if pawn["bit_count"] not in (8, 16, 24):
        raise WireError("life_character_width")
    target = body(roster, row, index, row_reference(pawn))
    pose = []
    for name in ("249", "Translation", "Scale3D"):
        typed(args[name], "value_str")
        pose.append(transform(args[name]))
    rotation, translation, scale = pose
    if rotation[:2] != (0, 0) or abs(rotation[2]) > 1 or scale != (1, 1, 1):
        raise WireError("life_pose")
    yaw = math.degrees(2 * math.asin(rotation[2])) % 360
    return dict(target=target, rotation_xyz=rotation, translation=translation, scale=scale,
                yaw_degrees=0.0 if yaw == 360 else yaw)


def _raise(roster, row, index, args):
    def kills(who):
        field = args.get("KillNumberInRoundFor" + who)
        if field is not None:
            typed(field, "value_i64")
            count = scalar(field, "i")
            if count <= 0:
                raise WireError("life_kills")
            return count
        return None

    caster = player(roster, row, index, args["ResurrectorPlayer"])
    target = player(roster, row, index, args["ResurrectedPlayer"])
    return dict(caster=caster, target=target, self_revive=caster == target,
                caster_kills=kills("Resurrector"), target_kills=kills("Resurrected"))


def decode(roster, run):
    i, row = run[0]
    fn = (row["field_name"] or "").partition(".")[0]
    if fn.startswith(DOWN):
        from .temporary_deaths import read
        return read(roster, run, fn)
    if roster.build not in BUILDS:
        raise WireError("life_scope")
    if fn == RESET:
        slot, crc, consume = 31 if roster.build in EARLY else 33, 3355081948, _reset
    elif fn == RAISE and roster.build in SAMPLED_26:
        slot, crc, consume = 19, 677580070, _raise
    else:
        raise WireError("life_call")
    opening = route(roster, row, fn, slot, crc)
    needed = [key for h, (key, _) in SLOTS[fn].items() if h < 2 or fn == RESET]
    args = parameters(run, fn, SLOTS[fn], roster.declared.get(PARAMS[fn], {}), needed)
    return dict(consume(roster, row, i, args), function=fn, game_open_ordinal=opening)


def _runs(rows):
    group = []
    previous = last = None
    for i, row in rows:
        fn, _, name = (row["field_name"] or "").partition(".")
        head = name in ("ShooterCharacter", "ResurrectorPlayer", "DamagerPlayer") or (
            name == "DownedPlayer" and last != "DamagerPlayer")
        if group and (previous != fn or i != group[-1][0] + 1 or head):
            yield group
            group = []
        group.append((i, row))
        previous, last = fn, name
    if group:
        yield group


def _reference(group, name):
    return (name == PLAYER_STATE and (group or "").endswith("_PC_C")
            or group in PLAYER_STATE_GROUPS and name in (SPAWN, "Owner") or group == OWNER and name == "Owner")


class Stream:
    def __init__(self, roster):
        self.roster = roster
        self.reset = 31 if roster.build in EARLY else 33
        self.handles = (19, 21, 31) if self.reset == 31 else (19, 21, 22, 33)
        self.invalid_from = None
        self.rows = []
        self.reference_slots = {
            (group, h): key for group in (*PLAYER_STATE_GROUPS, OWNER, *DIRECT)
            for h, (key, _) in roster.declared.get(group, {}).items() if _reference(group, key)
        }

    def selected(self, row):
        return ((row["field_name"] or "").startswith(ROUTES)
                or row["group_path"] in CACHES and row["handle"] in self.handles)

    def references(self, source):
        keys = self.reference_slots
        select = union(group_slots(CACHES, self.handles), group_slots({g for g, _ in keys}, {h for _, h in keys}))
        for i, row in source.fields(REFERENCES, prefixes=ROUTES, mask=select):
            require_u32_keys(i, row, "fields", "time_ms", "packet_id")
            if self.selected(row):
                self.rows.append((i, row))
                continue
            group, name = row["group_path"], row["field_name"]
            expected = keys.get((group, row["handle"]))
            if expected and name != expected:
                self.roster.history[row["actor_net_guid"], expected].append((i, row["time_ms"], row["packet_id"], None))
                yield dict(physical_row_ordinal=i, status="life_reference_name", expected=expected,
                           **{k: row[k] for k in (*GROUP_COORDINATES, "handle", "field_name", "bit_count")})
            elif _reference(group, name):
                result = self.roster.observe(i, row, role=name)
                if result["status"] != "decoded":
                    result["raw_bits_hex"] = None
                yield result

    def calls(self, selected=None):
        for run in _runs(self.rows if selected is None else selected):
            i, first = run[0]
            record = dict(first_row_ordinal=i, last_row_ordinal=run[-1][0],
                          **{k: first[k] for k in (*GROUP_COORDINATES, "handle")})
            try:
                record.update(decode(self.roster, run), status="decoded")
            except WireError as exc:
                record.update(status=str(exc), function=None)
                if self.invalid_from is None and any((r["field_name"] or "").startswith(RESET) or
                                                     r["handle"] == self.reset for _, r in run):
                    self.invalid_from = i
            windows = []
            for j, row in run:
                witness = dict(physical_row_ordinal=j, **{k: row[k] for k in ("field_name", "compatible_checksum", "bit_count")})
                if record["status"] == "decoded":
                    witness["raw_bits_hex"] = row["raw_bits"].hex()
                windows.append(witness)
            yield dict(record, windows=windows)


def observed(source, roster, *, scan=None):
    """Resolve life barriers when the caller has populated the roster."""
    stream = Stream(roster)
    select = source.fields if scan is None else scan.defer
    selected = select(prefixes=ROUTES, mask=group_slots(CACHES, stream.handles))
    return stream.calls(selected)
