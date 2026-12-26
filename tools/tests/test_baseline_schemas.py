import json
import re
import sys
from pathlib import Path
from unittest.mock import patch

from support import DEEP_JSON, TempDirTestCase, denied_listing, run_cli
import check_baseline_schemas as schemas


class BaselineSchemaTests(TempDirTestCase):
    def test_focus_and_native_movement_counts_are_required_in_committed_baselines(self):
        names = ("route_children_focus_projectiles", "focus_projectiles_empty_trailers",
                 "focus_projectiles_declaration_refusals", *schemas.sc.ABILITY_EFFECT_LOCATIONS_COUNTERS,
                 *schemas.sc.MOVEMENT_COUNTERS)
        for baseline in ("export_02d4d478.json", "checkpoint_02d4d478.json"):
            path = schemas.BASELINES / baseline
            data = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(schemas.validate_export_baseline(path, data), [])
            prefixes = ("", "cp_") if baseline.startswith("checkpoint_") else ("",)
            for key in (prefix + name for prefix in prefixes for name in names):
                with self.subTest(baseline=baseline, key=key):
                    missing = json.loads(json.dumps(data))
                    del missing["counters"][key]
                    self.assertIn(key, " ".join(schemas.validate_export_baseline(path, missing)))

    def test_committed_baselines_are_schema_valid_and_cross_consistent(self):
        self.assertEqual(schemas.validate_repository(), [])

    def test_cli_reports_every_problem_on_a_redirected_windows_console(self):
        code, out, err = run_cli(schemas.main, prog="check_baseline_schemas")
        self.assertEqual((code, err), (0, ""))
        self.assertIn(f"{len(schemas.KNOWN_BASELINES)} committed baselines", out)
        for name, expected in (("unknown.json", "unknown.json"), ("결과.json", r"\uacb0\uacfc.json")):
            with self.subTest(name=name), patch.object(schemas, "validate_repository",
                                                      return_value=["drift", f"bad baseline {name}"]):
                code, out, err = run_cli(schemas.main, prog="check_baseline_schemas", encoding="cp1252")
                self.assertEqual((code, out), (1, ""))
                self.assertIn("FAILED: 2", err)
                self.assertIn("drift", err)
                self.assertIn(expected, err)

    def test_obsolete_movement_contract_is_named_and_refused(self):
        for name in ("export_02d4d478.json", "checkpoint_02d4d478.json"):
            path = schemas.BASELINES / name
            prefixes = ("", "cp_") if name.startswith("checkpoint_") else ("",)
            for prefix in prefixes:
                with self.subTest(name=name, prefix=prefix):
                    data = json.loads(path.read_text(encoding="utf-8"))
                    for key in schemas.sc.MOVEMENT_COUNTERS:
                        del data["counters"][prefix + key]
                    data["counters"].update(
                        dict.fromkeys((prefix + key for key in schemas.sc.LEGACY_MOVEMENT_COUNTERS), 0))
                    problems = " ".join(schemas.validate_export_baseline(path, data))
                    self.assertIn("obsolete movement counter contract", problems)
                    # A single legacy key beside the current set is refused too.
                    data = json.loads(path.read_text(encoding="utf-8"))
                    data["counters"][prefix + "movement_envelope_trailers"] = 0
                    problems = " ".join(schemas.validate_export_baseline(path, data))
                    self.assertIn("obsolete movement counter contract", problems)

    def test_an_export_without_a_measured_sha256_fails(self):
        for digest in (None, "not-measured"):
            with self.subTest(digest=digest):
                record = {"rows": 0, "bytes": 0}
                if digest is not None:
                    record["sha256"] = digest
                data = {"replay": "sample.vrf",
                        "counters": {key: 0 for key in schemas.MAIN_COUNTERS},
                        "parquet": {name: dict(record) for name in schemas.MAIN_PARQUET}}
                problems = schemas.validate_export_baseline(Path("export_sample.json"), data)
                self.assertTrue(any("sha256" in problem for problem in problems), problems)

    def test_checkpoint_baseline_requires_actor_and_guid_tables_and_counters(self):
        data = {
            "replay": "sample.vrf",
            "counters": {key: 0 for key in schemas.MAIN_COUNTERS | schemas.CHECKPOINT_ONLY_COUNTERS},
            "parquet": {
                name: {"rows": 0, "bytes": 0, "sha256": "a" * 64}
                for name in (*schemas.MAIN_PARQUET, *schemas.CHECKPOINT_PARQUET_FILES)
            },
        }
        path = Path("checkpoint_sample.json")
        self.assertEqual(schemas.validate_export_baseline(path, data), [])

        missing_table = json.loads(json.dumps(data))
        del missing_table["parquet"]["checkpoint_actors"]
        problems = schemas.validate_export_baseline(path, missing_table)
        self.assertTrue(any("checkpoint_actors" in problem for problem in problems), problems)

        missing_counter = json.loads(json.dumps(data))
        del missing_counter["counters"]["cp_net_guid_rows_written"]
        problems = schemas.validate_export_baseline(path, missing_counter)
        self.assertTrue(any("cp_net_guid_rows_written" in problem for problem in problems), problems)

    def test_every_metrics_build_has_a_corpus_baseline(self):
        self.assertLessEqual(set(schemas.BUILDS), set(schemas.CORPUS_BUILDS))

    def test_regional_builds_name_their_baseline_and_branch(self):
        self.assertEqual(schemas.corpus_baseline_name("13.11"), "build_1311.json")
        self.assertEqual(schemas.corpus_baseline_name("china-13.11"), "build_china_1311.json")
        self.assertEqual(schemas.CORPUS_BASELINES["china-13.11"], "build_china_1311.json")
        self.assertIn("build_china_1311.json", schemas.KNOWN_BASELINES)
        china = json.loads((schemas.BASELINES / "build_china_1311.json").read_text(encoding="utf-8"))
        self.assertEqual(list(china["branches"]), ["++Ares-Core+release-china-13.11"])

    def test_every_registered_build_has_a_corpus_baseline(self):
        lib = (schemas.REPO / "crates" / "vrf-transform" / "src" / "lib.rs").read_text(encoding="utf-8")
        registered = re.findall(r'^\s+V\w+ \w+ "([^"]+)" 0x', lib, re.MULTILINE)
        self.assertGreater(len(registered), 28, registered)
        self.assertEqual(sorted(registered), sorted(schemas.CORPUS_BUILDS))
        for build in registered:
            self.assertTrue((schemas.BASELINES / schemas.CORPUS_BASELINES[build]).is_file(), build)

    def test_a_regional_baseline_for_the_wrong_branch_fails(self):
        root = self._copy_baselines()
        (root / "build_china_1311.json").write_bytes((root / "build_1311.json").read_bytes())
        problems = schemas.validate_repository(root)
        self.assertIn("build_china_1311.json: branch does not identify build china-13.11", problems)

    def test_a_missing_or_wrong_build_corpus_baseline_fails(self):
        root = self._copy_baselines()
        (root / "build_1106.json").unlink()
        problems = schemas.validate_repository(root)
        self.assertIn("missing committed baselines: build_1106.json", problems)

        (root / "build_1106.json").write_bytes((root / "build_1107.json").read_bytes())
        problems = schemas.validate_repository(root)
        self.assertIn("build_1106.json: branch does not identify build 11.06", problems)

    def test_each_disagreement_between_baselines_is_reported(self):
        def corpus_total(doc):
            doc["totals"]["blocks"] += 1

        def corpus_branch(doc):
            doc["branches"] = {name: n + 1 for name, n in doc["branches"].items()}

        def replay(doc):
            doc["replay"] = "other.vrf"

        def counter(doc):
            doc["counters"]["content_blocks"] += 1

        def parquet(doc):
            doc["parquet"]["fields"]["rows"] += 1

        def metrics(build):
            return lambda doc: doc["replays"].update({build: "other.vrf"})

        self.assertIn("12.10", schemas.BUILDS)
        for name, change, problem in (
                ("build_1311.json", corpus_total, "build_1311.json: totals do not sum per_file entries"),
                ("build_1311.json", corpus_branch, "build_1311.json: branches do not count per_file entries"),
                ("checkpoint_02d4d478.json", replay, "export/checkpoint baselines name different replays"),
                ("checkpoint_02d4d478.json", counter, "export/checkpoint counter content_blocks disagrees"),
                ("checkpoint_02d4d478.json", parquet, "export/checkpoint fields.parquet disagrees"),
                ("bench.json", replay, "bench/export baselines name different replays"),
                ("metrics_builds.json", metrics("12.10"), "metrics/build baseline replay disagrees for 12.10"),
                ("metrics_builds.json", metrics("13.01"), "metrics/export baseline replay disagrees for 13.01")):
            with self.subTest(problem=problem):
                root = self._copy_baselines()
                doc = json.loads((root / name).read_text(encoding="utf-8"))
                change(doc)
                (root / name).write_text(json.dumps(doc), encoding="utf-8")
                self.assertIn(problem, schemas.validate_repository(root))

    def test_a_listing_failure_explains_why_no_baseline_was_checked(self):
        root = self.tmp()
        with denied_listing(root):
            problems = schemas.validate_repository(root)
        self.assertIn("cannot list", " ".join(problems))

    def test_unknown_baseline_json_fails_closed(self):
        root = self.tmp()
        (root / "unvalidated.json").write_text("{}", encoding="utf-8")
        (root / "extra.JSON").write_text("{}", encoding="utf-8")
        problems = schemas.validate_repository(root)
        self.assertTrue(any("extra.JSON" in p and "unknown" in p for p in problems), problems)
        self.assertTrue(any("unvalidated.json" in p and "unknown" in p for p in problems),
                        problems)

    def test_bench_rejects_boolean_timing_and_non_replay_name(self):
        problems = schemas.validate_bench_baseline(
            Path("bench.json"), {"export": True, "replay": 7}
        )
        self.assertTrue(any("export" in p for p in problems), problems)
        self.assertTrue(any("replay" in p for p in problems), problems)

    def test_bench_accepts_the_checkpoint_slot_and_no_other_key(self):
        """Key sets are compared for equality, not as a subset."""
        base = {"export": 1.0, "replay": "m.vrf"}
        bench = Path("bench.json")
        self.assertEqual(schemas.validate_bench_baseline(
            bench, dict(base, export_checkpoints=2.0)), [])
        problems = schemas.validate_bench_baseline(bench, dict(base, export_checkpoints=0.0))
        self.assertIn("export_checkpoints must be a positive finite float", " ".join(problems))
        problems = schemas.validate_bench_baseline(bench, dict(base, export_debug=2.0))
        self.assertIn("export_debug", " ".join(problems))

    def test_metrics_reject_wrong_replay_and_negative_or_wrong_typed_values(self):
        metrics = json.loads(
            (schemas.BASELINES / "metrics_builds.json").read_text(encoding="utf-8")
        )
        metrics["replays"]["12.10"] = 12
        metrics["metrics"]["12.11"]["kills"] = -1
        metrics["metrics"]["13.00"]["players"] = 1.5
        metrics["metrics"]["13.01"]["damage_dealt"] = "24139.22"
        metrics["metrics"]["13.02"]["team_score"] = {"Blue": 13, "Red": True}

        problems = schemas.validate_metrics_baseline(
            Path("metrics_builds.json"), metrics
        )

        joined = "\n".join(problems)
        for expected in ("replays.12.10", "kills", "players", "damage_dealt",
                         "team_score.Red"):
            self.assertIn(expected, joined)

    def test_invalid_replay_labels_cannot_pass_the_suffix_check(self):
        for name in (".vrf", "sub/.vrf", "sub\\.VRF", "bad\0name.vrf", "x.vrf/"):
            with self.subTest(name=name):
                self.assertTrue(schemas.validate_bench_baseline(
                    Path("bench.json"), {"export": 1.0, "replay": name}))

    def test_replay_extensions_match_case_insensitive_discovery(self):
        for filename, validate, section in (
                ("bench.json", schemas.validate_bench_baseline, "replay"),
                ("export_02d4d478.json", schemas.validate_export_baseline, "replay"),
                ("metrics_builds.json", schemas.validate_metrics_baseline, "replays"),
                ("build_1311.json", schemas.validate_corpus_baseline, "per_file")):
            path = schemas.BASELINES / filename
            data = json.loads(path.read_text(encoding="utf-8"))
            if section == "replay":
                data["replay"] = "sample.VrF"
            elif section == "replays":
                data[section][next(iter(data[section]))] = "sample.VrF"
            else:
                data[section]["sample.VrF"] = data[section].pop(next(iter(data[section])))
            with self.subTest(file=filename):
                self.assertEqual(validate(path, data), [])

    def _corpus_baseline(self):
        entry = dict.fromkeys(schemas.CORPUS_TOTALS, 1)
        return {"corpus": "sample", "branches": {"release": 1}, "totals": entry,
                "per_file": {"sample.vrf": dict(entry, branch="release", rate="100.000000")}}

    def test_export_counters_and_parquet_sizes_are_u64_counts(self):
        path = schemas.BASELINES / "export_02d4d478.json"
        data = json.loads(path.read_text(encoding="utf-8"))
        for record, key in ((data["counters"], "chunks"), (data["parquet"]["fields"], "rows"),
                            (data["parquet"]["fields"], "bytes")):
            for n in (2**64, -1, True, False, 1.0, 0, 2**64 - 1):
                with self.subTest(key=key, n=n):
                    record[key] = n
                    problems = schemas.validate_export_baseline(path, data)
                    self.assertEqual(bool(problems), type(n) is not int or not 0 <= n < 2**64, problems)

    def test_corpus_per_file_counts_are_u64_and_totals_stay_unbounded(self):
        path = Path("build_sample.json")
        for key in schemas.CORPUS_TOTALS:
            data = self._corpus_baseline()
            entry = data["per_file"]["sample.vrf"]
            entry[key] = data["totals"][key] = 2**64
            problems = schemas.validate_corpus_baseline(path, data)
            self.assertIn(f"sample.vrf.{key}", " ".join(problems))
            entry[key] -= 1
            data["per_file"]["second.vrf"] = dict(entry)
            data["branches"]["release"] = 2
            data["totals"] = {k: 2 * entry[k] for k in schemas.CORPUS_TOTALS}
            self.assertEqual(schemas.validate_corpus_baseline(path, data), [])

    def test_corpus_requires_oracle_evidence_and_exact_decimal_percentages(self):
        path = Path("build_sample.json")
        for key, invalid in (("blocks", 0), ("branch", " "), ("branch", "two branches"),
                             ("rate", "100.00000000000000000000001"), ("rate", "-1e-400"),
                             ("rate", "1e1"), ("rate", "9_9"), ("rate", " 100")):
            data = self._corpus_baseline()
            data["per_file"]["sample.vrf"][key] = invalid
            if key == "blocks":
                data["totals"][key] = invalid
            if key == "branch":
                data["branches"] = {invalid: 1}
            with self.subTest(key=key, invalid=invalid):
                problems = schemas.validate_corpus_baseline(path, data)
                self.assertIn(f"sample.vrf.{key}", " ".join(problems))
        for rate in ("100.000000", "99.999999999999999999", "0", "0.0"):
            data = self._corpus_baseline()
            data["per_file"]["sample.vrf"]["rate"] = rate
            with self.subTest(valid=rate):
                self.assertEqual(schemas.validate_corpus_baseline(path, data), [])

    def test_corpus_rate_must_be_a_percentage_string(self):
        data = self._corpus_baseline()
        for rate in (True, False, 100, 100.0, None, "not-a-rate"):
            with self.subTest(rate=rate):
                data["per_file"]["sample.vrf"]["rate"] = rate
                problems = schemas.validate_corpus_baseline(Path("build_sample.json"), data)
                self.assertIn("rate is not a percentage", " ".join(problems))

    def test_corpus_totals_and_branches_are_nonnegative_integers(self):
        for section, key in (("totals", "blocks"), ("branches", "release")):
            for value in (True, False, 1.0, -1):
                data = self._corpus_baseline()
                data[section][key] = value
                problems = schemas.validate_corpus_baseline(Path("build_sample.json"), data)
                self.assertIn(f"{section}.{key}", " ".join(problems))

    def test_corpus_rejects_incomplete_or_malformed_aggregate_maps(self):
        path = Path("build_sample.json")
        for section in ("totals", "branches"):
            for invalid in (None, [], {}):
                with self.subTest(section=section, invalid=invalid):
                    data = self._corpus_baseline()
                    if invalid is None:
                        del data[section]
                    else:
                        data[section] = invalid
                    problems = "\n".join(schemas.validate_corpus_baseline(path, data))
                    if invalid is None or invalid == []:
                        expected = f"{section} must be an object"
                    elif section == "totals":
                        expected = "keys are []"
                    else:
                        expected = "branches do not count per_file entries"
                    self.assertIn(expected, problems)

    def _copy_baselines(self) -> Path:
        root = self.tmp()
        for path in schemas.BASELINES.glob("*.json"):
            (root / path.name).write_bytes(path.read_bytes())
        return root

    def test_invalid_objects_do_not_hide_other_cross_file_problems(self):
        root = self._copy_baselines()
        cases = {
            "export_02d4d478.json": dict(counters=[], parquet=None),
            "checkpoint_02d4d478.json": dict(counters=[1], parquet=[]),
            "metrics_builds.json": dict(replays={"12.10": 12, "13.01": None}, metrics=[]),
            "build_1311.json": dict(per_file=[{}], branches=[], totals=[]),
            "build_1106.json": dict(branches={}),
            "bench.json": dict(replay="other.vrf"),
        }
        for name, changes in cases.items():
            path = root / name
            data = json.loads(path.read_text(encoding="utf-8"))
            path.write_text(json.dumps(data | changes), encoding="utf-8", newline="\n")
        problems = "\n".join(schemas.validate_repository(root))
        for expected in ("export_02d4d478.json: counters", "checkpoint_02d4d478.json: counters",
                         "export_02d4d478.json: parquet", "checkpoint_02d4d478.json: parquet",
                         "metrics must be an object", "replays.12.10 must name", "replays.13.01 must name",
                         "per_file must be an object", "totals must be an object", "branches must be an object",
                         "build_1106.json: branch does not identify build 11.06",
                         "bench/export baselines name different replays"):
            self.assertIn(expected, problems)

    def test_overflowing_corpus_rate_is_not_a_percentage(self):
        path = schemas.BASELINES / "build_1311.json"
        data = json.loads(path.read_text(encoding="utf-8"))
        next(iter(data["per_file"].values()))["rate"] = 10**400
        self.assertIn("rate is not a percentage", "\n".join(schemas.validate_corpus_baseline(path, data)))

    def test_bad_json_is_reported_alongside_other_problems(self):
        root = self.tmp()
        cases = {"nested": DEEP_JSON,
                 "duplicate": '{"export":1,"export":2}', "overflow": '{"export":1e999}'}
        limit = sys.get_int_max_str_digits()
        if 0 < limit <= 100000:
            cases["huge"] = "9" * (limit + 1)
        for name, payload in cases.items():
            (root / (name + ".json")).write_text(payload, encoding="utf-8", newline="\n")
        problems = "\n".join(schemas.validate_repository(root))
        for name in cases:
            self.assertIn(f"{name}.json: invalid JSON:", problems)
        self.assertIn("missing committed baselines", problems)
