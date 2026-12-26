"""Exercise movement reports through a byte stream, synthetic exports and staging."""
from __future__ import annotations

from contextlib import redirect_stderr, redirect_stdout
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import pyarrow as pa
import pyarrow.parquet as pq

import support  # Puts tools/ on sys.path.
from atomic_io import sha256_file
import extract_movement_inputs as app
import movement_cue_fixtures as fx
import movement_input_fixtures as f
import movement_pipe_fixtures as pipe
from wire_bits import WireError, read_parquet
from wire_fixtures import FIELD_SCHEMA, field_row


def move(time, packet, tick, x):
    return (time, packet, 200, tick, x, -2., 3., 45., 90., 5., -0., 0., 0, 1)


MOVES = [move(70, 8, 39, 1.), move(80, 10, 40, 6.), move(88, 12, 41, 6.)]


def stream(moves=MOVES, middle=2):
    parts = [pipe.HEADER]
    for m, initial, ctrl, mode, opt, flags in zip(moves, (7, 10, 12), (0, middle, 2), (1, 3, 3),
                                                 (0, 20, 40), (1, 5, 7), strict=True):
        source = (initial, 22, 34, 0, 1 << 39, 3, 49, 3, 0, 1, 1, 0, 0)
        parts.append(pipe.row(m, (ctrl, mode, opt, flags, 32768, 65535, 32768), source))
    return b"".join(parts) + pipe.footer(len(moves))


def report(root, name):
    return [json.loads(line) for line in (root / (name + ".ndjson")).read_text(encoding="utf-8").splitlines()]


class InputReportTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.export, self.out = self.root / "export", self.root / "out"
        self.reader, self.replay = self.root / "reader", self.root / "replay"
        self.reader.write_bytes(b"local reader")
        self.replay.write_bytes(b"synthetic")
        self.export.mkdir()
        pipe.table(self.export, MOVES)
        actors = [f.actor(34, f.OWNER, 22), f.actor()]
        pq.write_table(pa.Table.from_pylist(actors), self.export / "actors.parquet")
        guids = [dict(net_guid=g, path=path, outer_net_guid=o) for g, (path, o) in fx.REG.items()]
        pq.write_table(pa.Table.from_pylist(guids), self.export / "net_guids.parquet")
        self.decl = f.groups() | fx.DECL | {f.BODY: {58: ("bCrouchHeld", 1111509696),
                                                     30: ("ReplicatedMovementMode", 2666583754)}}
        self.fields = [field_row(f.write(), time_ms=75, packet_id=9), *fx.cue(),
                       field_row(f.write("ReplicatedMovementMode"), time_ms=75, packet_id=9), *fx.cue(True)]
        self.save()
        self.source = stream()

    def save(self):
        meta = pipe.manifest(3)
        meta["net_field_export_groups"] = [
            {"path": group, "fields": [dict(handle=h, name=k, compatible_checksum=v) for h, (k, v) in slots.items()]}
            for group, slots in self.decl.items()]
        (self.export / "manifest.json").write_text(json.dumps(meta), encoding="utf-8")
        pq.write_table(pa.Table.from_pylist(self.fields, schema=FIELD_SCHEMA),
                       self.export / "fields.parquet", row_group_size=2)

    def extract(self):
        with patch("movement_wire.subprocess.Popen", return_value=pipe.Reader(self.source)):
            return app.extract(self.replay, self.reader, self.export, self.out)

    def cli(self):
        stdout, stderr = io.StringIO(), io.StringIO()
        with (redirect_stdout(stdout), redirect_stderr(stderr),
              patch("movement_wire.subprocess.Popen", return_value=pipe.Reader(self.source))):
            status = app.main(["--export-dir", str(self.export), "--replay", str(self.replay),
                               "--reader", str(self.reader), "--out-dir", str(self.out)])
        return status, stdout.getvalue(), stderr.getvalue()

    def test_fields_projection_clocks_and_stationary_marker(self):
        r = self.extract()
        self.assertEqual(r, json.loads((self.out / "receipt.json").read_bytes()))
        self.assertEqual(r["schema_version"], 1)
        self.assertEqual(r["replay_build"], f.BUILD)
        self.assertEqual(r["counts"], dict(
            moves=3, rejected_moves=0, body_moves=3, partial_moves=1, optional_bytes=2, variant_flags=1,
            neutral_inputs=0, vertical_inputs=0, writes=2, cues=2, markers=1, selected_fields=len(self.fields),
            rejected_calls=0, rejected_fields=0, matched_ticks=2, slides=1, slide_steps_20=1, cues_at_markers=1,
            markers_with_cues=1, markers_with_previous=1, stationary_markers=1))
        self.assertFalse(r["rejection_reasons"])
        self.assertEqual(r["movement_counters"], pipe.COUNTS)
        self.assertEqual(r["content_blocks_lost"], 0)
        self.assertEqual(r["reader_input_sha256"], {"reader": sha256_file(self.reader),
                                                    "replay": sha256_file(self.replay)})
        self.assertEqual(r["input_sha256_before"], {k: sha256_file(self.export / k) for k in app.INPUTS})
        self.assertEqual(r["input_sha256_before"], r["input_sha256_after"])
        self.assertEqual(r["output_sha256"], {k: sha256_file(self.out / k) for k in app.OUTPUTS})
        self.assertEqual(r["source_sha256"], support.expected_source_hashes(app.__file__))
        self.assertEqual(r["comparisons"], {"bCrouchHeld": {"edge": 1}, "ReplicatedMovementMode": {"edge": 1},
                                            fx.SLIDE: {"matched": 1}, fx.PORTAL: {"matched": 1, "flag_set": 1}})
        rows = read_parquet(self.out / "movement_inputs.parquet").to_pylist()
        self.assertEqual([x["movement_row_ordinal"] for x in rows], [0, 1, 2])
        self.assertEqual([x["optional_byte"] for x in rows], [None, 20, 40])
        self.assertEqual([x["variant1_flag"] for x in rows], [False, False, True])
        self.assertEqual([x["movement_mode"] for x in rows], [1, 3, 3])
        self.assertEqual([x["event"]["value"] for x in report(self.out, "writes")], [True, 3])
        slide, portal = report(self.out, "cues")
        self.assertEqual(slide["event"]["alignment"]["motion"]["displacement_cm"], 5.)
        self.assertEqual(slide["event"]["alignment"]["motion"]["posture_step"], 20)
        marker, = report(self.out, "markers")
        self.assertEqual(marker["character_net_guid"], 200)
        self.assertEqual(marker["current"]["movement_row_ordinal"], 2)
        self.assertEqual(marker["displacement_cm"], 0.)
        self.assertEqual(marker["cue_field_ordinals"], [portal["physical_row_ordinal"]])
        self.assertEqual(marker["cue_field_ordinals"], [2 + len(fx.cue())])

    def test_report_rejections_keep_raw_windows_and_do_not_link(self):
        self.fields[0]["raw_bits"] = b"\x81"
        self.fields[-1]["bit_count"] = 1
        self.save()
        self.source = stream(middle=0x80)
        status, out, err = self.cli()
        self.assertEqual((status, err), (1, ""))
        counts, comparisons, errors = map(json.loads, out.splitlines())
        self.assertEqual(counts["rejected_moves"], 1)
        self.assertEqual((counts["rejected_calls"], counts["rejected_fields"]), (2, 1 + len(fx.cue(True))))
        self.assertEqual(sum(errors.values()), 3)
        self.assertEqual(counts["matched_ticks"], 0)
        self.assertEqual(comparisons[fx.SLIDE], {"invalid_sample": 1})
        self.assertEqual(comparisons["ReplicatedMovementMode"], {"invalid_sample": 1})
        self.assertEqual(report(self.out, "markers")[0]["cue_field_ordinals"], [])
        self.assertIsNone(report(self.out, "markers")[0]["displacement_cm"])
        write = report(self.out, "writes")[0]
        self.assertIsNone(write["event"])
        self.assertEqual(write["windows"][0]["raw_bits_hex"], "81")
        cue = report(self.out, "cues")[1]
        self.assertIsNone(cue["event"])
        self.assertEqual(cue["windows"][-1]["bit_count"], 1)
        self.assertEqual(cue["windows"][-1]["physical_row_ordinal"], len(self.fields) - 1)

    def test_unmatched_ticks_and_unlinked_markers_are_separate(self):
        self.fields = fx.cue(True, tick=129)
        self.save()
        r = self.extract()
        self.assertEqual(r["comparisons"], {fx.PORTAL: {"absent": 1}})
        self.assertEqual(r["counts"]["matched_ticks"], 0)
        self.assertEqual(r["counts"]["markers"], 1)
        self.assertEqual(r["counts"]["markers_with_cues"], 0)
        self.assertEqual(report(self.out, "markers")[0]["cue_field_ordinals"], [])
        self.assertFalse(r["rejection_reasons"])

    def test_cli_does_not_hide_a_failed_original_decode(self):
        for damaged in ({"content_blocks_lost": 1},
                        {"movement_counters": pipe.COUNTS | {"movement_rpc_errors": 1}},
                        {"movement_counters": pipe.COUNTS | {"movement_component_errors": 1}},
                        {"movement_counters": pipe.COUNTS | {"movement_skipped_properties": 1}},
                        {"movement_counters": pipe.COUNTS | {"movement_skipped_property_bits": 1}}):
            r = {"content_blocks_lost": 0, "movement_counters": pipe.COUNTS, "counts": {},
                 "comparisons": {}, "rejection_reasons": {}} | damaged
            with patch.object(app, "extract", return_value=r):
                self.assertEqual(self.cli()[0], 1)

    def test_no_publication_without_full_footer_and_immutable_inputs(self):
        self.source = stream()[:-1]
        with self.assertRaisesRegex(WireError, "truncated"):
            self.extract()
        self.assertFalse(self.out.exists())
        self.assertFalse(list(self.root.glob(".movement-*")))
        self.source = stream()
        original = app.write

        def mutate(*args):
            receipt = original(*args)
            (self.export / "actors.parquet").write_bytes(b"changed input")
            return receipt

        with patch.object(app, "write", side_effect=mutate), self.assertRaisesRegex(ValueError, "input changed"):
            self.extract()
        self.assertFalse(self.out.exists())
        self.assertFalse(list(self.root.glob(".movement-*")))

    def test_cli_reports_and_rejects_an_existing_output(self):
        status, out, err = self.cli()
        self.assertEqual((status, err), (0, ""))
        self.assertEqual(json.loads(out.splitlines()[0])["moves"], 3)
        self.assertNotIn(str(self.root), (self.out / "receipt.json").read_text(encoding="utf-8"))
        before = sha256_file(self.out / "receipt.json")
        status, out, err = self.cli()
        self.assertEqual((status, out), (1, ""))
        self.assertIn("already exists", err)
        self.assertEqual(before, sha256_file(self.out / "receipt.json"))
