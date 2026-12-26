"""Check every temporary-death shape including the duplicate EquippableUsed."""
from __future__ import annotations

import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from life_fixtures import BASE, CNC, EARLY, LATE, PREFIX, edit
from temporary_fixtures import DIRECT, OLD, POINT, fixture, make, vector
import temporary_deaths as temp
from wire_bits import WireError
from wire_fixtures import packed


def patch(call, label, occurrence=0, **changes):
    pos = [k for k, (_, row) in enumerate(call) if row["field_name"].partition(".")[2] == label][occurrence]
    return edit(call, pos, **changes)


def remove(call, *labels):
    rows = [z for _, z in call if z["field_name"].partition(".")[2] not in labels]
    return list(enumerate(rows, call[0][0]))


class DownTests(unittest.TestCase):
    def test_three_layouts_both_equippables_and_non_weapon_form(self):
        for r in (fixture(), fixture(build=PREFIX+"12.04", old_credit=True), fixture(build=LATE, late=True)):
            for gun in (0, 880):
                q = temp.decode(r, make(r, gun=gun))
                self.assertEqual(q["function"], POINT)
                self.assertEqual(q["target"]["player_state_net_guid"], 140)
                self.assertEqual(q["dealer"]["character_net_guid"], 80)
                self.assertIs(q["recovers_instantly"], True)
                self.assertEqual(q["equippable_net_guid"], gun or None)
                args = q["damage"]
                self.assertEqual(args["EquippableUsed"], gun)
                self.assertEqual(args["DamageOrigin"], (11., .04, -.15))
                self.assertEqual(args["DamageImpactLocation"], (-80., 4., 1.))
                self.assertEqual(args["DamagedBone"], "0")
                self.assertEqual(args["LifeChangeEvents"][1]["DeltaLife"], -10.)
                self.assertEqual(q["sections"][1]["path"], "AttachedDamageSection")
                self.assertEqual(q["sections"][1]["outer_net_guid"], 17202)
                self.assertEqual(q["sections"][-1]["path"], "HealthDamageSection")
                self.assertEqual(q["life_residual"], 0.)
        r = fixture()
        self.assertEqual(len(temp.decode(r, make(r, attached=False))["sections"]), 2)
        r = fixture(agent="Grenadier")
        x = temp.decode(r, make(r, instant=False))
        self.assertIsNone(x["recovers_instantly"])
        self.assertEqual(x["damage"]["LifeChangeEvents"][-1]["LifeResult"], 0.)

    def test_base_discriminates_missing_attacker_and_actual_damage(self):
        r = fixture(DIRECT)
        self.assertEqual(temp.decode(r, make(r, DIRECT))["damage"]["DamageTaken"], 30.)
        q = temp.decode(r, make(r, DIRECT, damage=False))
        self.assertIsNone(q["dealer"])
        self.assertIsNone(q["equippable_net_guid"])
        self.assertIsNone(q["life_residual"])
        self.assertIsNone(q["damage"]["DamageOrigin"])
        self.assertEqual(q["unlocated_origin_bits_per_axis"], 46)
        self.assertEqual(q["damage"]["RespawnNumber"], -1)
        self.assertEqual(q["damage"]["VictimRespawnNumber"], 0)
        r = fixture(DIRECT, agent="Wraith")
        raw, w = vector(1, (0, 0, 0))
        q = temp.decode(r, patch(make(r, DIRECT, False), "DamageOrigin", raw_bits=raw, bit_count=w))
        self.assertEqual(q["unlocated_origin_bits_per_axis"], 1)

    def test_legacy_scalar_stays_separate(self):
        r = fixture(OLD, EARLY)
        for damage in (False, True):
            q = temp.decode(r, make(r, OLD, damage))
            self.assertIsNone(q["damage"])
            self.assertEqual(q["legacy_response_byte"], 0 if damage else None)
            self.assertEqual(q["equippable_net_guid"], 880 if damage else None)
        for call in (patch(make(r, OLD), "DamageResponse", raw_bits=b"\1"),
                     remove(make(r, OLD), "DamageResponse"), remove(make(r, OLD), "EquippableUsed"),
                     remove(make(r, OLD), "DamagerPlayer"), remove(make(r, OLD), "bRecoversInstantly")):
            with self.assertRaises(WireError):
                temp.decode(r, call)

    def test_scope_signature_and_present_declarations(self):
        for fn, build, extra, damage in ((OLD, PREFIX+"11.06", {}, False), (OLD, PREFIX+"11.10", {}, True),
                                         (DIRECT, PREFIX+"13.02", {}, True), (DIRECT, PREFIX+"12.07", {}, False),
                                         (POINT, PREFIX+"13.09", {}, True), (POINT, "unknown", {}, True),
                                         (POINT, LATE, {}, True), (POINT, PREFIX+"12.02", {}, True)):
            r = fixture(fn, build, **extra)
            with self.assertRaises(WireError):
                temp.decode(r, make(r, fn, damage))
        for group, slots in ((BASE+POINT, [0, 2, 9, 11, 12, 14, 20, 36, 37]), (CNC, [22])):
            for h in slots:
                for j in (0, 1):
                    r = fixture()
                    call = make(r)
                    name, crc = r.declared[group][h]
                    r.declared[group][h] = ("bad", crc) if j == 0 else (name, crc+1)
                    with self.assertRaises(WireError):
                        temp.decode(r, call)

    def test_identity_coordinates_order_and_duplicate_argument(self):
        r = fixture()
        q = make(r)
        for change in (dict(time_ms=1), dict(packet_id=1), dict(actor_net_guid=80),
                       dict(channel_index=3), dict(object_net_guid=200), dict(group_path="different"),
                       dict(compatible_checksum=0), dict(handle=21), dict(bit_count=11)):
            with self.assertRaises(WireError):
                temp.decode(r, edit(q, 5, **change))
        for call in ([], q[1:], q[:5]+q[6:], q+q[-1:], remove(q, "Character"),
                     remove(q, "DamagerPlayer"), remove(q, "LifeChangeEvents"), remove(q, "EquippableUsed"),
                     patch(q, "EquippableUsed", 0, compatible_checksum=2818282164),
                     patch(q, "EquippableUsed", 1, compatible_checksum=1769298539),
                     patch(q, "EquippableUsed", 1, value_i64=None),
                     patch(q, "EquippableUsed", 0, value_i64=None),
                     patch(q, "EquippableUsed", 1, value_i64=882, raw_bits=packed(882)),
                     patch(q, "EquippableUsed", 1, value_i64=0, raw_bits=packed(0), bit_count=8),
                     patch(q, "bRecoversInstantly", value_bool=False, raw_bits=b"\0"),
                     patch(q, "DamageTaken", value_f64=30.), patch(q, "Character", raw_bits=packed(302)),
                     patch(q, "DamagerPlayerState", raw_bits=packed(12)),
                     patch(q, "EventInstigatorPawn", raw_bits=packed(82)),
                     patch(q, "DamageTaken", raw_bits=struct.pack("<f", 31.)),
                     patch(q, "LifeChangeEventIndex", raw_bits=bytes(4)),
                     patch(q, "VictimRespawnNumber", raw_bits=bytes(4)),
                     patch(q, "bAliveAfterDamage", raw_bits=b"\0"),
                     patch(q, "bDamageKilledTarget", raw_bits=b"\1"),
                     patch(q, "DamageDirection", raw_bits=bytes(6))):
            with self.assertRaises(WireError):
                temp.decode(r, call)

    def test_child_only_on_shifted_point_and_no_missing_or_stale_child(self):
        r = fixture(build=LATE, late=True)
        call = make(r)
        child = "LifeChangeEvents[1].DeltaLife"
        for q in (remove(call, child), patch(call, child, value_f64=-9.), patch(call, child, bit_count=30),
                  patch(call, child, compatible_checksum=0), patch(call, child, packet_id=77),
                  patch(call, child, raw_bits=struct.pack("<f", -11.), value_f64=-11.)):
            with self.assertRaises(WireError):
                temp.decode(r, q)

    def test_window_gaps_repeated_slots_and_unmeasured_forms(self):
        r = fixture()
        q = make(r)
        duplicate = [row for _, row in q]
        duplicate.insert(5, duplicate[5])
        for call in ([(i + (j >= 4), z) for j, (i, z) in enumerate(q)], list(enumerate(duplicate, 25)),
                     make(r, gun=8821), make(r, gun=62), remove(q, "bRecoversInstantly")):
            with self.assertRaises(WireError):
                temp.decode(r, call)
        r = fixture(DIRECT)
        raw, w = vector(1, (0, 0, 0))
        for call in (make(r, DIRECT, attached=False), patch(make(r, DIRECT, False), "DamageOrigin",
                                                           raw_bits=raw[:1]+b"\x80", bit_count=w)):
            with self.assertRaises(WireError):
                temp.decode(r, call)

    def test_consistent_but_wrong_section_roles(self):
        r = fixture()
        q = make(r)
        parent = next(z for _, z in q if z["field_name"].endswith(".LifeChangeEvents"))
        raw = bytearray(parent["raw_bits"])
        raw[4:6] = packed(501)
        r.registry[501] = "ShieldDamageSection", 300
        with self.assertRaises(WireError):
            temp.decode(r, patch(q, "LifeChangeEvents", raw_bits=bytes(raw)))
        # Valid component names, but the pair of sections is duplicated,
        # missing a shield, or names health before another section.
        for n, changed in ((17200, ("ShieldDamageSection", 300)), (500, ("AttachedDamageSection", 17202))):
            r = fixture()
            r.registry[n] = changed
            with self.assertRaises(WireError):
                temp.decode(r, make(r, attached=n != 500))
        r = fixture()
        r.registry[500], r.registry[502] = r.registry[502], r.registry[500]
        with self.assertRaises(WireError):
            temp.decode(r, make(r, attached=False))

    def test_earlier_parent_cannot_absorb_shifted_children(self):
        call = make(fixture(build=LATE, late=True))
        r = fixture()
        start = make(r)
        child = next(z for _, z in call if z["field_name"].endswith("[0].ChangedComponent"))
        src = [z for _, z in start]
        pos = next(i for i, q in enumerate(src) if q["field_name"].endswith(".LifeChangeEvents"))
        for offset in (0, 1):
            with self.assertRaises(WireError):
                temp.decode(r, list(enumerate(src[:pos+offset]+[child]+src[pos+offset:], 25)))

    def test_section_order_registry_and_window(self):
        for k, changed in ((502, ("HealthDamageSection", 80)), (17200, ("AttachedDamageSection", 300)),
                           (17200, ("AttachedDamageSection", 8)), (500, ("HealthDamageSection", 300)),
                           (500, ("ShieldDamageSection", 80))):
            r = fixture()
            r.registry[k] = changed
            with self.assertRaises(WireError):
                temp.decode(r, make(r))
        r = fixture()
        call = make(r)
        parent = next(z for _, z in call if z["field_name"].endswith(".LifeChangeEvents"))
        raw = parent["raw_bits"]
        for bit in (0, 8, 16, 24, 33, 160, 161, 482, 490, 506, 510):
            b = bytearray(raw)
            b[bit//8] ^= 1 << (bit % 8)
            with self.assertRaises(WireError):
                temp.decode(r, patch(call, "LifeChangeEvents", raw_bits=bytes(b)))
        for n in (498, 506, 508):
            with self.assertRaises(WireError):
                temp.decode(r, patch(call, "LifeChangeEvents", bit_count=n))

    def test_missing_attacker_only_allows_the_measured_empty_response(self):
        r = fixture(DIRECT)
        call = make(r, DIRECT, False)
        for key, raw in (("DamageTaken", struct.pack("<f", .1)), ("DamageDealt", struct.pack("<f", -1.)),
                         ("RespawnNumber", bytes(4)), ("NetTimestamp", bytes(4)), ("Character", packed(2)),
                         ("DamageCauser", packed(2)), ("RegionalDamage", b"\0"),
                         ("LifeChangeEventIndex", struct.pack("<i", 1))):
            with self.assertRaises(WireError):
                temp.decode(r, patch(call, key, raw_bits=raw))
        for n, v in ((46, (1, 1 << 44, 0)), (46, (0, 1, 0)), (47, (0, 1 << 45, 0)), (3, (0, 2, 0))):
            raw, w = vector(n, v)
            with self.assertRaises(WireError):
                temp.decode(r, patch(call, "DamageOrigin", raw_bits=raw, bit_count=w))
        for q in (remove(call, "bRecoversInstantly"), remove(call, "DamageOrigin"),
                  patch(call, "DamageOrigin", raw_bits=b"\1\0", bit_count=10)):
            with self.assertRaises(WireError):
                temp.decode(r, q)
