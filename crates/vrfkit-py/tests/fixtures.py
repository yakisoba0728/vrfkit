"""Small synthetic LocalFileReplay v7 inputs for installed-wheel consumers."""

from struct import pack

BRANCH = "++Ares-Core+release-13.11"
PRIVATE = "SyntheticSentinel"


def words(*items):
    return pack(f"<{len(items)}I", *items)


def text(value):
    body = value.encode("ascii") + b"\0"
    return words(len(body)) + body


def chunk(kind, body=b""):
    return words(kind, len(body)) + body


def preamble(branch=BRANCH, *, compressed=False):
    local = words(0x95A4F03E, 0x7E0B49E4, 0xBA43D356, 0x94FF87D9, 7)
    info = b"".join([
        words(0x43F4EFDD, 7, 1), local, words(60000, 19, 77), text(PRIVATE),
        pack("<IqIII", False, 123, compressed, False, 0),
    ])
    header = b"".join([
        words(0x2CF5A13D, 19, 0, 555, 32, 1), words(3, 4, 5, 6),
        pack("<HHHI", 13, 11, 0, 88), text(branch), text(PRIVATE),
        words(1001, 1002, 1003, 1), text(PRIVATE), words(0, 10, 1), text(PRIVATE),
        pack("<ffff", 15, 30, 33, 250), text(PRIVATE), bytes((7, 3)),
    ])
    return info + chunk(0, header)


def data(trailer=b""):
    # vrf-testkit's unresolved_packet() is one open actor and an opaque RPC.
    packet = bytes.fromhex("93 00 0a 64 00 06 3a 00 02")
    frame = pack("<If21xI", 0, 1.0, len(packet)) + packet + bytes(5)
    return chunk(1, words(0, 1000, len(frame), len(frame)) + frame + trailer)


def phases():
    # One 13.11 actor open with three calls to slot 25. The packet comes from
    # vrf-testkit Actor::calls(32, ...) with phase bytes 3, 3 and 247.
    state = "/Game/GameModes/Bomb/BombGameState.BombGameState_C"
    method = "MulticastSetPhase"
    packet = bytes.fromhex(
        "93 00 0a 90 02 06 56 08 00 8c 45 30 1a 28 80 09 f8 e1 8b 1a 01 80 a9 ed b6 19"
    )
    actor = bytes((6, 1, 0)) + text(state)
    frame = b"".join([
        pack("<If", 0, 1.0), bytes((8, 2, 2)), text(state + "_ClassNetCache"),
        bytes((64, 0, 2, 0, 1, 50)), words(1520891497), bytes(1), text(method), words(0),
        bytes((4, 2)), text("/Script/ShooterGame.ShooterGameState:" + method),
        bytes((2, 0, 4, 0, 1, 0)), words(3954716686), bytes(1), text("NewPhase"), words(0),
        bytes((2,)), words(len(actor)), actor, bytes(19), words(len(packet)), packet, bytes(5),
    ])
    return chunk(1, words(0, 1000, len(frame), len(frame)) + frame)


def event(group="roundStarted", time=1000, *args):
    tag, label = {
        "roundStarted": (2, "RoundStart"),
        "switchTeams": (3, "SwitchTeams"),
        "spikePlanted": (4, "SpikePlanted"),
        "spikeDefused": (5, "SpikeDefused"),
        "spikeExploded": (6, "SpikeExploded"),
        "characterDeath": (8, "CharacterDeath"),
        "characterUltimateUsed": (11, "CharacterUltimateUsed"),
        "unknown": (99, "Unknown"),
    }[group]
    if tag in (2, 3) and not args:
        args = (0,)
    meta = str(args[0]) if tag in (2, 3) else ""
    payload = words(tag, *args) + text("EReplayEventGroup::" + label) + pack("<f", time / 1000)
    prefix = text(PRIVATE) + text(group) + text(meta)
    return chunk(3, prefix + words(time, time, len(payload)) + payload)
