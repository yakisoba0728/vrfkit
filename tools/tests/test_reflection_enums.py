"""Independent numeric checks for current and older declarations."""
import unittest

import support
from ability_updates import DECLARED
from export_scan import RELEASE_PREFIX, SAMPLED_29
import reflection_enums as enums
from wire_bits import WireError
from wire_fixtures import field_row


def source(group, h, name, crc, raw, bits, obj=None):
    row = field_row(actor_net_guid=4, object_net_guid=obj, group_path=group, field_name=name,
                    handle=h, compatible_checksum=crc, bit_count=bits, raw_bits=raw)
    return row, {group: {h: (name, crc)}}


class ReflectionEnums(unittest.TestCase):
    def test_smoke_is_scoped_to_main_actor_and_rendered_name(self):
        for group in enums.SMOKES:
            row, declarations = source(group, 15, "200", 2250887200, b"\1", 3)
            for release in ["13.10", "13.11", "china-13.11"]:
                build = RELEASE_PREFIX + release
                self.assertEqual(enums.direct(row, build, declarations, saved=False), ("State", 1))
            for changes in [dict(group_path="Other"), dict(object_net_guid=8),
                            dict(field_name="State"), dict(handle=16), dict(raw_bits=b"\x09"),
                            dict(value_bool=True), dict(value_i64=0), dict(bit_count=4)]:
                with self.assertRaises(WireError):
                    enums.direct(dict(row, **changes), build, declarations, saved=False)
            with self.assertRaises(WireError):
                enums.direct(row, build, declarations, saved=True)
            with self.assertRaises(WireError):
                enums.direct(row, RELEASE_PREFIX + "13.09", declarations, saved=False)
            with self.assertRaises(WireError):
                enums.direct(row, build, {}, saved=False)

    def test_component_requires_a_distinct_guid_and_preserves_unseen_bytes(self):
        row, declarations = source(enums.RESOURCE, 3, "ExternalSlot", 4096927958, b"\4", 8, 6)
        for build in enums.RESOURCE_BUILDS:
            for saved in [False, True]:
                self.assertEqual(enums.direct(row, build, declarations, saved=saved), ("ExternalSlot", 4))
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
