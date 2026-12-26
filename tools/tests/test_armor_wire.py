"""Synthetic armor sections, native fallback rows and pool updates."""
import copy
import struct
import unittest

import support  # Adds the tools directory to the import path.
from check_checksum_types import compatible_checksum
import armor_wire as wire
from movement_evidence import Actors
from recovered_rpcs import Schema
from test_recovered_rpcs import body, command
from wire_bits import WireError
from wire_fixtures import BitWriter, field_row, packed, rpc_key_aliases

PREFIX = "++Ares-Core+release-"
BUILD = PREFIX + "13.05"
OLD = PREFIX + "12.05"
CNC = "_ClassNetCache"
BASIC = "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C"
NATIVE = "/Script/ShooterGame.AttachedDamageSectionComponent"
HEAVY = "/Game/Gear/HeavyArmorItem.HeavyArmorItem_C"
LIGHT = "/Game/Gear/LightArmorItem.LightArmorItem_C"
PLASMA = "/Game/Gear/PlasmaArmor/PlasmaArmorItem.PlasmaArmorItem_C"
LIFE = "/Script/ShooterGame.DamageSectionComponent:MulticastNotifySetLife"
SET = NATIVE + ":MulticastSetNewDamageOwner"
REGEN = PLASMA + ":ForceRegenPoolUpdate"
RAW = "__vrfkit_unresolved_class_net_cache_payload__"
ALIVE = "MulticastNotifySetLife.bNewAlive"
NEW = "MulticastNotifySetLife.NewLife"
SLOTS = {BASIC: 7, NATIVE: 7, NATIVE + CNC: 3, BASIC + CNC: 3, SET: 2, LIFE: 3,
         HEAVY: 15, LIGHT: 15, HEAVY + CNC: 2, LIGHT + CNC: 2, PLASMA: 21, PLASMA + CNC: 8, REGEN: 2}
OWNER = {11: ("Owner", 1022089157), 13: ("Instigator", 220456479)}
DECL = {
    BASIC: {2: ("bAlive", 622178691), 3: ("Life", 962760191), 5: ("LastKnownDamageOwner", 205313645)},
    NATIVE: {2: ("bAlive", 622178691)},
    BASIC + CNC: {0: ("MulticastClearDamageOwner", 3028079814),
                  1: ("MulticastSetNewDamageOwner", 3554924304), 2: ("MulticastNotifySetLife", 34054743)},
    NATIVE + CNC: {2: ("MulticastNotifySetLife", 34054743)},
    SET: {0: ("NewDamageOwner", 860202361)}, LIFE: {0: ("NewLife", 483411744), 1: ("bNewAlive", 3653658445)},
    LIGHT: OWNER, HEAVY: OWNER, PLASMA: {**OWNER, 15: ("CurrentRegenPool", 2095197785)},
    LIGHT + CNC: {0: ("OnArmorBreak", 2036006895)}, HEAVY + CNC: {0: ("OnArmorBreak", 2036006895)},
    PLASMA + CNC: {1: ("ForceRegenPoolUpdate", 755830517), 2: ("MulticastOnPoolDepleted", 2089776919),
                   3: ("MulticastRegenEnd", 2315597037), 4: ("MulticastRegenStart", 3631489947),
                   5: ("MulticastShieldDepleted", 3928193208)},
    REGEN: {0: ("RegenPool", 3985044800)},
}
REGISTRY = {44: ("AttachedDamageSection", 22), 200: ("DamageHandlerComponent", 26),
            32000: ("DamageHandlerComponent", 28), 204: ("PreventDeathDamageSection", 26)}


def opening(item, actor=22):
    return {"actor_net_guid": actor, "event": "open", "time_ms": 70, "packet_id": 42,
            "channel_index": 7, "class_path": item}


def decoder(item=PLASMA, *, build=BUILD, declarations=DECL, slots=SLOTS, registry=REGISTRY,
            checkpoint=False, opens=None):
    schema = Schema(build, declarations, {g: {n} for g, n in slots.items()})
    return wire.Decoder(schema, registry, Actors(opens if opens is not None else [opening(item)]),
                        checkpoint=checkpoint)


def source(path, h, name=None, ck=None, raw=None, width=None, **kwargs):
    if isinstance(raw, BitWriter):
        raw, width = raw.to_bytes()
    if width is None:
        width = 0 if raw is None else len(raw) * 8
    comp = path in (BASIC, NATIVE, NATIVE + CNC, BASIC + CNC, "AttachedDamageSection")
    return field_row(dict(group_path=path, field_name=name, handle=h, compatible_checksum=ck,
                          raw_bits=raw, bit_count=width, actor_net_guid=22, object_net_guid=44 if comp else None,
                          packet_id=51, channel_index=7, time_ms=100), **kwargs)


def direct(bits):
    return source(NATIVE + CNC, 1, raw=bits)


def preserved(bits):
    return source("AttachedDamageSection", 0xffffffff, RAW, raw=bits)


def event(reader, *rows):
    return reader.decode(list(enumerate(rows, 20)))


def lives(value):
    return (source(NATIVE + CNC, 2, NEW, 483411744, struct.pack("<f", value), value_f64=value),
            source(NATIVE + CNC, 2, ALIVE, 3653658445, b"\x01", 1, value_bool=True))


def pool(value, h=15):
    return source(PLASMA, h, "CurrentRegenPool", 2095197785, struct.pack("<d", value), value_f64=value)


def full_pool():
    return source(PLASMA + CNC, 1, "ForceRegenPoolUpdate.RegenPool", 3985044800,
                  struct.pack("<d", 50.), packet_id=50)


class WireTests(unittest.TestCase):
    def test_checksums_distinguish_section_float_from_double_pool(self):
        for name, kind, crc in [("Life", "float", 962760191), ("CurrentRegenPool", "double", 2095197785),
                                ("RegenPool", "double", 3985044800),
                                ("LastKnownDamageOwner", "UDamageableComponent*", 205313645),
                                ("NewDamageOwner", "UDamageableComponent*", 860202361)]:
            self.assertEqual(compatible_checksum(name, kind), crc)

    def test_parameter_body_and_full_envelope_agree_without_inventing_a_header(self):
        for ref in (200, 32000):
            bits = body((0, BitWriter().packed(ref)))
            raw = event(decoder(), direct(bits))
            whole = event(decoder(), preserved(command(1, 1, bits)))
            for record in (raw, whole):
                self.assertEqual(record["kind"], "set_owner")
                self.assertEqual(record["value"], ref)
                self.assertEqual(record["character_net_guid"], REGISTRY[ref][1])
                self.assertEqual(record["declaration_group"], BASIC + CNC)
                self.assertEqual(record["function"], "MulticastSetNewDamageOwner")
                self.assertEqual(record["section_net_guid"], 44)
            self.assertEqual(raw["source"], "native_body")
            self.assertEqual(whole["source"], "preserved")
            self.assertEqual(raw["parameter_bit_offset"], 17)
            self.assertEqual(whole["parameter_bit_offset"], 26)
        for row in (source(NATIVE + CNC, 0), preserved(command(0, 2))):
            record = event(decoder(), row)
            self.assertEqual((record["kind"], record["value"]), ("clear_owner", 0))

    def test_blueprint_calls_require_exact_names_raw_parameters_and_slots(self):
        path = BASIC + CNC
        clear = source(path, 0, "MulticastClearDamageOwner")
        owner = source(path, 1, "MulticastSetNewDamageOwner.NewDamageOwner",
                       860202361, packed(200), value_i64=200)
        amount, flag = ({**r, "group_path": path} for r in lives(16.25))
        declarations = {k: v for k, v in DECL.items() if k != NATIVE + CNC}
        reader = decoder(declarations=declarations)
        self.assertEqual(event(reader, clear)["kind"], "clear_owner")
        actual = event(reader, owner)
        self.assertEqual((actual["kind"], actual["value"], actual["character_net_guid"],
                          actual["source"], actual["parameter_bit_offset"]),
                         ("set_owner", 200, 26, "blueprint_parameters", 0))
        self.assertEqual(event(reader, amount, flag)["value"], 16.25)
        self.assertEqual(len(list(wire.grouped([(20, amount), (21, flag)]))), 1)
        self.assertIsNone(reader.decode([(20, flag)], previous=(19, full_pool()))["value"])
        for row in (dict(owner, field_name=None), dict(owner, compatible_checksum=0),
                    dict(owner, value_i64=202), dict(owner, raw_bits=packed(202)),
                    dict(owner, raw_bits=packed(0), bit_count=8), dict(clear, field_name=None),
                    dict(clear, raw_bits=b"\0"), dict(owner, handle=0), dict(flag, handle=3)):
            with self.subTest(field=row["field_name"]), self.assertRaises(WireError):
                event(reader, row)
        with self.assertRaises(WireError):
            event(decoder(slots={**SLOTS, path: 4}), owner)
        with self.assertRaises(WireError):
            event(reader, amount, lives(10.)[1])

    def test_native_body_requires_exact_declarations_and_window(self):
        good = body((0, BitWriter().packed(200)))
        for bad in (command(1, 1, good), body((1, BitWriter().packed(200))), body(),
                    body((0, BitWriter().packed(200)), checksum=True),
                    body((0, BitWriter().packed(0))), body((0, BitWriter().packed(201))),
                    body((0, BitWriter().packed(204))), body((0, BitWriter().packed(202))),
                    body((0, BitWriter().packed(200).write(0, 1))), body((0, BitWriter().packed(200))).write(0, 1)):
            with self.assertRaises(WireError):
                event(decoder(), direct(bad))
        raw = direct(good)
        data = raw["raw_bits"]
        for change in (dict(raw_bits=data[:-1]), dict(bit_count=40), dict(raw_bits=data[:-1] + b"\x80"),
                       dict(handle=0), dict(field_name="Fake"), dict(compatible_checksum=0),
                       dict(group_path=BASIC + CNC), dict(channel_index=8), dict(object_net_guid=204),
                       dict(actor_net_guid=26), dict(packet_id=41), dict(time_ms=60)):
            with self.assertRaises(WireError):
                event(decoder(), {**raw, **change})
        for group, h in ((BASIC + CNC, 1), (SET, 0), (NATIVE + CNC, 2)):
            decl = copy.deepcopy(DECL)
            decl[group][h] = (decl[group][h][0], 1)
            with self.assertRaises(WireError):
                event(decoder(declarations=decl), raw)
        for change in (dict(slots={**SLOTS, NATIVE + CNC: 4}), dict(slots={**SLOTS, BASIC + CNC: 2}),
                       dict(build=PREFIX + "13.00"), dict(checkpoint=True),
                       dict(registry={**REGISTRY, 44: ("AttachedDamageSection", 26)}),
                       dict(item="Other.HeavyArmorItem_C"), dict(opens=[opening(HEAVY)] * 2)):
            with self.assertRaises(WireError):
                event(decoder(**change), raw)
        conflict = copy.deepcopy(DECL)
        conflict[NATIVE + CNC][1] = DECL[BASIC + CNC][1]
        with self.assertRaises(WireError):
            event(decoder(declarations=conflict), raw)
        for raw in (b"", b"\0"):
            with self.assertRaises(WireError):
                event(decoder(), source(NATIVE + CNC, 0, raw=raw))

    def test_life_pair_is_contiguous_on_one_component_or_explicitly_omitted(self):
        amount, alive = lives(22.5)
        actual = event(decoder(), amount, alive)
        self.assertEqual((actual["kind"], actual["value"], actual["alive"]), ("set_life", 22.5, True))
        self.assertEqual(actual["source"], "native_parameters")
        self.assertIsNone(event(decoder(HEAVY), alive)["value"])
        self.assertIsNone(event(decoder(LIGHT), preserved(command(2, 2, body((1, BitWriter().write(1, 1))))))["value"])
        for invalid in ([(20, amount)], [(20, alive)], [(20, amount), (22, alive)],
                        [(20, alive), (21, amount)], [(20, amount), (21, amount)]):
            with self.assertRaises(WireError):
                decoder().decode(invalid)
        for change in [dict(packet_id=54), dict(time_ms=120), dict(channel_index=9), dict(handle=1),
                       dict(actor_net_guid=44), dict(object_net_guid=46), dict(compatible_checksum=0),
                       dict(raw_bits=b"\x81"), dict(bit_count=2), dict(raw_bits=b"\0"), dict(value_bool=False)]:
            with self.assertRaises(WireError):
                event(decoder(), amount, {**alive, **change})
        for value in (-1., 0., 25.25, float("nan"), float("inf")):
            with self.assertRaises(WireError):
                event(decoder(), *lives(value))
        self.assertEqual(event(decoder(HEAVY), *lives(50.0))["value"], 50)
        groups = list(wire.grouped([(11, amount), (12, alive), (13, alive), (14, amount), (16, alive)]))
        self.assertEqual([[i for i, _ in group] for group in groups], [[11, 12], [13], [14], [16]])
        for change in (dict(checkpoint_index=2), dict(packet_id=55), dict(object_net_guid=48)):
            self.assertEqual(len(list(wire.grouped([(0, amount), (1, {**alive, **change})]))), 2)

    def test_native_plasma_omission_after_full_pool_has_no_implicit_amount(self):
        flag = lives(25.)[1]
        for build in ("13.01", "13.02", "13.05"):
            reset = decoder(build=PREFIX + build).decode([(20, flag)], previous=(19, full_pool()))
            self.assertEqual(reset["kind"], "set_life")
            self.assertTrue(reset["alive"])
            self.assertIsNone(reset["value"])
            self.assertIsNone(reset["parameter_bit_offset"])
            self.assertEqual(reset["force_pool_row_ordinal"], 19)
            with self.assertRaisesRegex(WireError, "armor_missing_amount"):
                decoder(build=PREFIX + build).decode([(20, flag)], previous=(18, full_pool()))
        # A different item on the same channel must never supply the reset.
        two = decoder(opens=[opening(PLASMA), opening(PLASMA, 46)])
        for change in (dict(packet_id=49), dict(packet_id=51), dict(packet_id=None), dict(time_ms=101),
                       dict(channel_index=9), dict(actor_net_guid=46), dict(group_path=NATIVE + CNC)):
            with self.assertRaisesRegex(WireError, "armor_missing_amount"):
                two.decode([(20, flag)], previous=(19, {**full_pool(), **change}))
        for change in (dict(object_net_guid=44), dict(compatible_checksum=0), dict(raw_bits=struct.pack("<d", 49.)),
                       dict(field_name="ForceRegenPoolUpdate", compatible_checksum=None,
                            raw_bits=b"\0\0", bit_count=9)):
            with self.assertRaises(WireError):
                decoder().decode([(20, flag)], previous=(19, {**full_pool(), **change}))
        whole = preserved(command(2, 2, body((1, BitWriter().write(1, 1)))))
        for invalid, row, previous in [(decoder(), flag, (18, full_pool())), (decoder(), flag, (19, pool(50.))),
                                       (decoder(), whole, (19, full_pool())),
                                       (decoder(build=PREFIX + "13.04"), flag, (19, full_pool()))]:
            with self.assertRaises(WireError):
                invalid.decode([(20, row)], previous=previous)

    def test_snapshot_member_must_be_declared_by_the_concrete_class(self):
        zero = source(BASIC, 3, "Life", 962760191, struct.pack("<f", 0.), value_f64=0.)
        self.assertEqual(event(decoder(checkpoint=True), zero)["value"], 0.)
        hidden = source(NATIVE, 3, raw=struct.pack("<f", 3.25))
        seen = source(BASIC, 3, "Life", 962760191, hidden["raw_bits"], value_f64=3.25)
        for row in (hidden, seen):
            rec = event(decoder(checkpoint=True), row)
            self.assertEqual((rec["kind"], rec["value"], rec["declaration_group"]), ("life", 3.25, BASIC))
            with self.assertRaises(WireError):
                event(decoder(), row)
        owner = source(NATIVE, 5, raw=packed(200))
        for row in (owner, source(BASIC, 5, "LastKnownDamageOwner", 205313645, packed(200))):
            rec = event(decoder(), row)
            self.assertEqual((rec["kind"], rec["value"], rec["character_net_guid"]), ("last_owner", 200, 26))
        self.assertEqual(event(decoder(checkpoint=True), source(NATIVE, 5, raw=packed(0)))["value"], 0)
        for g, h in ((BASIC, 3), (NATIVE, 2)):
            decl = copy.deepcopy(DECL)
            del decl[g][h]
            with self.assertRaises(WireError):
                event(decoder(checkpoint=True, declarations=decl), hidden)
        for change in (dict(value_f64=5), dict(raw_bits=struct.pack("<f", -1)), dict(field_name="Life"),
                       dict(compatible_checksum=962760191), dict(group_path=BASIC)):
            with self.assertRaises(WireError):
                event(decoder(checkpoint=True), {**hidden, **change})

    def test_pool_and_markers_shift_together_in_1206(self):
        old_decl = copy.deepcopy(DECL)
        old_decl[PLASMA][14] = old_decl[PLASMA].pop(15)
        old_decl[PLASMA + CNC] = {h - 1: value for h, value in DECL[PLASMA + CNC].items()}
        old_slots = {**SLOTS, PLASMA: 20, PLASMA + CNC: 7}
        old = decoder(build=OLD, declarations=old_decl, slots=old_slots)
        for offset, reader in [(0, old), (1, decoder(build=PREFIX + "12.06"))]:
            q = pool(14.125, 14 + offset)
            self.assertEqual(event(reader, q)["kind"], "pool")
            for h, kind in enumerate(["force_pool", "pool_depleted", "regen_end", "regen_start", "shield_depleted"]):
                fn = DECL[PLASMA + CNC][h + 1][0]
                row = (source(PLASMA + CNC, offset, fn + ".RegenPool", 3985044800, q["raw_bits"]) if h == 0
                       else source(PLASMA + CNC, h + offset, fn))
                self.assertEqual(event(reader, row)["kind"], kind)
                for change in (dict(handle=h + 1 - offset), dict(object_net_guid=44),
                               dict(raw_bits=b""), dict(compatible_checksum=1)):
                    with self.assertRaises(WireError):
                        event(reader, {**row, **change})
            with self.assertRaises(WireError):
                event(reader, pool(33.0, 15 - offset))
        for value in (-1., 51., float("nan"), float("inf")):
            with self.assertRaises(WireError):
                event(decoder(), pool(value))
        with self.assertRaises(WireError):
            event(decoder(build=OLD), pool(1.0))
        conflict = copy.deepcopy(DECL)
        conflict[PLASMA][14] = DECL[PLASMA][15]
        with self.assertRaises(WireError):
            event(decoder(declarations=conflict), pool(1., 14))

    def test_break_has_an_empty_parameter_list_while_regen_markers_have_no_body(self):
        for item in (LIGHT, HEAVY):
            row = source(item + CNC, 0, "OnArmorBreak", raw=b"\0\0", width=9)
            self.assertEqual(event(decoder(item), row)["kind"], "break")
            for raw, width in [(None, 0), (b"\0", 8), (b"\0\0", 10), (b"\1\0", 9), (b"\0\2", 9)]:
                with self.assertRaises(WireError):
                    event(decoder(item), {**row, "raw_bits": raw, "bit_count": width})


    def test_markers_require_integer_bit_count(self):
        row = source(HEAVY + CNC, 0, "OnArmorBreak", raw=b"\0\0", width=9)
        self.assertEqual(event(decoder(HEAVY), row)["kind"], "break")
        with self.subTest(marker="break"), self.assertRaisesRegex(WireError, "armor_marker"):
            event(decoder(HEAVY), {**row, "bit_count": 9.0})
        marker = source(PLASMA + CNC, 2, "MulticastOnPoolDepleted")
        self.assertEqual(event(decoder(), marker)["kind"], "pool_depleted")
        with self.subTest(marker="pool"), self.assertRaisesRegex(WireError, "armor_marker"):
            event(decoder(), {**marker, "bit_count": 0.0})

    def test_parameterless_force_pool_preserves_an_absent_value(self):
        fn = "ForceRegenPoolUpdate"
        blank = source(PLASMA + CNC, 1, fn, raw=b"\0\0", width=9)
        self.assertIsNone(event(decoder(), blank)["value"])
        for wrong in (dict(raw_bits=None, bit_count=0), dict(raw_bits=b"\0\x80"),
                      dict(value_f64=0.), dict(value_str="0.0")):
            with self.assertRaises(WireError):
                event(decoder(), {**blank, **wrong})
        with self.assertRaises(WireError):
            event(decoder(build=PREFIX + "13.09"), blank)
        with self.assertRaises(WireError):
            event(decoder(build=PREFIX + "13.08"), source(PLASMA + CNC, 2, "MulticastOnPoolDepleted"))
        for wrong in (dict(slots={**SLOTS, REGEN: 3}), dict(checkpoint=True)):
            with self.assertRaises(WireError):
                event(decoder(**wrong), source(PLASMA + CNC, 1, fn + ".RegenPool", 3985044800,
                                               struct.pack("<d", 20.0)))

    def test_authoritative_zero_and_omissions_are_distinct_for_owner_and_instigator(self):
        for h, (name, ck) in OWNER.items():
            for value in (0, 26, 32770):
                row = source(HEAVY, h, name, ck, packed(value), value_i64=value)
                self.assertEqual(event(decoder(HEAVY), row)["value"], value)
                for bad in [dict(handle=h + 1), dict(raw_bits=packed(value + 2)), dict(compatible_checksum=0),
                            dict(value_bool=False), dict(raw_bits=packed(25), value_i64=25), dict(value_i64=1),
                            dict(object_net_guid=44), dict(group_path=PLASMA)]:
                    with self.assertRaises(WireError):
                        event(decoder(HEAVY), {**row, **bad})
        with self.assertRaises(WireError):
            event(decoder(checkpoint=True, slots={}), pool(1.0))

    def test_numeric_aliases_in_either_life_parameter_are_not_wire_coordinates(self):
        for rows in (lives(17.25), [pool(30.)]):
            for key, values in rpc_key_aliases(rows):
                with self.subTest(key=key), self.assertRaises(WireError):
                    event(decoder(), *values)

    def test_life_pair_needs_physical_ordinals_and_nonconflicting_snapshot_keys(self):
        amount, flag = lives(21.)
        for i, j in ((True, 2), (-1, 0), (1, 2.0)):
            with self.subTest(i=i, j=j), self.assertRaises(WireError):
                decoder().decode([(i, amount), (j, flag)])
        for index, label in ((1., "snap"), (-1, "snap"), (0, ""), (0, None), (None, "snap")):
            with self.subTest(index=index, label=label), self.assertRaises(WireError):
                event(decoder(checkpoint=True), dict(pool(11.), checkpoint_index=index, checkpoint_id=label))

    def test_cross_population_pairs_and_cross_typed_rows_fail_closed(self):
        amount, flag = lives(10.)
        for change in (dict(checkpoint_index=1), dict(checkpoint_id="other"), dict(group_path=BASIC + CNC),
                       dict(value_f64=1.), dict(value_i64=1)):
            with self.assertRaises(WireError):
                event(decoder(), amount, {**flag, **change})
        with self.assertRaises(WireError):
            event(decoder(), {**amount, "checkpoint_index": 0}, {**flag, "checkpoint_index": 0})
        with self.assertRaises(WireError):
            event(decoder(), direct(body((0, BitWriter().packed(200)))) | {"value_i64": 200})
        with self.assertRaises(WireError):
            event(decoder(), pool(25.) | {"value_bool": False})
        with self.assertRaises(WireError):
            event(decoder(), source(NATIVE + CNC, 0, value_i64=0))

    def test_section_flags_owner_body_and_registry_conflicts(self):
        alive = source(NATIVE, 2, "bAlive", 622178691, b"\1", 1, value_bool=True)
        self.assertTrue(event(decoder(), alive)["value"])
        for bad in (dict(field_name=None), dict(compatible_checksum=None), dict(raw_bits=b"\0", value_bool=False),
                    dict(value_bool=False), dict(raw_bits=b"\x81"), dict(value_f64=1.0)):
            with self.assertRaises(WireError):
                event(decoder(), {**alive, **bad})
        good = direct(body((0, BitWriter().packed(200))))
        for ref_info in (("DamageHandlerComponent", 27), ("DamageHandlerComponent", None), ("other", 26)):
            with self.assertRaises(WireError):
                event(decoder(registry={**REGISTRY, 200: ref_info}), good)
        for version in ("11.06", "12.06", "12.07"):
            with self.assertRaises(WireError):
                event(decoder(build=PREFIX + version), good)
        for wrong in [dict(slots={**SLOTS, SET: 1}), dict(registry={**REGISTRY, 45: REGISTRY[44]})]:
            with self.assertRaises(WireError):
                event(decoder(**wrong), good | ({"object_net_guid": 45} if "registry" in wrong else {}))
        bad = copy.deepcopy(DECL)
        bad[NATIVE][5] = bad[BASIC][5]
        with self.assertRaises(WireError):
            event(decoder(declarations=bad), source(NATIVE, 5, raw=packed(200)))

    def test_complete_calls_require_the_original_row_identity_and_parameter_boundaries(self):
        good = preserved(command(1, 1, body((0, BitWriter().packed(200)))))
        for change in (dict(handle=1), dict(field_name="MulticastSetNewDamageOwner"),
                       dict(compatible_checksum=3554924304), dict(group_path=BASIC + CNC),
                       dict(value_i64=200)):
            with self.assertRaises(WireError):
                event(decoder(), {**good, **change})
        for bits in (body((0, BitWriter().packed(4))), body((0, BitWriter().packed(4)), (1, BitWriter().write(1, 1)))):
            with self.assertRaises(WireError):
                event(decoder(registry={**REGISTRY, 4: REGISTRY[200]}), preserved(command(1, 1, bits)))
        with self.assertRaises(WireError):
            event(decoder(), direct(body((0, BitWriter().packed(200)))),
                  direct(body((0, BitWriter().packed(200)))))
        with self.assertRaises(WireError):
            event(decoder(), *lives(25.0), *lives(24.0))


if __name__ == "__main__":
    unittest.main()
