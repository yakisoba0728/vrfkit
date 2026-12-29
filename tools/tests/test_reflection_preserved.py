"""Primary transport counts exclude additive children and ordinary named calls."""
import unittest

import support
from gameplay_effects import ACTIVE, CNC, COMPONENT
from reflection_instances import InstanceReader, preserved_window
from reflection_preserved import BARE, SYSTEM, TAIL, TRAP, TRAP_CLASS, UNRESOLVED
from reflection_schema import RELEASE_PREFIX
from replication_schema import Declarations
from test_reflection_ground import source
from test_reflection_instances import fixture, signature
from wire_bits import WireError
from wire_fixtures import BitWriter, field_row

BUILD = RELEASE_PREFIX + "13.11"


def effect(path=BARE, tail=False):
    body = BitWriter().write(1, 1).write(9, 32).write(7, 32).write(1, 32).write(0, 32).write(5, 32)
    raw, width = BitWriter().write(1, 6).packed(len(body)).extend(body).to_bytes()
    row = field_row(group_path=path, field_name=TAIL if tail else UNRESOLVED,
                    handle=0 if tail else 2**32 - 1, packet_id=2, channel_index=3,
                    actor_net_guid=4, object_net_guid=6, raw_bits=raw, bit_count=width)
    return row, Declarations({COMPONENT: {}, CNC: {1: ACTIVE}}, {CNC: 37, COMPONENT: 63})


class PreservedWindows(unittest.TestCase):
    def test_abilities_parent_is_decoded_once_without_needing_a_child(self):
        row, decl = effect()
        reg = {6: (BARE, 4)}
        found = preserved_window(row, BUILD, decl, reg, None, saved=False)
        self.assertEqual(found.value.delta["deleted_replication_ids"], [5])
        self.assertEqual((found.bit_count, found.tail), (row["bit_count"], False))
        reader = InstanceReader(BUILD, saved=False)
        rows = [dict(row, field_name="Other"), row, dict(row, handle=1, field_name="_cnc_h1"),
                dict(row, group_path="Missing")]
        first, second = reader.preserved_packet(rows, [], decl, reg)
        self.assertEqual(first, (1, found, None))
        self.assertEqual(second, (3, None, "unclassified_window"))
        with self.assertRaises(WireError):
            reader.preserved_packet(rows, [], decl, reg)
        with self.assertRaises(WireError):
            preserved_window(row, BUILD, decl, reg, None, saved=True)

    def test_effect_declaration_bound_projection_owner_and_window_are_mandatory(self):
        row, decl = effect(COMPONENT, True)
        reg = {6: (SYSTEM, 4)}
        self.assertTrue(preserved_window(row, BUILD, decl, reg, None, saved=True).tail)
        for bad in [dict(handle=0.), dict(compatible_checksum=1), dict(value_i64=1),
                    dict(actor_net_guid=8), dict(bit_count=row["bit_count"] - 1),
                    dict(object_net_guid=7), dict(raw_bits=bytes(len(row["raw_bits"])))]:
            with self.assertRaises(WireError):
                preserved_window(dict(row, **bad), BUILD, decl, reg, None, saved=True)
        for bad in [None, 36, 37.0]:
            decl.slots[CNC] = bad
            with self.assertRaises(WireError):
                preserved_window(row, BUILD, decl, reg, None, saved=False)
        decl.slots[CNC] = 37
        decl.members[CNC][1] = ACTIVE[0], float(ACTIVE[1])
        with self.assertRaises(WireError):
            preserved_window(row, BUILD, decl, reg, None, saved=True)

    def test_wall_trap_requires_the_current_actor_and_exact_build(self):
        actor = dict(event="open", class_path=TRAP_CLASS, packet_id=1, actor_net_guid=4, channel_index=3)
        reg = {6: (TRAP, 4)}
        for tail, build in [(False, BUILD), (True, RELEASE_PREFIX + "13.05")]:
            row, decl = effect(TRAP, tail)
            hit = preserved_window(row, build, decl, reg, actor, saved=False)
            self.assertEqual(hit.tail, tail)
            for bad in [None, dict(actor, packet_id=3), dict(actor, event="close"),
                        dict(actor, channel_index=2), dict(actor, class_path="Other")]:
                with self.assertRaises(WireError):
                    preserved_window(row, build, decl, reg, bad, saved=False)
            with self.assertRaises(WireError):
                preserved_window(row, RELEASE_PREFIX + "11.06", decl, reg, actor, saved=False)

    def test_volume_and_bare_rpc_have_one_result_per_source(self):
        for tail in (False, True):
            row, build, decl, reg = source(tail=tail)
            hit = preserved_window(row, build, decl, reg, None, saved=False)
            self.assertEqual((hit.tail, hit.value[0].changes[0].status), (tail, 2))
        m = signature(BUILD, "ZoomStateMachine", "ClientResetStateMachine", "zero")
        row, _, decl, reg, actor = fixture(m, BUILD)
        reader = InstanceReader(BUILD, saved=False)
        self.assertEqual(reader.preserved_packet([], [actor], decl, reg), ())
        hit, = reader.preserved_packet([row], [], decl, reg)
        self.assertEqual(hit.value.value.method, m)
        self.assertEqual(hit.value.bit_count, row["bit_count"])
