"""Main-only export of local player-state changes with sparse row provenance."""
from __future__ import annotations

import json
import unittest

from support import TempDirTestCase, expected_source_hashes, run_cli
from atomic_io import sha256_file
import extract_connection_changes as app
import test_check_connection_status as fixture
from test_connection_children import make_children
from test_connection_history import ref
from test_connection_scope import ONE, TWO, OWNER, PLAYER, parent
from test_connection_windows import account, entry
from wire_fixtures import FIELD_SCHEMA


def update(time, members, *, afk=0, status=4):
    edits = [entry(47, 0, members, afk=afk, status=status)]
    row = parent(OWNER, 16, 47, changes=edits, size=2, time=time)
    return [*(r for _, r in make_children(row, 40, edits)), row]


class ChangeReportTests(TempDirTestCase):
    fixture = fixture.CheckTests.fixture

    def test_intervals_follow_each_player_and_preserve_unresolved_gaps(self):
        tracker = app.Conflicts()

        def observe(player, time, kind):
            tracker.observe(dict(player_state_net_guid=player, time_ms=time, kind=kind))

        observe(8, 0, "conflict")
        observe(12, 1, "conflict")
        observe(8, 49, "conflict")
        observe(8, 51, "consensus")
        observe(12, 1001, "consensus")
        observe(8, 1100, "conflict")
        observe(8, 1150, "consensus")
        observe(8, 1200, "conflict")
        observe(8, 2201, "consensus")
        observe(8, 2202, "conflict")
        observe(12, 2202, "conflict")
        observe(8, 2203, "missing")
        observe(8, 2204, "consensus")
        self.assertEqual(tracker.summary(), dict(intervals=6, resolved=4, within_50_ms=1,
                                                within_1000_ms=3, unresolved=2))

    def test_main_only_keeps_exact_subject_afk_and_status_parent_ordinals(self):
        rows = fixture.main_rows()
        original = len(rows) - 3
        first = len(rows) + 1
        rows += update(60, (2,), afk=0)
        second = len(rows) + 1
        rows += update(70, (3,), status=2)
        rows += update(75, (3,), status=2)
        rows.append(dict(ref(OWNER, 16, 0), packet_id=85, time_ms=85))
        source = self.fixture(main=rows)
        for path in [*source.glob("checkpoint*"), source / "events.parquet"]:
            path.unlink()
        out = self.tmp() / "report"
        status, stdout, stderr = run_cli(app.main, "--export-dir", source, "--out-dir", out)
        self.assertEqual((status, stderr), (0, ""))
        report = json.loads((out / "receipt.json").read_bytes())
        counts = report["counts"]
        self.assertEqual(counts, json.loads(stdout))
        self.assertEqual((counts["changes"], counts["consensus"], counts["missing"]), (6, 4, 2))
        self.assertEqual((counts["times"], counts["afk_true"], counts["votes"]), (6, 1, 4))
        self.assertEqual((counts["status_1"], counts["status_2"], counts["status_4"]), (2, 1, 1))
        self.assertEqual(report["input_sha256_before"], report["input_sha256_after"])
        self.assertEqual(report["input_sha256_before"], {p: sha256_file(source / p) for p in app.INPUTS})
        self.assertEqual(report["source_sha256"], expected_source_hashes(app.__file__))
        path = out / "changes.ndjson"
        bindings = out / "controllers.ndjson"
        self.assertEqual(report["output_sha256"], {path.name: sha256_file(path),
                                                   bindings.name: sha256_file(bindings)})
        changes = [json.loads(line) for line in path.read_bytes().splitlines()]
        self.assertEqual([r["time_ms"] for r in changes], [25, 25, 60, 70, 85, 85])
        self.assertEqual([r["player_state_net_guid"] for r in changes], [8, 12, 8, 8, 8, 12])
        v = changes[3]["votes"][0]
        self.assertEqual(v["subject_row_ordinal"], original)
        self.assertEqual(v["afk_row_ordinal"], first)
        self.assertEqual(v["status_row_ordinal"], second)
        self.assertEqual(v["array_row_ordinal"], second)
        self.assertEqual(v["owner_row_ordinal"], 7)
        self.assertEqual(changes[-1]["votes"], [])
        for body in (stdout, path.read_text(encoding="utf-8"), json.dumps(report)):
            for private in (ONE, TWO, str(source), "raw_bits", "value_str"):
                self.assertNotIn(private, body)
        for body in bindings.read_text(encoding="utf-8").splitlines():
            # Only a short Owner NetGUID is included as wire evidence.
            self.assertEqual(bytes.fromhex(json.loads(body)["raw_bits_hex"]), rows[6]["raw_bits"])
            for private in (ONE, TWO, account(ONE).hex(), account(TWO).hex(), "value_str"):
                self.assertNotIn(private, body)

    def test_both_controller_rows_can_precede_or_follow_the_player_assignment(self):
        for first in (True, False):
            rows = fixture.main_rows()
            person = dict(rows[6], time_ms=25, packet_id=25)
            rows[7].update(time_ms=25, packet_id=25)
            rows[6] = person
            if not first:
                rows.pop(6)
                rows.insert(len(rows) - 2, person)
            source = self.fixture(main=rows)
            out = self.tmp() / "report"
            receipt = app.extract(source, out)
            controls = receipt["controllers"]
            initial = controls["initial"]
            self.assertEqual((initial["writes"], initial["view"], initial["same_time_view"]), (1, 1, 1))
            self.assertEqual((initial["same_time_4"], initial["same_update_4"]), (0, 0))
            self.assertEqual((initial["both_before"], initial["both_after"]), (int(not first), int(first)))
            self.assertEqual(initial["prior_view"], 0)
            self.assertEqual(controls["clear"]["writes"], 0)
            self.assertEqual(controls["after_nonzero"]["writes"], 0)
            (assignment,) = [json.loads(s) for s in (out / "controllers.ndjson").read_bytes().splitlines()]
            self.assertEqual(assignment["player_state_net_guid"], 8)
            self.assertEqual(assignment["controller_net_guid"], 14)
            self.assertIsNone(assignment["previous_controller_net_guid"])
            self.assertIsNone(assignment["previous_row_ordinal"])
            self.assertEqual(assignment["physical_row_ordinal"], rows.index(person))
            self.assertEqual(assignment["raw_bits_hex"], person["raw_bits"].hex())
            self.assertEqual(assignment["votes"][0]["status"], 1)

    def test_new_assignments_keep_previous_null_and_nonzero_distinct(self):
        rows = fixture.main_rows()
        for time, target in ((60, 0), (70, 18), (80, 22)):
            rows.append(dict(ref(PLAYER, 8, target), time_ms=time, packet_id=time))
            if target:
                rows.append(dict(ref(OWNER, 16, target), time_ms=time, packet_id=time))
                rows.extend(update(time, (3,), status=4))
        source = self.fixture(main=rows)
        out = self.tmp() / "report"
        receipt = app.extract(source, out)
        initial, clear, restored, changed = [
            json.loads(s) for s in (out / "controllers.ndjson").read_bytes().splitlines()]
        self.assertEqual([v["kind"] for v in (initial, clear, restored, changed)],
                         ["initial", "clear", "after_clear", "after_nonzero"])
        self.assertEqual(clear["previous_controller_net_guid"], 14)
        self.assertEqual(restored["previous_controller_net_guid"], 0)
        self.assertEqual(changed["previous_controller_net_guid"], 18)
        self.assertEqual(changed["previous_row_ordinal"], restored["physical_row_ordinal"])
        self.assertEqual(clear["next_consensus"], dict(time_ms=70, afk=True, status=4))
        self.assertIsNone(restored["next_consensus"])
        self.assertEqual(changed["votes"][0]["status_row_ordinal"], len(rows) - 1)
        ctr = receipt["controllers"]
        self.assertEqual((ctr["clear"]["consensus_1"], ctr["clear"]["previous_view"]), (1, 1))
        self.assertEqual(ctr["clear"]["next_4_1000"], 1)
        self.assertEqual(ctr["after_clear"]["same_update_4"], 1)
        self.assertEqual(ctr["after_nonzero"]["same_update_4"], 1)

    def test_conflicting_values_remain_visible_without_a_winner(self):
        from test_connection_scope import opened, actors
        rows = fixture.main_rows()
        rows.append(dict(ref(OWNER, 26), packet_id=60, time_ms=60, channel_index=28))
        for time, flag in ((62, False), (100, True)):
            edits = [entry(47, 0, (1, 2, 3), afk=flag, status=1)]
            row = parent(OWNER, 26, 47, changes=edits, size=1, time=time)
            rows.extend([*(r for _, r in make_children(row, 40, edits)), row])
        source = self.fixture(main=rows)
        fixture.write_table(source, "actors", [*actors(), opened(26, OWNER)])
        out = self.tmp() / "report"
        receipt = app.extract(source, out)
        self.assertEqual(receipt["counts"]["conflict"], 1)
        self.assertEqual(receipt["conflicts"], dict(intervals=1, resolved=1, within_50_ms=1,
                                                     within_1000_ms=1, unresolved=0))
        results = [json.loads(line) for line in (out / "changes.ndjson").read_bytes().splitlines()]
        conflict, end = results[-2:]
        self.assertEqual((conflict["kind"], conflict["afk"], conflict["status"]), ("conflict", None, None))
        self.assertEqual([v["afk"] for v in conflict["votes"]], [True, False])
        self.assertEqual((end["kind"], end["afk"], end["status"]), ("consensus", True, 1))

    def test_a_controller_that_writes_checked_fields_cannot_certify_a_vote(self):
        for controller in (8, 12, 16, 20):
            source = self.fixture(main=fixture.main_rows(controller))
            output = self.tmp()
            status, stdout, _ = run_cli(app.main, "--export-dir", source, "--out-dir", output / "changes")
            self.assertEqual((status, stdout, list(output.iterdir())), (1, "", []))

    def test_unknown_owner_does_not_create_an_output(self):
        rows = fixture.main_rows()
        rows.append(dict(ref(OWNER, 16, 24), time_ms=60))
        source = self.fixture(main=rows)
        output_root = self.tmp()
        out = output_root / "sensitive"
        status, stdout, stderr = run_cli(app.main, "--export-dir", source, "--out-dir", out)
        self.assertEqual((status, stdout), (1, ""))
        self.assertNotIn("sensitive", stderr)
        self.assertNotIn(str(source), stderr)
        self.assertFalse(list(output_root.iterdir()))

    def test_malformed_array_and_missing_declaration_are_redacted(self):
        source = self.fixture()
        out = self.tmp() / "report"
        for phase in (0, 1):
            if not phase:
                rows = fixture.main_rows()
                rows[-3]["raw_bits"] = ONE.encode()
                fixture.write_table(source, "fields", rows, FIELD_SCHEMA)
            else:
                source = self.fixture()
                path = source / "manifest.json"
                manifest = json.loads(path.read_bytes())
                for group in manifest["net_field_export_groups"]:
                    if group["path"] == OWNER:
                        group["fields"] = []
                path.write_text(json.dumps(manifest), encoding="utf-8")
            status, stdout, stderr = run_cli(app.main, "--export-dir", source, "--out-dir", out)
            self.assertEqual((status, stdout), (1, ""))
            self.assertNotIn(ONE, stderr)
            self.assertTrue(stderr)
            self.assertFalse(out.exists())


if __name__ == "__main__":
    unittest.main()
