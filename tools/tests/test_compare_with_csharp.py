"""Guards for the C# comparison report: a report, not a gate, but one that
must not read an empty C# side as total coverage, and must exit nonzero when
it measured nothing.
"""
import contextlib
import io
import json
import subprocess
import sys
import unittest
import unittest.mock
from unittest.mock import patch

import pyarrow as pa
import pyarrow.parquet as pq

from support import DEEP_JSON, TempDirTestCase, denied_stat, retained_parquet_readers, run_cli
import compare_with_csharp as guard


PAIR_A = ("/Script/ShooterGame.Thing", "Health")
PAIR_B = ("/Script/ShooterGame.Thing", "Armor")


class TotalCountTests(TempDirTestCase):
    def bunch_row(self, csharp_stats, vrfkit_count):
        report = guard.compare_totals({"stats": csharp_stats},
                                      {"stats": {"bunch_count": vrfkit_count}})
        return next(line for line in report.splitlines() if line.startswith("Bunches"))

    def test_distinct_manifest_totals_and_path_directions(self):
        cs = dict(stats=dict(packet_count=11, bunch_count=12),
                  counts=dict(actor_spawned=13, actor_closed=14, movement=15, rpc_received=16),
                  net_field_export_groups=[dict(path=name) for name in ("A", "B")])
        vk = dict(stats=dict(packet_count=21, bunch_count=22),
                  counts=dict(actor_opens=23, actor_closes=24, movement_rows=35, rpcs=26),
                  quality=dict(movement_rows=25),
                  net_field_export_groups=[dict(path=name) for name in ("B", "C", "D")])
        totals = guard.compare_totals(cs, vk)
        for i, label in enumerate(("Packets", "Bunches", "Actor opens", "Actor closes",
                                   "Movement rows", "RPCs (total)"), 1):
            line = next(row for row in totals.splitlines() if row.startswith(label))
            self.assertEqual(line[len(label):].split(), [str(i + 10), str(i + 20), "\u2717"])
        paths = guard.compare_group_paths(cs, vk, self.tmp() / "absent")
        self.assertIn("Both: 1\nC# only: 1\nvrfkit only: 2", paths)
        self.assertIn("### C# only (1):\n  A\n", paths)
        self.assertIn("### vrfkit only (2):\n  C\n  D", paths)

    def test_bunches_use_bunch_count_not_packets_containing_bunches(self):
        # Both names are emitted independently by the reference schema v9.
        row = self.bunch_row({"packets_with_bunches": 8, "bunch_count": 21}, 21)
        self.assertRegex(row, r"Bunches\s+21\s+21\s+\u2713")

    def test_packets_with_bunches_cannot_substitute_for_missing_bunch_count(self):
        row = self.bunch_row({"packets_with_bunches": 8}, 8)
        self.assertRegex(row, r"Bunches\s+\?\s+8\s+\?")
        self.assertNotIn("\u2713", row)

    def test_zero_bunch_count_is_not_treated_as_missing(self):
        row = self.bunch_row({"packets_with_bunches": 0, "bunch_count": 0}, 0)
        self.assertRegex(row, r"Bunches\s+0\s+0\s+\u2713")

    def test_distinguish_missing_export_groups_from_measured_empty_lists(self):
        empty = {"net_field_export_groups": []}
        for cs, vk, row, both in (({}, empty, r"\?\s+0\s+\?", "?"),
                                  (empty, {}, r"0\s+\?\s+\?", "?"),
                                  ({}, {}, r"\?\s+\?\s+\?", "?"),
                                  (empty, empty, r"0\s+0\s+\u2713", "0")):
            with self.subTest(cs=cs, vk=vk):
                self.assertRegex(guard.compare_totals(cs, vk), r"Export groups\s+" + row)
                paths = guard.compare_group_paths(cs, vk, self.tmp() / "absent")
                self.assertIn("Both: " + both, paths)


class CoverageProblemTests(unittest.TestCase):
    def test_an_overlapping_comparison_has_no_problems(self):
        self.assertEqual(guard.coverage_problems({PAIR_A}, {PAIR_A, PAIR_B}), [])

    def test_an_empty_csharp_side_is_not_full_coverage(self):
        problems = guard.coverage_problems(set(), {PAIR_A})
        self.assertTrue(problems)
        self.assertIn("C#", " ".join(problems))

    def test_an_empty_vrfkit_side_is_not_a_comparison_either(self):
        self.assertTrue(guard.coverage_problems({PAIR_A}, set()))

    def test_two_sides_sharing_nothing_is_total_disagreement(self):
        problems = guard.coverage_problems({PAIR_A}, {PAIR_B})
        self.assertTrue(problems)
        self.assertIn("no", " ".join(problems).lower())

    def test_missing_pairs_alone_are_not_reported_here(self):
        """C#-only pairs are the report's subject, listed under INVESTIGATE,
        not a gate: an acceptable miss cannot be decided without the corpus."""
        self.assertEqual(guard.coverage_problems({PAIR_A, PAIR_B}, {PAIR_A}), [])


class CoverageTextTests(TempDirTestCase):
    def test_unattributed_rows_are_counted_without_becoming_named_coverage(self):
        root = self.tmp()
        events = root / "events.ndjson"
        events.write_text("\n".join(json.dumps(row) for row in [
            {"type": "export_group_received", "export_group_path": PAIR_A[0],
             "payload": {"Health": 100}},
            {"type": "export_group_received", "export_group_path": None,
             "payload": {"Health": 100}},
        ]), encoding="utf-8")
        parquet = root / "fields.parquet"
        pq.write_table(pa.table({
            "group_path": [PAIR_A[0], PAIR_A[0], None, PAIR_A[0]],
            "field_name": ["Health", None, "Health",
                           guard.UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME],
        }), parquet)
        report, problems = guard.compare_group_field_coverage(events, parquet)
        self.assertEqual(problems, [])
        self.assertIn("Distinct (group, field) pairs from vrfkit: 1", report)
        self.assertIn("vrfkit rows without a group/name: 2 (excluded)", report)
        self.assertIn("C# payload fields without a group/name: 1 (excluded)", report)

    def test_chunked_sliced_dictionary_columns_keep_exact_row_pairs(self):
        root = self.tmp()
        events = root / "events.ndjson"
        events.write_text("".join(json.dumps(row) + "\n" for row in [
            {"type": "export_group_received", "export_group_path": PAIR_A[0],
             "payload": {"G.P": 1}},
            {"type": "export_group_received", "export_group_path": "H",
             "payload": {"F": 1}},
        ]), encoding="utf-8")
        cnc = "/Script/ShooterGame.Thing_ClassNetCache"
        group_path = pa.chunked_array([
            pa.DictionaryArray.from_arrays(
                pa.array([0, 1, 2, 0], pa.int8()), pa.array(["G", "H", "I"])
            ).slice(1, 3),
            pa.DictionaryArray.from_arrays(
                pa.array([1, 0, 2, 1], pa.int8()), pa.array(["X", "G", cnc])
            ).slice(0, 4),
        ])
        field_name = pa.chunked_array([
            pa.DictionaryArray.from_arrays(
                pa.array([1, 0, 2, 1], pa.int8()), pa.array(["F", "G.P", "Q.R"])
            ).slice(1, 3),
            pa.DictionaryArray.from_arrays(
                pa.array([0, 1, 2, 3], pa.int8()),
                pa.array([guard.UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME,
                          "F", "Rpc.Param", "Rpc._h0"]),
            ),
        ])
        parquet = root / "fields.parquet"
        pq.write_table(pa.table({"group_path": group_path, "field_name": field_name}),
                       parquet)
        report, problems = guard.compare_group_field_coverage(events, parquet)
        self.assertEqual(problems, [])
        self.assertIn("Distinct (group, field) pairs from vrfkit: 6", report)
        self.assertIn("vrfkit rows without a group/name: 0 (excluded)", report)
        self.assertEqual(guard.vrfkit_rpc_names(parquet), {"Rpc": 1})

    def test_full_coverage_is_only_claimed_when_something_was_compared(self):
        lines = guard.coverage_lines({PAIR_A}, {PAIR_A, PAIR_B})
        self.assertIn("covers everything", " ".join(lines))

    def test_nothing_compared_never_claims_full_coverage(self):
        lines = guard.coverage_lines(set(), {PAIR_A})
        self.assertNotIn("covers everything", " ".join(lines))

    def test_a_real_miss_is_still_listed_for_investigation(self):
        lines = guard.coverage_lines({PAIR_A, PAIR_B}, {PAIR_A})
        joined = " ".join(lines)
        self.assertIn("INVESTIGATE", joined)
        self.assertIn("Armor", joined)


def write_matching_pair(events, parquet):
    events.write_text(json.dumps({
        "type": "export_group_received", "export_group_path": PAIR_A[0],
        "payload": {PAIR_A[1]: 100},
    }) + "\n", encoding="utf-8")
    pq.write_table(pa.table({
        "group_path": [PAIR_A[0]], "field_name": [PAIR_A[1]],
    }), parquet)


class InputLifetimeTests(TempDirTestCase):
    def inputs(self):
        root = self.tmp()
        events, parquet = root / "events.ndjson", root / "fields.parquet"
        write_matching_pair(events, parquet)
        return events, parquet

    def test_empty_tables_must_still_declare_the_comparison_columns(self):
        events, parquet = self.inputs()
        pq.write_table(pa.table({"other": pa.array([], pa.string())}), parquet)
        with self.assertRaises(KeyError):
            guard.compare_group_paths({}, {}, parquet)
        with self.assertRaises(KeyError):
            guard.compare_group_field_coverage(events, parquet)
        with self.assertRaises(KeyError):
            guard.vrfkit_rpc_names(parquet)

    def test_field_inputs_are_closed_before_comparisons_return(self):
        events, parquet = self.inputs()
        real_reader = pq.ParquetFile
        for compare in (
            lambda: guard.compare_group_paths({}, {}, parquet),
            lambda: guard.compare_group_field_coverage(events, parquet),
            lambda: guard.vrfkit_rpc_names(parquet),
        ):
            with self.subTest(compare=compare):
                readers = []

                def retain_reader(*args, **kwargs):
                    reader = real_reader(*args, **kwargs)
                    readers.append(reader)
                    self.addCleanup(reader.close)
                    return reader

                with patch.object(guard.pq, "ParquetFile", side_effect=retain_reader):
                    compare()

                self.assertTrue(readers)
                self.assertTrue(all(reader.closed for reader in readers))

    def test_field_input_is_closed_when_reading_raises(self):
        events, parquet = self.inputs()
        real_reader = pq.ParquetFile
        readers = []
        failure = OSError("input read failed")

        def failing_reader(*args, **kwargs):
            reader = real_reader(*args, **kwargs)
            readers.append(reader)
            self.addCleanup(reader.close)
            read = patch.object(reader, "iter_batches", side_effect=failure)
            read.start()
            self.addCleanup(read.stop)
            return reader

        with patch.object(guard.pq, "ParquetFile", side_effect=failing_reader):
            with self.assertRaises(OSError) as raised:
                guard.compare_group_field_coverage(events, parquet)

        self.assertIs(raised.exception, failure)
        self.assertTrue(readers)
        self.assertTrue(all(reader.closed for reader in readers))


class CliTests(TempDirTestCase):
    """`--out` places the report; the default stays beside the vrfkit export."""

    STUBS = {"compare_group_field_coverage": ("coverage", []), "compare_rpc_names": "rpcs",
             "compare_movement": "movement", "compare_raw_blobs": "raw"}

    def exports(self):
        root = self.tmp()
        cs, vk = root / "cs", root / "vk"
        for directory in (cs, vk):
            directory.mkdir()
            (directory / "manifest.json").write_text("{}", encoding="utf-8")
        (cs / "events.ndjson").touch()
        return root, cs, vk

    def movement_exports(self):
        root, cs, vk = self.exports()
        write_matching_pair(cs / "events.ndjson", vk / "fields.parquet")
        (cs / "movement.ndjson").touch()
        pq.write_table(pa.table({"time_ms": pa.array([], pa.uint32())}), vk / "movement.parquet")
        return root, cs, vk

    def test_denied_inputs_fail_instead_of_reporting_not_found(self):
        root, cs, vk = self.movement_exports()
        report = root / "report.txt"
        report.write_bytes(b"prior")
        for target in (cs / "movement.ndjson", vk / "movement.parquet", vk / "fields.parquet"):
            with self.subTest(name=target.name), denied_stat(target):
                code, stdout, stderr = run_cli(guard.main, cs, vk, "--out", report)
                self.assertEqual((code, stdout), (2, ""))
                self.assertIn("FAILED:", stderr)
                self.assertNotIn("not found", stderr)
                self.assertEqual(report.read_bytes(), b"prior")

    def test_missing_movement_inputs_still_report_not_found(self):
        for side, name, message in (
            ("C#", "movement.ndjson", "C# movement.ndjson not found."),
            ("vrfkit", "movement.parquet", "vrfkit movement.parquet not found."),
        ):
            with self.subTest(side=side):
                root, cs, vk = self.movement_exports()
                target = (cs if side == "C#" else vk) / name
                target.unlink()
                code, stdout, stderr = run_cli(guard.main, cs, vk, "--out", root / "report.txt")
                self.assertEqual((code, stderr), (0, ""))
                self.assertIn(message, stdout)

    def run_main(self, *argv, encoding=None):
        with patch.multiple(guard, **{name: unittest.mock.Mock(return_value=value)
                                      for name, value in self.STUBS.items()}):
            return run_cli(guard.main, *argv, encoding=encoding)

    def test_empty_coverage_writes_the_report_and_returns_one(self):
        root, cs, vk = self.exports()
        out = root / "empty.txt"
        code, stdout, stderr = run_cli(guard.main, cs, vk, "--out", out)
        self.assertEqual(code, 1)
        self.assertIn("measured nothing", stderr)
        self.assertIn(out.read_text(encoding="utf-8"), stdout)

    def test_without_out_the_report_stays_in_the_vrfkit_export(self):
        _, cs, vk = self.exports()
        code, stdout, _ = self.run_main(cs, vk)
        self.assertEqual(code, 0)
        self.assertIn("coverage", (vk / "comparison_report.txt").read_text(encoding="utf-8"))
        self.assertIn("comparison_report.txt", stdout)

    def test_out_places_the_report_outside_the_export(self):
        root, cs, vk = self.exports()
        report = root / "elsewhere" / "report.txt"
        report.parent.mkdir()
        code, _, _ = self.run_main(cs, vk, "--out", report)
        self.assertEqual(code, 0)
        self.assertIn("coverage", report.read_text(encoding="utf-8"))
        self.assertFalse((vk / "comparison_report.txt").exists())

    def test_unencodable_out_path_is_escaped_after_publication(self):
        root, cs, vk = self.exports()
        report = root / "\uacb0\uacfc.txt"
        code, stdout, stderr = self.run_main(cs, vk, "--out", report, encoding="cp1252")
        self.assertEqual((code, stderr), (0, ""))
        self.assertIn("coverage", report.read_text(encoding="utf-8"))
        self.assertIn(r"\uacb0\uacfc.txt", stdout)

    def test_out_cannot_replace_an_input(self):
        _, cs, vk = self.exports()
        for target in (cs / "manifest.json", vk / "manifest.json", vk / "fields.parquet"):
            with self.subTest(target=target.name):
                before = target.read_bytes() if target.exists() else None
                code, _, stderr = self.run_main(cs, vk, "--out", target)
                self.assertEqual(code, 2)
                self.assertIn("aliases an input", stderr)
                self.assertEqual(target.read_bytes() if target.exists() else None, before)

    def test_an_unwritable_report_path_is_not_measured_nothing(self):
        """Exit 1 means the comparison measured nothing; a failed write is 2."""
        root, cs, vk = self.exports()
        write_matching_pair(cs / "events.ndjson", vk / "fields.parquet")
        (root / "report_dir").mkdir()
        script = subprocess.run(
            [sys.executable, "-W", "error", guard.__file__, str(cs), str(vk),
             "--out", str(root / "report_dir")],
            capture_output=True, text=True, encoding="utf-8", errors="replace")
        self.assertEqual(script.returncode, 2, script.stderr)
        self.assertIn("FAILED:", script.stderr)
        self.assertNotIn("Traceback", script.stderr)
        self.assertNotIn("Report written", script.stdout)

    def test_help_documents_out_and_wrong_arity_is_a_usage_error(self):
        with self.assertRaises(SystemExit) as helped:
            run_cli(guard.main, "--help")
        self.assertEqual(helped.exception.code, 0)
        text = io.StringIO()
        with contextlib.redirect_stdout(text), self.assertRaises(SystemExit):
            guard.parse_args(["--help"])
        self.assertIn("--out", text.getvalue())
        self.assertIn("comparison_report.txt", text.getvalue())
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as bad:
            guard.parse_args(["only-one-dir"])
        self.assertEqual(bad.exception.code, 2)

    def test_bad_manifest_fails_before_replacing_report(self):
        invalid = [None, b"\xff", b"{", b"\xef\xbb\xbf{}", b'{"a":1,"a":2}', b'{"x":NaN}',
                   b'{"x":1e309}', DEEP_JSON.encode(), b"[]",
                   b'{"stats":null}', b'{"counts":[]}', b'{"stats":{"packet_count":true}}',
                   b'{"stats":{"bunch_count":0.0}}', b'{"stats":{"packet_count":18446744073709551616}}']
        for groups in (None, {}, 0, [1], [{}], [{"path": None}], [{"path": 3}], [{"path": ""}]):
            invalid.append(json.dumps({"net_field_export_groups": groups}).encode())
        root, cs, vk = self.exports()
        report = root / "prior.txt"
        report.write_bytes(b"prior")
        for path in (cs / "manifest.json", vk / "manifest.json"):
            for data in invalid:
                with self.subTest(side=path.parent.name, data=data and data[:50]):
                    if data is None:
                        path.unlink()
                    else:
                        path.write_bytes(data)
                    code, out, err = self.run_main(cs, vk, "--out", report)
                    self.assertEqual((code, out), (2, ""))
                    self.assertIn("FAILED:", err)
                    self.assertEqual(report.read_bytes(), b"prior")
            path.write_bytes(b"{}")

    def test_matching_reference_records_must_be_strict_json_objects(self):
        root, cs, vk = self.exports()
        events = cs / "events.ndjson"
        for line in (('{"type":"rpc_received","x":' + DEEP_JSON + '}').encode(),
                     b'{"type":"other","x":"\xff"}', '{"type":"rpc_received"}'.encode("utf-16"),
                     b'["rpc_received"]', b'{"type":"rpc_received","x":1,"x":2}',
                     b'{"type":"rpc_received","x":NaN}', b'{"type":"rpc_received","x":1e309}'):
            with self.subTest(line=line):
                events.write_bytes(line)
                with self.assertRaises(ValueError):
                    list(guard.iter_ndjson(events, "rpc_received"))

    def test_invalid_reference_names_never_replace_a_prior_report(self):
        root, cs, vk = self.movement_exports()
        report = root / "report"
        report.write_bytes(b"prior")
        example = {"type": "export_group_received", "export_group_path": PAIR_A[0], "payload": {"Health": 1}}
        for bad in ({"type": "rpc_received", "function_name": 2},
                    {**example, "export_group_path": True},
                    {**example, "payload": {"Health": {"TypeName": 1, "BitCount": 4}}}):
            with self.subTest(event=bad):
                (cs / "events.ndjson").write_text("\n".join(map(json.dumps, [example, bad])), encoding="utf-8")
                code, stdout, stderr = run_cli(guard.main, cs, vk, "--out", report)
                self.assertEqual((code, stdout), (2, ""))
                self.assertIn("FAILED:", stderr)
                self.assertEqual(report.read_bytes(), b"prior")

    def test_escaped_event_names_survive_the_reference_prefilter(self):
        root, cs, vk = self.movement_exports()
        events = cs / "events.ndjson"
        events.write_bytes(
            b'{"type":"\\u0072pc_received","function_name":"Alias"}\n'
            b'{"type":"export_group_receiv\\u0065d","export_group_path":"G","payload":{"P":3}}\n'
            b'unrelated \\\\u0072pc_received broken\n')
        self.assertEqual([r["function_name"] for r in guard.iter_ndjson(events, "rpc_received")], ["Alias"])
        reference = guard._Reference(events)
        self.assertEqual(reference.records, 1)
        self.assertEqual(reference.rpcs, {"Alias": 1})
        self.assertEqual(reference.pairs, {("G", "P")})

    def test_one_pass_keeps_counts_order_and_skips_unrelated_lines(self):
        root, cs, vk = self.movement_exports()
        events = cs / "events.ndjson"
        ref = {"type": "export_group_received", "export_group_path": PAIR_A[0],
               "payload": {"Health": {"TypeName": "Test", "BitCount": 1}}}
        events.write_text("unrelated_received broken\n" + "\n".join(map(json.dumps, [
            ref, {"type": "rpc_received", "function_name": "Z"}, ref,
            {"type": "rpc_received", "function_name": "A"},
        ])), encoding="utf-8-sig")
        with patch.object(guard, "iter_json_objects", wraps=guard.iter_json_objects) as scan:
            code, stdout, stderr = run_cli(guard.main, cs, vk, "--out", root / "report")
        self.assertEqual((code, stderr), (0, ""))
        self.assertIn("Scanned 2 export_group_received records", stdout)
        self.assertIn("Total blob instances: 2", stdout)
        self.assertIn("    Z: 1\n    A: 1", stdout)
        self.assertEqual(sum(call.args[0] == events for call in scan.call_args_list), 1)


class RpcNameTests(TempDirTestCase):
    """vrfkit writes no RPC-name column or manifest key: its RPC names are the
    `Function.` prefixes of its ClassNetCache rows, the rows
    to_valplay_bundle.py builds rpc_received from."""

    CNC = "/Script/ShooterGame.Thing_ClassNetCache"

    def section_4(self) -> str:
        root = self.tmp()
        cs, vk = root / "cs", root / "vk"
        cs.mkdir()
        vk.mkdir()
        (cs / "manifest.json").write_text("{}", encoding="utf-8")
        (vk / "manifest.json").write_text("{}", encoding="utf-8")
        (cs / "events.ndjson").write_text("".join(json.dumps(row) + "\n" for row in [
            {"type": "export_group_received", "export_group_path": PAIR_A[0],
             "payload": {"Health": 100}},
            {"type": "rpc_received", "function_name": "MulticastShared"},
            {"type": "rpc_received", "function_name": "MulticastShared"},
            {"type": "rpc_received", "function_name": "ClientCsharpOnly"},
        ]), encoding="utf-8")
        rows = [
            (PAIR_A[0], "Health"),
            (self.CNC, "MulticastShared.Damage"),
            (self.CNC, "MulticastShared.Target"),
            (self.CNC, "ZeroParamOnly"),        # a zero-parameter RPC is its bare name
            (self.CNC, guard.UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME),
            (self.CNC, None),
            (PAIR_A[0], "Rounds[3].Score"),     # an array leaf, not an RPC
        ]
        pq.write_table(pa.table({"group_path": [g for g, _ in rows],
                                 "field_name": [f for _, f in rows]}),
                       vk / "fields.parquet")
        _, report, _ = run_cli(guard.main, cs, vk, prog="compare_with_csharp.py")
        return report.split("## 4. RPC name comparison", 1)[1].split("## 5.", 1)[0]

    def test_vrfkit_rpc_names_come_from_class_net_cache_prefixes(self):
        section = self.section_4()
        self.assertIn("vrfkit RPC distinct names: 2", section)
        self.assertIn("C# only: 1", section)
        self.assertIn("vrfkit only: 1", section)
        self.assertIn("Both: 1", section)
        self.assertRegex(section, r"C# only, INVESTIGATE \(1\):\n\s+ClientCsharpOnly")
        self.assertRegex(section, r"vrfkit only, sample \(1\):\n\s+ZeroParamOnly")
        self.assertNotIn("Rounds[3]", section)
        self.assertNotIn("rpcs_by_name", section)


class MovementMultiplicityTests(TempDirTestCase):
    def compare(self, csharp_rows: list[dict], vrfkit_rows: list[dict]) -> str:
        root = self.tmp()
        csharp = root / "movement.ndjson"
        parquet = root / "movement.parquet"
        csharp.write_text(
            "".join(json.dumps(row) + "\n" for row in csharp_rows),
            encoding="utf-8",
        )
        table = pa.table(
            {
                "time_ms": pa.array([r["time_ms"] for r in vrfkit_rows], pa.uint32()),
                "character_net_guid": pa.array(
                    [r["character_net_guid"] for r in vrfkit_rows], pa.uint32()
                ),
                "pos_x": pa.array([r.get("pos_x", 0.0) for r in vrfkit_rows]),
                "pos_y": pa.array([r.get("pos_y", 0.0) for r in vrfkit_rows]),
                "pos_z": pa.array([r.get("pos_z", 0.0) for r in vrfkit_rows]),
                "yaw": pa.array([r.get("yaw", 0.0) for r in vrfkit_rows]),
                "pitch": pa.array([r.get("pitch", 0.0) for r in vrfkit_rows]),
                "vel_x": pa.array([r.get("vel_x", 0.0) for r in vrfkit_rows]),
                "vel_y": pa.array([r.get("vel_y", 0.0) for r in vrfkit_rows]),
                "vel_z": pa.array([r.get("vel_z", 0.0) for r in vrfkit_rows]),
            }
        )
        for name, kind in (("packet_id", pa.uint64()), ("timestamp", pa.float64())):
            if any(name in row for row in vrfkit_rows):
                table = table.append_column(name, pa.array([row.get(name) for row in vrfkit_rows], type=kind))
        pq.write_table(table, parquet)
        inputs, real_read = [], pq.read_table

        def retain_input(source, *args, **kwargs):
            inputs.append(source)
            return real_read(source, *args, **kwargs)

        with retained_parquet_readers() as readers:
            with patch.object(guard.pq, "read_table", side_effect=retain_input):
                report = guard.compare_movement(csharp, parquet)
            self.assertTrue(readers)
            self.assertTrue(all(reader.closed for reader in readers))
            self.assertTrue(inputs)
            self.assertTrue(all(source.closed for source in inputs))
        return report

    @staticmethod
    def csharp_row(x: float) -> dict:
        return {
            "time_ms": 100,
            "shooter_character_net_guid": 42,
            "position": {"x": x, "y": 0, "z": 0},
            "velocity": {"x": 0, "y": 0, "z": 0},
            "yaw": 0,
            "pitch": 0,
        }

    def test_axis_joins_and_all_four_statistics_are_independent(self):
        reference = dict(self.csharp_row(2), position=dict(x=2, y=11, z=17),
                         velocity=dict(x=23, y=37, z=47), yaw=53, pitch=71)
        base = dict(time_ms=100, character_net_guid=42, pos_x=2, pos_y=11, pos_z=17,
                    vel_x=23, vel_y=37, vel_z=47, yaw=53, pitch=71)
        for axis in "xyz":
            measured = base.copy()
            for key, delta in (("pos_" + axis, 1), ("vel_" + axis, 2), ("yaw", 3), ("pitch", 4)):
                measured[key] += delta
            report = self.compare([reference], [measured])
            for diff, label in enumerate(("Position (max axis)", "Velocity (max axis)", "Yaw", "Pitch"), 1):
                self.assertIn(f"{label} (1 rows): max={diff}.0000, mean={diff}.0000, "
                              f"p99={diff}.0000, median={diff}.0000", report)

    def test_malformed_reference_movement_cannot_alias_numeric_values(self):
        base = dict(self.csharp_row(1), time_ms=1, shooter_character_net_guid=1, packet_id=1, timestamp=1)
        rust = dict(time_ms=1, character_net_guid=1, packet_id=1, timestamp=1.0, pos_x=1)
        for name, value in (("time_ms", True), ("time_ms", 1.0), ("time_ms", -1),
                            ("shooter_character_net_guid", True), ("shooter_character_net_guid", 1.0),
                            ("packet_id", 1.0), ("packet_id", -1), ("timestamp", True),
                            ("yaw", False), ("position", {"x": True, "y": 0, "z": 0})):
            with self.subTest(key=name, value=value), self.assertRaises(ValueError):
                self.compare([{**base, name: value}], [rust])

    def test_source_candidate_identity_must_be_numeric(self):
        root = self.tmp()
        reference = root / "movement.ndjson"
        reference.write_text(json.dumps(dict(self.csharp_row(0), time_ms=1, shooter_character_net_guid=1)),
                             encoding="utf-8")
        source = root / "movement.parquet"
        table = pa.table({"time_ms": [1], "character_net_guid": [True],
                          **{k: [0.0] for *_, cols in guard.MOVEMENT_STATISTICS for k in cols}})
        pq.write_table(table, source)
        with self.assertRaises(ValueError):
            guard.compare_movement(reference, source)

    def test_one_vrfkit_row_cannot_satisfy_two_duplicate_references(self):
        report = self.compare(
            [self.csharp_row(1), self.csharp_row(2)],
            [{"time_ms": 100, "character_net_guid": 42, "pos_x": 1}],
        )
        self.assertIn("Joined: 1 / 2", report)
        self.assertRegex(report, r"Missed .*: 1")

    def test_legacy_duplicate_rows_are_reported_as_ambiguous(self):
        report = self.compare(
            [self.csharp_row(1), self.csharp_row(2)],
            [
                {"time_ms": 100, "character_net_guid": 42, "pos_x": 1},
                {"time_ms": 100, "character_net_guid": 42, "pos_x": 2},
            ],
        )
        self.assertIn("Joined: 0 / 2", report)
        self.assertIn("Ambiguous (multiple candidate rows): 2", report)

    def test_a_value_the_reference_lacks_is_not_compared_as_zero(self):
        row = self.csharp_row(1)
        del row["yaw"]
        report = self.compare([row], [{"time_ms": 100, "character_net_guid": 42,
                                       "pos_x": 1, "yaw": 170.0}])
        self.assertIn("Yaw: no data", report)
        self.assertIn("Pitch (1 rows)", report)

    def test_earliest_reference_row_can_join_one_millisecond_earlier(self):
        # Synthetic boundary case: not a claim about an observed replay error.
        report = self.compare([self.csharp_row(1)], [
            {"time_ms": 99, "character_net_guid": 42, "pos_x": 1}])
        self.assertIn("Joined: 1 / 1", report)
        self.assertIn("Position (max axis) (1 rows): max=0.0000", report)

    def test_zero_timestamp_remains_valid_with_unsigned_parquet_time(self):
        row = self.csharp_row(1)
        row["time_ms"] = 0
        report = self.compare([row], [{"time_ms": 0, "character_net_guid": 42, "pos_x": 1}])
        self.assertIn("Joined: 1 / 1", report)

    def test_earliest_row_outside_one_millisecond_window_remains_unmatched(self):
        report = self.compare([self.csharp_row(1)], [
            {"time_ms": 98, "character_net_guid": 42, "pos_x": 1}])
        self.assertIn("Joined: 0 / 1", report)

    def test_packet_identity_disambiguates_rows_with_the_same_display_time(self):
        row = {**self.csharp_row(2), "packet_id": 2, "timestamp": 10.0}
        report = self.compare([row], [
            {"time_ms": 100, "character_net_guid": 42, "pos_x": 1, "packet_id": 1, "timestamp": 10.0},
            {"time_ms": 100, "character_net_guid": 42, "pos_x": 2, "packet_id": 2, "timestamp": 10.0}])
        self.assertIn("Joined: 1 / 1", report)
        self.assertIn("Position (max axis) (1 rows): max=0.0000", report)

    def test_exact_identity_is_not_filtered_by_display_time(self):
        # Display time may disagree even when the packet and move identity agree.
        for rust_time, packet_id in ((0, 7), (10_000, 7), (10_000, 2**64 - 1)):
            with self.subTest(rust_time=rust_time, packet_id=packet_id):
                row = {**self.csharp_row(2), "packet_id": packet_id, "timestamp": 10.0}
                report = self.compare([row], [
                    {"time_ms": rust_time, "character_net_guid": 42, "pos_x": 9,
                     "packet_id": packet_id, "timestamp": 10.0},
                    {"time_ms": 100, "character_net_guid": 42, "pos_x": 2,
                     "packet_id": 6, "timestamp": 10.0}])
                self.assertIn("Joined: 1 / 1", report)
                self.assertIn("Unmatched exact identities: 0", report)
                # The identical position on a different packet must not win.
                self.assertIn("Position (max axis) (1 rows): max=7.0000", report)

    def test_movement_timestamp_selects_the_sample_within_a_packet(self):
        row = {**self.csharp_row(2), "packet_id": 1, "timestamp": 11.0}
        report = self.compare([row], [
            {"time_ms": 100, "character_net_guid": 42, "pos_x": 1, "packet_id": 1, "timestamp": 10.0},
            {"time_ms": 100, "character_net_guid": 42, "pos_x": 2, "packet_id": 1, "timestamp": 11.0}])
        self.assertIn("Joined: 1 / 1", report)
        self.assertIn("Position (max axis) (1 rows): max=0.0000", report)

    def test_present_but_unmatched_identity_never_falls_back_to_display_time(self):
        row = {**self.csharp_row(1), "packet_id": 2, "timestamp": 10.0}
        report = self.compare([row], [
            {"time_ms": 100, "character_net_guid": 42, "pos_x": 1, "packet_id": 1, "timestamp": 10.0}])
        self.assertIn("Joined: 0 / 1", report)
        self.assertIn("Unmatched exact identities: 1", report)

    def test_ambiguous_exact_identity_is_not_selected_by_matching_value(self):
        row = {**self.csharp_row(2), "packet_id": 1, "timestamp": 10.0}
        report = self.compare([row], [
            {"time_ms": 100, "character_net_guid": 42, "pos_x": 2, "packet_id": 1, "timestamp": 10.0},
            {"time_ms": 100, "character_net_guid": 42, "pos_x": 7, "packet_id": 1, "timestamp": 10.0}])
        self.assertIn("Joined: 0 / 1", report)
        self.assertIn("Ambiguous (multiple candidate rows): 1", report)

    def test_ambiguous_identity_candidates_cannot_be_reused_by_legacy_rows(self):
        strong = {**self.csharp_row(2), "packet_id": 1, "timestamp": 10.0}
        legacy = self.csharp_row(9)
        report = self.compare([legacy, strong], [
            {"time_ms": 100, "character_net_guid": 42, "pos_x": 2,
             "packet_id": 1, "timestamp": 10.0},
            {"time_ms": 101, "character_net_guid": 42, "pos_x": 7,
             "packet_id": 1, "timestamp": 10.0}])
        self.assertIn("Joined: 0 / 2", report)
        self.assertIn("Ambiguous (multiple candidate rows): 1", report)
        self.assertRegex(report, r"Missed .*: 1")
        self.assertIn("Position (max axis): no data", report)

    def test_ambiguous_identity_reservation_keeps_unrelated_legacy_candidates(self):
        strong = {**self.csharp_row(2), "packet_id": 1, "timestamp": 10.0}
        legacy = self.csharp_row(9)
        report = self.compare([legacy, strong, strong], [
            {"time_ms": 100, "character_net_guid": 42, "pos_x": 2,
             "packet_id": 1, "timestamp": 10.0},
            {"time_ms": 101, "character_net_guid": 42, "pos_x": 7,
             "packet_id": 1, "timestamp": 10.0},
            {"time_ms": 100, "character_net_guid": 42, "pos_x": 9,
             "packet_id": 2, "timestamp": 11.0}])
        self.assertIn("Joined: 1 / 3", report)
        self.assertIn("Ambiguous (multiple candidate rows): 2", report)
        self.assertIn("Unmatched exact identities: 0", report)
        self.assertIn("Position (max axis) (1 rows): max=0.0000", report)

    def test_missing_identity_metadata_uses_legacy_fallback(self):
        row = {**self.csharp_row(1), "packet_id": 2}  # no movement timestamp
        report = self.compare([row], [
            {"time_ms": 99, "character_net_guid": 42, "pos_x": 1, "packet_id": 1, "timestamp": 10.0}])
        self.assertIn("Joined: 1 / 1", report)
        self.assertIn("Legacy rows (identity metadata absent): 1", report)

    def test_both_neighboring_legacy_candidates_are_ambiguous(self):
        report = self.compare([self.csharp_row(1), dict(self.csharp_row(2), time_ms=101)], [
            {"time_ms": 101, "character_net_guid": 42, "pos_x": 2}])
        self.assertIn("Joined: 1 / 2", report)
        self.assertIn("Position (max axis) (1 rows): max=0.0000", report)
        report = self.compare([dict(self.csharp_row(2), time_ms=None, packet_id=7, timestamp=10.0)], [
            {"time_ms": 101, "character_net_guid": 42, "pos_x": 2, "packet_id": 7, "timestamp": 10.0}])
        self.assertIn("Joined: 1 / 1", report)
        report = self.compare([self.csharp_row(1)], [
            {"time_ms": 99, "character_net_guid": 42, "pos_x": 1},
            {"time_ms": 101, "character_net_guid": 42, "pos_x": 2}])
        self.assertIn("Joined: 0 / 1", report)
        self.assertIn("Ambiguous (multiple candidate rows): 1", report)

    def test_a_non_finite_vrfkit_value_is_counted_and_kept_out_of_the_statistics(self):
        """max() keeps its first value when a later one is NaN, so a NaN axis
        would read as a perfect match."""
        for bad in (float("nan"), float("inf")):
            with self.subTest(bad=bad):
                row = self.csharp_row(1)
                row["position"]["y"] = 999999
                report = self.compare([row], [{"time_ms": 100, "character_net_guid": 42,
                                               "pos_x": 1, "pos_y": bad}])
                self.assertIn("Position (max axis): no data", report)
                self.assertIn("Yaw (1 rows): max=0.0000", report)
                self.assertIn("Non-finite rows: 1", report)

    def test_the_non_finite_row_count_is_printed_when_zero(self):
        report = self.compare([self.csharp_row(1)], [
            {"time_ms": 100, "character_net_guid": 42, "pos_x": 1}])
        self.assertIn("Non-finite rows: 0", report)

    def test_exact_identity_rows_are_reserved_before_legacy_rows(self):
        legacy = self.csharp_row(2)
        strong = {**self.csharp_row(1), "packet_id": 1, "timestamp": 10.0}
        report = self.compare([legacy, strong], [
            {"time_ms": 100, "character_net_guid": 42, "pos_x": 1, "packet_id": 1, "timestamp": 10.0},
            {"time_ms": 100, "character_net_guid": 42, "pos_x": 2, "packet_id": 2, "timestamp": 10.0}])
        self.assertIn("Joined: 2 / 2", report)
        self.assertIn("Position (max axis) (2 rows): max=0.0000", report)
