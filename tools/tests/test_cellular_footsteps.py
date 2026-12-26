"""Synthetic pulse and footstep calls with independent actors and packet order."""
from __future__ import annotations

import copy
import struct
import unittest

import pyarrow as pa

import support  # noqa: F401  (puts tools/ on sys.path)
import cellular_footsteps as f
import cellular_grid as grid
import cellular_neighbors as neighbors
from cellular_fixtures import (BASE, BUILD, C, FOOT, OPEN, OPEN_PC, P, PACKAGE, PAWN, PC, PULSE, REG, SCHEMA,
                               SHOT, TAGS, T, actor, footstep, grid as raw_grid, pair, pulse, sample)
from movement_evidence import Actors, Movement
from wire_bits import WireError
from wire_fixtures import array, malformed_windows, packed, rpc_key_aliases

VERSION = BUILD + "13.01"


def read(rows=None, *, build=VERSION, schema=SCHEMA, opened=(OPEN, OPEN_PC), registry=REG):
    return f.footstep(footstep() if rows is None else rows, build, schema, Actors(opened), registry)


def movement(before=None, after=None):
    return Movement(pa.Table.from_pylist([before or sample(), after or sample(128, 11, 908, vel_z=0.)]))


class PulseTests(unittest.TestCase):
    def test_empty_parameter_list_and_present_true_are_distinct(self):
        self.assertIs(f.pulse(pulse(), VERSION, SCHEMA, actor()), True)
        self.assertIsNone(f.pulse(pulse(False), VERSION, SCHEMA, actor()))
        key = T + ":" + PULSE
        sparse = {k: d for k, d in SCHEMA.items() if k != key}
        self.assertIsNone(f.pulse(pulse(False), VERSION, sparse, actor()))
        with self.assertRaises(WireError):
            f.pulse(pulse(), VERSION, sparse, actor())
        for present in (True, False):
            for bad in malformed_windows(pulse(present)):
                with self.subTest(row=bad), self.assertRaisesRegex(WireError, "^cellular_pulse_body$"):
                    f.pulse(bad, VERSION, SCHEMA, actor())
            for decl in ({**SCHEMA, T + C: {0: (PULSE, 12)}},
                         {**SCHEMA, key: {0: ("Another", 2424469202)}},
                         {**SCHEMA, key: {0: ("PlayerMovingInSlowField", 0)}}):
                self.assertRaises(WireError, f.pulse, pulse(present), VERSION, decl, actor())

    def test_marker_and_explicit_pulse_require_binary_payloads(self):
        for present in (True, False):
            row = pulse(present)
            for raw in (bytearray(row["raw_bits"]), memoryview(row["raw_bits"])):
                with self.subTest(present=present, kind=type(raw)), self.assertRaises(WireError):
                    f.pulse(row | {"raw_bits": raw}, VERSION, SCHEMA, actor())

    def test_flag_and_envelope_require_exact_route_body_and_padding(self):
        for present in (True, False):
            width = 9 if present else 1
            for changed in (dict(raw_bits=b"\0"), dict(raw_bits=b"\x81"), dict(raw_bits=b"\0\2"),
                            dict(raw_bits=b"\0\1"), dict(raw_bits=b""), dict(bit_count=width),
                            dict(compatible_checksum=22), dict(field_name="CallAnother"), dict(handle=1),
                            dict(actor_net_guid=202), dict(channel_index=42), dict(object_net_guid=202),
                            dict(group_path=P + C), dict(value_i64=1), dict(value_f64=1.),
                            dict(value_str="true")):
                with self.subTest(present=present, change=changed), self.assertRaises(WireError):
                    f.pulse(pulse(present) | changed, VERSION, SCHEMA, actor())
            self.assertRaises(WireError, f.pulse, pulse(present), VERSION, SCHEMA, actor(P))

    def test_exact_typed_true_is_optional_but_never_on_empty_marker(self):
        typed = pulse() | {"value_bool": True}
        self.assertIs(f.pulse(typed, VERSION, SCHEMA, actor()), True)
        self.assertRaises(WireError, f.pulse, pulse(False) | {"value_bool": True}, VERSION, SCHEMA, actor())
        for present in (True, False):
            for changed in (dict(value_bool=False), dict(value_bool=1), dict(value_bool="true"),
                            dict(value_i64=1), dict(value_i64=True), dict(value_f64=1.),
                            dict(value_str="true"), dict(value_bool=True, value_i64=1),
                            dict(value_bool=True, value_f64=1.), dict(value_bool=True, value_str="true")):
                with self.subTest(present=present, change=changed), self.assertRaises(WireError):
                    f.pulse(pulse(present) | changed, VERSION, SCHEMA, actor())
        self.assertRaises(WireError, f.pulse, typed, VERSION, SCHEMA, actor(P))
        for change in (dict(raw_bits=b"\0"), dict(compatible_checksum=22),
                       dict(field_name="CallAnother"), dict(handle=1), dict(actor_net_guid=202),
                       dict(channel_index=42), dict(object_net_guid=202), dict(group_path=P + C)):
            self.assertRaises(WireError, f.pulse, typed | change, VERSION, SCHEMA, actor())
        for decl in ({**SCHEMA, T + C: {0: (PULSE, 12)}},
                     {**SCHEMA, T + ":" + PULSE: {0: ("Another", 2424469202)}},
                     {**SCHEMA, T + ":" + PULSE: {0: ("PlayerMovingInSlowField", 0)}}):
            self.assertRaises(WireError, f.pulse, typed, VERSION, decl, actor())


class FootstepTests(unittest.TestCase):
    def test_footstep_manager_cannot_be_the_pawn(self):
        source = [(i, row | {"object_net_guid": 100}) for i, row in footstep()]
        with self.assertRaises(WireError):
            read(source, registry=REG | {100: ("EffectManager", 100)})

    def test_numeric_coordinate_aliases_cannot_complete_an_rpc(self):
        for key, changed in rpc_key_aliases([r for _, r in footstep()]):
            with self.subTest(key=key), self.assertRaises(WireError):
                read(list(enumerate(changed)))

    def test_additional_pawns_are_recipients_and_use_their_own_clocks(self):
        for build, relative in (
            ("13.04", "AggroBot/S0/Ability_X/Pawn_Aggrobot_RollyPolly.Pawn_Aggrobot_RollyPolly_C"),
            ("13.05", "Hunter/S0/Ability_E/Drone/Pawn_Hunter_E_Drone.Pawn_Hunter_E_Drone_C"),
            ("13.01", "Guide/S0/Ability_X/Pawn_Guide_X_Pack.Pawn_Guide_X_Pack_C"),
        ):
            path = "/Game/Characters/" + relative
            opened = (OPEN, OPEN_PC | {"class_path": path})
            with self.subTest(path=path):
                step = read(build=BUILD + build, opened=opened)
                self.assertEqual((step["recipient_class"], step["recipient_net_guid"], step["is_character"]),
                                 (path, 100, False))
                self.assertEqual(step["patch_net_guid"], 200)
                self.assertEqual(f.compare(step, footstep()[0][1], movement(), None)["next"]["clock_difference"], 0)
            for impostor in (path + "_Other", path.replace("Ability_", "Ability_Q/")):
                with self.assertRaisesRegex(WireError, "cellular_footstep_actor"):
                    read(opened=(OPEN, OPEN_PC | {"class_path": impostor}))
            with self.assertRaisesRegex(WireError, "cellular_footstep_actor"):
                read(opened=opened, registry=REG | {102: ("EffectManager", 200)})

    def test_reference_and_recipient_are_independent(self):
        q = read()
        self.assertEqual(q, {"recipient_net_guid": 100, "recipient_class": PC, "is_character": True,
                             "patch_net_guid": 200, "context_tag": 180, "start_movement_time": 1.,
                             "movement_tick": 128, "container_net_guid": 141, "container_path": FOOT,
                             "wait_on_actor_net_guid": 0,
                             "transform": {"249": (0., 0., 0.), "Translation": (0., 0., 0.), "Scale3D": (1., 1., 1.)},
                             "container_package": PACKAGE, "alliance_filter": 3})
        decl = dict(SCHEMA, **{TAGS: {306: ("FXC.EffectContext", 0)}})
        early = read(footstep(tag=306, clock=0.), schema=decl, build=BUILD + "11.06")
        self.assertEqual((early["context_tag"], early["movement_tick"]), (306, 0))
        pawn = read(opened=(OPEN, OPEN_PC | {"class_path": PAWN}))
        self.assertEqual((pawn["recipient_class"], pawn["is_character"]), (PAWN, False))
        own = f.compare(pawn, footstep()[0][1], movement(), None)
        self.assertEqual(own["next"]["character_net_guid"], pawn["recipient_net_guid"])
        self.assertEqual(own["next"]["clock_difference"], 0)
        other = movement(sample(character_net_guid=202), sample(128, 11, 908, character_net_guid=202))
        self.assertIsNone(f.compare(pawn, footstep()[0][1], other, None))

    def test_open_is_unique_in_scope_for_both_actors(self):
        for version in ("13.01", BUILD + "13.12", BUILD + "12.11"):
            self.assertRaises(WireError, read, build=version)
        for bad in ([OPEN], [OPEN_PC], [OPEN, OPEN_PC, OPEN], [OPEN, OPEN_PC, OPEN_PC],
                    [OPEN, OPEN_PC | {"channel_index": 14}], [OPEN | {"packet_id": 11}, OPEN_PC],
                    [OPEN | {"class_path": P}, OPEN_PC], [OPEN, OPEN_PC | {"class_path": T}],
                    [OPEN, OPEN_PC | {"class_path": "/Game/Other/Test_PC.Test_PC_C"}],
                    [OPEN, OPEN_PC | {"class_path": PAWN + "_V2"}],
                    [OPEN, OPEN_PC, OPEN_PC | {"event": "close", "packet_id": 8}]):
            self.assertRaises(WireError, read, opened=bad)
        for change in ({102: ("EffectManager", 200)}, {102: ("Other", 100)}, {141: ("FXC_Test_C", 143),
                       143: ("/Game/FXC_Test", None)}, {143: ("/Game/" + FOOT[:-2], None)},
                       {141: (FOOT.lower()[:-2] + "_C", 143)}, {143: (PACKAGE, 145)}):
            self.assertRaises(WireError, read, registry=REG | change)
        self.assertRaises(WireError, read, registry={})
        static = [(i, r | {"object_net_guid": 103}) for i, r in footstep()]
        self.assertRaises(WireError, read, static, registry=REG | {103: ("EffectManager", 100)})

    def test_call_is_complete_and_contiguous(self):
        rows = footstep()
        self.assertRaises(WireError, read, [])
        for ix in range(len(rows)):
            missing = rows[:ix] + rows[ix + 1:]
            self.assertRaises(WireError, read, missing)
            self.assertRaises(WireError, read, list(enumerate((r for _, r in missing), 40)))
            for key, value in (("packet_id", 10), ("compatible_checksum", 3), ("field_name", SHOT + ".Wrong")):
                bad = footstep()
                bad[ix][1][key] = value
                self.assertRaises(WireError, read, bad)
        rows[-1] = 49, rows[-1][1]
        self.assertRaises(WireError, read, rows)
        for change in (dict(group_path=T + C), dict(handle=3), dict(object_net_guid=None)):
            self.assertRaises(WireError, read, [(i, r | change) for i, r in footstep()])
        for path in (BASE + C, BASE + ":" + SHOT, TAGS):
            for h in SCHEMA[path]:
                bad = copy.deepcopy(SCHEMA)
                name, crc = bad[path][h]
                bad[path][h] = name, crc + 1
                self.assertRaises(WireError, read, schema=bad)
        self.assertRaises(WireError, read, schema=SCHEMA | {TAGS: {180: ("FXC.Target", 0)}})

    def test_context_requires_one_exact_pair_and_null_wait(self):
        self.assertRaises(WireError, read, footstep(patch=202))
        self.assertRaises(WireError, read, footstep(tag=181))
        for change in ({1: packed(100)}, {1: b"\1\0"}, {10: array([])}, {10: array([(1, pair())])},
                       {10: array([(0, pair()), (1, pair())])}, {10: array([(0, pair()[::-1])])}):
            self.assertRaises(WireError, read, footstep(changed=change))
        for i, k, value in ((0, "value_i64", 143), (1, "value_i64", 102), (2, "value_str", "[]"),
                            (4, "value_str", "(1,2,3)"), (6, "value_f64", 12.), (7, "value_i64", 2)):
            rows = footstep()
            rows[i][1][k] = value
            self.assertRaises(WireError, read, rows)

    def test_typed_overlays_require_exact_parquet_types(self):
        cases = (
            (0, {"value_i64": 141.0}), (0, {"value_i64": None, "value_bool": True}),
            (1, {"value_i64": False}), (1, {"value_i64": 0.0}), (1, {"value_i64": None, "value_bool": False}),
            (6, {"value_f64": 1}), (6, {"value_f64": True}), (6, {"value_f64": None, "value_i64": 1}),
            (7, {"value_i64": 3.0}), (7, {"value_i64": None, "value_f64": 3.0}),
            (2, {"value_i64": 1}), (4, {"value_f64": 1.0}),
        )
        for i, change in cases:
            rows = footstep()
            rows[i][1].update(change)
            with self.subTest(i=i, change=change), \
                 self.assertRaisesRegex(WireError, "^cellular_footstep_overlay$"):
                read(rows)
        for i in range(len(footstep())):
            rows = footstep()
            rows[i][1].update(dict.fromkeys(("value_i64", "value_f64", "value_bool", "value_str")))
            with self.subTest(absent=i):
                self.assertEqual(read(rows)["container_net_guid"], 141)

    def test_transform_filter_and_tick(self):
        signed = struct.pack("<ddd", 0., -0., 0.)
        raw = read(footstep(changed={22: signed}))
        self.assertEqual(struct.pack("<ddd", *raw["transform"]["249"]), signed)
        changed = struct.pack("<ddd", .1, 0., 0.)
        for h in (22, 23, 24):
            self.assertRaises(WireError, read, footstep(changed={h: changed}))
        for raw in ((b"\0", 3), (b"\3", 2), (b"\x83", 3)):
            self.assertRaises(WireError, read, footstep(changed={28: raw}))
        for v in (-1., float("nan"), float("inf"), 1 / 256):
            self.assertRaises(WireError, read, footstep(clock=v))
        self.assertEqual(read(footstep(clock=1 / 128))["movement_tick"], 1)

    def test_packet_neighbors_remain_visible_on_clock_or_position_disagreement(self):
        ref, row = read(), footstep()[0][1]
        decoded = grid.decode(raw_grid(), VERSION, SCHEMA, actor())
        full = {**decoded, **neighbors.analyze(decoded)}
        view = f.compare(ref, row, movement(), full)
        before, after = view["previous"], view["next"]
        self.assertEqual((before["clock_difference"], after["clock_difference"]), (-1, 0))
        self.assertEqual((before["physical_row_ordinal"], after["physical_row_ordinal"]), (0, 1))
        self.assertEqual(before["speed_xy"], 75.)
        self.assertTrue(before["square"]["has_state_3"])
        self.assertTrue(view["landing_transition"])
        for low, high in ((-100., 0.), (-101., 10.), (-101., -10.)):
            m = movement(sample(vel_z=low), sample(128, 11, 908, vel_z=high))
            self.assertFalse(f.compare(ref, row, m, full)["landing_transition"])
        moved = f.compare(read(footstep(clock=2.)), row, movement(sample(pos_x=8000.)), full)
        self.assertFalse(moved["previous"]["square"]["has_state_3"])
        self.assertEqual(moved["next"]["clock_difference"], -128)
        self.assertIsNone(f.compare(ref, row, movement(), None)["next"]["square"])
        self.assertIsNone(f.compare(ref, row, movement(after=sample(129, 11, 908)), full))
        self.assertIsNone(f.compare(ref, row, movement(after=sample(128, 8, 908)), full))
