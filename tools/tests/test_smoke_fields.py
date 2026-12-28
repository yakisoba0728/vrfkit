"""Synthetic independent movement words, state references and empty RPCs."""
from __future__ import annotations

import json
import struct
from types import SimpleNamespace
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from movement_evidence import Actors
from wire_fixtures import BitWriter, field_row, packed
import smoke_fields as wire

VERSION = "++Ares-Core+release-"
BUILD = VERSION + "13.11"
BASE = "/Game/Characters/"
PC = BASE + "Wraith/Wraith_PC.Wraith_PC_C"
MPC = BASE + "Mage/Mage_PC.Mage_PC_C"
W = BASE + "Wraith/S0/Ability_4/"
M = BASE + "Mage/S0/Ability_E/"
ITEM = W + "Ability_Wraith_4_Smoke.Ability_Wraith_4_Smoke_C"
MITEM = M + "Ability_Mage_E_WorldSmoke.Ability_Mage_E_WorldSmoke_C"
MISSILE = W + "Projectile_Wraith_4_Smoke.Projectile_Wraith_4_Smoke_C"
MAGE = M + "Projectile_Mage_E_WorldSmoke.Projectile_Mage_E_WorldSmoke_C"
ZONE = W + "Zone_Wraith_4_Smoke.Zone_Wraith_4_Smoke_C"
WORLD = M + "GameObject_Mage_E_WorldSmoke.GameObject_Mage_E_WorldSmoke_C"
MACHINE = "/Script/ShooterGame.EquippableStateMachineComponent"
CURRENT = "CurrentState"
START = "AuthStartWorldTime"
CNC = "_ClassNetCache"
STOP = "MulticastStopProjectile"
SHIELD = "MulticastCreateShield"
END = "MulticastStartEndTelegraphAndDestroySmoke"
MOTION = "ReplicatedMovement"
CLASSES = {10: PC, 20: ITEM, 30: MISSILE, 40: ZONE, 50: MPC, 60: MITEM, 70: MAGE, 80: WORLD}
REG = {22: ("EquippableStateMachine", 20), 24: ("TargetingToggle_StateMachine", 20),
       26: ("UnequipDelayState", 20), 28: ("TargetingToggle_WaitForUnequip", 20),
       62: ("EquippableStateMachine", 60), 64: ("Reactivate_ReactivateTimeState", 60)}


def roster(build=BUILD, *, reg=None):
    slots = {10: (MOTION, 2749104612), 11: ("Owner", 1022089157), 13: ("Instigator", 220456479)}
    declared = {g: slots.copy() for g in (ZONE, WORLD, MISSILE, MAGE)}
    declared.update({MACHINE: {2: (CURRENT, 4056670932), 4: (START, 3155614714)},
                     MISSILE + CNC: {4: (STOP, 3372807587)}, MAGE + CNC: {3: (STOP, 3372807587)},
                     WORLD + CNC: {0: (SHIELD, 2303833469), 1: (END, 2820824524)}})
    for group in (PC, MPC):
        declared[group] = {h: ("bCrouchHeld", 1111509696) for h in (51, 53, 58)}
    rows = [dict(actor_net_guid=a, event="open", channel_index=a + 1, class_path=g, time_ms=10, packet_id=5)
            for a, g in CLASSES.items()]
    return SimpleNamespace(actors=Actors(rows), declared=declared, registry=REG if reg is None else reg, build=build)


def field(a, h, raw=None, width=None, *, g=None, obj=None, **typed):
    group = g or CLASSES[a]
    name, checksum = roster().declared[group][h]
    return field_row(actor_net_guid=a, object_net_guid=obj, channel_index=a + 1, field_name=name,
                     handle=h, group_path=group, time_ms=50, packet_id=15,
                     compatible_checksum=None if group.endswith(CNC) else checksum,
                     raw_bits=raw, bit_count=len(raw or b"") * 8 if width is None else width, **typed)


def ref(a, h, v, **kw):
    return field(a, h, packed(v), value_i64=v, **kw)


def motion(a=30, *, location=(-1025, 2030, 711), velocity=(3200, -3, 90), rotation=(1, 130, 0),
           scaled=True, flags=0, width=8, extra=0, explicit_zero=False):
    b = BitWriter().write(flags, 4)
    for parts in (location, velocity):
        bits = max((x if x >= 0 else ~x).bit_length() for x in parts) + 1
        bits += extra
        b.write(bits + int(scaled) * 64, 7)
        for x in parts:
            b.write(x, bits)
        if parts is location:
            for angle in rotation:
                b.write(bool(angle) or explicit_zero, 1)
                if angle or explicit_zero:
                    b.write(angle, width)
    text = dict(location=dict(zip("xyz", location)), linear_velocity=dict(zip("xyz", velocity)),
                rotation=dict(zip(("pitch", "yaw", "roll"), [r * 360 / 256 for r in rotation])),
                angular_velocity=None, simulated_physics_sleep=False, rep_physics=False,
                server_frame=None, server_physics_handle=None)
    return field(a, 10, *b.to_bytes(), value_str=json.dumps(text))


def view(row, root=None):
    return wire.Decoder(root or roster()).observe(115, row)


class SmokeFields(unittest.TestCase):
    def bad(self, row, root=None):
        z = view(row, root)
        self.assertNotEqual(z["status"], "decoded")
        self.assertIsNone(z["value"])
        self.assertIsNone(z["state_path"])
        if not z.get("redacted"):
            self.assertEqual(z["raw_bits_hex"], row["raw_bits"].hex() if row["raw_bits"] is not None else None)

    def test_movement_whole_units_and_rotation_presence(self):
        for a in (30, 40, 70, 80):
            row = motion(a, rotation=(0, 0, 0), velocity=(0, 0, 0)) if a in (40, 80) else motion(a)
            z = view(row)
            self.assertEqual(z["status"], "decoded")
            self.assertEqual(z["value"], json.loads(row["value_str"]))
            self.assertEqual(z["physical_row_ordinal"], 115)
            self.assertEqual(z["class_path"], CLASSES[a])
            self.assertEqual(z["actor_open_ordinal"], a // 10 - 1)
            self.assertEqual(z["raw_bits_hex"], row["raw_bits"].hex())
            self.assertIsNone(z["component_path"])
        self.assertEqual(view(motion(rotation=(0, 64, 0)))["value"]["rotation"]["yaw"], 90)

    def test_corrupt_windows_and_typed_movement(self):
        original = motion(location=(-2025, 2075, 711))
        for row in (motion(scaled=False), motion(width=16), motion(flags=1), motion(flags=8)):
            self.bad(row)
        for k in range(original["bit_count"]):
            buf = bytearray(original["raw_bits"])
            buf[k // 8] ^= 1 << (k % 8)
            self.bad(original | {"raw_bits": bytes(buf)})
        for d in (-1, 1):
            n = original["bit_count"] + d
            self.bad(original | {"bit_count": n, "raw_bits": original["raw_bits"][:(n + 7) // 8]})
        buf = original["raw_bits"]
        self.assertNotEqual(original["bit_count"] % 8, 0)
        self.bad(original | {"raw_bits": buf[:-1] + bytes([buf[-1] | 128])})
        text = motion(rotation=(0, 64, 0))["value_str"]
        for bad in (None, "{", text.replace('"rep_physics": false', '"rep_physics": 0'),
                    text.replace('"simulated_physics_sleep": false', '"simulated_physics_sleep": 0'),
                    text.replace("0.0", "false", 1),
                    text.replace("-1025", "-1024"), text.replace("-3,", "0,"),
                    text.replace('"server_frame": null', '"server_frame": 0'),
                    '{"rep_physics":false,' + text[1:], '{"extra":1,' + text[1:]):
            self.bad(motion(rotation=(0, 64, 0)) | {"value_str": bad})
        self.bad(original | {"value_i64": 0})

    def test_noncanonical_motion_and_unobserved_call(self):
        for row in (motion(extra=1), motion(explicit_zero=True), motion(rotation=(1, 2, 3)),
                    motion(40, velocity=(0, 0, 0)), motion(80, rotation=(0, 0, 0))):
            self.bad(row)
        self.bad(field(80, 1, g=WORLD + CNC), roster(VERSION + "13.10"))
        self.assertEqual(view(field(80, 0, g=WORLD + CNC), roster(VERSION + "13.10"))["status"], "decoded")

    def test_smoke_markers_require_an_integer_width_and_distinct_component_keys(self):
        for example in (field(80, 0, g=WORLD + CNC), ref(20, 2, 26, g=MACHINE, obj=22), motion()):
            for key in ("handle", "channel_index", "compatible_checksum", "object_net_guid"):
                if example[key] is not None:
                    with self.subTest(key=key, name=example["field_name"]):
                        self.bad(example | {key: float(example[key])})
        for width in (False, 0.0):
            with self.subTest(width=width):
                self.bad(field(80, 0, g=WORLD + CNC) | {"bit_count": width})
        self.bad(ref(20, 2, 26, g=MACHINE, obj=20), roster(reg=REG | {20: REG[22]}))

    def test_machine_and_toggle_are_distinct(self):
        for actor, component, target, name in ((20, 22, 26, "UnequipDelayState"),
                                                (20, 24, 28, "TargetingToggle_WaitForUnequip"),
                                                (60, 62, 64, "Reactivate_ReactivateTimeState"),
                                                (20, 22, 0, None)):
            w = ref(actor, 2, target, g=MACHINE, obj=component)
            result = view(w)
            self.assertEqual((result["value"], result["state_path"]), (target, name))
            self.assertEqual(result["component_path"], REG[component][0])
            self.bad(w | {"value_i64": target + 2})
        w = ref(20, 2, 26, g=MACHINE, obj=22)
        for obj in (24, 23, None, 62):
            self.bad(w | {"object_net_guid": obj})
        for reg in ({}, {26: ("UnequipDelayState", 60)}, {22: ("Other", 20)},
                    {22: ("EquippableStateMachine", 10)}, {26: ("Reactivate_EquipState", 20)}):
            self.bad(w, roster(reg={} if not reg else REG | reg))
        self.bad(ref(20, 2, 27, g=MACHINE, obj=22), roster(reg=REG | {27: REG[26]}))
        self.bad(ref(20, 2, 26, g=MACHINE, obj=23), roster(reg=REG | {23: REG[22]}))
        self.bad(ref(20, 2, 38, g=MACHINE, obj=22))
        self.bad(ref(20, 2, 28, g=MACHINE, obj=22))
        self.bad(w | {"group_path": ITEM})
        root = roster()
        root.declared[ITEM] = root.declared[MACHINE]
        self.bad(w | {"group_path": ITEM}, root)
        self.bad(w | {"raw_bits": bytes((53, 0)), "bit_count": 16})

    def test_state_time_and_three_crouch_slots(self):
        for dt in (0., 21.25):
            row = field(20, 4, struct.pack("<f", dt), g=MACHINE, obj=22, value_f64=dt)
            self.assertEqual(view(row)["value"], dt)
            self.bad(row | {"value_f64": dt + .25})
            self.bad(row | {"value_f64": None})
            self.bad(row | {"bit_count": 31})
        for dt in (-1., float("nan")):
            self.bad(field(20, 4, struct.pack("<f", dt), g=MACHINE, obj=24, value_f64=dt))
        for rel, h in (("11.06", 51), ("11.11", 51), ("12.00", 53), ("12.02", 53), ("12.04", 58), ("13.11", 58)):
            r = roster(VERSION + rel)
            for j in (51, 53, 58):
                row = field(10, j, b"\1", 1, value_bool=True)
                if h != j:
                    self.bad(row, r)
                    continue
                self.assertIs(view(row, r)["value"], True)
                self.assertIs(view(row | {"value_bool": False, "raw_bits": b"\0"}, r)["value"], False)
                for change in (dict(value_bool=False), dict(value_bool=None), dict(raw_bits=b"\3"), dict(bit_count=2)):
                    self.bad(row | change, r)
        self.assertIs(view(field(50, 53, b"\0", 1, value_bool=False), roster(VERSION + "12.00"))["value"], False)

    def test_owner_instigator_and_null_zone_owner(self):
        for a in (30, 40, 70, 80):
            for h in (11, 13):
                v = ref(a, h, 512)
                self.assertEqual(view(v)["value"], 512)
                self.bad(v | {"value_i64": 514})
                self.bad(v | {"value_i64": None})
                self.bad(ref(a, h, 513))
                if (a, h) != (80, 11):
                    self.bad(ref(a, h, 0))
        self.assertEqual(view(ref(80, 11, 0))["value"], 0)

    def test_empty_calls_keep_their_own_declaration(self):
        self.bad(field(30, 3, g=MAGE + CNC))
        self.bad(field(40, 4, g=MISSILE + CNC))
        for a, h, n in ((30, 4, STOP), (70, 3, STOP), (80, 0, SHIELD), (80, 1, END)):
            g = CLASSES[a] + CNC
            row = field(a, h, g=g)
            z = view(row)
            self.assertEqual(z["field_name"], n)
            self.assertIs(z["value"], True)
            self.assertIsNone(z["raw_bits_hex"])
            for delta in (dict(raw_bits=b""), dict(bit_count=1), dict(value_i64=0),
                          dict(compatible_checksum=3372807587), dict(group_path=CLASSES[a]),
                          dict(handle=h+1), dict(field_name="Unknown")):
                self.bad(row | delta)
            r = roster()
            r.declared[g][h] = n, r.declared[g][h][1] ^ 1
            self.bad(row, r)

    def test_actor_scope_and_declaration_drift(self):
        w = motion()
        for delta in (dict(actor_net_guid=40), dict(actor_net_guid=99), dict(channel_index=10),
                      dict(object_net_guid=0), dict(packet_id=4), dict(time_ms=9),
                      dict(handle=12), dict(field_name="Other"), dict(compatible_checksum=2749104613),
                      dict(group_path=MISSILE + CNC), dict(group_path=ZONE)):
            self.bad(w | delta)
        self.bad(w, roster(VERSION + "13.09"))
        self.bad(motion(70), roster(VERSION + "12.01"))
        r = roster()
        r.declared[MISSILE][10] = MOTION, 0
        self.bad(w, r)
        r = roster()
        r.actors.conflicts.add(30)
        self.bad(w, r)
        r = roster()
        r.declared[MACHINE][2] = "Other", 4056670932
        self.bad(ref(20, 2, 26, g=MACHINE, obj=22), r)
        self.bad(field(10, 58, b"\0", 1, value_bool=False) | {"object_net_guid": 20})


class OpeningState(unittest.TestCase):
    def test_measured_code_never_promotes_pending_state_or_an_unknown_receiver(self):
        r = roster()
        r.declared[ZONE][15] = ("200", 2250887200)
        row = field_row(actor_net_guid=40, object_net_guid=None, channel_index=41,
                        handle=15, time_ms=50, packet_id=15, group_path=ZONE,
                        field_name="200", compatible_checksum=2250887200, raw_bits=bytes([1]), bit_count=3)
        self.assertEqual(wire.opening_state(row, r), 1)
        for patch in (dict(field_name="PendingState"), dict(group_path=PC), dict(handle=14),
                      dict(bit_count=2), dict(raw_bits=bytes([9])), dict(raw_bits=bytes([2])),
                      dict(actor_net_guid=80, channel_index=81), dict(value_bool=True)):
            with self.assertRaises(wire.WireError):
                wire.opening_state(row | patch, r)
        r.build = VERSION + "13.05"
        with self.assertRaises(wire.WireError):
            wire.opening_state(row, r)
