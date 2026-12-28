"""Adjacent releases, regional boundaries and historical coverage controls."""
from __future__ import annotations

from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
import json
import unittest
from unittest.mock import patch

from support import TempDirTestCase
import patch_drift_matrix as m
import patch_onboard as p


def build(label, *, crc=4, handle=0):
    group = dict(path="example", fields=[dict(handle=handle, name="member", compatible_checksum=crc)])
    return dict(replay_build=p.PREFIX + label, net_field_export_groups=[group], checkpoint_export_groups=[group])


def samples(*docs):
    data = [p.from_export(None, doc) for doc in docs]
    return {s.branch: s for s in data}


class Historical(TempDirTestCase):
    def test_order_numerical_and_regional(self):
        branches = [p.PREFIX + key for key in ("14.00", "china-13.11", "13.11", "13.09", "china-14.00", "13.10")]
        edges = [(kind, m.label(a), m.label(b)) for kind, a, b in m.pairs(branches)]
        self.assertEqual(edges, [("adjacent", "13.09", "13.10"), ("adjacent", "13.10", "13.11"),
                                 ("regional", "13.11", "china-13.11"), ("adjacent", "13.11", "14.00"),
                                 ("adjacent", "china-13.11", "china-14.00"), ("regional", "14.00", "china-14.00")])

    def test_full_historical_keys_and_gaps(self):
        data = samples(*(build(m.label(key)) for key in p.scan.SAMPLED_29))
        report = m.matrix(data)
        self.assert_fields(report, samples=29, missing_historical=[], version=1, schema="vrfkit.patch_drift_matrix")
        rows = report["transitions"]
        self.assertEqual(len(rows), 28)
        self.assertEqual(sum(r["kind"] == "regional" for r in rows), 1)
        labels = {(m.label(r["baseline"]), m.label(r["target"])): r for r in rows}
        self.assertIn(("13.02", "13.04"), labels)
        self.assertIn(("13.06", "13.08"), labels)
        self.assertIn("inventory_slots", labels["12.03", "12.04"]["changed_profiles"])
        self.assertIn("armor_rpc", labels["12.09", "12.10"]["changed_profiles"])
        self.assertIn("team_code", labels["12.09", "12.10"]["changed_profiles"])
        self.assertIn("bomb_score", labels["12.05", "12.06"]["changed_profiles"])
        self.assertIn("bomb_phase", labels["13.06", "13.08"]["changed_profiles"])
        self.assertIn("movement", labels["11.10", "11.11"]["changed_profiles"])
        self.assertIn("bomb_economy", labels["13.01", "13.02"]["changed_profiles"])
        self.assertIn("ActiveBlinds", labels["13.10", "13.11"]["changed_profiles"])
        self.assertIn("bookmarks", labels["13.10", "13.11"]["changed_profiles"])
        self.assertIn("controller_phase", labels["13.10", "13.11"]["changed_profiles"])
        self.assertIn("input", labels["13.10", "13.11"]["changed_profiles"])
        region = labels["13.11", "china-13.11"]
        self.assertIn("swiftplay_resurrection", region["changed_profiles"])
        self.assertNotIn("READY", region["verdict_counts"])
        for row in rows:
            for name in row["changed_profiles"]:
                self.assertNotEqual(row["routes"][name]["verdict"], "READY")
        with self.assertRaises(ValueError):
            m.matrix(data, require_historical=True)
        for s in data.values():
            s.missing.clear()
        self.assertEqual(len(m.matrix(data, require_historical=True)["builds"]), 29)
        del data[p.PREFIX + "12.07"]
        with self.assertRaises(ValueError):
            m.matrix(data, require_historical=True)

    def test_known_future_label_reported_without_admission(self):
        report = m.matrix(samples(build("13.11"), build("13.12")))
        self.assertFalse(report["builds"][1]["registered"])
        row, = report["transitions"]
        self.assertEqual(set(row["verdict_counts"]), {"HOLD"})

    def test_malformed_unpaired_or_single_rejected(self):
        for docs in ((build("13.11"),), (build("13.11"), build("china-13.12")),
                     (build("13.11"), build("13.11-x"))):
            with self.assertRaises(ValueError):
                m.matrix(samples(*docs))

    def test_changes_and_merge_union(self):
        data = samples(build("13.08"), build("13.09", handle=3), build("13.10", handle=3, crc=7))
        first = data[p.PREFIX + "13.08"]
        first.merge(p.from_export(None, build("13.08")))
        self.assertEqual(first.count, 2)
        self.assertEqual(len(first.fields), 2)
        with self.assertRaises(ValueError):
            first.merge(data[p.PREFIX + "13.09"])
        result = m.matrix(data)
        self.assertEqual(result["samples"], 4)
        for stream in p.STREAMS:
            a, b = [entry["schema_counts"][stream] for entry in result["transitions"]]
            self.assertEqual(a["HANDLE_SHIFTED"], 1)
            self.assertEqual(b["CRC_CHANGED"], 1)

    def test_disjoint_replays_cannot_manufacture_a_witness(self):
        spec = p.profiles(p.PREFIX + "13.11")["movement"]
        a, b = build("13.11"), build("13.11")
        for doc, rows in ((a, spec.required[:1]), (b, spec.required[1:])):
            doc["net_field_export_groups"] = [dict(path=rows[0].group, fields=[
                dict(handle=f.handle, name=f.name, compatible_checksum=f.crc) for f in rows])]
        left, right = p.from_export(None, a), p.from_export(None, b)
        left.merge(right)
        self.assertNotIn(("main", "movement"), left.witnesses)
        self.assertNotEqual(m.transition("adjacent", left, left)["routes"]["movement"]["verdict"], "READY")

    def test_cross_check_is_independent_of_diff_matching(self):
        old, new = samples(build("13.10"), build("13.11")).values()
        field = next(f for f in p.profiles(old.branch)["movement"].required if f.name == p.MOVE)
        old.fields.add(("main", field))
        new.fields.add(("main", field._replace(handle=5)))
        for s in (old, new):
            s.witnesses.add(("main", "movement"))
        rows = {"movement": dict(verdict="READY", reasons=[], witnesses=["main"])}
        with self.assertRaisesRegex(ValueError, "changed declaration"):
            m.verify_ready("adjacent", old, new, rows)
        new.issues.add("invalid_slot")
        with self.assertRaisesRegex(ValueError, "inconsistent ready"):
            m.verify_ready("adjacent", old, new, rows)

    def test_handle_evidence_does_not_substitute_expected_layout(self):
        doc = build("13.11")
        doc["net_field_export_groups"] = [dict(path=p.OWNER, fields=[
            dict(name="RoundInfos", handle=100, compatible_checksum=1)]),
            dict(path=p.team_state.TEAM, fields=[dict(name="241", handle=9, compatible_checksum=2)])]
        self.assertEqual(m.evidence(p.from_export(None, doc)), {"RoundInfos": [100], "team_code": [9]})

    def test_inconsistent_ready_fails_closed(self):
        data = samples(build("13.10"), build("13.11"))
        a, b = data.values()
        report = p.compare(a, b)
        report["routes"]["bookmarks"]["verdict"] = "READY"
        with patch.object(p, "compare", return_value=report), self.assertRaises(ValueError):
            m.matrix(data)


class MatrixCLI(TempDirTestCase):
    def test_recursive_discovery_and_duplicate_input(self):
        root = self.tmp()
        dirs = [root / name for name in ("export", "second", ".out.vrfkit-staging-1-2", ".out.vrfkit-previous-1-2")]
        for index, path in enumerate(dirs):
            path.mkdir()
            (path / "manifest.json").write_text(json.dumps(build(f"13.{index+8:02}")), encoding="utf-8")
        self.assertEqual(m.sources([root, dirs[0]]), dirs[:2])
        data = m.collect(dirs[:2], jobs=2)
        self.assertEqual(len(data), 2)
        self.assertEqual(m.matrix(data), m.matrix(m.collect(dirs[1::-1], jobs=1)))

    def test_explicit_snapshots_markdown_and_json(self):
        root = self.tmp()
        paths = []
        for version in ("13.09", "13.10", "13.11", "china-13.11"):
            path = root / (version + ".json")
            path.write_text(json.dumps(dict(build(version), source_file=str(root))), encoding="utf-8")
            paths.append(str(path))
        out = root / "report"
        self.assertEqual(m.main([*paths, "--out", str(out), "--format", "both", "--jobs", "2"]), 0)
        data = (root / "report.json").read_text(encoding="utf-8")
        md = (root / "report.md").read_text(encoding="utf-8")
        self.assertNotIn(str(root), data + md)
        self.assertIn("13.11 → china-13.11", md)
        self.assertEqual(len(json.loads(data)["transitions"]), 3)
        with redirect_stdout(StringIO()) as stream, redirect_stderr(StringIO()) as err:
            self.assertEqual(m.main(paths[::-1] + ["--progress"]), 0)
        self.assertNotIn(str(root), err.getvalue())
        self.assertIn("4/4", err.getvalue())
        self.assertEqual(stream.getvalue(), data)

    def test_partial_or_unrecognized_inputs_do_not_publish(self):
        root = self.tmp()
        paths = [root / "a.json", root / "b.json"]
        for path, version in zip(paths, ("11.06", "11.07")):
            path.write_text(json.dumps(build(version)), encoding="utf-8")
        out = root / "out"
        out.write_text("prior", encoding="utf-8")
        with redirect_stderr(StringIO()) as err:
            self.assertEqual(m.main([*map(str, paths), "--require-historical", "--out", str(out)]), 2)
            paths[1].write_text(json.dumps(build("11.07-debug")), encoding="utf-8")
            self.assertEqual(m.main([*map(str, paths), "--out", str(out)]), 2)
        self.assertNotIn(str(root), err.getvalue())
        self.assertEqual(out.read_text(encoding="utf-8"), "prior")

    def test_no_replays_and_invalid_parallelism(self):
        with self.assertRaises(ValueError):
            m.sources([self.tmp()])
        with self.assert_cli_rejected():
            m.main(["example", "--jobs", "0"])


if __name__ == "__main__":
    unittest.main()
