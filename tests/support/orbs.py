"""Synthetic two-packet orb delivery with an overlapping target array."""
from .evidence import actor, delta, field, packed, ref
from .match import CACHE, GAME, PAWN, PHASES, basic_export, pair, points

ORB = "/Game/GameObjects/CollectibleOrbs/UltPointOrb.UltPointOrb_C"
USER = "/Script/ShooterGame.InteractableUserComponent"
TARGET = "/Script/ShooterGame.UsableComponent"
PARAMS = "/Game/BaseGameState.BaseGameState_C:OrbPickedUpRPC"
DECL = {
    GAME + CACHE: {**PHASES[GAME + CACHE], 9: ("OrbPickedUpRPC", 1724495172)},
    USER: {2: ("CurrentUsingComponent", 2976205367), 3: ("UseFinishType", 985368745), 4: ("ChangeId", 3631242266),
           5: ("CurrentUsingStartTime", 2319860043), 6: ("Character", 1771532671),
           7: ("NetTimestamp", 1526373506), 8: ("RespawnNumber", 1804051860)},
    TARGET: {4: ("HighestProgress", 3565224348), 5: ("AuthUsingCharacters", 2354322982), 6: ("User", 467255569)},
    PARAMS: {0: ("Orb Gatherer", 2930585102), 1: ("Collectable Orb", 2066098074)},
}


def interaction(stamp, finish, serial):
    values = [0, finish, serial, -1.0, 0, -float.fromhex("0x1.fffffep127"), -1] if finish else (
        302, 0, serial, 1.0, 200, 1.0, 0)
    for slot, value in enumerate(values, 2):
        name, crc = DECL[USER][slot]
        if slot in (2, 6):
            bits = ref(value)
        elif slot == 3:
            bits = bytes([value]), 2
        else:
            bits = packed("f" if slot in (5, 7) else "i", value)
        yield field(name, stamp, 200, value, bits=bits, group=USER, handle=slot, checksum=crc, object_net_guid=202)


def orb_export(root, *, count=2, finish=1, authority=True, overwrites=False, late=False, bad_value=False,
               pickup_ms=900, before=None, after=None):
    actors = [actor(200, PAWN), actor(300, ORB), actor(300, ORB, pickup_ms, event="close", packet_id=pickup_ms + 10)]
    registry = [dict(net_guid=202, path="InteractableUser", outer_net_guid=200),
                dict(net_guid=302, path="Usable", outer_net_guid=300)]
    if before is None:
        before = (points(201, 2, 300), points(202, 2, 300))
    connection = [*pair(6, 200, 240), *before, *interaction(400, 0, 1)]
    auth_time = 408 if late else 400

    def sample(t, value):
        return field("HighestProgress", t, 300, None, bits=packed("f", value), group=TARGET,
                     handle=4, checksum=3565224348, object_net_guid=302)

    if late:
        connection.append(sample(408, 0.008))
    if authority:
        connection += [
            field("AuthUsingCharacters[0].User", auth_time, 300, 202, bits=ref(202 if not bad_value else 204),
                  group=TARGET, handle=6, object_net_guid=302),
            field("AuthUsingCharacters", auth_time, 300, bits=delta((0, [(6, ref(202))])), group=TARGET,
                  handle=5, checksum=2354322982, object_net_guid=302)]
    if overwrites:
        connection.append(field("AuthUsingCharacters", 460, 300, bits=delta(), group=TARGET,
                                handle=5, checksum=2354322982, object_net_guid=302))
    connection.extend([sample(min(520, pickup_ms - 1), 0.12), *interaction(pickup_ms, finish, 2)])
    for delivery in range(count):
        for slot, value in enumerate((200, 300)):
            name, crc = DECL[PARAMS][slot]
            connection.append(field("OrbPickedUpRPC." + name, pickup_ms, 2, value, bits=ref(value), handle=9,
                                    checksum=crc, group=GAME + CACHE, packet_id=pickup_ms + 1 + delivery))
    if after is None:
        after = (points(201, 3, pickup_ms + 20), points(202, 3, pickup_ms + 20))
    connection.extend(after)
    return basic_export(root, actors=actors, fields=connection, registry=registry, groups=DECL)
