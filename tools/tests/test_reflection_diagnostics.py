"""Diagnostics are additive. Malformed rows never supply a partial count."""
import struct
import sys
import unittest

import support
import reflection_arrays
from reflection_diagnostics import NonFinite, RoleReader, patch_point_counts
from reflection_schema import RELEASE_PREFIX
from test_reflection_arrays import binding, fixture
from test_reflection_instance_values import binding as prop_binding, source
from wire_bits import WireError
from wire_fixtures import BitWriter, array


BUILD = RELEASE_PREFIX + "12.01"
PATCH = 3532098156


def patch(points, width=192):
    spec = binding(PATCH, BUILD)
    payload = array((i * 2 + 1, [(33, width, struct.pack("<ddd", *point) + bytes(width > 192))])
                    for i, point in enumerate(points))
    return fixture(spec, payload, [(1, spec.name, 813012124)])


class PatchPoints(unittest.TestCase):
    def test_every_axis_and_sign_preserves_the_sparse_gap_and_finite_extremes(self):
        maximum = sys.float_info.max
        left = maximum, -maximum, -0.0
        right = sys.float_info.min, float.fromhex("0x1p-1074"), 0.0
        negative_nan, = struct.unpack("<d", struct.pack("<Q", 0xFFF0000000000001))
        for axis in range(3):
            for v, kind in [(float("nan"), 0), (negative_nan, 0),
                            (float("inf"), 1), (-float("inf"), 2)]:
                gap = [1.0] * 3
                gap[axis] = v
                row, d = patch([left, gap, right])
                counts = patch_point_counts(row, BUILD, d, saved=False)
                lanes = [NonFinite()] * 3
                lanes[axis] = NonFinite(*(int(i == kind) for i in range(3)))
                self.assertEqual(counts, (2, 1, tuple(lanes)))
                result = reflection_arrays.array(row, BUILD, d, saved=False)
                self.assertEqual(result.delta.edits[1].members[0].bit_count, 192)
                a, b, c = result.points()
                self.assertEqual((a.index, b.index, c.index), (1, 3, 5))
                self.assertIsNone(b.coordinates)
                for point, want in [(a, left), (c, right)]:
                    self.assertEqual(struct.pack("<ddd", *point.coordinates), struct.pack("<ddd", *want))

    def test_multiple_lanes_bad_widths_drift_and_missing_suffix(self):
        gap = (float("nan"), float("inf"), -float("inf"))
        for width in (191, 193):
            row, d = patch([gap], width)
            with self.assertRaises(WireError):
                patch_point_counts(row, BUILD, d, saved=False)
        row, d = patch([gap, gap])
        self.assertEqual(patch_point_counts(row, BUILD, d, saved=False),
                         (0, 2, ((2, 0, 0), (0, 2, 0), (0, 0, 2))))
        with self.assertRaises(WireError):
            patch_point_counts(row, BUILD, d, saved=True)
        with self.assertRaises(WireError):
            patch_point_counts(dict(row, bit_count=row["bit_count"] - 1), BUILD, d, saved=False)
        d.members[row["group_path"]][33] = ("Patch Locations_0", 813012123)
        with self.assertRaises(WireError):
            patch_point_counts(row, BUILD, d, saved=False)
        self.assertIsNone(patch_point_counts(dict(row, compatible_checksum=PATCH + 1), BUILD, d, saved=False))


class RoleTests(unittest.TestCase):
    build = RELEASE_PREFIX + "13.11"

    def test_control_admission_and_local_refusal_counts(self):
        b = prop_binding("DescentBox_v5", 3)
        row, d, registry, opened = source(b, b"\1", 3)
        reader = RoleReader(self.build, saved=False)
        rows = [row, dict(row, raw_bits=b"\2"), dict(row, bit_count=2),
                dict(row, value_i64=1), dict(row, raw_bits=b"\x81")]
        reader.packet(rows, [opened, dict(opened, event="dormant")], d, registry)
        reader.packet([dict(row, packet_id=3)], [], d, registry)
        self.assertEqual(reader.finish().writes, {
            ("control", "accepted", 3): 1, ("control", "missing_open", 3): 1,
            ("control", "width", 3): 1, ("control", "projection", 3): 1,
            ("control", "code", 3): 2})
        with self.assertRaises(WireError):
            reader.packet([row], [], d, registry)

        def proof(actors, build=self.build):
            reader = RoleReader(build, saved=True)
            reader.packet([row], actors, d, registry)
            (key,) = reader.finish().writes
            return key[1]

        self.assertEqual(proof([]), "missing_open")
        self.assertEqual(proof([opened], BUILD), "scope")
        self.assertEqual(proof([opened, opened]), "ambiguous_open")
        self.assertEqual(proof([opened, dict(opened, channel_index=7)]), "ambiguous_open")
        self.assertEqual(proof([opened, dict(opened, actor_net_guid=7)]), "ambiguous_open")
        d.slots[b.support] += 1
        self.assertEqual(proof([opened]), "missing_support")
        d.slots[b.support] -= 1
        del d.members[b.support][12]
        self.assertEqual(proof([opened]), "declaration")

    def test_unique_or_duplicate_wire_references_never_prove_exact_class(self):
        b = prop_binding("RespawningPlummetShootable", 16)
        raw = array((i, [(17, 16, BitWriter().packed(129 + 2 * i).to_bytes()[0])]) for i in range(3))
        wires, d, registry, owner = source(b, *raw)
        d.members[b.support][17] = ("Wires", 2457482947)
        registry.update({9: ("Plummet_Gameplay", 11), 11: ("/Game/Maps/Plummet/Plummet_Gameplay", None)})
        for guid in (129, 131, 133, 135):
            registry[guid] = f"StaticMeshActor_UAID_{guid:018X}_{guid:010}", 7
        mesh = dict(wires, handle=3, raw_bits=b"\1", bit_count=3, actor_net_guid=129,
                    channel_index=7, group_path=registry[129][0])
        other = dict(mesh, handle=12, raw_bits=b"\3")
        actor = dict(owner, actor_net_guid=129, channel_index=7)
        reader = RoleReader(self.build, saved=False)
        reader.packet([mesh, other, wires], [actor, owner], d, registry)
        counts = reader.finish()
        self.assertEqual((counts.wire_windows, counts.wire_references, counts.wire_links), (1, 3, (0, 2, 0)))
        self.assertEqual(counts.writes, {("plummet", "unbound", h): 1 for h in (3, 12)})

        more = dict(wires, actor_net_guid=13, channel_index=9,
                    group_path=f"RespawningPlummetShootable_UAID_{13:018X}_{13:010}")
        registry[13] = more["group_path"], 7
        second = dict(owner, actor_net_guid=13, channel_index=9)
        reader = RoleReader(self.build, saved=False)
        reader.packet([wires, more, mesh], [actor, owner, second], d, registry)
        self.assertEqual(reader.finish().wire_links, (0, 0, 1))

        for bad in [{9: ("OtherWorld", 11)}, {11: ("OtherPackage", None)},
                    {129: (registry[135][0], 7)}, {7: ("OtherLevel", 9)}]:
            reader = RoleReader(self.build, saved=False)
            reader.packet([mesh], [actor], d, {**registry, **bad})
            self.assertEqual(reader.finish().writes, {("plummet", "registration", 3): 1})

    def test_exact_rook_placement_does_not_borrow_journal_roles(self):
        b = prop_binding("DescentBox_v5", 3)
        row, d, registry, opened = source(b, b"\1", 3)
        row["group_path"] = "LiveStory_Email_3"
        registry.update({5: ("LiveStory_Email_3", 7), 9: ("Rook_LiveStory_Permanent", 11),
                         11: ("/Game/Maps/Rook/Rook_LiveStory_Permanent", None)})
        journal = "/Game/GameObjects/InteractiveObjects/BP_Journal.BP_Journal_C"
        d.members[journal], d.slots[journal] = d.members[b.support], 19
        for build, reason in [("11.08", "unbound"), ("12.02", "unbound"), ("13.11", "scope")]:
            reader = RoleReader(RELEASE_PREFIX + build, saved=True)
            reader.packet([row], [opened], d, registry)
            self.assertEqual(reader.finish().writes, {("rook", reason, 3): 1})
