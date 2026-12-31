"""Exact field layouts used by the observed-mode audit."""

from __future__ import annotations

import math
import struct
from collections.abc import Iterator

from .builds import CNC, GAME_STATES, INVENTORY, SCORE, SHOOTER, TEAM_STATE, releases
from .json_io import strict_json_loads
from .mode_evidence import MODE, Refusal, ensure, exact_reference, same
from .privacy import RELEASE_PREFIX, unsigned

EARLY = releases("11.06 11.07 11.08 11.09")
FIRST_ARRAY = EARLY | releases("11.10 11.11 12.00 12.01 12.02 12.03 12.04 12.05")
INLINE = FIRST_ARRAY | releases("12.06 12.07 12.08 12.09 12.10 12.11 13.00 13.01")
SHIFTED = releases("13.09 13.10 13.11 china-13.11")
PHASE = ("Phase", 959494593)
SET_PHASE = "MulticastSetPhase"
SET_ARG = SHOOTER + "ShooterGameState:" + SET_PHASE
NEXT = {1: (2,), 2: (3,), 3: (4,), 4: (5,), 5: (2, 6), 6: (2,)}
LIFE = ("RespawnNumber", 1835148649)
RESET = "MulticastResetForRespawn"
RESET_ARG = SHOOTER + "AresGameStateBase:" + RESET
RESET_SLOTS = (
    ("ShooterCharacter", 3160740819),
    ("249", 1874998526),
    ("Translation", 131504838),
    ("Scale3D", 3357891630),
)
TEAM = {20: ("Wins", 1645329855), 21: ("Points", 438473869)}
_TEAM_MEMBERS = (
    ("241", 3093653748),
    ("InitialRole", 3499119048),
    ("TeamRole", 1663795092),
    ("Wins", 2082629650),
    ("Points", 2410616530),
)
MANAGER = "/Game/GameModes/Bomb/BombModifierManager.BombModifierManager_C"
_CHANGE = "ClientNotifyValueChanged"
_TRIGGER = "ClientNotifyTriggered"
MODIFIERS = {
    _CHANGE + ".CallingPlayer": "modifier_change_heads",
    _CHANGE + "._h0": "modifier_change_heads",
    _TRIGGER + ".CallingPlayer": "modifier_trigger_heads",
}
_MODIFIERS = {
    "EndGamePhase": ("Trigger", "12.08 12.10 12.11 13.00 13.01"),
    "CharacterChange": ("Choices", "13.01"),
    "GhostInput": ("BoolInput", "13.00 13.01"),
    "ToggleMatchTimer": ("Bool", "13.01 13.02"),
    **{
        name: ("Bool", "13.01")
        for name in (
            "IgnoreShoppingRestrictions",
            "InfiniteAbilities",
            "InfiniteAmmo",
            "InfiniteMoney",
            "InfiniteReserve",
            "MegamapPingsInWorld",
        )
    },
}
DIRECT = frozenset(
    f"/Game/Characters/{agent}/{agent}_PC.{agent}_PC_C"
    for agent in [
        "AggroBot",
        "BountyHunter",
        "Breach",
        "Cable",
        "Cashew",
        "Clay",
        "Deadeye",
        "Grenadier",
        "Guide",
        "Gumshoe",
        "Hunter",
        "Iris",
        "Killjoy",
        "Mage",
        "Nox",
        "Pandemic",
        "Paprika",
        "Phoenix",
        "Pine",
        "Rift",
        "Sarge",
        "Sequoia",
        "Smonk",
        "Sprinter",
        "Stealth",
        "Terra",
        "Thorne",
        "Vampire",
        "Wraith",
        "Wushu",
    ]
)
PATHS = {TEAM_STATE, SCORE, INVENTORY, SET_ARG, RESET_ARG, *GAME_STATES, *(s + CNC for s in GAME_STATES)}
SELECT = {
    "PlayerArray",
    LIFE[0],
    "Score",
    *MODIFIERS,
    MODE[0],
    "TeamComponents",
    "Wins",
    "Points",
    "CompletionState",
    PHASE[0],
    SET_PHASE + ".NewPhase",
    "ClientResetRound",
    "bIsMatchTimerPaused",
}
COORDS = (
    "time_ms",
    "packet_id",
    "channel_index",
    "actor_net_guid",
    "object_net_guid",
    "group_path",
    "handle",
)
_TYPES = {"value_i64": int, "value_bool": bool, "value_str": str, "value_f64": float}
COLUMNS = (*COORDS, "field_name", "compatible_checksum", "bit_count", "raw_bits", *_TYPES)


def _modifier(name: str) -> str:
    component = name + "Modifier"
    return f"/Game/GameModes/Modifiers/{component}.{component}_C"


for _component, (_group, _) in _MODIFIERS.items():
    PATHS.add(_modifier(_component) + CNC)
    PATHS.add(_modifier("Base" + _group) + ":" + (_TRIGGER if _group == "Trigger" else _CHANGE))


def coordinates(row: dict) -> None:
    for name in (*COORDS, "compatible_checksum"):
        if name == "group_path":
            ensure(type(row[name]) is str, "actor")
        elif name in ("compatible_checksum", "object_net_guid") and row[name] is None:
            continue
        else:
            ensure(unsigned(row[name]), "actor")
    ensure(not row["object_net_guid"] or row["actor_net_guid"] != row["object_net_guid"], "actor")


def projection(row: dict, column: str | None) -> None:
    for name, kind in _TYPES.items():
        ensure(row[name] is None or (name == column and type(row[name]) is kind), "projection")


def reference(row: dict) -> int:
    projection(row, "value_i64")
    return exact_reference(row["raw_bits"], row["bit_count"], row["value_i64"])


def scalar(row: dict, width: int, *, mandatory: bool = False) -> int:
    key = "value_bool" if width == 1 else "value_i64"
    projection(row, key)
    raw = row["raw_bits"]
    ensure(
        unsigned(row["bit_count"])
        and row["bit_count"] == width
        and type(raw) is bytes
        and len(raw) == (width + 7) // 8,
        "width",
    )
    value = int.from_bytes(raw, "little", signed=width == 32)
    ensure(0 <= value < 1 << width, "number")
    ensure((not mandatory and row[key] is None) or row[key] == value, "projection")
    return value


def transform(row: dict) -> None:
    projection(row, "value_str")
    raw = row["raw_bits"]
    ensure(
        type(raw) is bytes and len(raw) == 24 and unsigned(row["bit_count"]) and row["bit_count"] == 192,
        "reset",
    )
    ensure(all(map(math.isfinite, struct.unpack("<ddd", raw))), "reset")
    shown = row["value_str"]
    if shown is not None:
        ensure(shown.startswith("(") and shown.endswith(")"), "reset")
        coords = shown[1:-1].split(",")
        ensure(len(coords) == 3 and struct.pack("<ddd", *map(float, coords)) == raw, "reset")


def modifier(row: dict, build: str, registry: dict, declared: dict) -> bool:
    """Check only the reported head. Omitted values and calls remain unknown."""
    path, obj, actor = row["group_path"], row["object_net_guid"], row["actor_net_guid"]
    name = path.rpartition("/")[2].partition(".")[0].removesuffix("Modifier")
    ensure(name in _MODIFIERS and path == _modifier(name) + CNC and row["handle"] == 0, "modifier_head")
    kind, labels = _MODIFIERS[name]
    ensure(
        build in releases(labels)
        and obj
        and not (obj | actor) & 1
        and registry.get(obj) == (name + "Modifier", actor),
        "modifier_head",
    )
    fn, crc = (_TRIGGER, 1660444784) if kind == "Trigger" else (_CHANGE, 1213481835)
    group = _modifier("Base" + kind) + ":" + fn
    ensure(
        declared.get(path, {}).get(0) == (fn, crc)
        and declared.get(group, {}).get(0) == ("CallingPlayer", 1044773357),
        "modifier_head",
    )
    placeholder = build == RELEASE_PREFIX + "13.01" and kind in ("BoolInput", "Choices")
    ensure(
        row["field_name"] == fn + ("._h0" if placeholder else ".CallingPlayer")
        and row["compatible_checksum"] == (None if placeholder else 1044773357),
        "modifier_head",
    )
    caller = reference(row)
    ensure(
        caller and not caller & 1 and row["bit_count"] in ((8,) if placeholder else (8, 16)), "modifier_head"
    )
    return placeholder


def team_array(row: dict, declared: dict, registry: dict) -> Iterator[tuple[int, dict]]:
    """Decode the two-team layout. All measured lengths, handles and indices fit seven bits."""
    projection(row, "value_str")
    bits, data = row["bit_count"], row["raw_bits"]
    ensure(
        unsigned(bits, 1024) and bits and type(data) is bytes and len(data) == (bits + 7) // 8, "team_array"
    )
    raw = int.from_bytes(data, "little")
    ensure(raw.bit_length() <= bits, "team_array")
    offset = 0

    def take(width: int) -> int:
        nonlocal offset
        ensure(offset + width <= bits, "team_array")
        value = (raw >> offset) & ((1 << width) - 1)
        offset += width
        return value

    def packed() -> int:
        byte = take(8)
        ensure(byte % 2 == 0, "team_array")
        return byte >> 1

    ensure(packed() == 2, "team_array")
    edits = []
    updates = []
    previous = 0
    while encoded := packed():
        ensure(previous < encoded <= 2, "team_array")
        previous = encoded
        values = {}
        members = []
        prior = row["handle"]
        while member := packed():
            handle = member - 1
            ensure(prior < handle <= row["handle"] + 5, "team_array")
            prior = handle
            label, crc = _TEAM_MEMBERS[handle - row["handle"] - 1]
            ensure(declared.get(handle) == (label, crc), "team_array")
            width = packed()
            if label == "241":
                ensure(width in (8, 16, 24, 32, 40), "team_array")
                value = exact_reference(take(width).to_bytes(width // 8, "little"), width)
                team = ("RedTeam", "BlueTeam")[encoded - 1]
                ensure(
                    value
                    and value % 2 == 0
                    and value != row["actor_net_guid"]
                    and registry.get(value) == (team, row["actor_net_guid"]),
                    "team_array",
                )
            elif label in ("TeamRole", "InitialRole"):
                ensure(width == 3, "team_array")
                value = take(3)
                ensure(value in (1, 2), "team_array")
            else:
                ensure(width == 32, "team_array")
                value = take(32)
                ensure(value < 1 << 31, "team_array")
                values[label] = value
            members.append(dict(handle=handle, name=label, value=value))
        ensure(prior > row["handle"], "team_array")
        edits.append(dict(index=encoded - 1, members=members))
        updates.append((encoded - 1, values))
    ensure(previous > 0 and offset == bits, "team_array")
    shown = row["value_str"]
    if shown is not None:
        ensure(len(shown) <= 4096, "projection")
        actual = strict_json_loads(shown, Refusal, preserve_negative_zero=True, max_depth=8)
        ensure(same(actual, dict(capacity=2, edits=edits)), "projection")
    yield from updates
