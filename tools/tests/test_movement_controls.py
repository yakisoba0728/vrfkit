"""Wire-to-sample controls and rejection boundaries."""
from __future__ import annotations

from collections import Counter
import math
import unittest

import numpy as np

import support  # noqa: F401  (puts tools/ on sys.path)
import movement_controls as mc
import movement_input_fixtures as f
from wire_bits import WireError


class ControlTests(unittest.TestCase):
    def project(self, rows, actors=None):
        route = mc.Route.read(f.BUILD, f.groups())
        counts, errors = Counter(), Counter()
        batch = mc.project(900, rows, route, actors or f.roster(), counts, errors)
        self.assertEqual(batch.schema, mc.SCHEMA)
        self.assertEqual(batch.num_rows, len(rows))
        self.assertEqual(sum(errors.values()), counts["rejected_moves"])
        return batch.to_pylist(), counts, errors

    def test_three_controller_routes_and_optional_declaration(self):
        for patch, owner, slot in (("11.06", f.JANUS, 2), ("11.10", f.JANUS, 2), ("11.11", f.JANUS, 3),
                                   ("12.06", f.JANUS, 3), ("12.07", f.OWNER, 3), ("china-13.11", f.OWNER, 3)):
            build = "++Ares-Core+release-" + patch
            decl = f.groups(owner, slot)
            for flag in (False, True):
                if flag:
                    decl[f.ARGS][0] = ("bIsReplayFastForwardImportant", 3506147445)
                self.assertEqual(mc.Route.read(build, decl), mc.Route(owner, slot))
            decl[f.ARGS][0] = ("bIsReplayFastForwardImportant", 0)
            with self.assertRaisesRegex(WireError, "declaration"):
                mc.Route.read(build, decl)
        with self.assertRaisesRegex(WireError, "unvalidated_build"):
            mc.Route.read("++Ares-Core+release-13.03", f.groups())

    def test_reject_route_aliases_missing_arguments_and_changed_slots(self):
        for decl in (f.groups(slot=2), f.groups(f.JANUS), f.groups() | {"extra": {4: (f.RPC, 1292596038)}},
                     f.groups() | {f.ARGS: {}}, f.groups() | {f.OWNER + "_ClassNetCache": {3: (f.RPC, 0)}}):
            with self.assertRaisesRegex(WireError, "declaration"):
                mc.Route.read(f.BUILD, decl)
        for i in (1, 2, 3):
            d = f.groups()
            d[f.ARGS][i] = (d[f.ARGS][i][0], 7)
            with self.assertRaisesRegex(WireError, "declaration"):
                mc.Route.read(f.BUILD, d)

    def test_controller_and_first_packet_required(self):
        for change in ({"rpc_handle": 2}, {"flags": 15}, {"channel_index": 99}, {"actor_net_guid": 200},
                       {"actor_net_guid": 0}, {"actor_net_guid": 0xFFFFFFFE}, {"initial_packet_id": 0}):
            with self.subTest(change=change), self.assertRaisesRegex(WireError, "movement_controller"):
                self.project(f.rows(**change))
        for actor in (f.actor(34, f.OWNER, 22, p=10), f.actor(34, f.OWNER, 22, t=81), f.actor(34, f.JANUS, 22)):
            with self.assertRaisesRegex(WireError, "movement_controller"):
                self.project(f.rows(), f.roster(controller=actor))

    def test_a_woken_controller_is_expected_on_its_new_channel(self):
        first = f.actor(34, f.OWNER, 21)
        woken = [first | {"event": "dormant", "packet_id": 2}, first | {"channel_index": 22, "packet_id": 3}]
        _, _, errors = self.project(f.rows(), f.roster(*woken, controller=first))
        self.assertFalse(errors)
        for rows, lifecycle in ((f.rows(channel_index=21), woken), (f.rows(), woken[1:])):
            with self.assertRaisesRegex(WireError, "movement_controller"):
                self.project(rows, f.roster(*lifecycle, controller=first))

    def test_partial_packet_cannot_start_on_an_earlier_controller_channel(self):
        first = f.actor(34, f.OWNER, 21)
        wakes = [dict(first, event="dormant", time_ms=80, packet_id=6),
                 dict(first, channel_index=22, time_ms=80, packet_id=7)]
        roster = f.roster(*wakes, controller=first)
        for start, end in ((5, 8), (6, 7)):
            with self.subTest(start=start, end=end), self.assertRaisesRegex(WireError, "movement_controller"):
                self.project(f.rows(initial_packet_id=start, packet_id=end), roster)
        for start, end, channel in ((4, 5, 21), (7, 8, 22), (7, 7, 22)):
            with self.subTest(start=start, end=end):
                self.project(f.rows(initial_packet_id=start, packet_id=end, channel_index=channel), roster)

    def test_controller_cannot_write_while_its_channel_is_released(self):
        first = f.actor(34, f.OWNER, 22)
        dormant = dict(first, event="dormant", time_ms=80, packet_id=6)
        wake = dict(first, time_ms=80, packet_id=9)
        for events, start, end in (((dormant,), 7, 8), ((dormant, wake), 7, 8), ((dormant, wake), 8, 9)):
            roster = f.roster(*events, controller=first)
            with self.subTest(start=start, end=end, wake=len(events)), self.assertRaisesRegex(
                    WireError, "movement_controller"):
                self.project(f.rows(initial_packet_id=start, packet_id=end), roster)
        self.project(f.rows(initial_packet_id=9, packet_id=10), f.roster(dormant, wake, controller=first))

    def test_coordinates_nulls_signed_words_and_fields(self):
        rows = f.rows(4, flags=[7, 0, 4, 1], optional_byte=[7, 0, 0, 0], unused_byte=[1, 3, 0, 5],
                      rotation_yaw_multiplier=[18, 2, 16, 0], input_y_word=[65535, 32768, 32768, 32768],
                      input_z_word=[32768, 32768, 1, 32768], input_x_word=[32768, 32768, 32768, 1])
        data, counts, errors = self.project(rows)
        self.assertFalse(errors)
        self.assertEqual(counts, {"moves": 4, "rejected_moves": 0, "body_moves": 4, "partial_moves": 4, "optional_bytes": 2,
                                  "variant_flags": 1, "vertical_inputs": 1, "neutral_inputs": 1})
        self.assertEqual([r["movement_row_ordinal"] for r in data], list(range(900, 904)))
        self.assertEqual([r["character_open_ordinal"] for r in data], [1] * 4)
        for i, row in enumerate(data):
            for k in mc.PLAIN:
                self.assertEqual(row[k], rows[k][i], k)
            self.assertIsNone(row["object_net_guid"])
            self.assertIs(row["character_body"], True)
        for key, values in (("movement_mode", [1, 3, 0, 5]), ("crouch_held", [True, True, False, False]),
                            ("reduced_speed_flag", [True, False, True, False]), ("optional_byte", [7, None, 0, None]),
                            ("flag48", [True, False, False, True]), ("variant1_flag", [True, False, False, False]),
                            ("input_x", [0., 0., 0., -1.]), ("input_y", [1., 0., 0., 0.]),
                            ("input_z", [0., 0., -1., 0.])):
            self.assertEqual([r[key] for r in data], values, key)
        self.assertAlmostEqual(data[0]["posture_fraction"], 7 / 255)
        self.assertEqual([r["posture_fraction"] for r in data[1:]], [None, 0., None])

    def test_rounding_cells_and_long_arithmetic(self):
        # The nearest per-axis codes can be more than half a radial unit away.
        n = 32767
        pairs = [(n, 0, 0), (0, -n, 0), (0, 0, n), (0, 0, 0),
                 (n - 1, 0, 0), (-32768, 0, 0), (0, -32768, 0), (0, 0, -32768),
                 (n, n, n), (3, 4, 0)]
        pairs.extend((round(math.cos(i) * n), round(math.sin(i) * n), 0) for i in range(24))
        a = np.asarray(pairs) + 32768
        rows = f.rows(len(a), input_x_word=a[:, 0], input_y_word=a[:, 1], input_z_word=a[:, 2])
        valid, xyz = mc.direction(rows)
        self.assertEqual(list(valid), [True] * 4 + [False] * 6 + [True] * 24)
        np.testing.assert_array_equal(np.transpose(xyz), (np.asarray(pairs) / n).astype(np.float32))
        self.assertTrue(any(abs(math.hypot(*v) - n) > .5 for v in pairs[10:]))

    def test_unknown_headers_keep_wire_and_abstain(self):
        rows = f.rows(8, rotation_yaw_multiplier=[1, 4, 8, 32, 64, 128, 0, 0],
                      unused_byte=[1] * 6 + [2, 1], movement_state=[0] * 7 + [1])
        data, _, errors = self.project(rows)
        self.assertEqual(errors, {"movement_header": 8})
        for i, r in enumerate(data):
            for key in ("movement_mode", "input_x", "crouch_held", "posture_fraction", "reduced_speed_flag"):
                self.assertIsNone(r[key])
            self.assertEqual(r["rotation_yaw_multiplier"], rows["rotation_yaw_multiplier"][i])
        raw, _, e = self.project(f.rows(2, move_type=[0, 1], flags=[1, 3], optional_byte=0, input_y_word=[65535, 9]))
        self.assertEqual(e, {"movement_header": 1, "movement_direction": 1})
        self.assertIsNone(raw[0]["variant1_flag"])
        self.assertEqual(raw[1]["input_y_word"], 9)
        self.assertIsNone(raw[1]["input_y"])

    def test_open_and_close_are_inclusive_but_never_cross_actors(self):
        controller = f.actor(34, f.OWNER, 22, p=9, t=80)
        player = f.actor(p=10, t=80)
        close = f.actor(p=10, t=80, event="close")
        valid = f.roster(close, controller=controller, player=player)
        data, _, errors = self.project(f.rows(), valid)
        self.assertFalse(errors)
        self.assertEqual(data[0]["status"], "decoded")
        for changed in ({"packet_id": 9}, {"time_ms": 79}, {"channel_index": 31}):
            _, _, e = self.project(f.rows(), f.roster(close | changed))
            self.assertEqual(e, {"movement_actor": 1})
        for roster in (f.roster(f.actor()), f.roster(close, close), f.roster(player=f.actor(t=81)),
                       f.roster(player=f.actor(p=11)), f.roster(player=f.actor(path=None))):
            data, _, errors = self.project(f.rows(), roster)
            self.assertEqual(errors, {"movement_actor": 1})
            self.assertIsNone(data[0]["character_open_ordinal"])
            self.assertIsNone(data[0]["character_body"])
        _, _, errors = self.project(f.rows(3, character_net_guid=[0, 9, 0xFFFFFFFE]))
        self.assertEqual(errors, {"movement_actor": 3})

    def test_openings_boundary_at_uint32_extremes(self):
        rows = {"character_net_guid": [], "packet_id": [], "time_ms": []}
        self.assertTrue(all(len(x) == 0 for x in mc._openings(rows, f.roster(), "character_net_guid")))
        high = 0xFFFFFFFF
        rows = f.rows(2, character_net_guid=[200, 200], initial_packet_id=high,
                      packet_id=high, time_ms=high)
        data, _, errors = self.project(rows, f.roster(player=f.actor(p=high, t=high)))
        self.assertFalse(errors)
        self.assertEqual([r["status"] for r in data], ["decoded"] * 2)
        self.assertEqual([r["character_open_ordinal"] for r in data], [1, 1])
        _, _, errors = self.project(f.rows(1, character_net_guid=0, initial_packet_id=high,
                                           packet_id=high, time_ms=high))
        self.assertEqual(errors, {"movement_actor": 1})

    def test_alternate_pawn_keeps_vector_without_body_flags(self):
        self.assertEqual(self.project(f.rows(0))[0], [])
        data, counts, errors = self.project(f.rows(), f.roster(player=f.actor(path=f.PAWN)))
        self.assertFalse(errors)
        self.assertFalse(counts["body_moves"])
        self.assertIs(data[0]["character_body"], False)
        self.assertEqual(data[0]["input_y"], 1.)
        self.assertEqual(data[0]["movement_mode"], 1)
        for k in ("crouch_held", "reduced_speed_flag", "posture_fraction"):
            self.assertIsNone(data[0][k])
        for path in (None, "", "/Game/Characters//_PC._PC_C", f.BODY.replace("Sprinter/", "Other/"),
                     f.BODY.replace("Characters", "Pawns"), f.BODY + "_Extra"):
            self.assertFalse(mc.body(path))
