"""Column layouts and input checks shared by replay projections."""
from __future__ import annotations

from collections.abc import Mapping

_TICKS = ("time_ms", "round_number", "player", "team", "agent", "x", "y", "z", "yaw", "pitch",
          "alive", "hp", "armor", "weapon", "has_spike")
_WHERE = ("time_ms", "round_number")
_XYZ = ("x", "y", "z")
_IMPACT = ("weapon", "hit_region", "headshot", "zoomed", "wallbang", *_XYZ)
_EVENTS = {
    "rounds": ("round_number", "source_number", "start_ms", "end_ms", "live_ms", "post_ms",
               "attack", "winner", "result"),
    "kills": (*_WHERE, "killer", "victim", *_IMPACT),
    "damage": (*_WHERE, "attacker", "victim", "amount", "taken", "credit", "lethal", *_IMPACT),
    "shots": (*_WHERE, "player", "weapon", "projectile_count", "ammo", "burst", *_XYZ,
              "vector_x", "vector_y", "vector_z"),
    "spike_events": (*_WHERE, "kind", "player", "site", *_XYZ, "end_ms", "active", "seconds", "section"),
    "economy": (*_WHERE, "player", "kind", "credits", "primary", "sidearm", "armor_type",
                "reward_name", "instances"),
    "players": ("player", "team", "agent"),
    "gameplay_events": ("ordinal", "time_ms", "kind", "round_number", "killer_net_guid",
                        "victim_net_guid", "character_net_guid", "completed_round", "phase",
                        "player", "target", "weapon", "end_ms", "slot", "effect_agent"),
}


def _rows(document, name):
    values = document.get(name, ())
    if not isinstance(values, (list, tuple)) or any(not isinstance(row, Mapping) for row in values):
        raise ValueError("expected a list of replay records")
    return values


def _time(value):
    if type(value) is not int or not 0 <= value < (1 << 63):
        raise ValueError("invalid replay clock or local identifier")
    return value


def _number(value):
    if type(value) not in (float, int) or not -2**53 < value < 2**53:
        raise ValueError("invalid replay coordinate or reading")
    return float(value)


def _empty(columns):
    return {key: [] for key in columns}
