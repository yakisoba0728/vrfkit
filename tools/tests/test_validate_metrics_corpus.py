"""Guards for the metrics cross-validation run: one dead replay fails the run
even when another completes, and a previous run's output is never read as
this run's (see `fresh_dir`).
"""
import contextlib
import importlib.util
import io
import json
import sys
import unittest
from concurrent.futures import Future
from pathlib import Path
from unittest import mock


from support import (DEEP_JSON, TempDirTestCase, dangling_file, denied_listing, denied_stat,
                     refused_symlink, run_cli)
import validate_metrics_corpus as guard

OK = {"id": "a", "stage": "ok", "elapsed_s": 1.0, "sections": {"combat": "EXACT"}}


class FreshDirTests(TempDirTestCase):
    def test_a_stale_file_does_not_survive_into_the_next_run(self):
        parent = self.tmp()
        target = parent / "xval" / "some-id"
        target.mkdir(parents=True)
        stale = target / "metrics.json"
        stale.write_text('{"combat": "from the previous run"}',
                         encoding="utf-8")

        guard.fresh_dir(target)

        self.assertTrue(target.is_dir())
        self.assertFalse(stale.exists())

    def test_a_directory_that_does_not_exist_yet_is_created(self):
        parent = self.tmp()
        target = parent / "never" / "existed"
        guard.fresh_dir(target)
        self.assertTrue(target.is_dir())


class UnsafeReplayIdTests(TempDirTestCase):
    """An untrusted --only value must never become an rmtree target."""

    def setUp(self):
        self.root = self.tmp()
        self.enterContext(mock.patch.multiple(
            guard, REPO=self.root / "repo", EXPORTS=self.root / "references",
            VRF_DIR=self.root / "replays", VRFKIT=Path(sys.executable)))
        for directory in (guard.REPO, guard.EXPORTS, guard.VRF_DIR):
            directory.mkdir(parents=True)

    def _assert_rejected_without_deleting(self, replay_id: str, victim: Path):
        victim.mkdir(parents=True)
        sentinel = victim / "keep.txt"
        sentinel.write_text("owned by someone else", encoding="utf-8")

        result = guard.process(replay_id)

        self.assertEqual(result["stage"], "input", result)
        self.assertTrue(sentinel.is_file(), f"unsafe id deleted {sentinel}")

    def test_parent_traversal_is_rejected_before_output_cleanup(self):
        victim = guard.REPO / "out" / "outside"
        self._assert_rejected_without_deleting("../outside", victim)

    def test_absolute_replay_id_is_rejected_before_output_cleanup(self):
        victim = self.root / "absolute-victim"
        self._assert_rejected_without_deleting(str(victim.resolve()), victim)

    def test_missing_replay_and_reference_preserve_previous_outputs(self):
        export = guard.REPO / "out" / "xval" / "missing"
        bundle = guard.REPO / "out" / "xval_bundle" / "missing"
        for directory in (export, bundle):
            directory.mkdir(parents=True)
            (directory / "keep.txt").write_text("old complete run", encoding="utf-8")

        result = guard.process("missing")

        self.assertEqual(result["stage"], "input", result)
        self.assertTrue((export / "keep.txt").is_file())
        self.assertTrue((bundle / "keep.txt").is_file())


class ReferenceInputTests(TempDirTestCase):
    def setUp(self):
        root = self.tmp()
        self.reference = root / "exports" / "a" / "metrics.json"
        self.enterContext(mock.patch.multiple(
            guard, REPO=root / "repo", EXPORTS=root / "exports",
            VRF_DIR=root / "replays", VRFKIT=Path(sys.executable)))
        guard.VRF_DIR.mkdir(parents=True)
        self.reference.parent.mkdir(parents=True)
        (guard.VRF_DIR / "a.vrf").write_bytes(b"replay")

    def _process_reference(self, payload):
        if isinstance(payload, bytes):
            self.reference.write_bytes(payload)
        else:
            self.reference.write_text(payload, encoding="utf-8")
        return guard.process("a")

    def test_integer_overflow_is_an_input_failure(self):
        result = self._process_reference('{"x": ' + "9" * 5000 + "}")
        self.assertEqual(result["stage"], "input", result)
        self.assertIn("invalid reference", result["error"])

    def test_deep_nesting_is_an_input_failure(self):
        result = self._process_reference('{"x": ' + DEEP_JSON + "}")
        self.assertEqual(result["stage"], "input", result)
        self.assertIn("invalid reference", result["error"])

    def test_non_object_shapes_are_input_failures(self):
        for payload in ("[]", "null", '"text"', "1", "true"):
            with self.subTest(payload=payload):
                result = self._process_reference(payload)
                self.assertEqual(result["stage"], "input", result)
                self.assertEqual(result["error"], "reference is not an object")

    def test_invalid_utf8_is_an_input_failure(self):
        result = self._process_reference(b'{"x": "\xff"}')
        self.assertEqual(result["stage"], "input", result)
        self.assertIn("invalid reference", result["error"])


class FailureTests(unittest.TestCase):
    def test_a_run_where_everything_completed_has_no_failures(self):
        self.assertEqual(guard.failures([OK]), [])

    def test_a_replay_that_died_is_a_failure(self):
        results = [OK, {"id": "b", "stage": "export", "error": "boom"}]
        problems = guard.failures(results)
        self.assertEqual(len(problems), 1)
        self.assertIn("b", problems[0])
        self.assertIn("export", problems[0])

    def test_every_dead_replay_is_named_not_just_the_first(self):
        results = [{"id": "b", "stage": "export", "error": "boom"},
                   {"id": "c", "stage": "metrics", "error": "boom"}]
        self.assertEqual(len(guard.failures(results)), 2)


class _SyncPool:
    """Stands in for `ProcessPoolExecutor` and runs `submit()` in-process: the
    real pool re-imports the module in a fresh interpreter, where this test's
    patched globals (`guard.VRFKIT`, `guard.REPO`, ...) are invisible."""

    def __init__(self, max_workers=None):
        pass

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False

    def submit(self, fn, *args, **kwargs):
        fut = Future()
        try:
            fut.set_result(fn(*args, **kwargs))
        except BaseException as exc:  # pragma: no cover - defensive
            fut.set_exception(exc)
        return fut


class MainWiringTests(TempDirTestCase):
    """`failures()` is pinned on synthetic results above; these pin that
    `main()` calls it and acts on what it returns."""

    def setUp(self):
        root = self.tmp()
        self.root = root

        vrf_dir = root / "vrf"
        exports = root / "exports"
        vrf_dir.mkdir()
        exports.mkdir()

        # `sc.run` is patched below, so these are never executed; main()
        # only requires VRFKIT to exist.
        vrfkit, adapter, compute = (root / "vrfkit_stub.py", root / "adapter_stub.py",
                                    root / "compute_stub.py")
        vrfkit.touch()

        # `a` gets a source replay and a reference bundle -- the stub pipeline
        # completes it. `b` gets neither, so `process()` dies at the "input"
        # stage before any subprocess runs at all.
        (vrf_dir / "a.vrf").write_bytes(b"replay")
        (exports / "a").mkdir()
        (exports / "a" / "metrics.json").write_text(
            json.dumps({"combat": 1, "economy": 2}), encoding="utf-8")

        self.run_calls = []

        def run_stub(cmd, timeout=None):
            """Model successful external stages without executing platform code."""
            cmd = [str(part) for part in cmd]
            self.run_calls.append(cmd)
            if cmd[0] == str(vrfkit):
                Path(cmd[cmd.index("--out") + 1]).mkdir(parents=True, exist_ok=True)
            elif cmd[1] == str(adapter):
                Path(cmd[cmd.index("-o") + 1]).mkdir(parents=True, exist_ok=True)
            elif cmd[1] == str(compute):
                bundle = Path(cmd[2])
                (bundle / "metrics.json").write_text(
                    json.dumps({"combat": 1, "economy": 3}), encoding="utf-8")
            else:  # pragma: no cover - the assertions below name every stage
                self.fail(f"unexpected subprocess command: {cmd}")
            return 0, ""

        self._patches = [
            mock.patch.object(guard, "REPO", root),
            mock.patch.object(guard, "VRF_DIR", vrf_dir),
            mock.patch.object(guard, "EXPORTS", exports),
            mock.patch.object(guard, "VRFKIT", vrfkit),
            mock.patch.object(guard.cmb, "BUNDLE_TOOL", adapter),
            mock.patch.object(guard.cmb, "COMPUTE_METRICS", compute),
            mock.patch.object(guard.cmb.sc, "run", side_effect=run_stub),
            mock.patch.object(guard, "ProcessPoolExecutor", _SyncPool),
        ]
        for p in self._patches:
            p.start()
            self.addCleanup(p.stop)

    def run_main(self, only=("a", "b"), extra=(), encoding=None):
        only = [arg for r in only for arg in ("--only", r)]
        code, out, _ = run_cli(guard.main, "--jobs", "1", *extra, *only,
                               prog="validate_metrics_corpus.py", merged=True, encoding=encoding)
        return code, out

    def test_one_completed_replay_does_not_mask_a_dead_one(self):
        """`a` finishes and `b` never does: the run still fails."""
        code, output = self.run_main(only=("a", "b"))
        self.assertEqual(code, 1, output)
        self.assertIn("FAILED", output)
        self.assertIn("b", output)

    def test_a_worker_oserror_is_reported_per_replay(self):
        def process_stub(replay_id):
            if replay_id == "b":
                raise OSError("boom")
            return OK
        with mock.patch.object(guard, "process", side_effect=process_stub):
            code, output = self.run_main(only=("a", "b"))
        self.assertEqual(code, 1, output)
        self.assertIn("b  FAILED at worker", output)
        summary = json.loads(
            (self.root / "out" / "xval_summary.json").read_text(encoding="utf-8"))
        self.assertEqual([r["id"] for r in summary["replays"]], ["a"])

    def test_a_dying_sweep_cancels_the_replays_still_queued(self):
        queued = []

        class Pool(_SyncPool):
            def submit(self, fn, replay_id):
                future = Future()
                if not queued:
                    future.set_exception(KeyboardInterrupt())
                queued.append(future)
                return future

        with mock.patch.object(guard, "ProcessPoolExecutor", Pool), \
                mock.patch.object(guard, "as_completed", side_effect=iter), \
                self.assertRaises(KeyboardInterrupt):
            self.run_main(only=("a", "b", "c"))
        self.assertEqual([future.cancelled() for future in queued], [False, True, True])

    def test_a_section_that_changed_type_is_not_exact(self):
        for reference, ours in (("1", "1.0"), ("1", "true"), ('{"a": [0]}', '{"a": [false]}')):
            with self.subTest(reference=reference, ours=ours):
                (guard.EXPORTS / "a" / "metrics.json").write_text(f'{{"combat": {reference}}}', encoding="utf-8")
                with mock.patch.object(guard.cmb, "run_pipeline",
                                       return_value=(json.loads(f'{{"combat": {ours}}}'), "ok", "")):
                    self.assertEqual(guard.process("a")["sections"], {"combat": "differs"})

    def test_programming_errors_still_propagate(self):
        with mock.patch.object(guard, "process", side_effect=RuntimeError("unexpected")), \
                self.assertRaisesRegex(RuntimeError, "unexpected"):
            self.run_main(only=("a",))

    def test_missing_and_dangling_metrics_references_are_still_skipped(self):
        for name in ("missing", "dangling"):
            export = guard.EXPORTS / name
            export.mkdir()
            (guard.VRF_DIR / f"{name}.vrf").write_bytes(b"replay")
        with dangling_file(guard.EXPORTS / "dangling" / "metrics.json", self.root / "absent"):
            self.assertEqual(guard.discover(), ["a"])

    def test_discovery_matches_the_suffix_in_any_case_and_counts_references_without_a_replay(self):
        for name in ("b", "c"):
            (guard.EXPORTS / name).mkdir()
            (guard.EXPORTS / name / "metrics.json").write_text("{}", encoding="utf-8")
        (guard.VRF_DIR / "b.VRF").write_bytes(b"replay")
        printed = io.StringIO()
        with contextlib.redirect_stdout(printed):
            found = guard.discover()
        self.assertEqual(found, ["a", "b"])
        self.assertIn("references: 3, without replay: 1", printed.getvalue())
        self.assertEqual(guard.replay_path("b"), guard.VRF_DIR / "b.VRF")
        self.assertEqual(guard.replay_path("a"), guard.VRF_DIR / "a.vrf")

    def test_directories_are_not_replays(self):
        (guard.EXPORTS / "b").mkdir()
        (guard.EXPORTS / "b" / "metrics.json").write_text('{"combat":1}', encoding="utf-8")
        (guard.VRF_DIR / "b.vrf").mkdir()
        self.assertEqual(guard.discover(), ["a"])

    def test_ambiguous_suffixes_do_not_choose_an_input(self):
        (guard.EXPORTS / "b").mkdir()
        (guard.EXPORTS / "b" / "metrics.json").write_text('{"combat":1}', encoding="utf-8")
        first, second = guard.VRF_DIR / "b.VRF", guard.VRF_DIR / "b.Vrf"
        first.write_bytes(b"first")
        if second.exists():
            # A case-insensitive volume cannot hold both spellings at once.
            first.unlink()
            self.enterContext(mock.patch.object(guard, "find_replays", return_value=[first, second]))
        else:
            second.write_bytes(b"second")
        code, output = self.run_main(only=("b",))
        self.assertEqual(code, 2, output)
        self.assertIn("ambiguous", output)
        self.assertEqual(self.run_calls, [])
        exact = guard.VRF_DIR / "b.vrf"
        exact.write_bytes(b"canonical")
        with mock.patch.object(guard, "find_replays") as discover:
            self.assertEqual(guard.replay_path("b").name, "b.vrf")
            discover.assert_not_called()

    def test_discovery_uses_the_same_case_rule_as_requested_ids(self):
        (guard.VRF_DIR / "B.VRF").write_bytes(b"replay")
        (guard.EXPORTS / "b").mkdir()
        (guard.EXPORTS / "b" / "metrics.json").write_text('{"combat":1}', encoding="utf-8")
        with mock.patch.object(guard.os.path, "normcase", side_effect=lambda s: str(s).lower()):
            self.assertEqual(guard.discover(), ["a", "b"])
            self.assertTrue(guard.replay_path("b").samefile(guard.VRF_DIR / "B.VRF"))

    def test_discovery_denial_fails_cleanly_before_workers_or_summary(self):
        (guard.VRF_DIR / "b.vrf").write_bytes(b"replay")
        blocked = guard.EXPORTS / "b"
        blocked.mkdir()
        (blocked / "metrics.json").write_text("{}", encoding="utf-8")
        summary = self.root / "out" / "xval_summary.json"
        summary.parent.mkdir()
        original = b'{"previous": true}'
        for target in (blocked, blocked / "metrics.json", guard.EXPORTS, guard.VRF_DIR):
            deny = denied_listing if target in (guard.EXPORTS, guard.VRF_DIR) else denied_stat
            with self.subTest(target=target.name), deny(target):
                summary.write_bytes(original)
                self.run_calls.clear()
                code, output, _ = run_cli(guard.main, "--jobs", "1",
                                          prog="validate_metrics_corpus.py", merged=True)
                self.assertEqual(code, 2, output)
                self.assertIn("FAILED", output)
                self.assertNotIn("Traceback", output)
                self.assertNotIn("replays compared", output)
                self.assertEqual(summary.read_bytes(), original)
                self.assertEqual(self.run_calls, [])

    def test_overflowing_reference_does_not_abort_other_replays(self):
        (guard.VRF_DIR / "b.vrf").write_bytes(b"replay")
        (guard.EXPORTS / "b").mkdir()
        (guard.EXPORTS / "b" / "metrics.json").write_text(
            '{"x": ' + "9" * 5000 + "}", encoding="utf-8")
        code, output = self.run_main(only=("a", "b"))
        self.assertEqual(code, 1, output)
        self.assertIn("b  FAILED at input", output)
        self.assertIn("a  1/2 exact", output)
        summary = json.loads(
            (self.root / "out" / "xval_summary.json").read_text(encoding="utf-8"))
        self.assertEqual([r["id"] for r in summary["replays"]], ["a"])

    def test_no_sections_to_compare_on_either_side_is_a_failure(self):
        reference = guard.EXPORTS / "a" / "metrics.json"
        good = {"combat": {"kills": 0}}
        for ref, ours in (({}, {}), ({"source": "a"}, good), (good, {"source": "a"})):
            with (self.subTest(reference=ref, ours=ours),
                  mock.patch.object(guard.cmb, "run_pipeline", return_value=(ours, "ok", ""))):
                reference.write_text(json.dumps(ref), encoding="utf-8")
                code, output = self.run_main(("a",))
                self.assertEqual(code, 1, output)
                self.assertIn("no metric sections", output)
                self.assertFalse((self.root / "out" / "xval_summary.json").exists())

    def test_the_expected_section_list_must_be_nonempty_and_distinct(self):
        pinned = self.root / "pinned.json"
        for names in ([], ["combat", "combat"], ["  "], ["source"]):
            with self.subTest(names=names):
                pinned.write_text(json.dumps({"always_exact": names}), encoding="utf-8")
                code, output = self.run_main(("a",), ["--expect-exact", pinned])
                self.assertEqual(code, 2, output)
                self.assertIn("always_exact", output)
                self.assertEqual(self.run_calls, [])

    def test_work_directories_cannot_delete_a_reference_or_source(self):
        export, bundle = guard.work_dirs("a")
        for name, path, file, raw in (("EXPORTS", export.parent, export / "metrics.json", b'{"combat":1}'),
                                      ("VRF_DIR", bundle, bundle / "a.vrf", b"preserve")):
            with self.subTest(name=name), mock.patch.object(guard, name, path):
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_bytes(raw)
                result = guard.process("a")
                self.assertEqual(result["stage"], "input", result)
                self.assertEqual(file.read_bytes(), raw)
                self.assertEqual(self.run_calls, [])

    def test_a_linked_worker_path_is_refused_before_any_other_output_is_cleared(self):
        export, bundle = guard.work_dirs("a")
        export.mkdir(parents=True)
        previous = export / "keep"
        previous.write_bytes(b"previous")
        other = bundle.with_name("other")
        other.mkdir(parents=True)
        with refused_symlink(bundle, other, "lstat", directory=True):
            result = guard.process("a")
        self.assertEqual(result["stage"], "input")
        self.assertIn("linked work directory", result["error"])
        self.assertEqual(previous.read_bytes(), b"previous")
        self.assertEqual(self.run_calls, [])

    def test_one_worker_cannot_delete_another_replays_linked_reference(self):
        export, _ = guard.work_dirs("a")
        export.mkdir(parents=True)
        (guard.EXPORTS / "b").mkdir()
        (guard.VRF_DIR / "b.vrf").write_bytes(b"replay")
        source = export / "other.json"
        source.write_bytes(b'{"combat":1}')
        with refused_symlink(guard.EXPORTS / "b" / "metrics.json", source, "resolve"):
            code, output = self.run_main(("a", "b"))
        self.assertEqual(code, 2, output)
        self.assertIn("input overlaps a work directory", output)
        self.assertEqual(source.read_bytes(), b'{"combat":1}')
        self.assertEqual(self.run_calls, [])

    def test_pinned_summary_alias_is_refused_before_work_starts(self):
        out = self.root / "out"
        (out / "nested").mkdir(parents=True)
        pinned = out / "xval_summary.json"
        original = b'{"always_exact": ["economy"]}'
        pinned.write_bytes(original)
        for alias in (pinned, out / "nested" / ".." / pinned.name):
            with self.subTest(alias=alias):
                code, output = self.run_main(("a",), ["--expect-exact", alias])
                self.assertEqual(code, 2, output)
                self.assertIn("aliases the output summary", output)
                self.assertEqual(pinned.read_bytes(), original)
                self.assertFalse((out / "xval").exists())
                self.assertEqual(self.run_calls, [])

    def test_pinned_file_in_either_work_directory_is_preserved(self):
        for name in ("xval", "xval_bundle"):
            with self.subTest(name=name):
                pinned = self.root / "out" / name / "a" / "nested" / "pinned.json"
                pinned.parent.mkdir(parents=True)
                original = b'{"always_exact": ["combat"]}'
                pinned.write_bytes(original)
                code, output = self.run_main(("a",), ["--expect-exact", pinned])
                self.assertEqual(code, 2, output)
                self.assertIn("inside a work directory", output)
                self.assertEqual(pinned.read_bytes(), original)
                self.assertEqual(self.run_calls, [])

    def test_windows_rejects_alias_names_and_oversized_process_pools_before_work(self):
        with mock.patch.object(guard.sys, "platform", "win32"):
            for name in ("a.", "NUL", "COM1.txt", "aux.data"):
                with self.subTest(name=name):
                    code, output = self.run_main((name,))
                    self.assertEqual(code, 2, output)
                    self.assertIn("invalid replay id", output)
            with self.assertRaises(SystemExit) as raised:
                self.run_main(("a",), ["--jobs", "62"])
            self.assertEqual(raised.exception.code, 2)
        self.assertFalse(self.run_calls)

    def test_invalid_pool_or_negative_limit_fails_before_work(self):
        for key, value in (("--limit", "-1"), ("--jobs", "-1"), ("--jobs", "0")):
            with self.subTest(key=key, value=value):
                with self.assertRaises(SystemExit) as raised:
                    self.run_main(extra=[key, value])
                self.assertEqual(raised.exception.code, 2)
                self.assertFalse(self.run_calls)

    def test_zero_limit_fails_before_workers_or_summary(self):
        code, output = self.run_main(extra=["--limit", "0"])
        self.assertEqual(code, 2, output)
        self.assertIn("no replays", output)
        self.assertFalse(self.run_calls)
        self.assertFalse((self.root / "out" / "xval_summary.json").exists())

    def test_deduplicate_before_limit_and_keep_requested_order(self):
        code, output = self.run_main(("a", "a", "b"), ["--limit", "2"])
        self.assertEqual(code, 1, output)
        self.assertIn("b  FAILED", output)
        self.assertEqual(len(self.run_calls), 3)

    def test_missing_section_differs_from_explicit_null_in_either_direction(self):
        reference = guard.EXPORTS / "a" / "metrics.json"
        reference.write_text('{"reference_only":null,"both":null}', encoding="utf-8")
        ours = {"output_only": None, "both": None}
        with mock.patch.object(guard.cmb, "run_pipeline", return_value=(ours, "ok", "")):
            result = guard.process("a")
        self.assertEqual(result["sections"], {
            "reference_only": "differs", "output_only": "differs", "both": "EXACT"})

    def test_a_section_expected_exact_that_is_not_fails_the_run(self):
        """`combat` is EXACT and `economy` differs; `rounds` was never produced."""
        pinned = self.root / "expected.json"
        for expected, code in ((["combat"], 0), (["combat", "economy"], 1), (["rounds"], 1),
                               ("combat", 2), ([{"combat": 1}], 2)):
            with self.subTest(expected=expected):
                pinned.write_text(json.dumps({"always_exact": expected}), encoding="utf-8")
                got, output = self.run_main(("a",), ["--expect-exact", str(pinned)])
                self.assertEqual(got, code, output)

    def test_summary_writes_and_reports_an_unencodable_path_on_a_strict_console(self):
        repo = self.root / "\uacb0\uacfc"
        with mock.patch.object(guard, "REPO", repo):
            code, output = self.run_main(only=("a",), encoding="cp1252")
        self.assertEqual(code, 0, output)
        self.assertTrue((repo / "out" / "xval_summary.json").is_file())
        self.assertIn("\\uacb0\\uacfc", output)

    def test_all_replays_completing_exits_zero(self):
        code, output = self.run_main(only=("a",))
        self.assertEqual(code, 0, output)
        export_dir = self.root / "out" / "xval" / "a"
        bundle_dir = self.root / "out" / "xval_bundle" / "a"
        self.assertEqual(
            self.run_calls,
            [
                [str(guard.VRFKIT), "export", str(guard.VRF_DIR / "a.vrf"),
                 "--out", str(export_dir)],
                [sys.executable, str(guard.cmb.BUNDLE_TOOL), str(export_dir), "-o",
                 str(bundle_dir)],
                [sys.executable, str(guard.cmb.COMPUTE_METRICS), str(bundle_dir)],
            ],
        )


class ValplayEnvTests(TempDirTestCase):
    def _run(self, env):
        root = self.tmp()
        spec = importlib.util.spec_from_file_location("iso_xval", guard.__file__)
        mod = importlib.util.module_from_spec(spec)
        with mock.patch.dict("os.environ", {} if env is None else {"VRFKIT_VALPLAY_DIR": env},
                             clear=env is None), contextlib.chdir(root):
            spec.loader.exec_module(mod)
            with mock.patch.multiple(mod, REPO=root, VRFKIT=Path(sys.executable),
                                     ProcessPoolExecutor=_SyncPool), \
                    mock.patch.object(mod, "process", return_value=OK) as process:
                code, out, _ = run_cli(mod.main, "--jobs", "1", "--only", "a",
                                       prog="validate_metrics_corpus.py", merged=True)
        return code, out, process

    def test_valplay_env_blank_rejects_only_before_workers_but_dot_is_valid(self):
        for env, expected in ((None, 2), ("", 2), ("   ", 2), (".", 0)):
            with self.subTest(env=env):
                code, out, process = self._run(env)
                self.assertEqual((code, process.called), (expected, expected == 0), out)
                if expected == 2:
                    self.assertIn("VRFKIT_VALPLAY_DIR", out)
