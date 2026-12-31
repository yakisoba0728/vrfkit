"""Exercise the public consumer's exact file inventory, arguments and receipt readers."""

import ast
import hashlib
import json
import unittest
from functools import partial
from pathlib import Path
from tempfile import TemporaryDirectory

from vrfview_bridge import review_adapter, review_receipts as receipts, views

from tests.bridge.support import TOOLS, carrier_export, isolated, smoke_export
from tests.support import (
    abilities, armor, blinds, cellular, combat, custody, effects, firing, ground, lineage, lives,
    match, observations, orbs, projectiles, spike, tactics, targeting, walls,
)
from tests.support.evidence import BUILD
from tests.support.isolated import receipt

# Independent inventory. Counts refer to the rows the consumer actually reads.
CORE = {
    "rounds": (tactics.tactical_export, 1),
    "spike_carrier": (carrier_export, 1),
    "active_effects": (smoke_export, 1),
    "damage_events": (combat.combat_export, 1),
    "map_targeting": (targeting.targeting_export, 7),
    "spike_interactions": (spike.spike_export, 2),
    "engagements": (tactics.tactical_export, 1),
    "ability_resources": (abilities.ability_export, 1),
    "lives": (lives.lives_export, 2),
    "firing": (firing.firing_export, 1),
    "blinds": (blinds.blind_export, 1),
    "armor": (armor.armor_export, 5),
    "patch_geometry": (partial(ground.ground_export, geometry=True), 1),
    "ground_volumes": (ground.ground_export, 1),
    "cellular_patches": (cellular.cellular_export, 1),
}
REVIEW = ("wall_paths", "match_observations", "ultimate_balance")
TYPED = {
    "extract_item_custody": {"with_inputs", "with_combat"},
    "ultimate_evidence": {"with_combat"},
    "ability_lineage": set(),
    "extract_effect_phases": {"with_blinds", "with_effects", "with_programs"},
    "combat_evidence": {"with_effects"},
    "projectile_contacts": {"with_placements"},
}


def source_map(path):
    return {path.name: hashlib.sha256(path.read_bytes()).hexdigest()}


class InventoryTests(unittest.TestCase):
    def test_exact_independent_sources(self):
        self.assertEqual(views.REPORTS.keys(), CORE.keys())
        producer_files = {stem.removeprefix("extract_"): stem + ".py" for stem in TYPED}
        self.assertEqual(receipts.APIS, {**producer_files, "last_seen": "last_seen.py"})
        expected = {f"extract_{name}.py" for name in (*CORE, *REVIEW)} | set(producer_files.values())
        actual = {p.name for p in TOOLS.iterdir()}
        self.assertEqual(len(expected), 24)
        self.assertEqual(actual, expected)
        self.assertTrue(actual.isdisjoint({"__init__.py", "last_seen.py"}))
        siblings = {Path(name).stem for name in expected} | {"tools"}
        for name in sorted(expected):
            with self.subTest(name=name):
                script = TOOLS / name
                self.assertEqual(receipts.sources(script), source_map(script))
                for node in ast.walk(ast.parse(script.read_bytes())):
                    if isinstance(node, ast.Import):
                        imports = [alias.name for alias in node.names]
                    elif isinstance(node, ast.ImportFrom):
                        self.assertEqual(node.level, 0)
                        imports = [node.module]
                    else:
                        continue
                    for module in imports:
                        self.assertNotIn(module.split(".")[0], siblings)

    def test_build_options_are_explicit_keyword_only_parameters(self):
        # The consumer tolerates older phase producers without with_programs.
        # The bridge contract requires the newer switch even if that fallback succeeds.
        for name, options in TYPED.items():
            with self.subTest(producer=name):
                source = ast.parse((TOOLS / (name + ".py")).read_bytes())
                build, = [n for n in source.body if isinstance(n, ast.FunctionDef) and n.name == "build"]
                self.assertEqual([a.arg for a in build.args.args], ["root"])
                self.assertEqual({a.arg for a in build.args.kwonlyargs}, options)
                self.assertIsNone(build.args.kwarg)


class AdapterTests(unittest.TestCase):
    def setUp(self):
        self.work = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.cwd = self.work / "unrelated cwd"
        self.cwd.mkdir()

    def run_cli(self, name, root, *extra, directory=False, expected=0):
        script = TOOLS / f"extract_{name}.py"
        dest = self.work / name
        flags = ("--export-dir", "--out-dir") if directory else ("--export", "--out")
        isolated(self.cwd, script, flags[0], root, flags[1], dest, *extra, expected=expected)
        if expected:
            self.assertFalse(dest.exists())
        elif directory:
            # Verify every reported stream digest, including empty streams.
            doc = receipt(dest)
            self.assertEqual(doc["source_sha256"], source_map(script))
            for file, digest in doc["input_sha256_before"].items():
                self.assertEqual(digest, hashlib.sha256((root / file).read_bytes()).hexdigest())
        return dest

    def test_core_views_are_consumable(self):
        tracks = self.work / "tracks.parquet"
        flags = {"active_effects": ("--tracks", tracks), "map_targeting": ("--recover-unresolved",)}
        for name, (make_export, count) in CORE.items():
            with self.subTest(view=name):
                root = make_export(self.work / (name + "-export"))
                report = views.REPORTS[name]
                dest = self.run_cli(name, root, *flags.get(name, ()), directory=bool(report.member))
                status = {}
                data = views._read(name, dest, tracks, status)
                self.assertEqual(status["status"], "ok")
                self.assertEqual(status["rows"], count)
                self.assertEqual(len(data[name]), count)
                if name == "active_effects":
                    self.assertEqual(data[name][0]["effect_type"], "smoke")
                    self.assertEqual([r["x"] for r in data["actor_tracks"]], [4.0])
                elif name == "map_targeting":
                    self.assertEqual(json.loads(dest.read_bytes())["recovery"]["clicks"], 2)
                elif name == "patch_geometry":
                    self.assertEqual(data[name][0]["radius"], 200)
                    self.assertEqual(receipt(dest / "ground")["counts"]["changed_items"], 1)
                elif name == "spike_interactions":
                    self.assertEqual([r["outcome"] for r in data[name]], ["planted", "completed"])
                    self.assertEqual(json.loads(dest.read_bytes())["plant_attempts"][0]["clock"]["terminal"], "defused")

    def test_checkpoint_options_refuse_main_only_inputs(self):
        root = carrier_export(self.work / "main")
        for path in root.glob("checkpoint_*.parquet"):
            path.unlink()
        self.run_cli("map_targeting", root, "--recover-unresolved", expected=1)
        for name in ("armor", "patch_geometry", "ground_volumes", "cellular_patches"):
            with self.subTest(view=name):
                self.run_cli(name, root, directory=True, expected=1)
        normal = self.run_cli("map_targeting", root)
        self.assertNotIn("recovery", json.loads(normal.read_bytes()))

    def test_review_wall_points(self):
        path = self.run_cli("wall_paths", walls.walls_export(self.work / "source"))
        data, count = receipts._walls(path)
        self.assertEqual(count, 8)
        self.assertEqual(data["counts"]["segments"], 4)
        self.assertEqual(data["rejected"], [])

    def test_match_witnesses_and_provenance(self):
        root = observations.request_export(self.work / "source")
        before = receipts.inputs(root)
        trusted = receipts.sources(TOOLS / "extract_match_observations.py")
        dest = self.run_cli("match_observations", root)
        self.assertEqual(set(before), set(receipts.INPUTS))
        self.assertEqual(receipts.inputs(root), before)
        data, count = receipts._match(dest, before, trusted)
        self.assertEqual(count, 3)
        make, cancel, fulfill = data["gun_requests"]["calls"]
        self.assertEqual(fulfill["make_row_ordinal"], make["first_row_ordinal"])
        self.assertEqual(fulfill["cancel_row_ordinal"], cancel["first_row_ordinal"])
        for inputs, sources in ((before, {}), ({}, trusted)):
            with self.assertRaises(ValueError):
                receipts._match(dest, inputs, sources)
        dest.write_bytes(b'{"schema_version":1,' + dest.read_bytes()[1:])
        with self.assertRaises(ValueError):
            receipts._match(dest, before, trusted)

    def test_balance_witnesses_and_stream_drift(self):
        root = match.balance_export(self.work / "source")
        before = receipts.inputs(root)
        trusted = receipts.sources(TOOLS / "extract_ultimate_balance.py")
        dest = self.run_cli("ultimate_balance", root, directory=True)
        self.assertEqual(receipts.inputs(root), before)
        data, count = receipts._balance(dest, BUILD, before, trusted)
        self.assertEqual(count, 5)
        self.assertEqual([row["event_row_ordinal"] for row in data["uses"]], [2, 3])
        self.assertEqual((dest / "snapshots.ndjson").read_bytes(), b"")
        stream = dest / "writes.ndjson"
        stream.write_bytes(stream.read_bytes() + b"{}\n")
        with self.assertRaises(ValueError):
            receipts._balance(dest, BUILD, before, trusted)

    def typed(self, name, root):
        dest = self.work / (name + ".json")
        isolated(self.cwd, review_adapter.__file__, name, TOOLS, root, dest)
        data, _ = receipts._typed(dest, name)
        return data

    def test_custody_and_reciprocal_orb_hold(self):
        custody_data = self.typed("item_custody", custody.custody_export(self.work / "custody", delay=10))
        release, = custody_data["releases"]
        pickup, = custody_data["receipts"]
        self.assertEqual((release["body"], pickup["body"], pickup["slotTime"]), (8, 14, 410))
        self.assertEqual(pickup["release"], release["row"])
        self.assertLess(pickup["call"], pickup["row"])
        claim, = self.typed("ultimate_evidence", orbs.orb_export(self.work / "orbs"))["receipts"]
        self.assertEqual((claim["start"], claim["t"], claim["body"]), (400, 900, 200))
        self.assertLess(claim["opening"], claim["close"])

    def test_orb_without_authority_has_no_receipt(self):
        root = orbs.orb_export(self.work / "orbs", authority=False)
        data = self.typed("ultimate_evidence", root)
        self.assertEqual(data["receipts"], [])
        self.assertEqual(data["unmatched"], 2)

    def test_lineage_and_effect_clocks(self):
        rows = self.typed("ability_lineage", lineage.lineage_export(self.work / "lineage"))["receipts"]
        self.assertEqual([r["links"] for r in rows], [[7], [9, 7]])
        self.assertEqual([r["player"] for r in rows], [2, 2])
        phases = self.typed("effect_phases", effects.phase_export(self.work / "phases"))["receipts"]
        self.assertEqual([r["signal"] for r in phases], ["screen", "burrowed", "cloud"])
        self.assertEqual([r["end"]["t"] - r["start"]["t"] for r in phases], [60, 40, 150])
        self.assertGreater(phases[0]["start"]["pair"], phases[0]["start"]["row"])
        self.assertGreater(phases[2]["end"]["stop"], phases[2]["end"]["row"])

    def test_spatial_witnesses_keep_forecasts_separate_from_motion(self):
        alarm, = self.typed("combat_evidence", combat.combat_export(self.work / "combat"))["receipts"]
        self.assertEqual((alarm["t"], alarm["body"], alarm["player"]), (500, 14, 12))
        self.assertEqual(alarm["targets"], [{"body": 8, "player": 6, "at": [250, -120, 30]}])
        data = self.typed("projectile_contacts", projectiles.projectile_export(self.work / "plans"))
        plan, = data["receipts"]
        self.assertEqual([p[0] for p in plan["path"]], [0.0, 0.25])
        self.assertEqual([r["row"] for r in data["motion"] if r.get("boundary")], [plan["row"], 10])
        self.assertEqual([r["t"] for r in data["motion"] if "at" in r], [110, 140, 160])
