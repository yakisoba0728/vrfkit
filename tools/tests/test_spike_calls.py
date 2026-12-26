"""Synthetic spike commands with independent game state, pawn and bomb actors."""
from __future__ import annotations

import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import spike_calls as wire
from movement_evidence import Actors
from wire_bits import WireError
from wire_fixtures import field_row, packed

BUILD = "++Ares-Core+release-13.11"
GAME = "/Game/GameModes/Bomb/BombGameState.BombGameState_C"
FAST = ("/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/"
        "Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C")
BOMB = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C"
USER = "/Script/ShooterGame.InteractableUserComponent"
EVENTS = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C"
CACHE = EVENTS + "_ClassNetCache"
PC = "/Game/Characters/Test/Test_PC.Test_PC_C"
BOT = "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C"
PLANT, START, STOP = "BombPlantedRPC", "BombDefuseStartRPC", "BombDefuseStopRPC"
HALF, DONE = "BombDefuseCheckpointReachedRPC", "BombDefusedRPC"
STATE, DEFUSER, SITE = "BombDefuseState", "CurrentDefuser", "PlantedAtSite"
SECTION, FLAG, PROGRESS = "CurrentDefuseSection", "BombHasBeenDefused", "DefuseProgress"
USING, CLOCK = "CurrentUsingComponent", "CurrentUsingStartTime"
REG = {12: ("Comp_BombEvents", 10), 22: ("InteractableUser", 20), 42: ("Usable", 40),
       65: ("Usable", 63), 63: ("BombDestination_C", 61)}
DECL = {
    CACHE: {1: (HALF, 1958841084), 2: (DONE, 1471924892), 4: (START, 1686851053),
            5: (STOP, 3965614756), 10: (PLANT, 3683940085)},
    EVENTS + ":" + PLANT: {0: ("PlantLocation", 2873175244), 1: ("BombPlanter", 2737763130),
                           2: ("PlantSite", 2721616182)},
    EVENTS + ":" + START: {0: ("Defuser", 1324040165)},
    EVENTS + ":" + DONE: {0: ("DefusingCharacter", 2403630779)},
    EVENTS + ":" + HALF: {0: ("Defuser", 1324040165), 1: ("CheckpointNumber", 4019761052),
                          2: ("Progress", 1974666688)},
    BOMB: {16: (SITE, 1767712565), 17: (FLAG, 3575627530), 18: (STATE, 1734112453),
           19: (DEFUSER, 199454979), 20: (PROGRESS, 195753536), 22: (SECTION, 899085191)},
    USER: {2: (USING, 2976205367), 5: (CLOCK, 2319860043)},
}
POINT = (3., -4.5, 22.)


def actors(game=GAME, pawn=PC, bomb=BOMB):
    return [dict(actor_net_guid=a, class_path=g, channel_index=a // 2, event="open", time_ms=t, packet_id=p)
            for a, g, t, p in [(10, game, 0, 1), (20, pawn, 0, 2), (40, bomb, 100, 9), (50, PC, 20, 3)]]


def reader(decl=DECL, reg=REG, roster=None, build=BUILD):
    return wire.Decoder(build, decl, reg, Actors(actors() if roster is None else roster, include_static=True))


def field(g, h, raw, width, t=100, p=11, slot=None):
    a, o = {CACHE: (10, 12), USER: (20, 22), BOMB: (40, None)}[g]
    name, crc = DECL[g][h]
    if g == CACHE:
        if slot is None:
            crc = None
        else:
            key, crc = DECL[EVENTS + ":" + name][slot]
            name += "." + key
    return field_row(time_ms=t, packet_id=p, actor_net_guid=a, object_net_guid=o, channel_index=a // 2,
                     group_path=g, handle=h, field_name=name, compatible_checksum=crc, raw_bits=raw, bit_count=width)


def command(h, i=101, t=100, p=11, who=20, site=1, progress=3.46875):
    if h == 5:
        return [(i, field(CACHE, h, None, 0, t, p))]
    values = [packed(who)]
    if h == 1:
        values.extend((struct.pack("<i", 1), struct.pack("<d", progress)))
    if h == 10:
        values.insert(0, struct.pack("<ddd", *POINT))
        if site is not None:
            values.append(bytes([site]))
    return [(i + j, field(CACHE, h, raw, 2 if j == 2 and h == 10 else len(raw) * 8, t, p, slot=j))
            for j, raw in enumerate(values)]


def properties():
    for h, raw, bits, value in [(16, b"\2", 2, 2), (17, b"\1", 1, True), (18, b"\0", 2, 0),
                                (18, b"\2", 2, 2), (19, packed(20), 8, 20), (19, b"\0", 8, 0),
                                (20, struct.pack("<d", 3.46875), 64, 3.46875),
                                (22, struct.pack("<i", 2), 32, 2)]:
        yield field(BOMB, h, raw, bits), value
    for target in (0, 42, 65):
        yield field(USER, 2, packed(target), 8), target
    yield field(USER, 5, struct.pack("<f", -1.), 32), -1.


def change(rows, j=0, **changes):
    result = rows[:]
    i, r = result[j]
    result[j] = i, r | changes
    return result


class SpikeTests(unittest.TestCase):
    def test_marker_properties_and_arguments_do_not_discard_foreign_values(self):
        decoder = reader()
        for entries in ([command(h) for h in DECL[CACHE]], [[(8, row)] for row, _ in properties()]):
            for rows in entries:
                for j, (_, row) in enumerate(rows):
                    key = row["field_name"]
                    wrong = {"value_i64": 1} if key == FLAG else {"value_bool": False}
                    with self.subTest(key=key), self.assertRaises(WireError):
                        decoder.decode(change(rows, j, **wrong))
        for wrong in (dict(bit_count=False), dict(bit_count=0.), dict(handle=5.)):
            with self.subTest(wrong=wrong), self.assertRaises(WireError):
                decoder.decode(change(command(5), **wrong))

    def test_spike_scalar_coordinates_and_typed_numbers_must_keep_wire_types(self):
        decoder = reader()
        for row, value in properties():
            key = row["field_name"]
            for column in ("handle", "time_ms", "packet_id", "channel_index", "compatible_checksum"):
                with self.subTest(key=key, column=column), self.assertRaises(WireError):
                    decoder.decode([(0, row | {column: float(row[column])})])
            if key in (SITE, STATE, SECTION, FLAG):
                change = {"value_bool": int(value)} if key == FLAG else {"value_i64": float(value)}
                with self.subTest(key=key, change=change), self.assertRaises(WireError):
                    decoder.decode([(0, row | change)])
        for obj, rows in ((10, command(5)), (20, [(0, field(USER, 2, packed(42), 8))])):
            with self.subTest(obj=obj), self.assertRaises(WireError):
                reader(reg=REG | {obj: REG[obj + 2]}).decode([(i, r | {"object_net_guid": obj}) for i, r in rows])

    def test_routes_and_bot(self):
        for pawn in (PC, BOT):
            for game in (GAME, FAST):
                decoder = reader(roster=actors(game=game, pawn=pawn))
                for h, (fn, _) in DECL[CACHE].items():
                    rows = command(h)
                    self.assertTrue(all(wire.relevant(r) for _, r in rows))
                    expected = {"function": fn}
                    if fn != STOP:
                        expected.update(character_net_guid=20, character_class=pawn, character_open_ordinal=1)
                    if fn == HALF:
                        expected.update(checkpoint_number=1, progress=3.46875)
                    if fn == PLANT:
                        expected.update(site=1, position=POINT)
                    self.assertEqual(decoder.decode(rows), expected)
        self.assertIsNone(reader().decode(command(10, site=None))["site"])
        self.assertEqual(reader().decode(command(10, site=2))["site"], 2)

    def test_single_write_members_and_failures(self):
        for row, value in properties():
            with self.subTest(name=row["field_name"]):
                key = row["field_name"]
                self.assertTrue(wire.relevant(row))
                rows = [(110, row)]
                self.assertEqual(reader().decode(rows), {"property": key, "value": value})
                for delta in (dict(handle=21), dict(compatible_checksum=0), dict(field_name=key + "X"),
                              dict(object_net_guid=12), dict(bit_count=row["bit_count"] + 1)):
                    with self.assertRaises(WireError):
                        reader().decode(change(rows, **delta))
                with self.assertRaises(WireError):
                    reader().decode(rows * 2)
                with self.assertRaises(WireError):
                    reader(decl=DECL | {row["group_path"]: {}}).decode(rows)
                claimed = {21: (key, row["compatible_checksum"])}
                with self.assertRaises(WireError):
                    reader(decl=DECL | {row["group_path"]: claimed}).decode(change(rows, handle=21))
        for h, raw, w in [(16, b"\0", 2), (16, b"\3", 2), (18, b"\3", 2), (18, b"\5", 2),
                          (19, packed(40), 8), (22, struct.pack("<i", 3), 32)]:
            with self.assertRaises(WireError):
                reader().decode([(0, field(BOMB, h, raw, w))])
        self.assertFalse(wire.relevant(field(BOMB, 18, b"\0", 2) | {"handle": 15, "field_name": "Other"}))
        with self.assertRaises(WireError):
            reader(roster=actors(bomb=PC)).decode([(0, field(BOMB, 18, b"\1", 2))])

    def test_missing_or_conflicting_usable(self):
        for pair in [("Usable", 20), ("Other", 40), ("Usable", None)]:
            with self.assertRaises(WireError):
                reader(reg=REG | {42: pair}).decode([(0, field(USER, 2, packed(42), 8))])
        for obj in (None, 21, 24):
            with self.assertRaises(WireError):
                reader(reg=REG | {21: REG[22]}).decode([(0, field(USER, 5, b"\0" * 4, 32) | {"object_net_guid": obj})])

    def test_every_route_requires_actor_cache_and_component(self):
        for h, (fn, _) in DECL[CACHE].items():
            rows = command(h)
            for delta in (dict(packet_id=0), dict(actor_net_guid=20), dict(handle=0),
                          dict(channel_index=4), dict(group_path=BOMB), dict(object_net_guid=None),
                          dict(object_net_guid=13), dict(field_name=fn + "Other"), dict(compatible_checksum=1)):
                with self.subTest(fn=fn, change=delta), self.assertRaises(WireError):
                    reader(reg=REG | {13: REG[12]}).decode(change(rows, **delta))
            for dec in (reader(build="next"), reader(decl=DECL | {CACHE: {}}), reader(roster=actors(game=PC)),
                        reader(reg=REG | {12: ("Comp_BombEvents", 20)}), reader(reg=REG | {12: ("Other", 10)})):
                with self.assertRaises(WireError):
                    dec.decode(rows)
            if fn != STOP:
                with self.assertRaises(WireError):
                    reader(decl=DECL | {EVENTS + ":" + fn: {}}).decode(rows)
        with self.assertRaises(WireError):
            reader().decode([])

    def test_pawn_lifetime_and_actor_parity(self):
        for who in (0, 40, 58):
            with self.assertRaises(WireError):
                reader().decode(command(4, who=who))
        rows = actors()
        static = [rows[j] | {"actor_net_guid": a} for j, a in [(0, 11), (1, 21)]]
        dec = reader(roster=rows + static, reg=REG | {12: ("Comp_BombEvents", 11)})
        with self.assertRaises(WireError):
            dec.decode(change(command(4), actor_net_guid=11))
        with self.assertRaises(WireError):
            reader(roster=rows + static).decode(command(4, who=21))
        with self.assertRaises(WireError):
            reader(roster=rows + [rows[1] | {"event": "close", "packet_id": 10}]).decode(command(4))

    def test_consecutive_and_partial_calls(self):
        calls = [command(h, i=i) for h, i in [(4, 1), (4, 2), (5, 3), (5, 4), (1, 5), (1, 8), (10, 11), (10, 14)]]
        self.assertEqual(list(wire.grouped(sum(calls, []))), calls)
        for rows in (command(10)[:1], command(1)[:2], command(10)[1:], command(4) * 2,
                     command(1)[::-1], command(10)[:1] + command(10, i=102)[1:],
                     change(command(1), 2, packet_id=13), change(command(10), 2, compatible_checksum=0),
                     change(command(1), 1, raw_bits=struct.pack("<i", 2)), command(1, progress=0.),
                     command(10, site=0), command(10, site=3), change(command(4), value_i64=90),
                     command(5) * 2, change(command(5), bit_count=1), change(command(5), raw_bits=b"")):
            with self.assertRaises(WireError):
                reader().decode(rows)
