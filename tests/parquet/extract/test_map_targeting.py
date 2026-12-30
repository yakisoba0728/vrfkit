import json
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import pyarrow.parquet as pq

from tests.support.evidence import packed, ref
from tests.support.isolated import invoke
from tests.support.targeting import (COMPONENT, FUNCTIONS, GROUPS, MULTI, POINT, RECEIVER, SINGLE, commands, declarations,
                                     native, owner, points, recovered, target, targeting_export)
from vrfkit_tools.extract.map_targeting import build
from vrfkit_tools.parquet import Export, player_identity


class TargetTests(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve() / "export"

    def data(self, rows, *, recover=True, **options):
        root = targeting_export(self.root, rows=rows, **options)
        return build(Export.open(root), recover_unresolved=recover, include_ordinals=True)

    def test_both_routes_and_teleport(self):
        root = targeting_export(self.root)
        regular = json.loads(invoke("map_targeting", root, directory=False).read_bytes())
        self.assertEqual((1, 3), (regular["schema_version"], regular["summary"]["click_events"]))
        self.assertNotIn("recovery", regular)
        self.assertNotIn("source_row_ordinal", regular["clicks"][0])
        self.assertEqual(5, regular["counts"]["unresolved map targeting RPC payloads"])
        self.assertEqual(1, regular["counts"]["single click rows sharing a packet"])
        self.assertEqual("unnamed group", regular["cursor_samples"][1]["source"])
        output = invoke("map_targeting", root, "--recover-unresolved", directory=False,
                        destination=self.root.parent / "recovered")
        actual = json.loads(output.read_bytes())
        self.assertEqual((2, 5), (actual["schema_version"], actual["summary"]["click_events"]))
        recovery = actual["recovery"]
        self.assertEqual((6, 0, 2), (recovery["decoded"], recovery["rejected"], recovery["clicks"]))
        row = recovery["windows"][-1]
        self.assertEqual("checkpoints", row["call"]["slot_evidence"])
        self.assertEqual("recovered ClassNetCache", actual["clicks"][-1]["locations_source"])
        self.assertEqual(row["physical_row_ordinal"], actual["clicks"][-1]["source_row_ordinal"])
        self.assertEqual(8, actual["clicks"][-1]["owner_net_guid"])
        self.assertEqual([1., 2., 3.], row["call"]["parameters"][0]["value"])
        self.assertTrue(row["raw_bits_hex"])

    def test_recovery_requires_checkpoint_export(self):
        root = targeting_export(self.root)
        (root / "checkpoint_fields.parquet").unlink()
        failed = invoke("map_targeting", root, "--recover-unresolved", directory=False, exit_code=1)
        self.assertFalse(failed.exists())

    def test_recovery_refusals_retain_windows(self):
        data = self.data([recovered(4, packed("ddd", *POINT), extra=1), recovered(1, (bytes(1), 1)),
                          recovered(3, points(POINT, POINT, POINT)), dict(commands()[0], object_net_guid=16),
                          dict(commands()[1], compatible_checksum=0)])
        self.assertEqual([], data["clicks"])
        self.assertEqual(["call_length", "unmeasured_flag", "array_count", "component_identity", "route_identity"],
                         [row["status"] for row in data["recovery"]["windows"]])
        conflict = self.data(commands(), slots=6)
        self.assertEqual({"slot_count_conflict"}, {row["status"] for row in conflict["recovery"]["windows"]})

    def test_older_receiver_and_no_invented_declarations(self):
        groups = {**GROUPS, RECEIVER: {0: FUNCTIONS[0], 2: FUNCTIONS[3]}}
        rows = [recovered(2, points(POINT), count=6)]
        info = dict(declarations(groups), replay_build="++Ares-Core+release-12.04")
        doc = self.data(rows, slots=6, manifest=info)
        self.assertEqual(1, doc["recovery"]["clicks"])
        self.assertEqual(6, doc["recovery"]["windows"][0]["call"]["slots"])
        del groups[COMPONENT + ":" + MULTI]
        bad = dict(declarations(groups), replay_build=info["replay_build"])
        refusal = self.data(rows, slots=6, manifest=bad)["recovery"]["windows"][0]
        self.assertEqual("declaration_mismatch", refusal["status"])

    def test_body_scan_keeps_owner_and_raw_ordinals_on_fallback(self):
        source = Export.open(targeting_export(self.root))
        reports = []
        for budget, reads in [(1 << 20, 1), (0, 2)]:
            with self.subTest(budget=budget), patch.object(player_identity, "PENDING_LIMIT", budget), \
                    patch.object(pq, "ParquetFile", wraps=pq.ParquetFile) as opened:
                reports.append(build(source, recover_unresolved=True, include_ordinals=True))
                self.assertEqual(sum(call.args[0].name == "fields.parquet" for call in opened.call_args_list), reads)
        self.assertEqual(*reports)
        self.assertEqual(reports[0]["clicks"][0]["subject"], "slot-0")

    def test_same_packet_owner_clears_and_conflicts(self):
        row = target(SINGLE + ".ClickedLocation", 350)
        bad = dict(owner(350, 8), raw_bits=ref(6)[0])
        doc = self.data([row, owner(350, 0), row, bad, row, owner(350, 8), row], recover=False)
        self.assertEqual([8, None, None, 8], [item["owner_net_guid"] for item in doc["clicks"]])
        self.assertEqual(1, doc["counts"]["records whose owner is zero"])
        self.assertEqual(1, doc["counts"]["records whose owner is null"])

    def test_multiple_points_keep_children_and_separate_repeats(self):
        child, raw = native()[4:6]
        wrong = target(MULTI + ".WorldLocation", 350, None, bits=points((3., 2., 1.)))
        data = self.data([child, wrong, raw, child, child, raw], recover=False)
        events = data["clicks"]
        self.assertEqual(["child rows (window disagrees)", "window only", "child rows only", "child rows and window agree"],
                         [item["locations_source"] for item in events])
        self.assertEqual([{"x": 1., "y": 2., "z": 3.}], events[0]["locations"])
        self.assertEqual(3, data["counts"]["multi click calls sharing a packet"])

    def test_nonfinite_and_disagreement_with_wire(self):
        sample = target("CursorWorldLocation", 350, group=COMPONENT, value_str="(2,3,4)")
        click = target(SINGLE + ".ClickedLocation", 350, point=(float("inf"), 1., 0.))
        data = self.data([sample, click], recover=False)
        self.assertIsNone(data["cursor_samples"][0]["x"])
        self.assertEqual(1, data["counts"]["vector rows where typed and raw disagree"])
        self.assertEqual(1, data["counts"]["vector rows that are not finite"])
