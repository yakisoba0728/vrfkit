"""Independent numeric checks for current and older declarations."""
import unittest

import support
from ability_updates import DECLARED
from export_scan import RELEASE_PREFIX, SAMPLED_29, release_builds
import reflection_enums as enums
from replication_schema import Declarations
from wire_bits import WireError
from wire_fixtures import field_row


SMOKE_BUILDS = release_builds("13.10 13.11 china-13.11")
RESOURCE_BUILDS = SMOKE_BUILDS | release_builds("13.02 13.04 13.05 13.06 13.08 13.09")
RESOURCE = "/Script/ShooterGame.ExternalResourceComponent"
SMOKES = frozenset({
    "/Game/Characters/Iris/S0/Ability_E/GameObject_Iris_E_Smoke.GameObject_Iris_E_Smoke_C",
    "/Game/Characters/Mage/S0/Ability_E/GameObject_Mage_E_WorldSmoke.GameObject_Mage_E_WorldSmoke_C",
    "/Game/Characters/Sarge/S0/Ability_MapTargetSmoke/GameObject_Sarge_4_Smoke_ProductionNEW.GameObject_Sarge_4_Smoke_ProductionNEW_C",
    "/Game/Characters/Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke.GameObject_Smonk_NewSmoke_C",
    "/Game/Characters/Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke_PDS.GameObject_Smonk_NewSmoke_PDS_C",
    "/Game/Characters/Wraith/S0/Ability_4/Zone_Wraith_4_Smoke.Zone_Wraith_4_Smoke_C",
})


def source(group, h, name, crc, raw, bits, obj=None):
    row = field_row(actor_net_guid=4, object_net_guid=obj, group_path=group, field_name=name,
                    handle=h, compatible_checksum=crc, bit_count=bits, raw_bits=raw)
    return row, Declarations({group: {h: (name, crc)}}, {group: h + 2})


class ReflectionEnums(unittest.TestCase):
    def test_particle_variant_color_has_a_separate_direct_binding(self):
        from reflection_properties import scalar_bindings

        build = RELEASE_PREFIX + "13.11"
        sig = enums.VARIANT_COLOR
        b, = scalar_bindings(build, sig.checksum, saved=False)
        row, decl = source(b.receiver, b.handle, sig.name, sig.checksum, b"\0", 3)
        decl.slots[b.receiver] = b.slots
        self.assertEqual(enums.direct(row, build, decl, saved=False), ("VariantColor", 0))
        self.assertEqual(enums.direct(row, build, decl, saved=True), ("VariantColor", 0))
        with self.assertRaises(WireError):
            enums.direct(row, RELEASE_PREFIX + "china-13.11", decl, saved=False)
        for key, value in [("bit_count", 4), ("value_i64", 1), ("object_net_guid", 4), ("raw_bits", b"\x08")]:
            with self.assertRaises(WireError):
                enums.direct(dict(row, **{key: value}), build, decl, saved=False)

    def test_smoke_is_scoped_to_main_actor_and_rendered_name(self):
        for group in SMOKES:
            row, declarations = source(group, 15, "200", 2250887200, b"\1", 3)
            for release in ["13.10", "13.11", "china-13.11"]:
                build = RELEASE_PREFIX + release
                if release == "china-13.11" and "/Sarge/" in group:
                    with self.assertRaises(WireError):
                        enums.direct(row, build, declarations, saved=False)
                    continue
                self.assertEqual(enums.direct(row, build, declarations, saved=False), ("State", 1))
            build = RELEASE_PREFIX + "13.11"
            for changes in [dict(group_path="Other"), dict(object_net_guid=8),
                            dict(field_name="State"), dict(handle=16), dict(raw_bits=b"\x09"),
                            dict(value_bool=True), dict(value_i64=0), dict(bit_count=4)]:
                with self.assertRaises(WireError):
                    enums.direct(dict(row, **changes), build, declarations, saved=False)
            with self.assertRaises(WireError):
                enums.direct(row, build, declarations, saved=True)
            with self.assertRaises(WireError):
                enums.direct(row, RELEASE_PREFIX + "13.09", declarations, saved=False)
            for drift in [Declarations(), Declarations(declarations.members, {group: 16}),
                          Declarations(declarations.members, {group: 18})]:
                with self.assertRaises(WireError):
                    enums.direct(row, build, drift, saved=False)

    def test_component_requires_a_distinct_guid_and_preserves_unseen_bytes(self):
        row, declarations = source(RESOURCE, 3, "ExternalSlot", 4096927958, b"\4", 8, 6)
        for build in RESOURCE_BUILDS:
            for saved in [False, True]:
                self.assertEqual(enums.direct(row, build, declarations, saved=saved), ("ExternalSlot", 4))
        for slots in [{}, {RESOURCE: 4}, {RESOURCE: 6}]:
            with self.assertRaises(WireError):
                enums.direct(row, build, Declarations(declarations.members, slots), saved=True)
        for obj in [0, 4, True, None, -8, 2**32]:
            with self.assertRaises(WireError):
                enums.direct(dict(row, object_net_guid=obj), build, declarations, saved=False)
        self.assertEqual(enums.direct(dict(row, raw_bits=b"\xff", value_i64=255),
                                      build, declarations, saved=True), ("ExternalSlot", 255))
        self.assertIsNone(enums.direct(row, "13.11", declarations, saved=False))
        self.assertIsNone(enums.direct(dict(row, compatible_checksum=None), build, declarations, saved=False))
        with self.assertRaises(WireError):
            enums.direct(row, RELEASE_PREFIX + "13.01", declarations, saved=False)

    def test_wrapped_statistic_ends_before_the_modifier_layout_transition(self):
        legacy = {**DECLARED, 14: (DECLARED[14][0], 2902927578)}
        for build in SAMPLED_29:
            early = build.removeprefix(RELEASE_PREFIX) <= "12.02"
            valid, invalid = (legacy, DECLARED) if early else (DECLARED, legacy)
            for code in [0, 73, 127]:
                self.assertEqual(enums.statistic(build, valid, bytes([code]), 7), code)
            with self.assertRaises(WireError):
                enums.statistic(build, invalid, b"\0", 7)
        self.assertIsNone(enums.statistic("++Ares-Core+release-13.03", DECLARED, b"\0", 7))

    def test_statistic_checks_generated_names_and_both_parents(self):
        build = RELEASE_PREFIX + "12.03"
        for h in [2, 13, 14]:
            name, crc = DECLARED[h]
            for wrong in [("Other", crc), (name, crc + 1), (name[:-1] + "0", crc)]:
                with self.assertRaises(WireError):
                    enums.statistic(build, {**DECLARED, h: wrong}, b"\0", 7)
            with self.assertRaises(WireError):
                enums.statistic(build, {i: v for i, v in DECLARED.items() if i != h}, b"\0", 7)
        for raw, width in [(b"\x80", 7), (b"\1", 8), (b"\0\0", 7), (b"\0", True)]:
            with self.assertRaises(WireError):
                enums.statistic(build, DECLARED, raw, width)

    def test_compatibility_direct_and_inline_seeds_are_distinct(self):
        path = "/Script/ShooterGame.SlotModifierComponent"
        row, decl = source(path, 3, "AddedCompatibility", 916064802, b"\1", 8, 6)
        decl.slots[path] = 6
        for saved in (False, True):
            self.assertEqual(enums.direct(row, RELEASE_PREFIX + "12.03", decl, saved=saved),
                             ("AddedCompatibility", 1))
            with self.assertRaises(WireError):
                enums.direct(row, RELEASE_PREFIX + "12.04", decl, saved=saved)
            self.assertIsNone(enums.direct(dict(row, compatible_checksum=615017706),
                                           RELEASE_PREFIX + "12.03", decl, saved=saved))
