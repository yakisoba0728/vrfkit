"""Damage clocks and independent victim observations on synthetic force commands."""
from collections import Counter
import copy
import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from wire_bits import WireError
from wire_fixtures import field_row, packed, rpc_key_aliases
from movement_evidence import Actors
from test_force_modules import actor_rows, common

import force_damage as damage

BASE = "/Script/ShooterGame.DamageableComponent"
CNC = BASE + "_ClassNetCache"
POINT = "MulticastNotifyDamage_Point"
DIRECT = "MulticastNotifyDamage_Base"
FIELDS = [
    ("DamageTaken", 373546733, 2316259323, struct.pack("<f", 21.)),
    ("DamageDealt", 2411199848, 335244414, struct.pack("<f", 40.)),
    ("bDamageKilledTarget", 1627280815, 1228896670, b"\1"),
    ("bAliveAfterDamage", 3523006155, 1964615831, b"\0"),
    ("DamageCauser", 3250755477, 2455349017, packed(66)),
    ("EquippableUsed", 3290343956, 3217918666, packed(42)),
    ("EventInstigatorPawn", 2473927862, 3295323353, packed(24)),
    ("Character", 3039481810, 1975676705, packed(20)),
    ("NetTimestamp", 2428555334, 3459000585, struct.pack("<f", 2.5)),
    ("RespawnNumber", 3039845814, 2991234449, struct.pack("<i", 4)),
    ("VictimRespawnNumber", 3358662469, 564281702, struct.pack("<i", 4)),
    ("bIsWallPenetration", 269137466, None, b"\1"),
]
REGISTRY = {34: ("DamageHandlerComponent", 20)}
PREFIX = "++Ares-Core+release-"


def notification(fn=POINT, layout=1):
    slots = [(0, 1, 2, 3, 5, 7, 15, 18, 19, 20, 22, 27),
             (0, 1, 2, 3, 5, 7, 15, 19, 20, 21, 23, 28),
             (0, 1, 2, 3, 5, 7, 16, 20, 21, 22, 24, 29)][layout]
    h = int(fn == POINT)
    declared = {CNC: {h: (fn, 457657198 if h == 1 else 3601293819)}, BASE + ":" + fn: {}}
    coords = dict(common(packet=10), object_net_guid=34)
    rows = []
    for i, (key, point, direct, value) in zip(slots, FIELDS):
        crc = point if h else direct
        if crc is None:
            continue
        declared[BASE + ":" + fn][i] = key, crc
        row = field_row(coords, group_path=CNC, handle=h, field_name=fn + "." + key, compatible_checksum=crc,
                        raw_bits=value, bit_count=1 if key.startswith("b") else 8 * len(value))
        rows.append((40 + i, row))
    return declared, rows


def decoded(declared, rows, branch="13.05", registry=REGISTRY):
    return damage.decode(rows, PREFIX + branch, declared, registry, Actors(actor_rows()))


class DamageTests(unittest.TestCase):
    def test_numeric_coordinate_aliases_cannot_identify_a_damage_witness(self):
        declared, rows = notification()
        indices, source = zip(*rows)
        for key, changed in rpc_key_aliases(source):
            with self.subTest(key=key), self.assertRaises(WireError):
                decoded(declared, list(zip(indices, changed, strict=True)))

    def test_force_damage_fields_cannot_have_a_second_or_inexact_projection(self):
        for i, changes in ((0, {"value_f64": 21}), (1, {"value_str": "40"}), (2, {"value_bool": 1}),
                           (4, {"value_bool": False}), (8, {"value_i64": 2}), (9, {"value_i64": 4.})):
            declared, rows = notification()
            rows[i][1].update(changes)
            with self.subTest(changes=changes), self.assertRaises(WireError):
                decoded(declared, rows)

    def test_both_damage_routes_and_all_three_parameter_shifts(self):
        for fn in (DIRECT, POINT):
            for layout, build in enumerate(("12.08", "13.09", "13.10")):
                decl, rows = notification(fn, layout)
                data = decoded(decl, rows, build)
                self.assertEqual(data["DamageTaken"], 21.)
                self.assertEqual(data["DamageDealt"], 40.)
                self.assertTrue(data["bDamageKilledTarget"])
                self.assertFalse(data["bAliveAfterDamage"])
                self.assertEqual(data["DamageCauser"], 66)
                self.assertEqual(data["Character"], 20)
                self.assertEqual(data["EquippableUsed"], 42)
                self.assertEqual(data["EventInstigatorPawn"], 24)
                self.assertEqual(data["NetTimestamp"], 2.5)
                self.assertEqual(data["RespawnNumber"], 4)
                self.assertEqual(data["VictimRespawnNumber"], 4)
                self.assertIs(data.get("bIsWallPenetration"), True if fn == POINT else None)
                with self.assertRaises(WireError):
                    decoded(decl, rows, ("13.01", "13.10", "12.08")[layout])

    def test_early_declaration_is_not_a_late_build_fallback(self):
        for fn in (DIRECT, POINT):
            with self.assertRaises(WireError):
                decoded(*notification(fn, 0), branch="13.11")

    def test_incomplete_duplicate_spliced_and_conflicting_values(self):
        declared, rows = notification()
        for invalid in (rows[:-1], rows[1:], rows[:3] + rows[2:], list(reversed(rows))):
            with self.assertRaises(WireError):
                decoded(declared, invalid)
        for i, changes in ((0, dict(value_f64=20.)), (1, dict(raw_bits=struct.pack("<f", float("inf")))),
                           (2, dict(value_bool=False)), (3, dict(raw_bits=b"\2")), (4, dict(packet_id=11)),
                           (5, dict(raw_bits=b"\x55\x00", bit_count=16)), (6, dict(channel_index=7)),
                           (7, dict(group_path="Other")), (8, dict(compatible_checksum=1)),
                           (9, dict(value_i64=3)), (10, dict(handle=0)), (11, dict(bit_count=2))):
            bad = copy.deepcopy(rows)
            bad[i][1].update(changes)
            with self.subTest(i=i), self.assertRaises(WireError):
                decoded(declared, bad)
        with self.assertRaises(WireError):
            decoded(declared, rows, registry={34: ("DamageHandlerComponent", 24)})
        for group, members in declared.items():
            for i in members:
                altered = copy.deepcopy(declared)
                del altered[group][i]
                with self.subTest(group=group, h=i), self.assertRaises(WireError):
                    decoded(altered, rows)

    def test_same_life_clock_and_character_keep_multiple_notifications_and_both_orders(self):
        data = decoded(*notification())
        evidence = damage.Observations()
        for i, change in enumerate(({}, dict(Character=24), dict(NetTimestamp=2.25), dict(RespawnNumber=5), {})):
            evidence.add(40 + 40 * i, common(packet=10 + i), data | change)
        evidence.add(300, common(time=101), data)
        actor = {"identity": common(), "time_ms": 100, "packet_id": 11, "first": 100,
                 "event": {"net_timestamp": 2.5, "respawn_number": 4}}
        matches = evidence.at(actor)
        self.assertEqual(matches, [40, 200])
        actor["identity"]["actor_net_guid"] = 24
        self.assertEqual(evidence.at(actor), [])
        self.assertEqual(Counter(matches), {40: 1, 200: 1})
