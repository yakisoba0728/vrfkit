"""Predictions, velocity samples and cuts retain independent row identities."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from tests.support.evidence import Window, actor, delta, export, field, packed, ref
from tests.support.isolated import typed
from tests.support.match import CACHE, declarations
from tests.support.projectiles import PATH, STOP, motion, projectile_export
from vrfkit_tools.extract.projectile_contacts import HOOK, WARNING, build
from vrfkit_tools.parquet import projectile_forecast as hook
from vrfkit_tools.parquet.check_checksum_types import (
    chain_checksum, compatible_checksum, compatible_enum_checksum, implied_parent, repeated_array_element,
)
from vrfkit_tools.parquet.validate_ability_array_evidence import BLINDS, ROUTES, check_export, inspect_blind
from vrfkit_tools.parquet.validate_type_evidence import (
    check_specifications, decode_exact, exported_matches, exported_value, movement_layouts,
    rep_movement_location_scale, validate,
)
from vrfkit_tools.wire import InputError


class Projectiles(unittest.TestCase):
    def setUp(self):
        reserve = TemporaryDirectory()
        self.addCleanup(reserve.cleanup)
        self.root = Path(reserve.name).resolve() / "raw"

    def test_earlier_exports_and_contradictory_children(self):
        for kind in ("verified", "absent", "invalid"):
            with self.subTest(kind=kind):
                sample = projectile_export(self.root, expansion=kind)
                data = build(sample, with_placements=False)
                plan, = data.paths
                self.assertEqual(plan.children, kind)
                self.assertEqual(len(data.movement), 3)
                self.assertEqual(len(data.stops), 1)
                self.assertEqual(len(data.refused), int(kind == "invalid"))
                self.assertEqual(plan.points[1].velocity, (0., 4., 0.))
                self.assertEqual(check_export(sample, True)[0], kind != "verified")

    def test_track_cuts_survive_independent_failures(self):
        for change in ({"owner": 202}, {"end": 0.0}):
            data = build(projectile_export(self.root, **change))
            self.assertFalse(data.paths)
            self.assertEqual(data.refused[0].role, PATH)
            self.assertEqual(data.refused[0].projectile, 200)
        data = build(projectile_export(self.root, wrong=True, bad_stop=True))
        self.assertEqual([e.at.time_ms for e in data.movement], [110, 160])
        self.assertEqual([r.role for r in data.refused], ["ReplicatedMovement", STOP])
        self.assertFalse(data.stops)

    def test_isolated_projectile_api(self):
        typed("projectile_contacts", source=projectile_export(self.root), probe="""
report = bridge.build(root, with_placements=False)
life, = report.projectiles
assert life.includes(report.paths[0].at)
assert [item.at.row for item in report.movement] == [0, 8, 9]
assert report.stops[0].at.row == 10 and report.paths[0].at.row == 7
assert bridge.PATH == 'MulticastSetPath.NetworkedProjectilePath'
assert bridge.STOP == 'MulticastStopProjectile'
""")

    def test_evidence_comparison_reconciles_scopes(self):
        root = projectile_export(self.root, wrong=True)
        rule = dict(group=motion(140)["group_path"], field="ReplicatedMovement",
                    type="RepMovementByte", checksum=2749104612)
        findings = validate(root, [rule], compare_typed=True)
        self.assertEqual(findings["failure_count"], 0)
        self.assertEqual(findings["typed_mismatch_count"], 1)
        self.assertEqual(findings["parquet_files"], 2)
        self.assertEqual(next(iter(findings["fields"].values()))["location_scales"], {"/1": 2})
        self.assertEqual(len(validate(root, [dict(rule, checksum=1)])["missing"]), 1)
        with self.assertRaisesRegex(InputError, "overlapping"):
            check_specifications([rule, {k: v for k, v in rule.items() if k != "checksum"}])


class HookForecastTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve() / "hook"
        # Use synthetic generated names and their two independent parent checksums.
        members, nested, direct = [], {0: ("Trajectory Segment Data", 2444458738)}, {}
        for i, (prefix, kind, _, _) in enumerate(hook._MEMBERS):
            label = prefix + f"{i:032X}"
            a = compatible_checksum(label, kind, parent=1119986117)
            b = compatible_checksum(label, kind, parent=443358081)
            members.append((prefix, kind, a, b))
            nested[i + 1], direct[i] = (label, a), (label, b)
        self.enterContext(patch.object(hook, "_MEMBERS", members))
        self.groups = {
            HOOK: {16: (hook.WARNINGS, 2680460988), 17: (hook.WARNINGS, 726413001)},
            HOOK + CACHE: {2: (hook.FORECAST, 1352128170)}, HOOK + ":" + hook.FORECAST: nested,
            WARNING + CACHE: {0: (hook.INITIALIZE, 4102054705)}, WARNING + ":" + hook.INITIALIZE: direct,
        }
        self.parts = [packed("3d", 1, 2, 3), packed("3d", 4, 5, 6), packed("3d", 0, 1, 0),
                      packed("f", 0), packed("f", 9), (b"\0", 1), (b"\1", 1), (b"\1", 1)]
        self.links = field(hook.WARNINGS, 100, 200, group=HOOK, handle=16, checksum=2680460988,
                           bits=delta((0, [(17, ref(300))])))
        self.init = [field(hook.INITIALIZE + "." + name, 100, 300, group=WARNING + CACHE,
                           bits=self.parts[i], checksum=crc) for i, (name, crc) in direct.items()]

    def call(self, *parts):
        payload = delta(*((i, list(enumerate(segment, 1))) for i, segment in enumerate(parts or (self.parts,))))
        return field(hook.SEGMENTS, 100, 200, group=HOOK + CACHE, handle=2, checksum=2444458738, bits=payload)

    def read(self, rows):
        actors = [actor(200, HOOK), actor(300, WARNING), actor(302, WARNING)]
        return build(export(self.root, manifest=declarations(self.groups), actors=actors, fields=rows),
                     with_placements=False)

    def test_confirmed_hook_preserves_all_members_and_flags(self):
        report = self.read([self.links, self.call(), *self.init])
        self.assertFalse(report.refused)
        forecast, = report.forecasts
        self.assertEqual(forecast.segments, (((1., 2., 3.), (4., 5., 6.), (0., 1., 0.), 0., 9., False, True, True),))
        self.assertEqual((forecast.references.row, forecast.at.row, forecast.warnings[0].row), (0, 1, 2))

    def test_unconfirmed_warnings_do_not_discard_segments(self):
        other = [dict(row, actor_net_guid=302, channel_index=151) for row in self.init]
        changed = self.init.copy()
        changed[3] = dict(changed[3], raw_bits=packed("f", -0.)[0])
        for rows in ([], other, changed, self.init * 2, self.init[:-1]):
            with self.subTest(rows=len(rows)):
                forecast, = self.read([self.links, self.call(), *rows]).forecasts
                self.assertEqual(forecast.warnings, (None,))
                self.assertEqual(forecast.segments[0][-3:], (False, True, True))
        for rows in ([self.call()], [self.call(), self.links], [self.links, self.links, self.call()],
                     [self.links, self.call(self.parts, self.parts)]):
            forecast, = self.read([*rows, *self.init]).forecasts
            self.assertIsNone(forecast.references)
            self.assertEqual(forecast.warnings, (None,) * len(forecast.segments))

    def test_invalid_segments_and_declarations_are_refused(self):
        for i, invalid in ((0, (bytes(24), 191)), (2, packed("3d", 0, float("inf"), 0)),
                           (3, packed("f", float("nan"))), (4, packed("d", 1.)), (5, (b"\x02", 2))):
            parts = self.parts.copy()
            parts[i] = invalid
            with self.subTest(i=i):
                result = self.read([self.links, self.call(parts)])
                self.assertFalse(result.forecasts)
                self.assertEqual(result.refused[0].role, hook.SEGMENTS)
        nested = self.groups[HOOK + ":" + hook.FORECAST]
        nested[1] = nested[1][0], nested[2][1]
        self.assertEqual(self.read([self.call()]).refused[0].reason, "segment_declaration")

    def test_each_segment_keeps_its_own_warning_position(self):
        raw, bits = delta((0, [(17, ref(302))]), (1, [(17, ref(300))]))
        links = dict(self.links, raw_bits=raw, bit_count=bits)
        call = self.call(self.parts, self.parts)
        forecast, = self.read([links, call, *self.init]).forecasts
        self.assertEqual(len(forecast.segments), 2)
        self.assertIsNone(forecast.warnings[0])
        self.assertEqual(forecast.warnings[1].actor, 300)


class Types(unittest.TestCase):
    def test_movement_widths_and_projection(self):
        row = motion(10)
        layouts = movement_layouts(row["raw_bits"], row["bit_count"])
        self.assertEqual(set(layouts), {"RepMovementShort", "RepMovementByte"})
        kind = "RepMovementByte"
        projected = exported_value(row, kind)
        self.assertEqual(rep_movement_location_scale(layouts[kind], projected), "/1")
        self.assertIsNone(rep_movement_location_scale(layouts[kind], projected, scales=(100,)))
        obj = json.loads(row["value_str"])
        obj["rep_physics"] = 0
        self.assertNotEqual(exported_value({"value_str": json.dumps(obj)}, kind), projected)
        self.assertEqual(movement_layouts(row["raw_bits"] + b"\0", row["bit_count"]), {})

    def test_zero_width_preservation_and_nested_text(self):
        self.assertEqual(decode_exact(None, 0, "EnumRemainingBits"), 0)
        self.assertEqual(decode_exact(b"\x01", 1, "Bool"), True)
        for raw, n, kind in ((b"\x07", 1, "Bool"), (None, 0, "EnumByte"),
                             (packed("f", float("nan"))[0], 32, "Float"), (b"\0\0", 16, "ObjectNetGuid")):
            with self.assertRaises(ValueError):
                decode_exact(raw, n, kind)
        inner = Window().put(0, 32).put(255, 8).put(0, 32).done()
        raw, width = Window().put(0, 32).put(3, 8).raw(*inner).put(0, 32).done()
        tree = decode_exact(raw, width, "FTextTree")
        self.assertEqual(tree["source"]["kind"], "empty")
        self.assertTrue(exported_matches("FTextTree", json.dumps(tree), tree))
        self.assertFalse(exported_matches("FTextTree", json.dumps(dict(tree, flags=False)), tree))

    def test_primitive_declarations_and_blind_profile(self):
        path = [("Proxies", "TArray"), ("Proxies", "AActor_Paprika_X_ForceModuleProxy_C*")]
        seed = compatible_checksum(*path[0])
        self.assertEqual(seed, 3196290948)
        child = chain_checksum(path)
        self.assertEqual(implied_parent(child, *path[1]), seed)
        fields = {14: ("Proxies", seed), 15: ("Proxies", child)}
        self.assertEqual(repeated_array_element(fields, 14, path[1][1]), fields[15])
        self.assertIsNone(repeated_array_element(fields, 14, "float"))
        with self.assertRaises(ValueError):
            compatible_enum_checksum("kind", "T", True)
        with self.assertRaises(ValueError):
            compatible_checksum("\u00ff", "float")
        packet = field(BLINDS[1], bits=delta((3, [(3, packed("I", 1))])), group=BLINDS[0], checksum=BLINDS[2])
        parsed, problem = inspect_blind(packet, ROUTES[BLINDS], build="++Ares-Core+release-13.11")
        self.assertEqual(parsed[0], 1)
        self.assertEqual(problem, "blind_profile_capacity")
