"""Independent writes for the two ground component routes."""
import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import patch_components as pc
from patch_effects import Patch
from wire_bits import WireError
from wire_fixtures import field_row, malformed_windows, packed, rpc_key_aliases

GROUP = "/Script/DynamicVolume.GroundVolumeComponent"
DEADEYE = "/Game/Characters/Deadeye/S0/Ability_4/Patch_Deadeye_E_Slow_Large.Patch_Deadeye_E_Slow_Large_C"
PIT = "/Game/Characters/Pandemic/S0/Ability_X/Patch_Pandemic_X_Circular.Patch_Pandemic_X_Circular_C"
THORNE = ("/Game/Characters/Thorne/S0/Ability_4/"
          "Patch_Thorne_4_SlowField_Production.Patch_Thorne_4_SlowField_Production_C")
BUILD = "++Ares-Core+release-"
GUIDS = {202: ("PatchVolume", 200), 204: ("SceneRoot", 200),
         207: ("CapsuleComponent_0", 202)}
MEMBERS = {1: ("bIsActive", 2967469237), 2: ("AttachParent", 4168371630),
           4: ("AttachChildren", 810359350), 5: ("AttachChildren", 204961225),
           9: ("RelativeScale3D", 2597833350), 14: ("bShouldBeAttached", 78135473),
           19: ("VolumeMaxExtentShape", 3308540791), 21: ("FinalCount", 2642881703)}
EARLY = {**MEMBERS, 20: ("Translation", 475238650), 21: ("Scale3D", 2542820640),
         22: ("FinalCount", 2642881703)}
CHILD = packed(1, 1, 6, 16, 207, 0, 0)


def row(handle, raw, **overrides):
    return field_row(dict(group_path="PatchVolume", field_name=None, compatible_checksum=None,
                          handle=handle, time_ms=20, packet_id=3, channel_index=9,
                          actor_net_guid=200, object_net_guid=202, raw_bits=raw,
                          bit_count=len(raw) * 8 if raw is not None else 0), **overrides)


def read(r, version="13.05", owner=DEADEYE, decl=MEMBERS, guids=GUIDS):
    return pc.decode(BUILD + version, Patch(200, owner, 20, 100), r, 8, decl, guids)


class ComponentTests(unittest.TestCase):
    def test_prefixes_require_exact_integer_coordinates_and_handles(self):
        for key, (bad,) in rpc_key_aliases([row(1, bytes([1]), bit_count=1)]):
            with self.subTest(key=key), self.assertRaises(WireError):
                read(bad)
        with self.assertRaises(WireError):
            read(row(True, bytes([1]), bit_count=1))

    def test_vector_and_attach_require_binary_windows_and_integer_widths(self):
        for valid, reason in ((row(9, struct.pack("<ddd", 565, 565, 565)), "component_vector_width"),
                              (row(14, b"\x01", bit_count=1), "component_attach_bit")):
            for bad in malformed_windows(valid):
                with self.subTest(row=bad), self.assertRaisesRegex(WireError, f"^{reason}$"):
                    read(bad)

    def test_prefix_rows_keep_original_identity_and_exact_wire(self):
        for h, raw, bits, value in (
                (1, b"\x01", 1, True), (14, b"\x01", 1, True), (2, packed(204), 16, 204),
                (19, packed(207), 16, 207), (4, CHILD, 64, [207]),
                (9, struct.pack("<ddd", 565, 565, 565), 192, [565.0] * 3),
                (21, struct.pack("<i", 40), 32, 40)):
            with self.subTest(h=h):
                got = read(row(h, raw, bit_count=bits))
                self.assertEqual(got["declaration"], MEMBERS[h])
                self.assertEqual(got["raw_bits_hex"], raw.hex())
                self.assertIsNone(got["field_name"])
                self.assertEqual(got["physical_row_ordinal"], 8)
                self.assertEqual(got["value"], value)
                self.assertIs(type(got["value"]), type(value))
                self.assertEqual(got.get("element_declaration"), MEMBERS[5] if h == 4 else None)

    def test_prefix_overlay_requires_exact_parquet_type(self):
        for r in (row(14, b"\x01", bit_count=1, value_bool=1),
                  row(14, b"\x00", bit_count=1, value_bool=0.0),
                  row(1, b"\x01", bit_count=1, value_bool=1.0),
                  row(21, struct.pack("<i", 40), value_i64=40.0),
                  row(21, bytes(4), value_i64=False),
                  row(2, packed(204), value_i64=204.0),
                  row(14, b"\x01", bit_count=1, value_bool=True, value_i64=1)):
            with self.subTest(row=r), self.assertRaisesRegex(WireError, "^component_overlay$"):
                read(r)

    def test_final_handle_reuses_early_vector_handles(self):
        for h, xyz in [(20, [-1.25, -2.5, 3.75]), (21, [160.0] * 3)]:
            self.assertEqual(read(row(h, struct.pack("<ddd", *xyz)), "11.09", decl=EARLY)["value"], xyz)
        for version, h in (("11.09", 22), ("11.10", 20), ("12.04", 20), ("12.05", 21)):
            identity = {h: MEMBERS[21]}
            self.assertEqual(read(row(h, bytes(4)), version, decl=identity)["value"], 0)
            other = 20 if h != 20 else 21
            with self.assertRaises(WireError):
                read(row(other, bytes(4)), version, decl={other: MEMBERS[21]})

    def test_scope_requires_observed_build_owner_and_own_channel(self):
        good = row(2, packed(204))
        for version, owner in [("13.03", DEADEYE), ("13.09", DEADEYE),
                               ("13.05", DEADEYE.replace("S0", "S1")), ("11.11", DEADEYE)]:
            with self.subTest(version=version), self.assertRaises(WireError):
                read(good, version, owner)
        self.assertEqual(read(good, "13.09", THORNE)["value"], 204)
        for changes in (dict(actor_net_guid=202), dict(object_net_guid=None), dict(object_net_guid=203),
                        dict(group_path=GROUP), dict(group_path="Other"), dict(time_ms=19), dict(time_ms=101),
                        dict(value_i64=202), dict(value_bool=True), dict(value_str="wrong"),
                        dict(field_name="AttachParent"), dict(compatible_checksum=4168371630)):
            with self.subTest(changes=changes), self.assertRaises(WireError):
                read({**good, **changes}, guids={**GUIDS, 203: ("PatchVolume", 200)})

    def test_declared_route_uses_the_box_inside_the_component(self):
        guids = {**GUIDS, 202: ("GroundVolume", 200), 207: ("BoxComponent_0", 202)}

        def check(r, ids=guids, owner=PIT):
            return read(r, owner=owner, guids=ids)

        good = row(19, packed(207), group_path=GROUP, field_name="VolumeMaxExtentShape",
                   compatible_checksum=3308540791)
        self.assertEqual(check(good)["value"], 207)
        for changes in [dict(compatible_checksum=None), dict(field_name=None), dict(handle=5),
                        dict(group_path="PatchVolume")]:
            with self.assertRaises(WireError):
                check({**good, **changes})
        for q in [("BoxComponent_0", 200), ("CapsuleComponent_0", 202)]:
            with self.assertRaises(WireError):
                check(good, {**guids, 207: q})
        with self.assertRaises(WireError):
            check(good, owner=DEADEYE)

    def test_even_a_well_formed_bit_cannot_cross_actor_or_route(self):
        good = row(14, b"\x01", bit_count=1, value_bool=True)
        other = {**GUIDS, 202: ("PatchVolume", 300)}
        with self.assertRaises(WireError):
            read({**good, "actor_net_guid": 300}, guids=other)
        with self.assertRaises(WireError):
            read(good, owner=PIT)
        declared = {**good, "group_path": GROUP, "field_name": "bShouldBeAttached",
                    "compatible_checksum": 78135473}
        guids = {**GUIDS, 202: ("GroundVolume", 200)}
        self.assertIs(read(declared, owner=PIT, guids=guids)["value"], True)
        for changes in [dict(value_bool=False), dict(value_bool=None, value_i64=1)]:
            with self.assertRaises(WireError):
                read({**declared, **changes}, owner=PIT, guids=guids)
        with self.assertRaises(WireError):
            read(declared, guids=guids)
        with self.assertRaises(WireError):
            read(row(1, b"\x01", bit_count=1), owner=THORNE)

    def test_reference_width_packing_parity_and_outer_are_independent(self):
        for h, guid, entry in [(2, 204, ("SceneRoot", 202)), (19, 207, ("CapsuleComponent_0", 200)),
                               (2, 205, ("SceneRoot", 200)), (19, 208, ("CapsuleComponent_0", 202)),
                               (2, 120, ("SceneRoot", 200)), (19, 22001, ("CapsuleComponent_0", 202)),
                               (2, 204, ("Other", 200))]:
            with self.subTest(h=h, guid=guid), self.assertRaises(WireError):
                read(row(h, packed(guid)), guids={**GUIDS, guid: entry})
        self.assertEqual(read(row(2, packed(20000)), guids={**GUIDS, 20000: ("SceneRoot", 200)})["value"],
                         20000)
        for raw in (packed(204) + bytes(1), bytes([153, 3, 0]), None):
            with self.assertRaises(WireError):
                read(row(2, raw))

    def test_array_checks_capacity_index_leaf_and_both_terminators(self):
        overlong = packed(1, 1, 6, 16) + bytes([3, 0]) + packed(0, 0)
        with self.assertRaises(WireError):
            read(row(4, overlong), guids={**GUIDS, 1: ("CapsuleComponent_0", 202)})
        for raw in (packed(2, 1, 6, 16, 207, 0, 0), packed(1, 2, 6, 16, 207, 0, 0),
                    packed(1, 1, 5, 16, 207, 0, 0), packed(1, 1, 6, 15, 207, 0, 0),
                    packed(1, 1, 6, 16, 209, 0, 0), CHILD[:-1], CHILD + bytes(1),
                    CHILD[:-2] + packed(1, 0), CHILD[:-1] + packed(1)):
            with self.subTest(raw=raw), self.assertRaises(WireError):
                read(row(4, raw))
        for h, name, crc in [(4, "AttachChildren", 204961225), (5, "AttachChildren", 810359350),
                             (5, "Other", 204961225)]:
            with self.assertRaises(WireError):
                read(row(4, CHILD), decl={**MEMBERS, h: (name, crc)})

    def test_unknown_members_padding_nonfinite_vectors_and_negative_counts_reject(self):
        for r in (row(5, packed(207)), row(99, b"\x00"), row(1, b"\x03", bit_count=1),
                  row(14, b"\x01", bit_count=2), row(14, b"\x81", bit_count=1),
                  row(9, struct.pack("<ddd", 1, float("inf"), 2)), row(9, bytes(23)),
                  row(9, bytes(24), bit_count=191), row(21, struct.pack("<i", -1))):
            with self.subTest(h=r["handle"]), self.assertRaises(WireError):
                read(r)
        with self.assertRaises(WireError):
            read(row(1, b"\x01", bit_count=1), decl={1: ("bIsActive", 518428974)})
        with self.assertRaises(WireError):
            read(row(20, struct.pack("<ddd", 1, 2, 3)), decl=EARLY)
