"""Fissure actor, cast location, resource, cooldown, and omitted charge."""
from __future__ import annotations

import struct
import unittest

import test_continuous_effects as fx
from movement_evidence import Actors
from wire_bits import WireError
from wire_fixtures import field_row, packed
import charge_fields as wire

PC = "/Game/Characters/Breach/Breach_PC.Breach_PC_C"
ROOT = "/Game/Characters/Breach/S0/Ability_E/"
ITEM = ROOT + "Ability_Breach_E_Fissure.Ability_Breach_E_Fissure_C"
ZONE = ROOT + "GameObject_Breach_E_SweetSpotFissure.GameObject_Breach_E_SweetSpotFissure_C"
CNC = ZONE + "_ClassNetCache"
SIZE = "SetSizeFromCharge"
ARG = SIZE + ".ChargePercent"
ROLE = "DetonateZone"
STATS = "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C"
COOL = "/Game/Characters/Components/Comp_Ability_CooldownComponent.Comp_Ability_CooldownComponent_C"
CHARGE = "/Script/ShooterGame.EquipmentChargeComponent"
MACHINE = "/Script/ShooterGame.EquippableStateMachineComponent"
INV = "/Script/ShooterGame.AresInventory"
SLOT = "Slot_12_22D571914FAFD5F0EBD400B7E2F28B36"
POINT = "CastLocation_21_61F4B6BC47A10FE8CD34D29141FC9B88"
ROOT_ARRAY = "AbilityCastsThisRound"
POS = (3.25, 70.5, -2.)
REG = {22: ("EffectManager", 20), 24: ("Comp_AbilityStatisticsReplicator", 20),
       26: ("InventoryComponent", 20), 42: ("Comp_Ability_CooldownComponent", 40),
       44: ("EquipmentCharge", 40), 46: ("EquippableStateMachine", 40),
       48: ("StateComponent_Charge", 40), 50: ("UnequipDelayState", 40)}
DECL = {ZONE: {11: ("Owner", 1022089157), 13: ("Instigator", 220456479), 16: ("CharacterLocation", 3040835906)},
        CNC: {0: (ROLE, 2333344391), 1: (SIZE, 3062871082)}, ZONE + ":" + SIZE: {0: ("ChargePercent", 1228278361)},
        PC: {26: ("ReplayLastTransformUpdateTimeStamp", 1381193882)},
        STATS: {2: (ROOT_ARRAY, 576266545), 4: (SLOT, 4228208913), 8: (POINT, 2086392256)},
        COOL: {3: ("StartTimeStamp", 1629969259), 4: ("CooldownActive", 1670815227)},
        CHARGE: {2: ("AuthResourceAmount", 4065072363)},
        MACHINE: {2: ("CurrentState", 4056670932), 4: ("AuthStartWorldTime", 3155614714)},
        INV: {21: ("NewCurrentEquippable", 3387035138)}, ITEM: {11: ("Owner", 1022089157)}}


def roster():
    return [dict(actor_net_guid=a, class_path=g, channel_index=a // 2, event="open", time_ms=t, packet_id=p)
            for a, g, t, p in [(20, PC, 8, 1), (40, ITEM, 8, 2), (60, ZONE, 100, 50)]]


def reader(*, dec=DECL, reg=REG, actors=None, build=fx.BUILD):
    return wire.Decoder(build, dec, reg, Actors(roster() if actors is None else actors))


def row(group, h, raw, *, bits=None, time=100, packet=55, index=0):
    name, crc = DECL[group][h]
    actor, component = {ZONE: (60, None), CNC: (60, None), PC: (20, None), STATS: (20, 24), CHARGE: (40, 44),
                        COOL: (40, 42), MACHINE: (40, 46), INV: (20, 26), ITEM: (40, None)}[group]
    if group == CNC:
        if h == 1 and bits != 9:
            name, crc = ARG, 1228278361
        else:
            crc = None
    elif group == STATS:
        name, crc = f"{ROOT_ARRAY}[{index}].{name}", None
    return field_row(group_path=group, handle=h, field_name=name, compatible_checksum=crc, channel_index=actor // 2,
                     actor_net_guid=actor, object_net_guid=component, raw_bits=raw,
                     bit_count=bits if bits is not None else len(raw) * 8, time_ms=time, packet_id=packet)


def examples():
    return [(row(ZONE, 11, packed(40)), 40),
            (row(ZONE, 13, packed(20)), 20),
            (row(ZONE, 16, struct.pack("<ddd", *POS)), POS),
            (row(CNC, 1, struct.pack("<d", .500000001)), .500000001),
            (row(CNC, 1, b"\0\0", bits=9), None),
            (row(CNC, 0, None, bits=0), None),
            (row(STATS, 4, b"\5"), 5), (row(STATS, 8, struct.pack("<ddd", *POS)), POS),
            (row(CHARGE, 2, struct.pack("<i", 0)), 0),
            (row(COOL, 3, struct.pack("<d", 15.0000001)), 15.0000001),
            (row(COOL, 4, b"\1", bits=1), True),
            (row(MACHINE, 4, struct.pack("<f", 15.)), 15.),
            (row(PC, 26, struct.pack("<f", 15.)), 15.)]


class FieldTests(unittest.TestCase):
    def test_every_fissure_write_needs_exact_coordinate_and_identity_types(self):
        from wire_fixtures import rpc_key_aliases

        decoder = reader()
        for sample, _ in examples():
            for (_, key), (bad,) in rpc_key_aliases([sample]):
                with self.subTest(name=sample["field_name"], key=key), self.assertRaises(WireError):
                    decoder.decode(bad)
        for width in (False, 0.):
            with self.subTest(width=width), self.assertRaises(WireError):
                decoder.decode(row(CNC, 0, None, bits=width))

    def test_fissure_columns_are_optional_but_must_be_exclusive_and_correctly_typed(self):
        decoder = reader()
        for sample, expected in examples():
            name = sample["field_name"]
            valid = {float: "value_f64", int: "value_i64", tuple: "value_str", bool: "value_bool"}.get(type(expected))
            if valid:
                shown = "(3.25,70.5,-2)" if valid == "value_str" else expected
                self.assertEqual(decoder.decode(dict(sample, **{valid: shown})), expected)
            for key, other in (("value_f64", 0.), ("value_str", ""), ("value_bool", False), ("value_i64", 1)):
                if key != valid:
                    with self.subTest(name=name, key=key), self.assertRaises(WireError):
                        decoder.decode(dict(sample, **{key: other}))
        for sample in (dict(row(COOL, 4, b"\1", bits=1), value_bool=1),
                       dict(row(CHARGE, 2, bytes(4)), value_i64=False),
                       dict(row(COOL, 3, struct.pack("<d", 1.0)), value_f64=1)):
            with self.subTest(field=sample["field_name"]), self.assertRaises(WireError):
                decoder.decode(sample)

    def test_all_charge_writes_and_rejections(self):
        decoder = reader()
        for val, expected in examples():
            name = val["field_name"]
            with self.subTest(key=name):
                self.assertTrue(decoder.relevant(val))
                self.assertEqual(decoder.decode(val), expected)
                for change in (dict(handle=17), dict(channel_index=77), dict(packet_id=0), dict(actor_net_guid=42),
                               dict(compatible_checksum=1), dict(bit_count=val["bit_count"] + 1),
                               dict(object_net_guid=26), dict(field_name=name + "Extra")):
                    with self.subTest(changed=change), self.assertRaises(WireError):
                        decoder.decode(val | change)
                with self.assertRaises(WireError):
                    reader(dec=DECL | {val["group_path"]: {}}).decode(val)
                with self.assertRaises(WireError):
                    reader(build="next").decode(val)
        self.assertFalse(decoder.relevant(row(MACHINE, 2, packed(50))))
        self.assertFalse(decoder.relevant(row(COOL, 4, b"\1", bits=1) | {"actor_net_guid": 20}))

    def test_wrong_component_class_outer_and_array_slot(self):
        for obj, group, slot, raw in ((24, STATS, 4, b"\5"), (42, COOL, 3, struct.pack("<d", 1.)),
                                      (44, CHARGE, 2, struct.pack("<i", 1)), (46, MACHINE, 4, struct.pack("<f", 1.))):
            for value in (("Other", REG[obj][1]), (REG[obj][0], 60)):
                with self.assertRaises(WireError):
                    reader(reg=REG | {obj: value}).decode(row(group, slot, raw))
        for h in (2, 4):
            with self.assertRaises(WireError):
                reader(dec=DECL | {STATS: DECL[STATS] | {h: ("Other", 0)}}).decode(row(STATS, 4, b"\5"))
        with self.assertRaises(WireError):
            reader().decode(row(STATS, 8, struct.pack("<ddd", *POS)) | {"field_name": ROOT_ARRAY + "[0]." + SLOT})
        with self.assertRaises(WireError):
            reader().decode(row(STATS, 4, b"\5") | {"value_i64": 4})

    def test_an_omitted_charge_is_untyped_even_when_the_overlay_is_zero(self):
        with self.assertRaisesRegex(WireError, "charge_projection"):
            reader().decode(dict(row(CNC, 1, bytes(2), bits=9), value_i64=0))

    def test_charge_argument_does_not_synthesize_zero_from_omission(self):
        for raw in (b"\0\2", b"\x01\0"):
            with self.assertRaises(WireError):
                reader().decode(row(CNC, 1, raw, bits=9))
        for v in (float("inf"), float("nan"), -.01, 0., 1.01):
            with self.assertRaises(WireError):
                reader().decode(row(CNC, 1, struct.pack("<d", v)))
        with self.assertRaises(WireError):
            reader(dec=DECL | {ZONE + ":" + SIZE: {}}).decode(row(CNC, 1, struct.pack("<d", .5)))
        with self.assertRaises(WireError):
            reader().decode(row(CNC, 0, b"\0", bits=0))
        with self.assertRaises(WireError):
            reader().decode(row(ZONE, 11, packed(40)) | {"value_i64": 20})
        with self.assertRaises(WireError):
            reader().decode(row(ZONE, 16, struct.pack("<ddd", 1, 2, 3)) | {"value_str": "(1, 2, 4)"})

    def test_a_different_class_or_shifted_declaration_cannot_opt_in(self):
        wrong = roster()
        wrong[1]["class_path"] = PC
        with self.assertRaises(WireError):
            reader(actors=wrong).decode(row(CHARGE, 2, struct.pack("<i", 0)))
        for group, slot, raw in ((CNC, 1, struct.pack("<d", .75)), (CHARGE, 2, struct.pack("<i", 1))):
            with self.assertRaises(WireError):
                reader(dec=DECL | {group: {9: DECL[group][slot]}}).decode(row(group, slot, raw) | {"handle": 9})
        bad = DECL | {STATS: DECL[STATS] | {4: (POINT, 4228208913)}}
        with self.assertRaises(WireError):
            reader(dec=bad).decode(row(STATS, 4, b"\5") | {"field_name": ROOT_ARRAY + "[2]." + POINT})
