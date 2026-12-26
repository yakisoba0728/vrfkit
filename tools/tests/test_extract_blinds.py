"""End-to-end replay evidence, snapshot isolation and redaction."""
from __future__ import annotations

import hashlib
import json

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, expected_source_hashes, read_parquet, run_cli
from blind_report_fixtures import actors, checkpoint, fixture
from test_blind_motion import hold
import test_phase_samples as clocks
from test_resource_respawns import respawn
import extract_blinds as tool


class BlindReport(TempDirTestCase):
    def report(self, *, bad=None, saved=False, code=0):
        root = self.tmp()
        src = fixture(root, bad=bad)
        if saved:
            checkpoint(src)
        return self.run_report(src, root / "report", saved=saved, code=code)

    def run_report(self, src, out, *, saved, code):
        args = ["--export-dir", src, "--out-dir", out]
        if saved:
            args.append("--with-checkpoints")
        status, stdout, stderr = run_cli(tool.main, *args)
        self.assertEqual((status, stderr), (code, ""))
        receipt = json.loads((out / "receipt.json").read_bytes())
        self.assertEqual(receipt["schema_version"], 1)
        self.assertEqual(receipt["replay_build"], actors.BUILD)
        self.assertIs(receipt["with_checkpoints"], saved)
        self.assertEqual(receipt["movement_shift_ticks"], 16)
        counts, reasons = receipt["counts"], receipt["rejection_reasons"]
        self.assertEqual([counts, reasons], list(map(json.loads, stdout.splitlines())))
        self.assertEqual(counts["rejected"], sum(reasons.values()))
        self.assertEqual(bool(reasons), bool(code))
        self.assertEqual(receipt["input_sha256_before"], receipt["input_sha256_after"])
        inputs = {"manifest.json", "fields.parquet", "actors.parquet", "net_guids.parquet", "events.parquet",
                  "movement.parquet"}
        if saved:
            inputs.update("checkpoint_"+x+".parquet" for x in ("actors", "net_guids", "fields",
                                                                "export_groups", "export_fields"))
        self.assertEqual(set(receipt["input_sha256_before"]), inputs)
        self.assertEqual(receipt["source_sha256"], expected_source_hashes(tool.__file__))
        self.assertTrue({"blind_assets.py", "blind_bursts.py", "blind_history.py", "blind_manager.py",
                         "blind_cues.py", "blind_motion.py", "blind_geometry.py", "blind_casts.py",
                         "ability_views.py", "ability_stream.py", "blind_targets.py", "blind_effects.py",
                         "blind_sources.py", "blind_populations.py", "movement_timeline.py", "movement_wire.py", "team_history.py",
                         "resource_respawns.py", "extract_blinds.py"} <= set(tool.SOURCES))
        hashes = receipt["output_sha256"]
        files = {}
        for path in out.glob("*.ndjson"):
            data = path.read_bytes()
            self.assertNotIn(actors.ONE.encode(), data)
            self.assertNotIn(actors.ONE.encode().hex().encode(), data)
            self.assertNotIn(b"private".hex().encode(), data)
            self.assertEqual(hashlib.sha256(data).hexdigest(), hashes[path.name])
            rows = list(map(json.loads, data.splitlines()))
            self.assertEqual(len(rows), counts[path.stem])
            files[path.stem] = rows
        self.assertEqual(set(files), set(tool.OUTPUTS))
        self.assertEqual(len(files), len(hashes))
        return files, counts

    def test_effect_and_cue_windows_share_scans_and_preserve_every_output_on_fallback(self):
        source = fixture(self.tmp())
        path = source / "fields.parquet"
        table = read_parquet(path)
        extra = pa.Table.from_pylist([hold(), hold(actor_net_guid=20, channel_index=3)], schema=table.schema)
        pq.write_table(pa.concat_tables([table, extra]), path)
        receipt, _ = self.assert_fields_passes_and_fallback(
            tool.extract, source, 3, 6, limit="extract_blinds.PENDING_LIMIT")
        self.assertEqual(receipt["counts"]["holds"], 1)

    def test_sources_snapshots_clocks_and_controls(self):
        files, counts = self.report(saved=True)
        self.assertEqual([r["status"] for r in files["writes"]], ["decoded"] * 4)
        self.assertEqual(len(files["snapshot_writes"]), 1)
        self.assertEqual(len(files["tracks"]), 2)
        self.assertEqual(counts["entries"], 1)
        self.assertEqual(counts["played"], 1)
        self.assertEqual(counts["stopped"], 1)
        self.assertEqual(counts["compared_views"], 1)
        self.assertEqual(counts["matching_snapshots"], 1)
        self.assertEqual(counts["cleared_causers"], 1)
        entry, = files["entries"]
        self.assertEqual(entry["phase"]["phase"], 4)
        self.assertEqual(entry["config_path"], "BlindConfig_Guide_E_Flash_C")
        self.assertEqual(entry["source"]["inventory"]["item_net_guid"], 104)
        self.assertEqual(entry["participants"]["target"]["body"]["player_state_net_guid"], 30)
        self.assertEqual(entry["participants"]["caster"]["body"]["player_state_net_guid"], 90)
        self.assertEqual(entry["effects"]["start_difference"], 0)
        self.assertEqual(entry["effects"]["stop_difference"], 0)
        self.assertEqual(entry["motion"]["aligned"]["view"]["flight_ms"], 485)
        self.assertIsNotNone(entry["motion"]["shifted"]["view"])
        self.assertIsNone(entry["statistic"]["write_index"])
        snapshot, = files["snapshots"]
        self.assertEqual(snapshot["values"]["CausingActor"], 0)
        self.assertEqual(snapshot["main"], dict(entry_index=0, causer_cleared=True))
        self.assertEqual(snapshot["config_path"], entry["config_path"])
        burst, = files["bursts"]
        self.assertTrue(burst["hit_confirm"])
        self.assertFalse(burst["enemy_agrees"])
        self.assertEqual(burst["cue_row"], files["cues"][0]["first_row_ordinal"])
        self.assertEqual(burst["entries"][0]["entry_index"], 0)
        self.assertTrue(files["updates"][0]["redacted"])

    def test_corruption_keeps_rows_and_disables_comparisons(self):
        for bad, population in (("manager", "writes"), ("source", "source_references"), ("identity", "references"),
                                ("asset", "entries"), ("play", "effects"), ("cue", "cues"), ("cast", "updates")):
            with self.subTest(bad=bad):
                files, counts = self.report(bad=bad, code=1)
                self.assertTrue(any(r["status"] != "decoded" for r in files[population]))
                self.assertEqual(len(files["writes"]), 4)
                self.assertEqual(counts["compared_views"], 0)
                for entry in files["entries"]:
                    self.assertIsNone(entry["motion"])
                    self.assertEqual(entry["statistic"]["basis"], "rejected_input")
                self.assertIsNone(files["bursts"][0]["enemy_agrees"])
        root = self.tmp()
        src = fixture(root)
        for i, bad in enumerate(("bits", "asset")):
            checkpoint(src, bad=bad)
            files, counts = self.run_report(src, root / f"report-{i}", saved=True, code=1)
            self.assertEqual(counts["matching_snapshots"], 0)
            self.assertEqual(len(files["snapshot_writes"]), 1)
            self.assertEqual(counts["compared_views"], 1)

    def test_late_malformed_rows_keep_physical_ordinals_and_reasons(self):
        root = self.tmp()
        src = fixture(root)
        path = src / "fields.parquet"
        table = read_parquet(path)
        rows = table.to_pylist()
        late = [
            dict(rows[53], time_ms=2000, packet_id=160, raw_bits=b"\0", bit_count=1),
            dict(rows[22], time_ms=2000, packet_id=161, object_net_guid=28),
            dict(rows[4], time_ms=2000, packet_id=162, raw_bits=b"\0", bit_count=8),
            respawn(2000, 1, 163, actor_net_guid=160, object_net_guid=None, channel_index=9, handle=24),
        ]
        pq.write_table(pa.Table.from_pylist([*rows, *late], schema=table.schema), path, row_group_size=3)
        files, counts = self.run_report(src, root / "report", saved=False, code=1)
        receipt = json.loads((root / "report" / "receipt.json").read_bytes())
        self.assertEqual(receipt["rejection_reasons"],
                         {"actor_reference_identity": 1, "blind_opening": 1, "framing": 1,
                          "resource_life_actor": 1, "truncated": 1})
        self.assertEqual([counts[k] for k in ("writes", "source_references", "references", "respawns", "rejected")],
                         [5, 7, 7, 1, 5])
        self.assertEqual([r["physical_row_ordinal"] for r in files["source_references"]],
                         [10, 11, 17, 18, 22, 23, 79])
        self.assertEqual([r["first_row_ordinal"] for r in files["writes"]], [44, 54, 60, 61, 78])
        entry, = files["entries"]
        self.assertEqual((entry["first_parent_ordinal"], files["tracks"][0]["owner_row_ordinal"]), (53, 17))
        self.assertEqual([files["writes"][-1]["status"], files["source_references"][-1]["status"],
                          files["tracks"][-1]["status"], files["references"][-1]["status"],
                          files["respawns"][0]["status"]],
                         ["truncated", "actor_reference_identity", "blind_opening", "framing",
                          "resource_life_actor"])
        self.assertEqual([files["source_references"][-1]["physical_row_ordinal"],
                          files["references"][-1]["physical_row_ordinal"],
                          files["respawns"][0]["physical_row_ordinal"]], [79, 80, 81])

    def test_stream_clock_error_precedes_earlier_signals_clock_error(self):
        root = self.tmp()
        src = fixture(root)
        path = src / "fields.parquet"
        table = read_parquet(path)
        rows = table.to_pylist()
        signals = respawn(None, 1, 160, actor_net_guid=160, object_net_guid=None, channel_index=9, handle=24)
        for name, extra, error in (
            ("signals", [], "InputError"),
            ("stream", [clocks.row(ms=2100, seconds=2.0, packet_id=161),
                        clocks.row(ms=2000, seconds=2.0, packet_id=162)], "WireError"),
        ):
            pq.write_table(pa.Table.from_pylist([*rows, signals, *extra], schema=table.schema),
                           path, row_group_size=3)
            out = root / name
            status, stdout, stderr = run_cli(tool.main, "--export-dir", src, "--out-dir", out)
            self.assertEqual((status, stdout, stderr), (1, "", f"blind input or output failed ({error})\n"))
            self.assertFalse(out.exists())

    def test_missing_inputs_and_existing_results(self):
        root = self.tmp()
        src, out = fixture(root), root / "report"
        args = ("--export-dir", src, "--out-dir", out)
        self.assertEqual(run_cli(tool.main, *args, "--with-checkpoints")[0], 1)
        self.assertFalse(out.exists())
        self.assertEqual(run_cli(tool.main, *args)[0], 0)
        saved = (out / "receipt.json").read_bytes()
        self.assertEqual(run_cli(tool.main, *args)[0], 1)
        self.assertEqual((out / "receipt.json").read_bytes(), saved)
