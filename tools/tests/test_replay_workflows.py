"""Round-scoped replay views and incremental export safety."""
import contextlib
import io
import json
import math
import os
import shutil
import signal
import subprocess
from pathlib import Path
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import DEEP_JSON, TempDirTestCase, denied_listing, denied_lstat, run_cli
from atomic_io import export_inputs, sha256_file
import export_replays as batch
import replay_timeline as timeline


class TimelineTests(TempDirTestCase):
    def test_round_context_before_window_and_physical_indices(self):
        root = self.tmp()
        pq.write_table(pa.table({"time1": [25, 10, 20, 30], "word0": [1, 4, 2, 5],
                                 "word1": [3, None, None, None],
                                 "group": ["characterDeath", "roundStarted", "spikePlanted", "roundStarted"]}),
                       root / "events.parquet")
        values = {"time_ms": [24, 21, 22, 30], "packet_id": [1, 2, 3, 4],
                  "character_net_guid": [1, 1, 2, 1]}
        pq.write_table(pa.table({k: values.get(k, [0] * 4) for k in timeline.MOVEMENT}),
                       root / "movement.parquet")
        doc = timeline.build(root, 20, 30, pawn=1)
        self.assertEqual([(e["kind"], e["round_number"], e["source_index"]) for e in doc["timeline"]],
                         [("spikePlanted", 4, 2), ("characterDeath", 4, 0)])
        self.assertEqual([e["source_index"] for e in doc["movement"]], [1, 0])
        with self.assertRaises(ValueError):
            timeline.build(root, 20, 20)

    def test_rejects_source_overwrite(self):
        root = self.tmp()
        source = root / "events.parquet"
        pq.write_table(pa.table({"time1": [0], "word0": [1], "word1": [0], "group": ["roundStarted"]}), source)
        before = source.read_bytes()
        code, _, err = run_cli(timeline.main, "--export", root, "--out", source)
        self.assertEqual(code, 1)
        self.assertIn("output aliases an input", err)
        self.assertEqual(source.read_bytes(), before)

    def test_bad_movement_keeps_the_previous_report(self):
        root = self.tmp()
        pq.write_table(pa.table({"time1": [0], "word0": [1], "word1": [0], "group": ["roundStarted"]}),
                       root / "events.parquet")
        out = root / "report"
        out.write_bytes(b"previous")
        for bad, reason in (({"character_net_guid": "1"}, "FAILED:"),
                            ({"pos_z": float("inf")}, "movement row 0")):
            with self.subTest(bad=bad):
                row = dict.fromkeys(timeline.MOVEMENT, 1)
                pq.write_table(pa.Table.from_pylist([row | bad]), root / "movement.parquet")
                code, _, err = run_cli(timeline.main, "--export", root, "--out", out, "--pawn", 1)
                self.assertEqual(code, 1)
                self.assertIn(reason, err)
                self.assertEqual(out.read_bytes(), b"previous")

    def test_a_table_name_is_never_written_over_with_json(self):
        root = self.tmp()
        pq.write_table(pa.table({"time1": [0], "word0": [1], "word1": [0], "group": ["roundStarted"]}),
                       root / "events.parquet")
        derived = root / "combat.parquet"
        derived.write_bytes(b"derived table")
        for out in (derived, root / "checkpoint_fields.parquet"):  # existing view, absent input
            with self.subTest(out=out.name):
                code, _, err = run_cli(timeline.main, "--export", root, "--out", out)
                self.assertEqual(code, 1)
                self.assertIn("output aliases an input", err)
        self.assertEqual(derived.read_bytes(), b"derived table")
        self.assertFalse((root / "checkpoint_fields.parquet").exists())

    def test_missing_input_diagnostic_escapes_paths_on_a_restricted_console(self):
        root = self.tmp()
        code, _, err = run_cli(timeline.main, "--export", root / "\uacb0\uacfc",
                               "--out", root / "out", encoding="cp1252")
        self.assertEqual(code, 1)
        self.assertIn(r"\uacb0\uacfc", err)


def child_process(waits):
    child = mock.MagicMock()
    child.__enter__.return_value = child
    child.wait.side_effect = waits
    return child


def report(corpus, files=1, excluded=0, exported=0, unchanged=0, failed=0):
    """The two summary lines of one export_replays pass."""
    return (f"corpus scope: {files} .vrf file(s) under {corpus} (top-level only); "
            f"{excluded} more in subdirectories excluded; 0 linked directories not followed\n"
            f"exported {exported} / unchanged {unchanged} / failed {failed}\n")


class BatchTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()
        self.corpus = self.root / "inputs"
        self.corpus.mkdir()
        self.replay = self.corpus / "match.vrf"
        self.replay.write_bytes(b"one")
        self.exe = self.root / "vrfkit"
        self.exe.write_bytes(b"exe")
        self.out = self.root / "result"
        self.args = ["--corpus", self.corpus, "--exe", self.exe, "--out", self.out,
                     "--low-resource", "--checkpoints"]

    def child(self, command, cancel):
        self.assertIn("--low-resource", command)
        self.assertIn("--checkpoints", command)
        self.assertIn(str(cancel), command)
        export = Path(command[command.index("--out") + 1])
        export.mkdir()
        for path in export_inputs(export):
            path.write_bytes(b"table")
        return 0

    def test_every_pass_states_its_scope_and_counts_zeros_included(self):
        with mock.patch.object(batch, "run_child", side_effect=self.child):
            for counts in ({"exported": 1}, {"unchanged": 1}):
                with self.subTest(counts=counts):
                    out = run_cli(batch.main, *self.args)
                    result, = counts
                    self.assertEqual(out, (0, f"{result} match.vrf\n" + report(self.corpus, **counts), ""))

    def test_one_pass_that_finds_no_replay_fails(self):
        (self.corpus / "old").mkdir()
        self.replay.rename(self.corpus / "old" / "match.vrf")
        self.assertEqual(run_cli(batch.main, *self.args),
                         (1, report(self.corpus, files=0, excluded=1),
                          "FAILED: no .vrf file to export in the top-level folder\n"))

    def test_watch_repeats_an_idle_report_only_when_the_scope_changes(self):
        def on_sleep(n):
            if n == 5:
                (self.corpus / "old").mkdir()
                (self.corpus / "old" / "older.vrf").write_bytes(b"old")
            if n == 8:
                raise KeyboardInterrupt

        code, out, err, _, _ = self.watch(on_sleep)
        self.assertEqual((code, err), (130, ""))
        self.assertEqual(out, report(self.corpus) + "exported match.vrf\n" + report(self.corpus, exported=1)
                         + report(self.corpus, excluded=1))

    def test_a_transient_scan_error_does_not_end_the_watch(self):
        hashes, seen = batch.sha256_file, []

        def flaky(path):
            if path == self.exe:
                seen.append(path)
                if len(seen) == 2:
                    raise PermissionError("binary is being rebuilt")
            return hashes(path)

        def on_sleep(n):
            if n == 3:
                raise KeyboardInterrupt

        with mock.patch.object(batch, "sha256_file", side_effect=flaky):
            code, out, err, _, run = self.watch(on_sleep)
        self.assertEqual((code, run.call_count, err), (130, 1, "FAILED: binary is being rebuilt\n"))
        self.assertIn("exported match.vrf\n", out)

    def test_a_termination_signal_cancels_the_running_export(self):
        signum = signal.SIGBREAK if os.name == "nt" else signal.SIGTERM
        previous, cancelled = signal.getsignal(signum), []
        child = child_process(None)

        def wait(timeout=None):
            command = popen.call_args.args[0]
            marker = Path(command[command.index("--cancel-file") + 1])
            if child.wait.call_count == 1:
                self.assertNotEqual(signal.getsignal(signum), signal.SIG_DFL,
                                    "the signal would kill the batch and orphan its export")
                signal.raise_signal(signum)
            cancelled.append(marker.exists())
            return 1

        child.wait.side_effect = wait
        with mock.patch.object(batch.subprocess, "Popen", return_value=child) as popen, \
                self.assertRaises(SystemExit) as raised:
            run_cli(batch.main, *self.args)
        self.assertEqual((raised.exception.code, cancelled), (128 + signum, [True]))
        self.assertEqual(list(self.out.iterdir()), [])
        self.assertEqual(signal.getsignal(signum), previous)

    def test_a_second_signal_kills_the_running_export_and_a_third_changes_nothing(self):
        other = signal.SIGBREAK if os.name == "nt" else signal.SIGTERM
        # A background shell can pass SIG_IGN through exec. Exercise the CLI's
        # normal foreground handlers and restore the runner's policy afterwards.
        for signum, handler in ((signal.SIGINT, signal.default_int_handler), (other, signal.SIG_DFL)):
            self.addCleanup(signal.signal, signum, signal.signal(signum, handler))
        for first, second in ((signal.SIGINT, signal.SIGINT), (other, other), (other, signal.SIGINT)):
            before = [signal.getsignal(signum) for signum in (signal.SIGINT, other)]
            signals, killed = [first, second], []
            child = child_process(None)

            def wait(timeout=None):
                signal.raise_signal(signals.pop(0))
                return 1  # Only reached if the signal was ignored.

            def kill(process, **_):
                signal.raise_signal(second)
                killed.append(process)

            child.wait.side_effect = wait
            with (self.subTest(first=first, second=second),
                  mock.patch.object(batch.subprocess, "Popen", return_value=child),
                  mock.patch.object(batch, "kill_tree", side_effect=kill)):
                try:
                    code = run_cli(batch.main, *self.args)[0]
                except SystemExit as exc:
                    code = exc.code
                self.assertEqual((code, killed, signals), (128 + first, [child], []))
                self.assertEqual([signal.getsignal(s) for s in (signal.SIGINT, other)], before)

    def test_an_unreadable_subdirectory_costs_the_counts_not_the_export(self):
        (self.corpus / "old").mkdir()
        with (denied_listing(self.corpus / "old"),
              mock.patch.object(batch, "run_child", side_effect=self.child)):
            code, out, err = run_cli(batch.main, *self.args)
        self.assertEqual((code, err), (0, ""))
        self.assertEqual(out, "exported match.vrf\n" + report(self.corpus, excluded="?", exported=1)
                         .replace("; 0 linked", "; ? linked"))

    def test_scan_or_setup_failure_stops_before_export(self):
        for operation in ("listing", "sha256_file"):
            failure = (denied_listing(self.corpus) if operation == "listing" else
                       mock.patch.object(batch, operation, side_effect=PermissionError("inaccessible")))
            with (self.subTest(operation=operation), failure,
                  mock.patch.object(batch, "run_child") as child):
                code, out, err = run_cli(batch.main, *self.args)
                self.assertEqual((code, out), (1, ""))
                self.assertIn("FAILED", err)
                child.assert_not_called()

    def test_incremental_refresh_keeps_distinct_replays_and_detects_changed_outputs(self):
        with mock.patch.object(batch, "run_child", side_effect=self.child) as child:
            for _ in range(2):
                self.assertEqual(run_cli(batch.main, *self.args)[0], 0)
            self.assertEqual(child.call_count, 1)
            target, = self.out.iterdir()
            receipt = json.loads((target / "receipt.json").read_text(encoding="utf-8"))
            self.assertEqual(receipt["inputs"]["replay"], sha256_file(self.replay))
            self.replay.write_bytes(b"two")
            self.assertEqual(run_cli(batch.main, *self.args)[0], 0)
            self.assertEqual(len(list(self.out.iterdir())), 2)
            self.replay.write_bytes(b"one")
            modified = target / "export" / "events.parquet"
            modified.write_bytes(b"manual")
            self.assertEqual(run_cli(batch.main, *self.args)[0], 1)
            self.assertEqual(modified.read_bytes(), b"manual")
            self.assertEqual(child.call_count, 2)

    def test_an_unencodable_replay_name_is_escaped_on_a_strict_console(self):
        self.replay = self.replay.rename(self.corpus / "match-\uacb0\uacfc.vrf")
        with mock.patch.object(batch, "export_one", return_value="exported"):
            code, out, err = run_cli(batch.main, *self.args, encoding="cp1252")
        self.assertEqual((code, out, err),
                         (0, "exported match-\\uacb0\\uacfc.vrf\n" + report(self.corpus, exported=1), ""))

    def test_interrupted_or_changed_input_never_publishes(self):
        def change(command, cancel):
            self.replay.write_bytes(b"changed")
            return self.child(command, cancel)
        for action, code in ((change, 1), (KeyboardInterrupt, 130)):
            with mock.patch.object(batch, "run_child", side_effect=action):
                self.assertEqual(run_cli(batch.main, *self.args)[0], code)
                self.assertEqual(list(self.out.iterdir()), [])

    def test_a_polling_interval_below_five_seconds_is_a_usage_error(self):
        for interval in ("4", "0", "-1"):
            with self.subTest(interval=interval), self.assertRaises(SystemExit) as raised:
                run_cli(batch.main, *self.args, "--watch", interval)
            self.assertEqual(raised.exception.code, 2)
        self.assertFalse(any(self.out.iterdir()) if self.out.exists() else False)

    def test_an_output_inside_the_replay_folder_is_refused(self):
        args = [*self.args]
        args[args.index("--out") + 1] = self.corpus / "exports"
        with self.assertRaises(SystemExit) as raised:
            run_cli(batch.main, *args)
        self.assertEqual(raised.exception.code, 2)
        self.assertFalse((self.corpus / "exports").exists())

    def watch(self, on_sleep, child=None):
        """Run `--watch 5` with `time.sleep` replaced; `on_sleep(n)` runs at the
        n-th sleep (1-based) and an interrupt from it ends the loop with 130."""
        sleeps = []

        def sleep(seconds):
            sleeps.append(seconds)
            on_sleep(len(sleeps))

        with mock.patch.object(batch.time, "sleep", side_effect=sleep), \
                mock.patch.object(batch, "run_child", side_effect=child or self.child) as run:
            code, out, err = run_cli(batch.main, *self.args, "--watch", "5")
        return code, out, err, sleeps, run

    def test_watch_polls_twice_before_exporting_and_once_per_stable_file(self):
        def on_sleep(n):
            if n == 3:
                self.replay.write_bytes(b"a longer replay")  # arrives changed
            if n == 5:
                raise KeyboardInterrupt

        code, out, err, sleeps, run = self.watch(on_sleep)
        self.assertEqual(code, 130)
        self.assertEqual(sleeps, [5] * 5)
        # Poll 1: first sight. 2: unchanged since 1 -> export. 3: already done.
        # 4: changed since 3 -> wait. 5: unchanged since 4 -> export.
        self.assertEqual(run.call_count, 2)
        export = "exported match.vrf\n" + report(self.corpus, exported=1)
        self.assertEqual(out, report(self.corpus) + export + export)
        self.assertEqual(err, "")
        self.assertEqual(len(list(self.out.iterdir())), 2)

    def test_watch_recognizes_a_same_size_replacement_with_preserved_mtime(self):
        def on_sleep(n):
            if n == 2:
                old = self.replay.stat()
                incoming = self.root / "incoming"
                incoming.write_bytes(b"two")
                os.utime(incoming, ns=(old.st_atime_ns, old.st_mtime_ns))
                incoming.replace(self.replay)
            if n == 4:
                raise KeyboardInterrupt

        code, out, err, _, run = self.watch(on_sleep)
        self.assertEqual((code, err, run.call_count), (130, "", 2))
        self.assertEqual(out.count("exported match.vrf"), 2)

    def test_ambiguous_receipts_cannot_mark_an_export_unchanged(self):
        with mock.patch.object(batch, "run_child", side_effect=self.child) as child:
            self.assertEqual(run_cli(batch.main, *self.args)[0], 0)
            target, = self.out.iterdir()
            receipt = target / "receipt.json"
            raw = receipt.read_text(encoding="utf-8")
            for case, text in (("duplicate", '{"inputs":null,' + raw[1:]),
                               ("number for flag", raw.replace("true", "1")),
                               ("extra nonfinite", '{"x":1e309,' + raw[1:]),
                               ("too deep", DEEP_JSON)):
                with self.subTest(case=case):
                    receipt.write_text(text, encoding="utf-8")
                    code, out, err = run_cli(batch.main, *self.args)
                    self.assertEqual((code, out), (1, report(self.corpus, failed=1)))
                    self.assertIn("FAILED match.vrf", err)
                    self.assertEqual(receipt.read_text(encoding="utf-8"), text)
            child.assert_called_once()

    def test_watch_refuses_an_interval_that_would_overflow_a_platform_wait(self):
        with self.assertRaises(SystemExit) as raised:
            run_cli(batch.main, *self.args, "--watch", 10 ** 30)
        self.assertEqual(raised.exception.code, 2)
        self.assertFalse(self.out.exists())

    def test_a_file_still_growing_is_never_exported(self):
        def on_sleep(n):
            self.replay.write_bytes(b"x" * (n + 10))
            if n == 4:
                raise KeyboardInterrupt

        code, out, _, _, run = self.watch(on_sleep)
        self.assertEqual((code, run.call_count, out), (130, 0, report(self.corpus)))

    def test_a_failed_export_is_reported_and_the_watch_goes_on(self):
        calls = []

        def failing(command, cancel):
            calls.append(command)
            return 1 if len(calls) == 1 else self.child(command, cancel)

        def on_sleep(n):
            if n == 3:
                # A change retries the replay; an unchanged failed one is retried too,
                # because only a success is recorded in `done`.
                raise KeyboardInterrupt

        code, out, err, _, _ = self.watch(on_sleep, child=failing)
        self.assertEqual(code, 130)
        self.assertEqual(err.count("FAILED match.vrf: export failed"), 1)
        self.assertEqual(out, report(self.corpus) + report(self.corpus, failed=1)
                         + "exported match.vrf\n" + report(self.corpus, exported=1))
        self.assertEqual(len(calls), 2)

    def test_watch_cancellation_with_a_failed_marker_stops_instead_of_polling(self):
        child = child_process([KeyboardInterrupt, 0])
        with mock.patch.object(batch.subprocess, "Popen", return_value=child), \
                mock.patch.object(batch.Path, "touch", side_effect=OSError("disk full")), \
                mock.patch.object(batch.time, "sleep", side_effect=[None, AssertionError("still polling")]) as sleep:
            code, out, err = run_cli(batch.main, *self.args, "--watch", "5")
        self.assertEqual((code, out), (130, report(self.corpus)))
        sleep.assert_called_once_with(5)
        self.assertIn("disk full", err)
        child.terminate.assert_called_once_with()
        self.assertEqual(child.wait.call_count, 2)
        child.__exit__.assert_called_once()
        self.assertEqual(list(self.out.iterdir()), [])

    def test_a_replaced_executable_restarts_the_two_poll_wait(self):
        def on_sleep(n):
            if n == 2:
                self.exe.write_bytes(b"new executable")
            if n == 4:
                raise KeyboardInterrupt

        code, out, _, _, run = self.watch(on_sleep)
        # Poll 2 exports; the executable changes; poll 3 sees a new stamp and waits;
        # poll 4 exports again with the new binary.
        self.assertEqual((code, run.call_count), (130, 2))
        self.assertEqual(len(list(self.out.iterdir())), 2)

    def test_without_watch_one_pass_reports_a_failure_in_the_exit_code(self):
        with mock.patch.object(batch, "run_child", return_value=1):
            code, out, err = run_cli(batch.main, *self.args)
        self.assertEqual((code, out), (1, report(self.corpus, failed=1)))
        self.assertIn("FAILED match.vrf: export failed", err)
        self.assertEqual(list(self.out.iterdir()), [])


class ExportOneTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()
        self.source = self.root / "match.vrf"
        self.source.write_bytes(b"replay")
        self.exe = self.root / "vrfkit"
        self.exe.write_bytes(b"exe")
        self.out = self.root / "out"
        self.out.mkdir()
        self.binary = sha256_file(self.exe)

    @staticmethod
    def child(command, cancel):
        export = Path(command[command.index("--out") + 1])
        export.mkdir()
        for path in export_inputs(export):
            path.write_bytes(b"table")
        return 0

    def export(self, checkpoints=False, serial=False):
        return batch.export_one(self.source, self.out, self.exe, self.binary, checkpoints, serial)

    def test_the_command_carries_only_the_requested_flags(self):
        seen = []

        def record(command, cancel):
            seen.append(command)
            return self.child(command, cancel)

        with mock.patch.object(batch, "run_child", side_effect=record):
            self.export()
            self.export(checkpoints=True, serial=True)
        plain, full = seen
        self.assertEqual(plain[1:3], ["export", str(self.source)])
        for flag in ("--progress", "--cancel-file"):
            self.assertIn(flag, plain)
        self.assertNotIn("--checkpoints", plain)
        self.assertNotIn("--low-resource", plain)
        self.assertIn("--checkpoints", full)
        self.assertIn("--low-resource", full)

    def test_the_result_is_keyed_by_replay_binary_and_mode_and_then_unchanged(self):
        with mock.patch.object(batch, "run_child", side_effect=self.child) as run:
            self.assertEqual(self.export(), "exported")
            self.assertEqual(self.export(), "unchanged")
            self.assertEqual(self.export(checkpoints=True), "exported")
        self.assertEqual(run.call_count, 2)
        names = sorted(p.name for p in self.out.iterdir())
        digest = sha256_file(self.source)
        self.assertEqual(names, [f"{digest}-{self.binary[:16]}-full", f"{digest}-{self.binary[:16]}-main"])

    def test_no_working_directory_is_left_behind(self):
        with mock.patch.object(batch, "run_child", side_effect=self.child):
            self.export()
        with mock.patch.object(batch, "run_child", return_value=1):
            with self.assertRaisesRegex(ValueError, "export failed"):
                self.export(checkpoints=True)
        self.assertTrue(all(not p.name.startswith(".working-") for p in self.out.iterdir()))

    def test_an_empty_target_created_during_export_is_refused_and_left_untouched(self):
        digest = sha256_file(self.source)
        target = self.out / f"{digest}-{self.binary[:16]}-main"

        def child(command, cancel):
            result = self.child(command, cancel)
            target.mkdir()
            return result

        with mock.patch.object(batch, "run_child", side_effect=child), \
                self.assertRaisesRegex(ValueError, "output appeared during export"):
            self.export()
        self.assertTrue(target.is_dir())
        self.assertEqual(list(target.iterdir()), [])
        self.assertTrue(all(not p.name.startswith(".working-") for p in self.out.iterdir()))

    def test_working_directory_cleanup_failure_preserves_the_export_outcome(self):
        for failed in (True, False):
            child = (lambda *args: 1) if failed else self.child
            with (self.subTest(failed=failed),
                  mock.patch.object(shutil, "rmtree", side_effect=OSError("denied")) as remove,
                  mock.patch.object(batch, "run_child", side_effect=child),
                  contextlib.redirect_stderr(io.StringIO()) as errors):
                if failed:
                    with self.assertRaisesRegex(ValueError, "^export failed$"):
                        self.export()
                else:
                    self.assertEqual(self.export(), "exported")
                leftover = Path(remove.call_args.args[0])
                self.assertTrue(leftover.is_dir() and leftover.name.startswith(".working-"))
                self.assertIn(leftover.name, errors.getvalue())
                self.assertNotIn(str(self.root), errors.getvalue())
                self.assertEqual(len(list(self.out.glob("*/receipt.json"))), int(not failed))

    def test_denied_lstat_never_publishes_and_fails_cleanly(self):
        corpus = self.root / "corpus"
        corpus.mkdir()
        self.source = self.source.rename(corpus / self.source.name)
        target = self.out / f"{sha256_file(self.source)}-{self.binary[:16]}-main"

        def child(command, cancel):
            result = self.child(command, cancel)
            denial.enter_context(denied_lstat(target))
            return result

        with (contextlib.ExitStack() as denial,
              mock.patch.object(batch, "run_child", side_effect=child) as run):
            code, out, err = run_cli(batch.main, "--corpus", corpus,
                                     "--exe", self.exe, "--out", self.out)
        run.assert_called_once()
        self.assertEqual((code, out), (1, report(corpus, failed=1)))
        self.assertIn("FAILED match.vrf:", err)
        self.assertIn("Permission denied", err)
        self.assertNotIn("Traceback", err)
        self.assertFalse(target.exists())
        self.assertEqual(list(self.out.iterdir()), [])

    def test_an_existing_directory_without_a_receipt_or_a_symlink_is_not_trusted(self):
        digest = sha256_file(self.source)
        target = self.out / f"{digest}-{self.binary[:16]}-main"
        target.mkdir()
        with self.assertRaisesRegex(ValueError, "unrecognized output"):
            self.export()
        self.assertEqual(list(target.iterdir()), [])

    def test_a_receipt_that_disagrees_with_this_run_is_refused(self):
        with mock.patch.object(batch, "run_child", side_effect=self.child):
            self.export()
        target, = self.out.iterdir()
        (target / "receipt.json").write_text("[]", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "output changed"):
            self.export()

    def test_table_hashes_skip_checkpoint_tables_unless_asked(self):
        export = self.root / "export"
        export.mkdir()
        for path in export_inputs(export):
            path.write_bytes(path.name.encode())
        main = batch.table_hashes(export, False)
        full = batch.table_hashes(export, True)
        self.assertTrue(main)
        self.assertFalse(any(name.startswith("checkpoint_") for name in main))
        self.assertLess(set(main), set(full))
        self.assertTrue(any(name.startswith("checkpoint_") for name in set(full) - set(main)))
        self.assertEqual({name: sha256_file(export / name) for name in main}, main)


class RunChildTests(TempDirTestCase):
    def test_the_child_gets_its_own_process_group_so_ctrl_c_reaches_only_the_parent(self):
        child = child_process([7])
        with mock.patch.object(batch.subprocess, "Popen", return_value=child) as popen:
            self.assertEqual(batch.run_child(["vrfkit", "export"], self.tmp() / "cancel"), 7)
        options = popen.call_args.kwargs
        if os.name == "nt":
            self.assertEqual(options, {"creationflags": batch.subprocess.CREATE_NEW_PROCESS_GROUP})
        else:
            self.assertEqual(options, {"start_new_session": True})
        self.assertEqual(popen.call_args.args, (["vrfkit", "export"],))

    def test_the_wait_is_polled_so_windows_can_interrupt_it(self):
        child = child_process([subprocess.TimeoutExpired("vrfkit", 1)] * 2 + [7])
        with mock.patch.object(batch.subprocess, "Popen", return_value=child):
            self.assertEqual(batch.run_child(["vrfkit"], self.tmp() / "cancel"), 7)
        self.assertEqual(child.wait.call_count, 3)
        self.assertTrue(all(call.kwargs.get("timeout", 0) > 0 for call in child.wait.call_args_list))

    def test_a_child_that_will_not_stop_is_killed_before_the_interrupt_leaves(self):
        running = subprocess.TimeoutExpired("vrfkit", 1)
        for case, waits in (("grace expires", [KeyboardInterrupt, running]),
                            ("second Ctrl+C", [KeyboardInterrupt, KeyboardInterrupt])):
            cancel, child = self.tmp() / "cancel", child_process(waits)
            killed = []
            with self.subTest(case=case), \
                    mock.patch.object(batch.subprocess, "Popen", return_value=child), \
                    mock.patch.object(batch, "CANCEL_GRACE_SECONDS", 0, create=True), \
                    mock.patch.object(batch, "kill_tree", create=True, side_effect=lambda process, **_:
                                      killed.append((process is child, cancel.exists()))), \
                    contextlib.redirect_stderr(io.StringIO()), self.assertRaises(KeyboardInterrupt):
                batch.run_child(["vrfkit"], cancel)
            self.assertEqual(killed, [(True, True)], case)

    def test_an_interrupt_touches_the_cancel_marker_waits_and_reraises(self):
        cancel = self.tmp() / "cancel"
        child = child_process([KeyboardInterrupt, 0])
        stderr = io.StringIO()
        with mock.patch.object(batch.subprocess, "Popen", return_value=child), \
                contextlib.redirect_stderr(stderr), self.assertRaises(KeyboardInterrupt):
            batch.run_child(["vrfkit"], cancel)
        self.assertTrue(cancel.exists())
        self.assertEqual(child.wait.call_count, 2)
        self.assertIn("Cancelling after the current chunk", stderr.getvalue())

    def test_wait_and_termination_errors_preserve_the_interrupt(self):
        for failure in (None, OSError("disk full")):
            cancel = self.tmp() / "cancel"
            child = child_process([KeyboardInterrupt, OSError("wait failed")])
            child.terminate.side_effect = OSError("terminate failed")
            stderr = io.StringIO()
            with self.subTest(failure=failure):
                with mock.patch.object(batch.subprocess, "Popen", return_value=child), \
                        mock.patch.object(batch.Path, "touch", side_effect=failure or cancel.touch), \
                        contextlib.redirect_stderr(stderr), self.assertRaises(KeyboardInterrupt):
                    batch.run_child(["vrfkit"], cancel)
                self.assertEqual(child.wait.call_count, 2)
                child.__exit__.assert_called_once()
                self.assertEqual(cancel.exists(), failure is None)
                self.assertIn("wait failed", stderr.getvalue())
                if failure:
                    self.assertIn("terminate failed", stderr.getvalue())

    def test_a_broken_diagnostic_still_waits_and_reraises(self):
        cancel = self.tmp() / "cancel"
        child = child_process([KeyboardInterrupt, 0])
        broken = mock.Mock(encoding="utf-8")
        broken.write.side_effect = OSError("stderr closed")
        with mock.patch.object(batch.subprocess, "Popen", return_value=child), \
                contextlib.redirect_stderr(broken), self.assertRaises(KeyboardInterrupt):
            batch.run_child(["vrfkit"], cancel)
        self.assertEqual(child.wait.call_count, 2)
        child.__exit__.assert_called_once()
        self.assertTrue(cancel.exists())


class TimelineBookmarkAndWindowTests(TempDirTestCase):
    def export(self, groups):
        root = self.tmp()
        pq.write_table(pa.table({"time1": list(range(len(groups))), "word0": [1] * len(groups),
                                 "word1": [None] * len(groups), "group": groups}), root / "events.parquet")
        return root

    def test_bookmarks_use_event_groups_the_export_emits(self):
        groups = ["roundStarted", "characterDeath", "characterUltimateUsed", "switchTeams",
                  "spikePlanted", "spikeDefused", "spikeExploded", "somethingElse"]
        doc = timeline.build(self.export(groups))
        self.assertEqual([e["kind"] for e in doc["timeline"]], groups[:-1])
        self.assertNotIn("roundEnded", timeline.BOOKMARKS)

    def test_filtered_batches_never_restart_bookmark_ordinals(self):
        root = self.export(["roundStarted", *(["other"] * 8190), "characterDeath",
                            "switchTeams", *(["other"] * 8192), "spikeDefused"])
        doc = timeline.build(root)
        self.assertEqual([e["source_index"] for e in doc["timeline"]], [0, 8191, 8192, 16385])
        self.assertEqual([e["round_number"] for e in doc["timeline"]], [1] * 4)

    def test_bookmark_names_are_real_event_groups(self):
        source = (Path(__file__).resolve().parents[2] / "crates" / "vrf-container" / "src" / "event.rs")
        text = source.read_text(encoding="utf-8")
        for name in timeline.BOOKMARKS:
            with self.subTest(name=name):
                self.assertIn(f'"{name}"', text)

    def test_movement_window_skips_row_groups_and_keeps_physical_indices(self):
        root = self.export(["roundStarted"])
        count = 40
        values = {"time_ms": list(range(count)), "packet_id": list(range(count)),
                  "character_net_guid": [1] * count}
        pq.write_table(pa.table({k: values.get(k, [0] * count) for k in timeline.MOVEMENT}),
                       root / "movement.parquet", row_group_size=10)
        windowed = timeline.build(root, 22, 31, pawn=1)
        self.assertEqual([m["source_index"] for m in windowed["movement"]], list(range(22, 31)))
        self.assertEqual([m["time_ms"] for m in windowed["movement"]], list(range(22, 31)))
        open_ended = timeline.build(root, 35, None, pawn=1)
        self.assertEqual([m["source_index"] for m in open_ended["movement"]], list(range(35, 40)))

    def test_event_window_preserves_ordinals_order_and_nulls_across_other_rows(self):
        root = self.tmp()
        events = pa.table({"time1": [10, 20, 20, 15, 20, 20, 20, 25], "word0": [4, 5, 1, 9, 9, 9, 2, 6],
                           "word1": [None, None, None, None, None, None, 7, None],
                           "group": ["roundStarted", "roundStarted", "spikePlanted", "somethingElse",
                                     "somethingElse", None, "switchTeams", "spikePlanted"]})
        pq.write_table(events, root / "events.parquet")
        doc = timeline.build(root, 20, 25)
        self.assertEqual([(e["kind"], e["round_number"], e["source_index"], e["word1"]) for e in doc["timeline"]],
                         [("roundStarted", 5, 1, None), ("spikePlanted", 5, 2, None), ("switchTeams", 5, 6, 7)])

    def test_empty_or_binary_event_groups_do_not_create_bookmarks(self):
        root = self.tmp()
        for groups in ([], [b"roundStarted"]):
            values = {"group": groups, "time1": [10] * len(groups),
                      "word0": [1] * len(groups), "word1": [0] * len(groups)}
            pq.write_table(pa.table(values), root / "events.parquet")
            self.assertEqual(timeline.build(root)["timeline"], [])

    def test_movement_nonfinite_check_skips_unselected_and_keeps_signed_zero(self):
        root = self.export(["roundStarted"])
        rows = [
            {"time_ms": 20, "character_net_guid": 2, "pos_x": float("nan")},
            {"time_ms": 20, "character_net_guid": 1, "pos_x": -0.0},
            {"time_ms": 25, "character_net_guid": 1, "pos_x": float("inf")},
            {"time_ms": 21, "character_net_guid": 1, "pos_z": float("inf")},
        ]
        table = pa.Table.from_pylist([dict.fromkeys(timeline.MOVEMENT, 0) | r for r in rows])
        pq.write_table(table, root / "movement.parquet", row_group_size=2)
        doc = timeline.build(root, 20, 21, pawn=1)
        self.assertEqual([(m["source_index"], json.dumps(m["pos_x"])) for m in doc["movement"]], [(1, "-0.0")])
        with self.assertRaisesRegex(ValueError, "^movement row 3 has nonfinite pos_z$"):
            timeline.build(root, 20, 25, pawn=1)

    def test_movement_nonfinite_reports_first_physical_row_and_column(self):
        root = self.export(["roundStarted"])
        rows = [
            {"time_ms": 20, "character_net_guid": 2, "pos_x": float("nan")},
            {"time_ms": 25, "character_net_guid": 1, "pos_x": float("nan"), "pos_z": float("inf")},
            {"time_ms": 24, "character_net_guid": 1, "pos_y": float("nan")},
            {"time_ms": 22, "character_net_guid": 1, "pos_z": float("inf")},
        ]
        table = pa.Table.from_pylist([dict.fromkeys(timeline.MOVEMENT, 0) | r for r in rows])
        pq.write_table(table, root / "movement.parquet", row_group_size=2)
        with self.assertRaisesRegex(ValueError, "^movement row 1 has nonfinite pos_x$"):
            timeline.build(root, 20, 35, pawn=1)

    def test_movement_preserves_float_types_nulls_signed_zero_and_tie_order(self):
        root = self.export(["roundStarted"])
        columns = [
            pa.array([20, 20, 20], pa.int64()), pa.array([7, 7, 7], pa.int32()),
            pa.array([1, 1, 1], pa.int64()), pa.array([-0.0, None, 1.5], pa.float32()),
            pa.array([None, -0.0, 2.5], pa.float64()), pa.array([0.0, 0.0, 0.0], pa.float32()),
            pa.array([None, None, None], pa.float64()), pa.array([None, None, None], pa.float32()),
            pa.array([2, 1, 3], pa.uint8())]
        pq.write_table(pa.Table.from_arrays(columns, names=timeline.MOVEMENT), root / "movement.parquet")
        doc = json.loads(json.dumps(timeline.build(root, 20, 21, pawn=1), allow_nan=False))
        movement = doc["movement"]
        self.assertEqual([m["source_index"] for m in movement], [0, 1, 2])
        self.assertEqual(json.dumps([movement[0]["pos_x"], movement[1]["pos_x"]]), "[-0.0, null]")
        self.assertEqual(json.dumps([movement[0]["pos_y"], movement[1]["pos_y"]]), "[null, -0.0]")
        self.assertIs(type(movement[0]["time_ms"]), int)
        self.assertIs(type(movement[0]["packet_id"]), int)
        self.assertIs(type(movement[0]["movement_state"]), int)

    def test_movement_mask_error_precedes_nonfinite_check(self):
        root = self.export(["roundStarted"])
        row = dict.fromkeys(timeline.MOVEMENT, 0) | {
            "time_ms": 20, "character_net_guid": "1", "pos_x": float("inf")}
        pq.write_table(pa.Table.from_pylist([row]), root / "movement.parquet")
        with self.assertRaises(pa.ArrowException) as raised:
            timeline.build(root, 20, 21, pawn=1)
        self.assertNotIn("movement row", str(raised.exception))

    def test_movement_missing_column_is_omitted_without_error(self):
        root = self.export(["roundStarted"])
        columns = [c for c in timeline.MOVEMENT if c != "pos_x"]
        values = {"time_ms": [20], "packet_id": [1], "character_net_guid": [1], "movement_state": [1]}
        pq.write_table(pa.table({c: values.get(c, [0.0]) for c in columns}),
                       root / "movement.parquet")
        doc = timeline.build(root, 20, 21, pawn=1)
        self.assertEqual(len(doc["movement"]), 1)
        self.assertNotIn("pos_x", doc["movement"][0])

    def test_movement_requires_mask_column_and_keeps_packet_id_late(self):
        root = self.export(["roundStarted"])
        out = root / "report"
        out.write_bytes(b"previous")
        i64 = pa.array([], pa.int64())
        for table in (pa.table({"time_ms": i64, "packet_id": i64}),
                      pa.table({"time_ms": [100], "packet_id": [1]})):
            with self.subTest(table=table.num_rows):
                pq.write_table(table, root / "movement.parquet")
                with self.assertRaisesRegex(KeyError, "character_net_guid"):
                    timeline.build(root, 20, 21, pawn=1)
                code, _, err = run_cli(timeline.main, "--export", root, "--out", out,
                                       "--from-ms", "20", "--to-ms", "21", "--pawn", "1")
                self.assertEqual((code, out.read_bytes()), (1, b"previous"))
                self.assertIn("character_net_guid", err)
        pq.write_table(pa.table({"time_ms": i64, "character_net_guid": i64}), root / "movement.parquet")
        self.assertEqual(timeline.build(root, 20, 21, pawn=1)["movement"], [])

    def test_bad_bookmark_keys_cannot_create_round_context_or_replace_a_report(self):
        root = self.tmp()
        out = root / "report"
        out.write_bytes(b"previous")
        for key, value in (("time1", True), ("time1", -1), ("time1", 0.0), ("time1", 1 << 32),
                           ("word0", False), ("word0", 3.0), ("word1", 1 << 32), ("word1", -1)):
            with self.subTest(key=key, value=value):
                row = {"group": "roundStarted", "time1": 0, "word0": 1, "word1": None, key: value}
                pq.write_table(pa.Table.from_pylist([row]), root / "events.parquet")
                code, _, err = run_cli(timeline.main, "--export", root, "--out", out, "--from-ms", 20)
                self.assertEqual((code, out.read_bytes()), (1, b"previous"))
                self.assertIn(key, err)
                self.assertNotIn("Traceback", err)

    def test_bookmark_words_can_be_null_and_unselected_events_are_skipped(self):
        root = self.tmp()
        values = {"group": ["roundStarted", "other", "switchTeams"], "time1": [1, -1, 3],
                  "word0": [None, -1, 0xFFFFFFFF], "word1": [None, None, None]}
        pq.write_table(pa.table(values), root / "events.parquet")
        rows = timeline.build(root, 0, 1 << 32)["timeline"]
        self.assertEqual([(r["round_number"], r["word0"]) for r in rows], [(None, None), (None, 0xFFFFFFFF)])

    def test_timeline_window_and_pawn_require_integers_in_the_wire_clock(self):
        root = self.export(["roundStarted"])
        pq.write_table(pa.table({"time_ms": [1], "character_net_guid": [1], "packet_id": [1]}),
                       root / "movement.parquet")
        self.assertEqual(len(timeline.build(root, end=1 << 32, pawn=1)["movement"]), 1)
        for args in ({"start": False}, {"end": 5.0}, {"pawn": True}, {"pawn": 1.0},
                     {"start": 1 << 32}, {"end": 1 << 64}):
            with self.subTest(args=args), self.assertRaises(ValueError):
                timeline.build(root, **args)
        code, _, err = run_cli(timeline.main, "--export", root, "--out", root / "out",
                               "--pawn", 1, "--to-ms", 1 << 64)
        self.assertEqual(code, 1)
        self.assertIn("interval", err)

    def test_a_selected_measurement_cannot_be_a_string_or_boolean(self):
        root = self.export(["roundStarted"])
        for name, value in (("pos_z", "10"), ("yaw", True), ("movement_state", "walking")):
            row = dict.fromkeys(timeline.MOVEMENT, 1) | {name: value}
            pq.write_table(pa.Table.from_pylist([row]), root / "movement.parquet")
            self.assertEqual(timeline.build(root, pawn=2)["movement"], [])
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, name):
                timeline.build(root, pawn=1)

    def test_movement_joins_reject_malformed_integer_columns(self):
        cases = [("time_ms", 20.5, 20, 21), ("time_ms", 20.0, 20, 21),
                 ("time_ms", 2**32 + 20, 20, None), ("character_net_guid", 1.0, 20, 21),
                 ("packet_id", 1.5, 20, 21), ("packet_id", -1, 20, 21)]
        for column, value, start, end in cases:
            root = self.export(["roundStarted"])
            row = dict.fromkeys(timeline.MOVEMENT, 0) | {"time_ms": 20, "character_net_guid": 1}
            row[column] = value
            pq.write_table(pa.Table.from_pylist([row]), root / "movement.parquet")
            with self.subTest(column=column, value=value), self.assertRaises(ValueError):
                timeline.build(root, start, end, pawn=1)

    def cli_json(self, root, start, end, pawn):
        doc = timeline.build(root, start, end, pawn=pawn)
        self.assertEqual((type(doc["timeline"]), type(doc["movement"])), (list, list))
        out = root / "out.json"
        code, stdout, stderr = run_cli(timeline.main, "--export", root, "--out", out,
                                       "--from-ms", start, "--to-ms", end, "--pawn", pawn)
        self.assertEqual((code, stderr), (0, ""))
        self.assertEqual(out.read_bytes(), (json.dumps(doc, ensure_ascii=True, allow_nan=False) + "\n").encode())
        self.assertEqual(stdout, f"wrote {len(doc['timeline'])} markers and "
                                 f"{len(doc['movement'])} movement samples\n")
        return doc

    def test_main_matches_build_json_for_tied_multigroup_movement_and_empty_window(self):
        root = self.export(["roundStarted"])
        rng = range(1200)
        columns = [c for c in timeline.MOVEMENT if c != "pitch"]
        values = {"time_ms": [20 + i // 4 for i in rng], "packet_id": [i % 3 for i in rng],
                  "character_net_guid": [1 if i % 10 else 2 for i in rng],
                  "pos_x": [-0.0 if i % 3 == 0 else (None if i % 3 == 1 else 1.5) for i in rng]}
        pq.write_table(pa.table({c: values.get(c, [0.0] * 1200) for c in columns}),
                       root / "movement.parquet", row_group_size=256)
        doc = self.cli_json(root, 0, 400, 1)
        self.assertTrue(len(doc["movement"]) > 1024 and "pitch" not in doc["movement"][0])
        keys = [(m["time_ms"], m["packet_id"], m["source_index"]) for m in doc["movement"]]
        self.assertTrue(keys == sorted(keys) and len({(t, p) for t, p, _ in keys}) < len(keys))
        self.assertEqual({m["round_number"] for m in doc["movement"]}, {1})
        self.assertEqual({json.dumps(m["pos_x"]) for m in doc["movement"]}, {"-0.0", "1.5", "null"})
        empty = self.cli_json(root, 10000, 10001, 1)
        self.assertEqual((empty["timeline"], empty["movement"]), ([], []))

    def test_missing_packet_id_keeps_the_previous_report(self):
        root = self.export(["roundStarted"])
        rows = {k: [20 if k == "time_ms" else 1] for k in timeline.MOVEMENT if k != "packet_id"}
        pq.write_table(pa.table(rows), root / "movement.parquet")
        out = root / "report"
        out.write_bytes(b"previous")
        code, _, err = run_cli(timeline.main, "--export", root, "--out", out, "--pawn", 1)
        self.assertEqual((code, err, out.read_bytes()), (1, "FAILED: 'packet_id'\n", b"previous"))

    def _mixed_window(self, root, *, bad=None):
        # Neither group order nor the first key describes the rest of a group.
        rows = range(113)
        values = {"time_ms": [i * 17 % 11 for i in rows], "packet_id": [i % 3 for i in rows],
                  "character_net_guid": [1 if i % 5 else 2 for i in rows],
                  "pos_x": [math.inf if i == bad else (-0.0 if i % 2 else None) for i in rows],
                  "movement_state": [i % 8 for i in rows]}
        pq.write_table(pa.table(values), root / "movement.parquet", row_group_size=6)

    def test_spilled_movement_merges_repeated_keys_across_multiple_passes(self):
        root = self.export(["roundStarted", "other", "roundStarted"])
        self._mixed_window(root)
        with (mock.patch.multiple(timeline, _RUN_ROWS=7, _MERGE_ROWS=3, _FAN_IN=2),
              mock.patch.object(timeline, "_merge", wraps=timeline._merge) as merge):
            rows = self.cli_json(root, 2, 10, 1)["movement"]
            self.assertGreater(merge.call_count, 3)
            self.assertTrue(all(1 <= len(args[0]) <= 2 for args, _ in merge.call_args_list))
        selected = [i for i in range(113) if i % 5 and 2 <= i * 17 % 11 < 10]
        self.assertEqual([r["source_index"] for r in rows],
                         sorted(selected, key=lambda i: (i * 17 % 11, i % 3)))
        self.assertEqual({json.dumps(r["pos_x"]) for r in rows}, {"-0.0", "null"})
        self.assertTrue(all("pitch" not in r for r in rows))

    def test_small_or_empty_movement_window_never_opens_a_run(self):
        root = self.export(["roundStarted"])
        self._mixed_window(root)
        with mock.patch.object(timeline, "TemporaryDirectory", side_effect=AssertionError):
            self.cli_json(root, 0, 11, 1)
            self.cli_json(root, 0, 11, 3)

    def test_spilled_movement_cleans_runs_on_late_read_merge_and_output_errors(self):
        root = self.export(["roundStarted"])
        out = root / "report"
        out.write_bytes(b"old")
        args = ("--export", root, "--out", out, "--pawn", 1)
        scratch = self.tmp()
        create = timeline.TemporaryDirectory

        def check():
            self.assertEqual(out.read_bytes(), b"old")
            self.assertEqual(list(scratch.iterdir()), [])
            self.assertEqual({p.name for p in root.iterdir()}, {"report", "events.parquet", "movement.parquet"})

        with (mock.patch.multiple(timeline, _RUN_ROWS=7, _MERGE_ROWS=3, _FAN_IN=3),
              mock.patch.object(timeline, "TemporaryDirectory", side_effect=lambda: create(dir=scratch)) as temp):
            self._mixed_window(root, bad=109)
            self.assertEqual(run_cli(timeline.main, *args),
                             (1, "", "FAILED: movement row 109 has nonfinite pos_x\n"))
            temp.assert_called_once()
            check()
            self._mixed_window(root)
            with mock.patch.object(timeline, "_key", side_effect=OSError("unreadable run")):
                self.assertEqual(run_cli(timeline.main, *args), (1, "", "FAILED: unreadable run\n"))
            check()
            with mock.patch.object(pa.ipc, "new_stream", side_effect=OSError("full disk")):
                self.assertEqual(run_cli(timeline.main, *args), (1, "", "FAILED: full disk\n"))
            check()
            # Keep the exception alive while checking cleanup. Windows cannot
            # remove files held open by an iterator in a suspended traceback.
            with mock.patch.object(timeline, "column_records", side_effect=KeyboardInterrupt):
                try:
                    run_cli(timeline.main, *args)
                except KeyboardInterrupt:
                    check()
                else:
                    self.fail("the interrupt did not reach the caller")

            @contextlib.contextmanager
            def cleanup_error():
                with create(dir=scratch) as folder:
                    yield folder
                raise OSError("cleanup failed")

            temp.side_effect = cleanup_error
            self.assertEqual(run_cli(timeline.main, *args), (1, "", "FAILED: cleanup failed\n"))
            check()
