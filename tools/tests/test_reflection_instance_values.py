"""Synthetic anonymous writes. A physical field label always stays missing."""
import unittest

import support
from checksum_model import compatible_checksum
import reflection_instances as inst
from reflection_schema import BUILDS, RELEASE_PREFIX
from replication_schema import Declarations
from wire_bits import WireError
from wire_fixtures import BitWriter, array, field_row, malformed_windows


def source(b, raw=b"\1", bits=1):
    group = b.instance.name
    mode = b.instance.source
    actor, obj, klass = 4, 6, b.instance.context
    registry = {obj: (group, actor)}
    fields = {b.handle: (b.name, b.checksum)}
    d = Declarations({b.support: fields}, {b.support: b.slots})
    if mode in ("level", "placed", "actor"):
        fields.update({3: ("216", 4109980037), 12: ("215", 1710918439)})
        obj = None
        if mode != "actor":
            actor, klass = 5, None
            if mode == "placed":
                group += "_UAID_" + "D" * 18 + "_" + "3" * 10
            registry = {5: (group, 7), 7: ("PersistentLevel", 9), 9: (b.instance.context, None)}
    if mode == "map":
        d.members[group], d.slots[group] = {}, 5
        registry[6] = "MapTargetingState", actor
    if mode == "nested":
        obj = 7
        registry = {7: (group, 6), 6: ("GroundVolume", actor)}
    row = field_row(group_path=group, handle=b.handle, actor_net_guid=actor, object_net_guid=obj,
                    channel_index=3, packet_id=2, raw_bits=raw, bit_count=bits)
    opened = dict(event="open", channel_index=3, actor_net_guid=actor, packet_id=2, class_path=klass)
    return row, d, registry, opened


def binding(name, h, *, saved=False, v="13.11"):
    return next(inst.instance_bindings(RELEASE_PREFIX + v, name, h, saved=saved))


def read(row, d, registry, opened, *, saved=False, v="13.11"):
    return inst.instance_property(row, RELEASE_PREFIX + v, d, registry, opened, saved=saved)


class InstanceWrites(unittest.TestCase):
    def test_every_binding_has_an_unambiguous_local_owner_and_live_support(self):
        facts = inst._facts()
        self.assertEqual(len(facts), 53)
        total = 0
        for candidates in inst._properties().values():
            for b in candidates:
                total += 1
                f = facts[b.checksum]
                self.assertLess(b.handle, b.slots)
                self.assertEqual(f.child is not None, f.kind in ("array", "resize"))
                if f.child is not None:
                    self.assertEqual(compatible_checksum(b.name, f.cpp, parent=b.checksum), f.child)
                row, d, registry, opened = source(b)
                self.assertTrue(inst._matches(b.instance, row, registry, opened))
                if f.spelling is not None:
                    with self.assertRaises(WireError):
                        inst._live_fields(b, f, d)
                else:
                    self.assertEqual(inst._live_fields(b, f, d)[b.handle], (b.name, b.checksum))
                build, saved = next((version, saved) for version in BUILDS for saved in (True, False)
                                    if inst.measured(b.coverage, version, saved))
                matches = [m for m in inst.instance_bindings(build, row["group_path"], b.handle, saved=saved)
                           if inst._matches(m.instance, row, registry, opened)
                           and d.slots.get(m.support) == m.slots]
                self.assertEqual(matches, [b])
        self.assertEqual(total, 2230)

    def test_two_live_sound_barrier_sizes_in_one_build(self):
        for saved in (False, True):
            candidates = list(inst.instance_bindings(RELEASE_PREFIX + "12.03", "SoundBarrier_0", 3, saved=saved))
            self.assertEqual({b.slots for b in candidates}, {16, 17})
            for b in candidates:
                row, d, registry, opened = source(b, b"\1", 3)
                args = row, d, registry, opened
                result = read(*args, saved=saved, v="12.03")
                self.assertEqual(result.binding, b)
                self.assertEqual(result.enum_code()[1], 1)
                row["raw_bits"] = b"\2"
                with self.assertRaises(WireError):
                    read(*args, saved=saved, v="12.03")
                row["raw_bits"] = b"\1"
                d.slots[b.support] = None
                with self.assertRaises(WireError):
                    read(*args, saved=saved, v="12.03")

    def test_placement_level_and_role_require_independent_evidence(self):
        for h, bits, spec, value in ((17, 3, inst.DOOR, 3), (18, 2, inst.TRANSITION, 1)):
            b = binding("DescentBox_v5", h)
            row, d, registry, opened = source(b, bytes([value]), bits)
            self.assertEqual(read(row, d, registry, opened).enum_code(), (spec, value))
            self.assertIsNone(read(dict(row, field_name=b.name), d, registry, opened))
            for bad in (*malformed_windows(row), dict(row, group_path=b.instance.name),
                        dict(row, raw_bits=bytes([value + 1])), dict(row, value_i64=value)):
                with self.assertRaises(WireError):
                    read(bad, d, registry, opened)
            with self.assertRaises(WireError):
                read(row, d, {**registry, 9: ("Different", None)}, opened)
            d.members[b.support][3] = ("216", 0)
            with self.assertRaises(WireError):
                read(row, d, registry, opened)

    def test_outer_qualified_sparse_reference_requires_the_child_only_on_writes(self):
        b = binding("Drawbridge5", 21)
        raw, n = BitWriter().packed(130).to_bytes()
        args = source(b, *array([(1, [(22, n, raw)])]))
        with self.assertRaises(WireError):
            read(*args)
        fields = args[1].members[b.support]
        fields[22] = (b.name, b.child_checksum)
        result = read(*args)
        self.assertIsNone(result.scalar())
        self.assertEqual(result.array().edits[0].members[0].value, 130)
        self.assertEqual(result.array().edits[0].index, 1)
        fields[22] = (b.name, b.child_checksum + 1)
        with self.assertRaises(WireError):
            read(*args)
        self.assertEqual(read(*source(b, b"\0\0", 16)).array().capacity, 0)
        self.assertTrue(read(*source(b, b"\2\0\0", 24)).array().resize_only())

    def test_live_component_and_packet_reader_check_all_owner_levels(self):
        b = binding("BoxComponent_0", 14)
        row, d, registry, opened = source(b)
        reader = inst.InstanceReader(RELEASE_PREFIX + "13.11", saved=False)
        packet = reader.packet([row], [opened], d, registry)
        self.assertFalse(packet.calls)
        self.assertIs(packet.properties[0].value.scalar(), True)
        with self.assertRaises(WireError):
            read(row, d, {**registry, 6: ("GroundVolume", 8)}, opened)
        with self.assertRaises(WireError):
            read(row, d, registry, dict(opened, class_path="Other"))
        with self.assertRaises(WireError):
            read(row, d, registry, opened, saved=True)

    def test_map_native_hole_and_patch_attachment_are_exact(self):
        b = binding("/Script/ShooterGame.MapTargetingStateComponent", 2, saved=True)
        row, d, registry, opened = source(b, bytes(24), 192)
        self.assertEqual(read(row, d, registry, opened, saved=True).scalar(), (0., 0., 0.))
        d.members[b.instance.name][2] = (b.name, b.checksum)
        with self.assertRaises(WireError):
            read(row, d, registry, opened, saved=True)
        b = binding("PatchVolume", 4)
        raw, n = BitWriter().packed(129).to_bytes()
        row, d, registry, opened = source(b, *array([(0, [(5, n, raw)])]))
        d.members[b.support][5] = b.name, b.child_checksum
        registry[129] = "CapsuleComponent_0", 6
        self.assertEqual(read(row, d, registry, opened).array().leaf_counts(), (1, 0))
        registry[129] = "CapsuleComponent_0", 4
        with self.assertRaises(WireError):
            read(row, d, registry, opened)

    def test_component_flags_agree_with_live_support_and_scopes(self):
        for group, (path, name, crc, _) in inst._FLAGS.items():
            d = Declarations({path: {2: (name, crc)}})
            row = field_row(group_path=group, handle=2, actor_net_guid=4, object_net_guid=6,
                            raw_bits=b"\0", bit_count=1)
            for saved in (False, True):
                registry = {6: (group, 4)}
                args = row, RELEASE_PREFIX + "13.11", d, registry
                self.assertEqual(inst.component_flag(*args, saved=saved), (name, False))
                registry[6] = group, 8
                with self.assertRaises(WireError):
                    inst.component_flag(*args, saved=saved)
            self.assertIsNone(row["compatible_checksum"])
