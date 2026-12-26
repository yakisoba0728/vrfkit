"""Synthetic tactical windows and their independent RepLayout declarations."""
from __future__ import annotations

import struct

from wire_fixtures import array, field_row, packed

BUILD = "++Ares-Core+release-13.05"
GAME = "/Game/GameModes/Bomb/BombGameState.BombGameState_C"
PS = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
PC = "/Game/Characters/Guide/Guide_PC.Guide_PC_C"
FORM = "/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C"
SUFFIX = "_ClassNetCache"
ALARM = "SoundTheAlarm"
NOTIFY = "MulticastNotifyKilledEnemy"
END = "MulticastEndRound"
PHASE = "MulticastSetPhase"
SCORE = "/Script/ShooterGame.PlayerScoreComponent"
CLUTCH = "/Game/ClutchCeremony.ClutchCeremony_C"
SCRIPT = "/Script/ShooterGame.ShooterGameState:"
ALARM_PATH = GAME + ":" + ALARM
NOTIFY_PATH = "/Script/ShooterGame.ShooterCharacter:" + NOTIFY
GROUPS = {
    GAME: {107: ("ChosenCeremonyForRound", 821289304)},
    GAME + SUFFIX: {4: (ALARM, 2360888472), 14: (END, 838897005), 25: (PHASE, 1520891497)},
    ALARM_PATH: {0: ("SpottedCharactersOnDeath", 3592556648), 4: ("CallingCharacter", 2073560626),
                 1: ("SpottedCharacter_2_" + "A" * 32, 2283422916),
                 2: ("CharacterPosition_5_" + "B" * 32, 18986202)},
    PC + SUFFIX: {10: (NOTIFY, 3815993089)},
    FORM + SUFFIX: {8: (NOTIFY, 3815993089)},
    NOTIFY_PATH: {0: ("KillerCharacter", 2200017198), 1: ("KilledCharacter", 2683740638),
                  2: ("MultikillLevel", 3473214547)},
    SCRIPT + END: {0: ("NewRoundNumber", 4009389030), 1: ("Type", 3239582843),
                   2: ("TeamsOnMatchPoint", 3749552011), 3: ("TeamsOnMatchPoint", 3383395063)},
    SCRIPT + PHASE: {0: ("NewPhase", 3954716686)},
    SCORE: {2: ("Score", 2734335126)},
    PS: {37: ("PlayerScoreComponent", 2775027286), 200: ("bUltimateActive", 451234599)},
    CLUTCH: {14: ("bShouldDisplayCeremony", 2636440541), 15: ("ClutchPlayer", 829915424)},
}
CLASSES = {2: GAME, 20: PC, 30: PS, 80: PC, 90: PS, 110: FORM, 180: CLUTCH}


def actor(guid):
    return dict(time_ms=1, packet_id=1, actor_net_guid=guid, class_path=CLASSES[guid],
                channel_index=guid // 2, event="open")


def row(name, crc, raw, *, width=None, who=2, h=4, group=GAME + SUFFIX, **values):
    return field_row(actor_net_guid=who, channel_index=who // 2, time_ms=5000, packet_id=500,
                     group_path=group, handle=h, field_name=name, compatible_checksum=crc,
                     bit_count=width if width is not None else len(raw) * 8, raw_bits=raw, **values)


def notification(killer=20, victim=80, level=1):
    opts = {"who": killer, "h": 8 if killer == 110 else 10, "group": CLASSES[killer] + SUFFIX}
    records = [row(NOTIFY + ".KillerCharacter", 2200017198, packed(killer), value_i64=killer, **opts),
               row(NOTIFY + ".KilledCharacter", 2683740638, packed(victim), value_i64=victim, **opts)]
    if level is not None:
        records.append(row(NOTIFY + ".MultikillLevel", 3473214547, struct.pack("<i", level), value_i64=level, **opts))
    return records


def alarm(caller=80, targets=(20,), point=(1., -2., 3.)):
    records, items = [], []
    if targets is not None:
        for i, body in enumerate(targets):
            key = f"SoundTheAlarm.SpottedCharactersOnDeath[{i}]."
            guid, position = packed(body), struct.pack("<3d", *point)
            items.append((i, [(1, 8 * len(guid), guid), (2, 192, position)]))
            records.append(row(key + "SpottedCharacter", None, guid, value_i64=body))
            records.append(row(key + "CharacterPosition", None, position, value_str=str(point)))
        data, width = array(items)
        records.append(row("SoundTheAlarm.SpottedCharactersOnDeath", 3592556648, data, width=width))
    records.append(row("SoundTheAlarm.CallingCharacter", 2073560626, packed(caller), value_i64=caller))
    return records


def transition(n=1, kind=2, teams=(1,)):
    records = [row(END + ".NewRoundNumber", 4009389030, struct.pack("<i", n), h=14, value_i64=n)]
    if kind is not None:
        records.append(row(END + ".Type", 3239582843, bytes([kind]), width=3, h=14))
    if teams is not None:
        data, width = array([(i, [(3, 32, struct.pack("<i", v))]) for i, v in enumerate(teams)])
        records.append(row(END + ".TeamsOnMatchPoint", 3749552011, data, width=width, h=14))
    return records


def phase(value):
    return row(PHASE + ".NewPhase", 3954716686, bytes([value]), h=25, value_i64=value)


def score(n):
    return row("Score", 2734335126, struct.pack("<i", n), h=2, group=SCORE, who=30,
               object_net_guid=32, value_i64=n)


def component():
    return row("PlayerScoreComponent", 2775027286, packed(32), h=37, group=PS, who=30, value_i64=32)


def active(value=True):
    return row("bUltimateActive", 451234599, bytes([value]), h=200, group=PS, who=30,
               width=1, value_bool=value)


def clutch(player=30):
    return [row("bShouldDisplayCeremony", 2636440541, b"\x01", h=14, group=CLUTCH, who=180,
                width=1, value_bool=True),
            row("ClutchPlayer", 829915424, packed(player), h=15, group=CLUTCH, who=180, value_i64=player),
            row("ChosenCeremonyForRound", 821289304, packed(180), h=107, group=GAME, value_i64=180)]
