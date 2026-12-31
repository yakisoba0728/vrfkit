"""Cellular grid, debuff and footstep references remain independent evidence."""
from hashlib import sha256
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import pyarrow.parquet as pq

from tests.support.cellular import (BOX, GROUPS, LAYOUT, MAX_FLOAT, PARAMS, cellular_export,
                                    grid, node, pulse, samples, shot)
from tests.support.effects import gas_row
from tests.support.evidence import export, write
from tests.support.isolated import invoke, read_stream, receipt
from vrfkit_tools.extract import cellular_patches
from vrfkit_tools.parquet import Export
from vrfkit_tools.parquet.reader import FieldScan
from vrfkit_tools.wire import InputError


class CellularTests(unittest.TestCase):
    def setUp(self):
        d = TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.root = Path(d.name).resolve() / "source"

    def read(self, **options):
        return cellular_patches.build(Export.open(cellular_export(self.root, **options)))

    def test_isolated_grid_footstep_and_nested_effect(self):
        root = cellular_export(self.root)
        (root / "events.parquet").unlink()
        folder = invoke("cellular_patches", root)
        report = receipt(folder)
        effects = receipt(folder / "effects")
        self.assertIn("A pulse may correspond to multiple footsteps.", report["scope"])
        self.assertIn("Only an explicit deletion closes an observed item.", effects["scope"])
        self.assertIn("No cast counts, player credit or inferred expiry.", effects["scope"])
        self.assertEqual(len(report["input_sha256_before"]), 10)
        self.assertNotIn("movement.parquet", effects["input_sha256_before"])
        self.assertEqual(report["effect_receipt_sha256"], sha256((folder / "effects" / "receipt.json").read_bytes()).hexdigest())
        self.assertEqual(report["node_states"], {"3": 4})
        self.assertEqual(report["counts"]["with_prior_debuff"], 1)
        self.assertEqual(report["counts"]["with_true_pulse"], 1)
        self.assertEqual(effects["counts"]["open_at_stream_end"], 1)
        cause, = read_stream(folder, "causers")
        self.assertEqual(cause["item"]["context"]["causer_net_guid"], 8)
        self.assertEqual(cause["grid_row_ordinal"], 0)
        call, = read_stream(folder, "grids")
        self.assertEqual(call["event"]["nodes"][3]["step_from"], [2, 1])
        self.assertEqual(call["event"]["nodes"][3]["world_xy"], [200., 200.])
        foot, = read_stream(folder, "footsteps")
        self.assertEqual(foot["prior_debuffs"][0]["physical_row_ordinal"], 10)
        self.assertTrue(foot["movement"]["landing_transition"])
        self.assertEqual(foot["movement"]["next"]["clock_difference"], 0)
        self.assertEqual(foot["movement"]["previous"]["speed_xy"], 5.)
        self.assertTrue(foot["movement"]["previous"]["square"]["has_state_3"])

    def test_shared_shots_and_nested_effects_match_the_bounded_fallback(self):
        source = Export.open(cellular_export(self.root))
        reports = []
        for budget, reads in [(FieldScan.BUFFER_BYTES, 1), (0, 3)]:
            with self.subTest(budget=budget), patch.object(FieldScan, "BUFFER_BYTES", budget), \
                    patch.object(pq, "ParquetFile", wraps=pq.ParquetFile) as opened:
                reports.append(cellular_patches.build(source))
                tables = [call.args[0].name for call in opened.call_args_list]
                self.assertEqual(tables.count("fields.parquet"), reads)
                self.assertEqual(tables.count("net_guids.parquet"), 1)
        self.assertEqual(*reports)

    def test_missing_raw_bits_is_an_input_error_even_with_shared_effects(self):
        source = Export.open(cellular_export(self.root))
        path = source.table("fields")
        pq.write_table(pq.read_table(path).drop(["raw_bits"]), path)
        with self.assertRaisesRegex(InputError, "raw_bits"):
            cellular_patches.build(source)

    def test_changed_grid_refuses_to_reuse_the_previous_frame(self):
        report = self.read(fields=[*grid(), *grid()[:-1], pulse(empty=True), *shot()])
        self.assertEqual(report.counts["rejected_rows"], 9)
        foot, = report.streams["footsteps"]
        self.assertIsNone(foot["grid_row_ordinal"])
        self.assertIsNone(foot["movement"]["previous"]["square"])
        self.assertEqual(report.counts["empty_with_steps"], 1)
        self.assertIsNone(report.streams["pulses"][0]["event"]["flag"])

    def test_same_packet_calls_across_row_groups(self):
        root = cellular_export(self.root)
        write(root, "fields", [*grid(), *grid(), pulse(), *shot(), *shot(), pulse(packet_id=32)], chunk=1)
        result = cellular_patches.build(Export.open(root))
        self.assertFalse(result.problems)
        self.assertEqual(result.counts["grids"], 2)
        self.assertEqual(result.streams["pulses"][0]["footstep_row_ordinals"], [21, 29])
        first, second = result.streams["footsteps"]
        self.assertEqual(first["grid_row_ordinal"], 10)
        self.assertEqual(second["same_time_pulses"][-1]["later_packet"], True)

    def test_full_packed_indices_and_states(self):
        result = self.read(fields=grid(cols=13, rows=13))
        self.assertEqual(result.counts["nodes"], 169)
        self.assertEqual(result.streams["grids"][0]["event"]["nodes"][-1]["xy"], (12, 12))
        nodes = [node(), node(1., 2), node(MAX_FLOAT, 4), node(0., 0, 0., 0., (32768,) * 3)]
        self.assertEqual(self.read(fields=grid(nodes=nodes, distance=0.)).metadata["node_states"],
                         {"0": 1, "2": 1, "3": 1, "4": 1})

    def test_optional_grid_values_must_match_each_wire_member(self):
        fields = grid()
        expected = self.read(fields=fields)
        edits = []
        for index in range(4):
            values = (3, 10, index % 2 + index // 2, [0, 0, 1], False, 3)
            members = [dict(handle=h, name=LAYOUT[h][0], value=v) for h, v in enumerate(values, 8)]
            edits.append(dict(index=index, members=members))
        text = json.dumps(dict(capacity=4, edits=edits))
        for row, value in zip(fields, (0, 0, 1, 1, 3., 10., 2., text, True, 2), strict=True):
            row[{bool: "value_bool", float: "value_f64", int: "value_i64", str: "value_str"}[type(value)]] = value
        self.assertEqual(self.read(fields=fields).streams, expected.streams)
        for i, column, wrong in ((0, "value_i64", 1), (5, "value_f64", 12.), (8, "value_bool", False),
                                 (7, "value_str", text.replace("false", "0")), (7, "value_i64", 1)):
            with self.subTest(index=i, column=column):
                changed = fields.copy()
                changed[i] = {**fields[i], column: wrong}
                self.assertEqual(self.read(fields=changed).problems, ("cellular_parameter",))

    def test_grid_bounds_declarations_and_payload_checks(self):
        bad = {**LAYOUT, 2: LAYOUT[0]}
        invalid = self.read(fields=grid(), groups={**GROUPS, PARAMS: bad})
        self.assertEqual(invalid.problems, ("cellular_declaration",))
        for reason, params in (("cellular_bounds", dict(cols=14, rows=13)),
                               ("cellular_extrema", dict(distance=40)),
                               ("cellular_node_value", dict(nodes=[node(edge=True), node(1), node(1), node(2)])),
                               ("cellular_node_state", dict(nodes=[node(), node(1, 5), node(1), node(2)])),
                               ("cellular_array_bits", dict(nodes=[node()])),
                               ("cellular_invalid_form", dict(valid=False))):
            with self.subTest(reason=reason):
                result = self.read(fields=grid(**params))
                self.assertEqual(result.problems, (reason,))
                self.assertIsNone(result.streams["grids"][0]["event"])

    def test_unavailable_frame_and_invalid_call_are_distinct(self):
        self.assertIsNone(self.read(yaw=45.).streams["grids"][0]["event"]["frame"])
        box = self.read(build="++Ares-Core+release-11.09", path=BOX,
                        fields=grid(path=BOX, nodes=[node(edge=True), node(1), node(1), node(2)]))
        self.assertEqual(box.counts["edge_points"], 1)
        self.assertIsNone(box.streams["grids"][0]["event"]["frame"])
        empty = self.read(build="++Ares-Core+release-13.01", fields=grid(valid=False))
        self.assertFalse(empty.problems)
        self.assertFalse(empty.streams["grids"][0]["event"]["patch_is_valid"])
        self.assertIsNone(empty.streams["grids"][0]["event"]["nodes"])

    def test_asset_and_context_cannot_be_inferred_from_movement(self):
        result = self.read(fields=[*grid(), *shot(guid=21)])
        self.assertEqual(result.streams["footsteps"], [])
        for options, reason in (({"tag": 9}, "cellular_footstep_context"),
                                ({"patch": 6}, "cellular_footstep_context"), ({"wait": 2}, "cellular_footstep_wait"),
                                ({"alliance": 1}, "cellular_footstep_values")):
            self.assertEqual(self.read(fields=[*grid(), *shot(**options)]).problems, (reason,))
        body = shot()
        body[0]["value_i64"] = 19
        result = self.read(fields=body)
        self.assertEqual(result.problems, ("reference_disagreement",))
        self.assertEqual(result.counts["rejected_rows"], 8)

    def test_off_clock_movement_and_other_causers(self):
        movement = samples()
        movement[1]["timestamp"] += 2
        result = self.read(movement=movement, definition="Other")
        self.assertEqual(result.counts["causers"], 1)
        self.assertEqual(result.counts["with_prior_debuff"], 0)
        self.assertEqual(result.counts["bracketed"], 0)

    def test_nested_rejections_stay_separate_from_grid_errors(self):
        root = cellular_export(self.root, fields=[*grid(), gas_row(1, handle=5), *shot()], saved=[pulse()])
        folder = invoke("cellular_patches", root, exit_code=1)
        result = receipt(folder)
        self.assertEqual(result["effect_rejection_reasons"], {"route_identity": 1})
        self.assertEqual(result["rejection_reasons"], {"unvalidated_checkpoint_route": 1})
        self.assertEqual(result["counts"]["rejected_rows"], 1)
        self.assertEqual(read_stream(folder, "footsteps")[0]["prior_debuffs"], [])

    def test_empty_result_has_four_streams(self):
        folder = invoke("cellular_patches", export(self.root))
        self.assertIsNone(receipt(folder)["effect_receipt_sha256"])
        for key in ("grids", "pulses", "footsteps", "causers"):
            self.assertEqual(read_stream(folder, key), [])
