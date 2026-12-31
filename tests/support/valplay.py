"""Small packet windows with timeline ties and private-header exclusion sentinels."""
from __future__ import annotations

from .evidence import actor, export, field, packed
from .firing import PLAY, command, samples
from .match import declarations, observed

CACHE = "/Test/Controller_ClassNetCache"
ROUTE = "/Test/Controller:Notify"
PRESERVED = "__vrfkit_unresolved_class_net_cache_payload__"


def rpc(name, value=None, *, time=100, crc=202, **updates):
    return field("Notify." + name, time, 4, value, group=CACHE, handle=42, checksum=crc, **updates)


def tied(root, *, shuffled=False, props=None, movement=None, metadata=None, events=None):
    info = declarations({ROUTE: {0: ("Sequence", 101), 1: ("Value", 202)}})
    levels = [dict(name="Lobby", time_ms=0, unused="excluded"),
              dict(name="skip", time_ms=True), dict(name="Map", time_ms=200)]
    info.update(guid=[0, 1, 2, 3], duration_ms=2000, quality={"event_rows": 2, "movement_rows": 3},
                level_names_and_times=levels, game_specific_data=["excluded"])
    info.update(metadata or {})
    rows = [field("Health", 100, 4, 100), field("bIsReady", 100, 4, True),
            field("Health", 100, 4, 70, object_net_guid=22),
            rpc("Sequence", 0, crc=101), rpc("Value", 42), rpc("Sequence", 1, crc=101), rpc("Value", 18),
            field(PRESERVED, 120, 4, group=CACHE, bits=(b"\xff", 8)), field("Ammo", 200, 4, 2)]
    if shuffled:
        rows.append(field("Health", 100, 4, 90))
    time_rows = [observed("roundStarted", 100, 0, metadata="excluded", id="excluded"),
                 observed("characterDeath", 200, 4, 6, payload_name="excluded")]
    moves = samples()
    if movement is None:
        movement = [moves[0], moves[1], dict(moves[0], pos_x=2382.2, yaw=0.1)]
    return export(root, manifest=info, events=time_rows if events is None else events,
                  actors=[actor(4, "/Test/Actor.Actor_C", 100, spawn_y=2.), actor(4, None, 220, "dormant")],
                  fields=rows if props is None else props, movement=movement)


def direct_shot(**kwargs):
    rows = command(**kwargs)
    params = {"StartMovementTime": ("value_f64", 0.5), "bLocalEffect": ("value_bool", False),
              "bTransient": ("value_bool", True), "AllianceFilter": ("value_i64", 3), "EffectID": ("value_i64", 12)}
    for row in rows:
        key = row["field_name"].removeprefix(PLAY + ".")
        if key in params:
            column, value = params[key]
            row[column] = value
    return rows


def damage():
    name = "MulticastNotifyDamage_Point."
    return [field(name + param, 625, 6, value, group=CACHE, handle=33, bits=bits) for param, value, bits in (
        ("EquippableUsed", 18, None), ("RegionalDamage", 1, None), ("bDamageKilledTarget", True, None),
        ("DamageOrigin", "(2,3,4)", None), ("DamagedBone", None, (b"\0", 8)),
        ("LifeChangeEvents", 7, packed("i", 7)))]
