"""Strict ground fragment windows, live receiver evidence and schema drift."""
import struct
import unittest

import support
from checksum_model import chain_checksum, compatible_checksum, compatible_enum_checksum
import reflection_ground as ground
from reflection_schema import RELEASE_PREFIX
from replication_schema import Declarations
from wire_bits import WireError
from wire_fixtures import BitWriter, array, field_row

PREFIX = RELEASE_PREFIX
ALL = 2**32 - 1


def source(build="13.11", slots=46, status=25, *, tail=False, declared=False, extras=()):
    group = ground.CLASS if declared else "PatchVolume"
    registry = {6: ("GroundVolume" if declared else "PatchVolume", 4)}
    inner = BitWriter().write(1, 1).write(3, 32).write(0, 32).write(1, 32).write(1, 32)
    inner.write(5, 32).write(8, 32).packed(status + 1).packed(3).write(2, 3)
    ids = [status]
    for h, (data, size) in extras:
        inner.packed(h + 1).packed(size).raw(data, size)
        ids.append(h)
        if h in (26, 30, 33, 36):
            ids += [h + 1, h + 2] if h == 26 else [h + 1]
    inner.packed(0)
    raw, bits = BitWriter().write(0, 1).packed(len(inner)).extend(inner).to_bytes()
    row = field_row(group_path=group, field_name=ground.TAIL if tail else ground.UNRESOLVED,
                    handle=0 if tail else ALL, actor_net_guid=4, object_net_guid=6, bit_count=bits, raw_bits=raw)
    fields = {h: ground._facts()[slots, h][:2] for h in ids}
    decl = Declarations({ground.CLASS: fields, ground.CACHE: {0: ("FragmentInfo", 2225407835)}},
                        {ground.CLASS: slots, ground.CACHE: 2})
    return row, PREFIX + build, decl, registry


def read(*args, saved=False):
    return ground.ground_volume(*args, saved=saved)


class GroundFragments(unittest.TestCase):
    def test_all_layouts_require_live_counts_and_stream(self):
        for build, slots, h in (("11.06", 40, 25), ("11.11", 48, 23), ("12.04", 44, 23),
                                ("12.06", 45, 24), ("12.08", 46, 25), ("china-13.11", 46, 25)):
            for tail in (False, True):
                args = source(build, slots, h, tail=tail)
                entry, = read(*args)
                self.assertEqual(entry.deleted, (5,))
                self.assertEqual(entry.changes, (ground.Fragment(8, status=2),))
                self.assertEqual(ground.fragment_status(entry.changes[0]), (ground.FRAGMENT, 2))
                self.assertIsNone(ground.fragment_status(ground.Fragment(8)))
                self.assertEqual(entry.bit_offset + entry.bit_count, args[0]["bit_count"])
                with self.assertRaises(WireError):
                    read(*args, saved=True)
                args[2].slots[ground.CACHE] = None
                with self.assertRaises(WireError):
                    read(*args)
        self.assertEqual(read(*source(declared=True, tail=True))[0].changes[0].status, 2)
        for args in (source("13.09"), source("12.08", declared=True, tail=True), source(declared=True)):
            with self.assertRaises(WireError):
                read(*args)

    def test_full_members_partial_and_empty_have_different_values(self):
        segments = array([(0, [(27, 8, b"\0"), (28, 8, b"\0")])])
        points = array([(0, [(31, 192, struct.pack("<ddd", 1.25, -3.5, 42.))])])
        heights = array([(0, [(34, 32, struct.pack("<f", 21.5))])])
        row, build, decl, reg = source(extras=[(26, segments), (30, points), (33, heights),
                                              (36, (b"\0\0", 16)), (39, (struct.pack("<i", -3), 32))])
        one = read(row, build, decl, reg)[0]
        self.assertEqual(one.changes[0], ground.Fragment(8, status=2, grid_x=-3, segments=((0, 0),),
                                                         points=((1.25, -3.5, 42.),), ceilings=(21.5,), distances=()))
        raw, width = row["raw_bits"], row["bit_count"]
        raw, bits = BitWriter().raw(raw, width).raw(raw, width).to_bytes()
        row.update(raw_bits=raw, bit_count=bits)
        pairs = list(ground.ground_volumes([dict(row, field_name=None), row], build, decl, reg, saved=False))
        self.assertEqual(pairs, [(1, (one, one._replace(bit_offset=one.bit_offset + width)))])
        decl.members[ground.CLASS][31] = "ConvexHullPoints", 2749781998
        with self.assertRaises(WireError):
            read(row, build, decl, reg)

    def test_only_exact_empty_junctions_and_complete_dense_arrays(self):
        clear = source("12.01", 48, 23, extras=[(37, (b"\0\0", 16))])
        self.assertTrue(read(*clear)[0].changes[0].junctions_cleared)
        for bad in (b"\x02\0", b"\0\0\0", b"\x01\0\0"):
            with self.assertRaises(WireError):
                read(*source("12.01", 48, 23, extras=[(37, (bad, len(bad) * 8))]))
        for args in (source(extras=[(26, array([(0, [(27, 8, b"\0")])]))]),
                     source(extras=[(30, array([(1, [(31, 192, bytes(24))])]))]),
                     source(extras=[(30, array([(0, [(31, 192, bytes([255]) * 24)])]))])):
            with self.assertRaises(WireError):
                read(*args)

    def test_identity_truncation_padding_and_conflicts(self):
        row, build, decl, reg = source()
        for patch in (dict(handle=0), dict(actor_net_guid=8), dict(value_i64=1), dict(compatible_checksum=0),
                      dict(bit_count=row["bit_count"] - 1), dict(raw_bits=b"\1" + row["raw_bits"][1:]),
                      dict(raw_bits=row["raw_bits"][:-1] + b"\x80")):
            with self.assertRaises(WireError):
                read(dict(row, **patch), build, decl, reg)
        with self.assertRaises(WireError):
            read(row, build, decl, {6: ("Other", 4)})
        decl.members[ground.CLASS][25] = "Status", 2380676388
        with self.assertRaises(WireError):
            read(row, build, decl, reg)

    def test_checksum_suffix_identifies_all_three_previously_width_only_members(self):
        item = chain_checksum([("FragmentInfo", "FGroundVolumeFragmentArray"),
                               ("Items", "TArray"), ("Items", "FGroundVolumeFragment")])
        seg = compatible_checksum("ExteriorSegments", "TArray", parent=item)
        child = compatible_checksum("ExteriorSegments", "FGroundVolumeExteriorLineSegment", parent=seg)
        for h, cpp, seed, width in ((25, "EGroundVolumeFragmentStatus", item, 3),
                                    (27, "uint8", child, 8), (28, "uint8", child, 8)):
            name, crc, _, _ = ground._facts()[46, h]
            self.assertEqual(compatible_enum_checksum(name, cpp, width, seed), crc)
            self.assertNotEqual(compatible_checksum(name, cpp, parent=seed), crc)
            self.assertNotEqual(compatible_enum_checksum(name, cpp, width - 1, seed), crc)


if __name__ == "__main__":
    unittest.main()
