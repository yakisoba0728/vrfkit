import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import pyarrow.parquet as pq

from tests.support.blinds import array, blind_export, command, sample, sequence, values
from tests.support.evidence import BUILD, export, field, ref
from tests.support.isolated import invoke, read_stream, receipt, typed
from vrfkit_tools.extract import blinds
from vrfkit_tools.parquet import Export, blind_geometry
from vrfkit_tools.parquet.blind_assets import DECOY, GUIDE
from vrfkit_tools.parquet.parameters import MarkedCalls, call_streams
from vrfkit_tools.parquet.reader import FieldScan
from vrfkit_tools.wire import WireError


class BlindTests(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve() / "export"

    def test_shared_effect_and_cue_packets_keep_independent_boundaries(self):
        rows = [field("Cue." + key, packet) for packet, key in (
            (1, "Head"), (1, "Marker"), (2, "Other"), (3, "Head"), (3, "Marker"), (3, "Tail"))]
        source = Export.open(export(self.root, fields=rows))
        first = MarkedCalls({1: 1, 4: 3}, {"Cue.Head"}, "boundary")
        second = MarkedCalls({2: 2, 3: 3}, {"Cue.Head"}, "boundary")
        for budget, reads in ((FieldScan.BUFFER_BYTES, 1), (0, 2)):
            with self.subTest(budget=budget), patch.object(FieldScan, "BUFFER_BYTES", budget), \
                    patch.object(pq, "ParquetFile", wraps=pq.ParquetFile) as opened:
                streams = call_streams(source, first, second)
                result = [[[i for i, _ in run] for run in runs] for runs in streams]
                self.assertEqual(result, [[[0, 1], [3, 4, 5]], [[2], [3, 4, 5]]])
                tables = [call.args[0].name for call in opened.call_args_list]
                self.assertEqual(tables.count("fields.parquet"), reads)
        empty, cues = call_streams(source, None, second)
        self.assertEqual(list(empty), [])
        self.assertEqual([len(run) for run in cues], [1, 3])
        lost, = call_streams(source, MarkedCalls({4: 2}, {"Cue.Head"}, "boundary"))
        with self.assertRaisesRegex(WireError, "boundary"):
            list(lost)

    def test_directory_with_checkpoint_and_projection(self):
        output = invoke("blinds", blind_export(self.root), "--with-checkpoints")
        report = receipt(output)
        counts = report["counts"]
        self.assertEqual(0, counts["rejected"])
        self.assertEqual(21, len(report["output_sha256"]))
        for key in ("matched_statistics", "compared_views", "shifted_views", "matching_snapshots", "cleared_causers",
                    "played", "stopped", "sourced"):
            self.assertEqual(1, counts[key], key)
        row, = read_stream(output, "entries")
        self.assertEqual(8, row["participants"]["target"]["body"]["character_net_guid"])
        self.assertEqual(4, row["source"]["inventory"]["slot"])
        self.assertEqual("phase", row["statistic"]["basis"])
        self.assertIsNone(row["statistic"]["earlier_control"])
        self.assertIsNone(row["statistic"]["later_control"])
        self.assertAlmostEqual(.75, row["values"]["InitialDuration"])
        self.assertAlmostEqual(2.25, row["motion"]["aligned"]["view"]["duration_s"])
        self.assertEqual([500., 0., 76.], row["effects"]["location"])
        self.assertEqual(0, row["effects"]["stop_difference"])
        self.assertEqual(1160, row["end"]["time_ms"])

    def test_typed_evidence_in_default_phase_adapter(self):
        root = blind_export(self.root)
        typed("extract_effect_phases", source=root, probe="""
proof = bridge.build(root).blinds
assert proof.windows == 2 and not proof.refused
[(index, interval)] = proof.for_recipient(8)
assert list(proof.departures()) == [(index, interval.end)]
assert interval.play.difference_ticks == interval.stop.difference_ticks == 0
assert interval.causer_at_row(interval.first.row) == 22
assert interval.causer_at_row(interval.end.row) is None
assert hash(interval) == hash(proof.intervals[0])
""")

    def test_actor_clears_without_losing_slot_identity(self):
        patch = {11: (0, ref(0))}
        rows = [*array(410, values(), values(6, 8)), *array(450, values(6, 8)), *array(460, patch), *array(520)]
        proof = blinds.evidence(blind_export(self.root, rows=rows))
        first, second = proof.intervals
        self.assertEqual(450, first.end.time_ms)
        self.assertEqual(1, second.moves)
        self.assertEqual(520, second.end.time_ms)
        self.assertEqual(22, second.causer_at_row(second.causer_clear.row - 1))
        self.assertEqual(0, second.causer_at_row(second.causer_clear.row))
        self.assertEqual(22, second.causer)
        self.assertIsNone(second.causer_at_row(second.first.row - 1))

    def test_mismatched_child_invalidates_history(self):
        broken = array(450, {11: (0, ref(0))})
        broken[0]["value_i64"] = 22
        rows = [*array(410, values()), *broken, *array(520)]
        proof = blinds.evidence(blind_export(self.root, rows=rows))
        event, = proof.intervals
        self.assertEqual(((event.invalidated_at, "blind_child_value"),), proof.refused)
        self.assertIsNone(event.end)
        self.assertIsNone(event.causer_at_row(event.invalidated_at))
        self.assertEqual([], list(proof.departures()))

    def test_broken_rival_typed_id_vetoes_play_and_stop(self):
        rival = command(effect=19)
        next(row for row in rival if row["field_name"].endswith(".EffectID"))["value_i64"] = 7
        root = blind_export(self.root, rows=[*rival, *sequence()])
        report = blinds.build(Export.open(root))
        self.assertEqual(1, report.counts["rejected"])
        row, = report.streams["entries"]
        self.assertEqual(2, len(row["effects"]["play_candidates"]))
        self.assertIsNone(row["effects"]["play_row"])
        self.assertIsNone(row["effects"]["stop_row"])
        self.assertEqual(1160, row["end"]["time_ms"])

    def test_motion_requires_unique_recipient_ticks(self):
        rows = [sample(t) for t in (127, 128, 128, 143, 144)]
        motion = blinds.build(Export.open(blind_export(self.root, movement=rows))).streams["entries"][0]["motion"]
        self.assertEqual("ambiguous", motion["aligned"]["status"])
        self.assertIsNone(motion["aligned"]["view"])
        self.assertEqual("compared", motion["shifted"]["status"])

    def test_configuration_specific_independent_inputs(self):
        self.assertIsNone(blind_geometry.profile(GUIDE.config[0], BUILD))
        self.assertIsNone(blind_geometry.profile(DECOY.config[0], BUILD))
        hawk = blind_geometry.profile(GUIDE.config[0], BUILD, age_ms=300)
        self.assertEqual(1.5, hawk.cap)
        decoy = blind_geometry.profile(DECOY.config[0], BUILD, heading=0.)
        result = blind_geometry.view(decoy, (500., 0., -24.), 76, sample(1), sample(2))
        self.assertEqual(0, result["duration_s"])
        self.assertEqual(2., result["without_cone_s"])

    def test_empty_directory(self):
        output = invoke("blinds", export(self.root))
        self.assertEqual([], read_stream(output, "entries"))
        self.assertEqual(0, receipt(output)["counts"]["rejected"])
