"""Check split RPC trajectories with synthetic declarations and field windows."""
from __future__ import annotations

import json
import math
import struct
import unittest

from support import ExportTestCase, run_cli, write_rows
from wire_fixtures import FIELD_SCHEMA, field_row, malformed_windows, packed, rpc_key_aliases

import extract_wall_paths as tool
from movement_evidence import Actors
from wire_bits import WireError


TUNNEL = "/Game/Characters/Sprinter/S0/Ability_4/GameObject_Sprinter_4_Tunnel.GameObject_Sprinter_4_Tunnel_C"
MAGE = "/Game/Characters/Mage/S0/Ability_Q/GameObject_Mage_Q_WallManager.GameObject_Mage_Q_WallManager_C"
PHOENIX = ("/Game/Characters/Phoenix/S0/Ability_Q/Production/GameObject_Phoenix_Q_FlameWallManager_Production"
           ".GameObject_Phoenix_Q_FlameWallManager_Production_C")
SCREEN = ("/Game/Characters/Pandemic/S0/Ability_E/GameObject_Pandemic_E_SmokeScreenManager"
          ".GameObject_Pandemic_E_SmokeScreenManager_C")
PROJECTILE = ("/Game/Characters/Pandemic/S0/Ability_E/Projectile_Pandemic_E_SmokeScreen_NoCollision"
              ".Projectile_Pandemic_E_SmokeScreen_NoCollision_C")
SUFFIX = "_ClassNetCache"
PREFIX = "++Ares-Core+release-"
TAGS = {TUNNEL: "12.03", MAGE: "12.00", PHOENIX: "11.07", SCREEN: "11.09"}
RPC = {TUNNEL: ("MulticastAddTunnelPoint", 1127608755), MAGE: ("MulticastAddAnchor", 256808577),
       PHOENIX: ("MulticastAddSmokeScreenPoint", 4206074434), SCREEN: ("MulticastAddSmokeScreenPoint", 4206074434)}


def opened(path=TUNNEL, guid=20, **updates):
    return dict(dict(actor_net_guid=guid, time_ms=50, packet_id=5, channel_index=3,
                     event="open", class_path=path), **updates)


def layout(path):
    fn = RPC[path][0]
    checks = (3900929965, 1558103964, 4194281276) if path == TUNNEL else (177696787, 2794273677, 1639439377)
    slots = list(zip(("249", "Translation", "Scale3D"), checks))
    if path == SCREEN:
        slots.extend([("ProjectileLocation", 3168914961), ("ValveDistance", 2659545020),
                      ("CreatingProjectile", 1904779440)])
    return {path + SUFFIX: {1: RPC[path]}, path + ":" + fn: dict(enumerate(slots))}


def point(path=TUNNEL, xyz=(1., 2., 3.), rotation=(0., 0., 0.), scale=(1., 1., 1.), **kw):
    fn = RPC[path][0]
    rows = []
    values = (rotation, xyz, scale, (3., 2., 1.), 4., 40)
    for h, (name, crc) in layout(path)[path + ":" + fn].items():
        value = values[h]
        if h == 5:
            raw, typed = packed(value), {"value_i64": value}
        elif h == 4:
            raw, typed = struct.pack("<d", value), {"value_f64": value}
        else:
            raw, typed = struct.pack("<3d", *value), {"value_str": str(value) if h else None}
        row = field_row(time_ms=100, packet_id=10, channel_index=3, actor_net_guid=20,
                        group_path=path + SUFFIX, field_name=fn + "." + name, handle=1,
                        compatible_checksum=crc, bit_count=len(raw)*8, raw_bits=raw, **typed)
        rows.append(dict(row, **kw))
    return rows


def decode(rows, path=TUNNEL, *, actors=None, declared=None, tag=None):
    return tool.decode(list(enumerate(rows, 9)), PREFIX + (tag or TAGS[path]),
                       Actors([opened(path)] if actors is None else actors),
                       layout(path) if declared is None else declared)


class TransformTests(unittest.TestCase):
    def test_each_case_sensitive_route_and_parent_checksum(self):
        for path in TAGS:
            with self.subTest(path=path):
                rows = point(path, rotation=(-0., 0., .5))
                result = decode(rows, path)
                self.assertEqual(result["first_row_ordinal"], 9)
                self.assertEqual(result["last_row_ordinal"], 8+len(rows))
                self.assertEqual(result["rotation_xyz"], (-0., 0., .5))
                self.assertEqual(math.copysign(1., result["rotation_xyz"][0]), -1.)
                self.assertEqual(result["scale"], (1., 1., 1.))
                self.assertEqual(result["translation"], (1., 2., 3.))
                self.assertEqual(result["function"], RPC[path][0])
                self.assertTrue(result["ability_name"])
                with self.assertRaisesRegex(WireError, "wall_route"):
                    decode(rows, path, tag="19.00")
                changed = layout(path)
                changed[path + ":" + RPC[path][0]][0] = ("249", 177696787 if path == TUNNEL else 3900929965)
                with self.assertRaisesRegex(WireError, "wrong_parent_seed"):
                    decode(rows, path, declared=changed)

    def test_mixed_identities_layout_and_temporal_actor_evidence(self):
        rows = point()
        for key, damaged in rpc_key_aliases(rows):
            with self.subTest(key=key), self.assertRaises(WireError):
                decode(damaged)
        for edit in (dict(time_ms=101), dict(packet_id=9), dict(channel_index=9), dict(actor_net_guid=4),
                     dict(object_net_guid=0), dict(handle=2), dict(compatible_checksum=None),
                     dict(field_name="MulticastAddAnchor.Translation"), dict(checkpoint_index=0)):
            with self.subTest(edit=edit), self.assertRaises(WireError):
                decode([rows[0], dict(rows[1], **edit), rows[2]])
        for actors in ([], [opened(MAGE)], [opened(packet_id=11)], [opened(event="close")],
                       [opened(), opened(time_ms=80)], [opened(channel_index=4)]):
            with self.subTest(actors=actors), self.assertRaisesRegex(WireError, "wall_actor"):
                decode(rows, actors=actors)
        for group in layout(TUNNEL):
            with self.assertRaises(WireError):
                decode(rows, declared={group: layout(TUNNEL)[group]})
        with self.assertRaisesRegex(WireError, "wall_dispatch"):
            decode(point(object_net_guid=0))

    def test_physical_adjacency_includes_the_scale_row(self):
        rows = point()
        for damaged in (rows[:2], rows[1:], rows[::-1], [rows[0], rows[2], rows[1]], rows+rows[2:]):
            with self.assertRaises(WireError):
                decode(damaged)
        with self.assertRaisesRegex(WireError, "nonconsecutive"):
            tool.decode(list(zip((7, 9, 10), rows)), PREFIX + TAGS[TUNNEL], Actors([opened()]), layout(TUNNEL))

    def test_no_wrong_typed_projection_partial_window_or_nonfinite_coordinate(self):
        rows = point()
        for h, row in enumerate(rows):
            for bad in (*malformed_windows(row), dict(row, bit_count=191), dict(row, value_bool=False),
                        dict(row, value_i64=1), dict(row, value_f64=0.), dict(row, value_str="(0,0,-0)")):
                with self.subTest(h=h), self.assertRaises(WireError):
                    decode([*rows[:h], bad, *rows[h+1:]])
        for key, value, reason in (("xyz", (1., math.inf, 2.), "effect_vector_value"),
                                   ("rotation", (0., 0., math.nan), "effect_vector_value"),
                                   ("rotation", (0., 0., 1.01), "norm_exceeded"),
                                   ("rotation", (.5, 0., 0.), "non_yaw"),
                                   ("scale", (0., 1., 1.), "non_unit_scale")):
            with self.subTest(key=key), self.assertRaisesRegex(WireError, reason):
                decode(point(**{key: value}))

    def test_valve_projectile_needs_its_own_lifetime_and_valid_payload(self):
        rows = point(SCREEN)
        actors = [opened(SCREEN), opened(PROJECTILE, 40, channel_index=7)]
        result = decode(rows, SCREEN, actors=actors)["projectile"]
        self.assertEqual(result, dict(net_guid=40, class_confirmed=True, location=(3., 2., 1.), valve_distance=4.))
        self.assertFalse(decode(rows, SCREEN)["projectile"]["class_confirmed"])
        for damaged in (rows[:3], rows[:5], [*rows[:5], dict(rows[5], value_i64=22)],
                        [*rows[:4], dict(rows[4], value_f64=3.), rows[5]],
                        [*rows[:5], dict(rows[5], compatible_checksum=1)]):
            with self.assertRaises(WireError):
                decode(damaged, SCREEN)


class WallPathReports(ExportTestCase):
    def setUp(self):
        super().setUp()
        groups = [{"path": name, "fields": [{"handle": h, "name": field, "compatible_checksum": crc}
                                            for h, (field, crc) in slots.items()]}
                  for name, slots in layout(TUNNEL).items()]
        manifest = {"replay_build": PREFIX + TAGS[TUNNEL], "net_field_export_groups": groups}
        (self.export / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        write_rows(self.export / "actors.parquet", [opened(), opened(guid=22, channel_index=4)])

    def write(self, rows):
        write_rows(self.export / "fields.parquet", rows, FIELD_SCHEMA,
                   dictionary=("group_path", "field_name"), row_group_size=2)

    def test_points_in_one_packet_are_separate_even_for_zero_rotations_and_reversals(self):
        self.write(point() + point(xyz=(2., 2., 3.)) + point() + point() + point(xyz=(1., 2., 4.)))
        out = self.root / "result"
        doc = self.assert_json_counts(tool, out, "wrote")
        self.assertNotIn("direction_xy", doc["points"][0])
        code, _, stderr = run_cli(tool.main, "--export", self.export, "--out", out, "--with-directions")
        self.assertEqual((code, stderr), (0, ""))
        report = json.loads(out.read_bytes())
        self.assertEqual(report["counts"], dict(candidates=5, transform_triple=5, rejected=0, actors=1,
                                                projectile_links=0, segments=2, repeated_location=1,
                                                vertical=1, unaligned_previous=0, unaligned_current=0))
        first, forward, back, same, up = report["points"]
        self.assertEqual(first["direction_xy"], [1., 0.])
        self.assertEqual(forward["alignment"], dict(previous=1., current=1.))
        self.assertEqual(back["alignment"], forward["alignment"])
        for item in (first, same, up):
            self.assertIsNone(item["alignment"])
        self.assertEqual([r["previous_row_ordinal"] for r in report["points"]], [None, 0, 3, 6, 9])

    def test_cross_actor_steps_and_isolated_endpoints_cannot_appear_as_segments(self):
        other = point(actor_net_guid=22, channel_index=4, xyz=(7., 3., 0.))
        self.write(point() + other + point(xyz=(1., 4., 3.), rotation=(0., 0., 2**-.5))
                   + point(xyz=(1., 3., 3.)))
        result = tool.build(self.export, with_directions=True)
        self.assertEqual([p["previous_row_ordinal"] for p in result["points"]], [None, None, 0, 6])
        self.assertEqual(result["counts"]["unaligned_previous"], 1)
        self.assertEqual(result["counts"]["unaligned_current"], 1)
        self.assertAlmostEqual(result["points"][2]["alignment"]["current"], 1.)

    def test_gaps_malformed_fields_and_clock_regressions_break_links(self):
        rows = point()
        gap = field_row(field_name="Other", group_path="Somewhere")
        self.write(rows + [rows[0], gap, *rows[1:]] + rows + point(time_ms=99)
                   + point(packet_id=9) + rows + point(scale=(1., 1., 2.)) + rows)
        doc = tool.build(self.export, with_directions=True)
        self.assertEqual([p["first_row_ordinal"] for p in doc["points"]], [0, 7, 16, 22])
        self.assertTrue(all(p["previous_row_ordinal"] is None for p in doc["points"]))
        self.assertEqual([p["reason"] for p in doc["rejected"]],
                         ["nonconsecutive", "nonconsecutive", "wall_order", "wall_order", "non_unit_scale"])

    def test_broken_name_or_group_is_reported_without_losing_physical_ordinals(self):
        self.write(point(group_path="Unknown") + point(field_name="Unknown") + point())
        result = tool.build(self.export)
        self.assertEqual(result["points"][0]["first_row_ordinal"], 6)
        self.assertEqual([r["reason"] for r in result["rejected"]], ["wall_route", "nonconsecutive"])

    def test_unsafe_output_and_invalid_structural_keys_do_not_replace_prior_results(self):
        self.write(point())
        self.assert_output_aliases_refused(tool, "manifest.json", "actors.parquet", "fields.parquet")
        self.write(point(packet_id=None))
        error = self.assert_export_refused(tool.main, self.export, self.root / "result", prior=b"saved")
        self.assertIn("packet_id", error)
