"""Resource counters, rate changes and anonymous component words."""
from __future__ import annotations

import math
import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import ability_resources as res
from check_checksum_types import compatible_checksum
from movement_evidence import Actors
from wire_bits import WireError
from wire_fixtures import field_row

BUILD = "++Ares-Core+release-13.05"
EARLY = "++Ares-Core+release-11.10"
PATH = "/Game/Characters/Wraith/S0/Ability_4/Ability_Wraith_4_Smoke.Ability_Wraith_4_Smoke_C"
WALL = "/Game/Characters/Nox/S0/Ability_Q/Ability_Nox_Wall.Ability_Nox_Wall_C"
EQUIP = "/Script/ShooterGame.EquipmentChargeComponent"
SIGNATURE = "/Script/ShooterGame.SignatureAbilityResourceComponent"
GUN = "/Game/Characters/Components/Comp_Ability_GunAmmoResourceComponent.Comp_Ability_GunAmmoResourceComponent_C"
COOL = "/Game/Characters/Components/Comp_Ability_CooldownComponent.Comp_Ability_CooldownComponent_C"
AIM = "/Game/Characters/Global/ChargedProjectileTargeting/Comp_Equippable_Charged.Comp_Equippable_Charged_C"
BARE = "EquipmentChargeComp"
REGISTRY = {22: ("EquipmentCharge", 20), 24: ("SignatureAbilityResource", 20),
            26: ("Comp_Ability_GunAmmoResourceComponent", 20), 28: ("Comp_Ability_CooldownComponent", 20),
            30: ("Comp_Ability_CooldownComponent1", 20), 32: ("Comp_Equippable_Charged", 20), 34: (BARE, 20)}
COUNTERS = {1: ("bIsActive", 2967469237), 2: ("AuthResourceAmount", 4065072363),
            3: ("MaxCharges", 1692235569), 5: ("ChargesBoughtThisRound", 3155560253),
            6: ("CurrentTemporaryCharges", 3985094246), 7: ("TotalChargesAllowedToPurchaseThisRound", 3388344896),
            9: ("AuthSignatureChargeAmount", 1533792624)}
DECLARED = {EQUIP: {h: COUNTERS[h] for h in (1, 2, 3, 5, 6, 7)},
            SIGNATURE: {h: COUNTERS[h] for h in (2, 5, 6, 7, 9)}, GUN: {h: COUNTERS[h] for h in (2, 5, 7)},
            COOL: {2: ("CooldownSeconds", 2835612280), 3: ("StartTimeStamp", 1629969259),
                   4: ("CooldownActive", 1670815227), 5: ("CooldownPausedDuringPreRound", 774256419),
                   7: ("DEPRECATED_CooldownSeconds", 948235221)},
            AIM: {2: ("CurrentCharge", 1908355023)}}


def opening(path=PATH):
    return dict(actor_net_guid=20, event="open", channel_index=4, time_ms=100, packet_id=8, class_path=path)


def reader(*, path=PATH, build=BUILD, registry=REGISTRY, decl=DECLARED, actors=None, scope=None):
    return res.Decoder(build, decl, registry, Actors([opening(path)] if actors is None else actors), scope)


def value(group=EQUIP, h=2, val=1, *, obj=None, **kw):
    obj = obj if obj is not None else {EQUIP: 22, SIGNATURE: 24, GUN: 26, COOL: 28, AIM: 32, BARE: 34}[group]
    name, crc = DECLARED.get(group, {}).get(h, (None, None))
    raw, col = {bool: ("<?", "value_bool"), int: ("<i", "value_i64"), float: ("<d", "value_f64")}[type(val)]
    bits = struct.pack(raw, val)
    values = {} if group == BARE or group == COOL and h in (5, 7) else {col: val}
    data = field_row(actor_net_guid=20, object_net_guid=obj, group_path=group, handle=h, field_name=name,
                     compatible_checksum=crc, packet_id=10, time_ms=110, channel_index=4,
                     raw_bits=bits, bit_count=1 if type(val) is bool else len(bits)*8, **values)
    return {**data, **kw}


class ResourceFields(unittest.TestCase):
    def bad(self, row, error, **kw):
        r = reader(**kw).observe(42, row)
        self.assertEqual((r["status"], r["physical_row_ordinal"]), (error, 42))
        self.assertIsNone(r["value"])
        self.assertEqual(r["raw_bits_hex"], None if row["raw_bits"] is None else row["raw_bits"].hex())

    def test_each_named_route_and_authoritative_column(self):
        for group, fields in DECLARED.items():
            for h, (name, crc) in fields.items():
                boolean = h == 1 or group == COOL and h in (4, 5)
                number = group == AIM or group == COOL and not boolean
                v = False if boolean else 0.375 if number else 1
                kind = "uint8" if h == 1 else "bool" if boolean else "double" if number else "int32"
                with self.subTest(name=name, group=group):
                    self.assertEqual(compatible_checksum(name, kind), crc)
                    row = value(group, h, v)
                    decoder = reader(build=EARLY if group == COOL and h == 7 else BUILD)
                    result = decoder.observe(67, row)
                    self.assertEqual(result["status"], "decoded")
                    self.assertEqual(result["physical_row_ordinal"], 67)
                    self.assertEqual(result["class_path"], PATH)
                    self.assertEqual(result["component_path"], REGISTRY[row["object_net_guid"]][0])
                    self.assertEqual(result["field_name"], name)
                    self.assertIs(type(result["value"]), type(v))
                    self.assertEqual(result["value"], v)
                    self.assertIsNone(result["anonymous_word"])
                    self.assertEqual(result["raw_bits_hex"], row["raw_bits"].hex())
                    self.assertNotEqual(decoder.observe(67, dict(row, compatible_checksum=crc + 1))["status"],
                                        "decoded")

    def test_handle_name_declaration_component_channel_and_lifetime_are_independent(self):
        row = value()
        for changes in (dict(compatible_checksum=0), dict(field_name="MaxCharges"), dict(handle=6),
                        dict(handle=17), dict(field_name=None), dict(group_path=SIGNATURE, object_net_guid=24,
                                                                   field_name="MaxCharges", handle=3,
                                                                   compatible_checksum=1692235569)):
            self.bad(dict(row, **changes), "resource_declaration")
        self.bad(row, "resource_declaration", decl={EQUIP: {2: ("MaxCharges", 4065072363)}})
        self.bad(row, "resource_declaration", decl={})
        # A copied name and checksum can agree with a spoofed manifest.
        for group, h in ((GUN, 9), (SIGNATURE, 3), (EQUIP, 9)):
            name, crc = COUNTERS[h]
            self.bad(value(group, h, field_name=name, compatible_checksum=crc), "resource_declaration",
                     decl={group: {h: (name, crc)}})
        for kw in (dict(obj=0), dict(obj=24), dict(obj=23), dict(obj=20)):
            self.bad(value(**kw), "resource_component")
        self.bad(row, "resource_component", registry={22: ("EquipmentCharge", 26)})
        self.bad(value(obj=23), "resource_component", registry={23: ("EquipmentCharge", 20)})
        self.bad(value(obj=20), "resource_component", registry={20: ("EquipmentCharge", 20)})
        self.bad(value(channel_index=9), "resource_actor")
        self.bad(value(group_path="other"), "resource_scope")
        self.bad(value(actor_net_guid=21), "resource_actor", actors=[dict(opening(), actor_net_guid=21)])
        self.bad(value(actor_net_guid=0), "resource_actor")
        self.bad(value(obj=0), "resource_component", registry={0: ("EquipmentCharge", 20)})
        self.bad(row, "resource_actor", path="/Unexpected/Ability_A.Ability_A_C")
        self.bad(value(packet_id=7), "resource_actor")
        self.bad(value(time_ms=99), "resource_actor")
        self.bad(row, "resource_actor", path="/Game/Characters/Test.Test_PC_C")
        self.bad(row, "resource_actor", actors=[opening(), opening()])
        self.bad(row, "resource_actor", actors=[opening(), dict(opening(), event="close", time_ms=101, packet_id=9)])

    def test_checkpoint_index_id_and_measured_routes(self):
        cp = value(COOL, 4, True, obj=30, checkpoint_index=0, checkpoint_id="again")
        rec = reader(scope=0).observe(7, cp)
        self.assertEqual((rec["status"], rec["checkpoint_index"], rec["checkpoint_id"]), ("decoded", 0, "again"))
        self.assertEqual(rec["component_path"], "Comp_Ability_CooldownComponent1")
        self.bad(cp, "resource_scope")
        self.bad(cp, "resource_scope", scope=1)
        self.assertEqual(reader(scope=1).observe(7, cp)["checkpoint_index"], 0)
        self.bad(dict(cp, checkpoint_id=None), "resource_scope", scope=0)
        self.bad(value(checkpoint_id="bad"), "resource_scope")
        self.bad(value(), "resource_scope", build="unknown")
        self.bad(value(COOL, 7, 30.), "resource_scope")
        self.bad(value(COOL, 5, False), "resource_scope", build=EARLY)
        self.bad(value(AIM, 2, 0.5), "resource_actor", path=WALL)
        self.bad(value(AIM, 2, 0.5), "resource_scope", build="++Ares-Core+release-11.06")
        path = "/Game/Characters/Mage/S0/Ability_E/Ability_Mage_E_WorldSmoke.Ability_Mage_E_WorldSmoke_C"
        self.assertEqual(reader(path=path).observe(4, value(AIM, 2, 0.5))["value"], 0.5)

    def test_truncation_surplus_padding_and_typed_disagreements_remain_observable(self):
        self.bad(value(raw_bits=b"\1\0\0"), "effect_scalar_width")
        self.bad(value(raw_bits=b"\1\0\0\0\0"), "effect_scalar_width")
        self.bad(value(bit_count=31), "effect_scalar_width")
        self.bad(value(raw_bits=None), "effect_scalar_width")
        self.bad(value(value_i64=None), "report_columns")
        self.bad(value(value_i64=True), "report_columns")
        self.bad(value(value_bool=False), "report_columns")
        self.bad(value(value_i64=2), "effect_scalar_value")
        self.bad(value(COOL, 3, 1.25, value_f64=1.5), "effect_scalar_value")
        for zero in (0., -0.):
            self.bad(value(COOL, 3, zero, value_f64=-zero), "resource_double")
            stored = reader().observe(1, value(COOL, 3, zero))["value"]
            self.assertEqual(struct.pack("<d", stored), struct.pack("<d", zero))
        self.bad(value(COOL, 7, 40., value_f64=30.), "effect_scalar_value", build=EARLY)
        self.bad(value(COOL, 5, True, value_bool=False), "effect_small_value")
        self.bad(value(COOL, 4, True, raw_bits=b"\x81"), "effect_padding")
        self.bad(value(COOL, 4, False, bit_count=2), "residual_bits")
        for v in (math.inf, -math.inf, math.nan):
            self.bad(value(AIM, 2, v), "effect_scalar_value")
        for v in (0., -1., 1.000001):
            self.bad(value(AIM, 2, v), "resource_charge")
        self.assertEqual(reader().observe(1, value(AIM, 2, 1.))["value"], 1.)
        self.assertEqual(reader().observe(1, value(COOL, 5, False, value_bool=False))["value"], False)

    def test_wall_alias_needs_its_declared_component_and_measured_handle(self):
        for version in ("11.07", "11.09", "12.01", "12.04", "12.08", "13.01", "13.02", "13.04",
                        "13.05", "13.10", "13.11"):
            build = "++Ares-Core+release-" + version
            for h in (2, 5, 6, 7):
                q = value(EQUIP, h, 1, obj=34)
                if h == 6 and version not in ("13.01", "13.05"):
                    self.bad(q, "resource_scope", path=WALL, build=build)
                    continue
                for snapshot in (None, 0):
                    with self.subTest(version=version, h=h, scope=snapshot):
                        row = dict(q, checkpoint_index=snapshot, checkpoint_id=None if snapshot is None else "cp")
                        r = reader(path=WALL, build=build, scope=snapshot).observe(45, row)
                        self.assertEqual((r["status"], r["field_name"], r["value"], r["anonymous_word"]),
                                         ("decoded", COUNTERS[h][0], 1, None))
        q = value(EQUIP, 2, 0, obj=34)
        self.assertEqual(reader(path=WALL).observe(8, q)["value"], 0)
        self.bad(q, "resource_scope", path=WALL, build=EARLY)
        self.bad(q, "resource_actor")
        self.bad(q, "resource_component", path=WALL, registry={34: (BARE, 26)})
        self.bad(q, "resource_declaration", path=WALL, decl={})
        self.bad(dict(q, compatible_checksum=1), "resource_declaration", path=WALL)
        self.bad(dict(q, field_name=None, compatible_checksum=None), "resource_declaration", path=WALL)
        self.bad(dict(q, value_i64=None), "report_columns", path=WALL)
        self.bad(dict(q, value_i64=1), "effect_scalar_value", path=WALL)
        self.bad(value(EQUIP, 2, 2, obj=34), "resource_word", path=WALL)
        for h in (1, 3):
            self.bad(value(EQUIP, h, 1, obj=34), "resource_declaration", path=WALL)
        self.bad(value(SIGNATURE, 2, 1, obj=34), "resource_component", path=WALL)

    def test_anonymous_words_have_no_named_counter_or_typed_column(self):
        for h in (2, 5, 6, 7):
            q = value(BARE, h, 0)
            rec = reader(path=WALL).observe(9, q)
            self.assertEqual((rec["status"], rec["value"], rec["field_name"]), ("decoded", None, None))
            self.assertEqual(rec["anonymous_word"], 0)
            self.bad(q, "resource_actor")
            self.bad(dict(q, value_i64=0), "report_columns", path=WALL)
            self.bad(dict(q, field_name="AuthResourceAmount"), "resource_declaration", path=WALL)
            self.bad(dict(q, compatible_checksum=4065072363), "resource_declaration", path=WALL)
            self.bad(q, "resource_declaration", path=WALL, decl={BARE: {2: ("AuthResourceAmount", 4065072363)}})
        self.bad(value(BARE, 3, 1), "resource_declaration", path=WALL)
        self.bad(value(BARE, 5, 2), "resource_word", path=WALL)
        self.bad(value(BARE, 7, 1, bit_count=31), "effect_scalar_width", path=WALL)


class FuelTests(unittest.TestCase):
    def setUp(self):
        from types import SimpleNamespace

        self.owner = SimpleNamespace(build=BUILD, actors=Actors([opening("/Game/Characters/Sprinter/Sprinter_PC.Sprinter_PC_C")]),
                                     declared={res.FUEL: res.FUEL_FIELDS}, registry={22: ("Comp_AbilityFuelSystem", 20)})
        self.row = value(res.FUEL, 2, 0., obj=22, field_name="CurrentFuel", compatible_checksum=2364527316)

    def test_zero_and_separate_false_flag_are_different_writes(self):
        amount = res.fuel_write(self.row, self.owner)
        self.assertIs(type(amount), float)
        self.assertEqual(amount, 0.)
        flag = value(res.FUEL, 3, False, obj=22, field_name="IsFuelDraining", compatible_checksum=2158500965)
        self.assertIs(res.fuel_write(flag, self.owner), False)

    def test_wrong_outer_projection_nonfinite_and_cross_stream_are_refused(self):
        for patch in (dict(object_net_guid=20), dict(handle=3), dict(value_i64=0),
                      dict(value_f64=-0.), dict(raw_bits=struct.pack("<d", math.inf)), dict(checkpoint_index=0)):
            with self.assertRaises(WireError):
                res.fuel_write(self.row | patch, self.owner)
        self.owner.registry[22] = ("Comp_AbilityFuelSystem", 26)
        with self.assertRaises(WireError):
            res.fuel_write(self.row, self.owner)
