"""Incremental native export orchestration without a replay corpus."""

from __future__ import annotations

import io
import json
import os
import signal
import subprocess
import sys
import threading
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import MagicMock, patch

from vrfkit_tools import cli, ops
from vrfkit_tools.core import atomic_io, process
from vrfkit_tools.core.errors import UsageError
from vrfkit_tools.ops.export_replays import run_child

BATCH = "vrfkit_tools.ops.export_replays"


class BatchTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory()))
        self.inputs = self.root / "inputs"
        self.inputs.mkdir()
        self.source = self.inputs / "CANARY.VrF"
        self.source.write_bytes(b"synthetic")
        self.program = self.root / "program"
        self.program.write_bytes(b"program")
        self.output = self.root / "output"
        self.events = []

    def run_batch(self, **options):
        return ops.export_replays(
            self.inputs,
            output_dir=self.output,
            executable=self.program,
            options=ops.BatchOptions(**options),
            progress=self.events.append,
        )

    def produce(self, args, marker):
        self.assertIn(str(marker), args)
        self.assertIn("--progress", args)
        folder = Path(args[args.index("--out") + 1])
        folder.mkdir()
        for table in atomic_io.export_inputs(folder):
            if "--checkpoints" not in args and table.name.startswith("checkpoint_"):
                continue
            table.write_bytes(table.name.encode())
        return 0

    def test_receipts_incremental_scope_and_flags(self):
        nested = self.inputs / "nested"
        nested.mkdir()
        (nested / self.source.name).write_bytes(b"more")
        with patch(BATCH + ".run_child", side_effect=self.produce) as run:
            self.assertEqual(self.run_batch().exported, 1)
            self.assertEqual(self.run_batch().skipped, 1)
            self.assertEqual(self.run_batch(checkpoints=True, low_resource=True).exported, 1)
            self.assertEqual(run.call_count, 2)
            self.assertNotIn("--checkpoints", run.call_args_list[0].args[0])
            self.assertIn("--checkpoints", run.call_args.args[0])
            self.assertIn("--low-resource", run.call_args.args[0])
        self.assertEqual(self.events[-1].scope, ops.Scope(1, 1, 0))
        self.assertEqual(len(list(self.output.iterdir())), 2)
        for target in self.output.iterdir():
            data = json.loads((target / "receipt.json").read_bytes())
            self.assertEqual(data["inputs"]["replay"], atomic_io.sha256_file(self.source))
            self.assertEqual(data["inputs"]["executable"], atomic_io.sha256_file(self.program))
            self.assertEqual(data["inputs"]["checkpoints"], target.name.endswith("-full"))
            self.assertNotIn("CANARY", json.dumps(data))

    def test_stale_or_ambiguous_output_is_never_reused(self):
        with patch(BATCH + ".run_child", side_effect=self.produce) as run:
            self.run_batch()
            (folder,) = self.output.iterdir()
            receipt = folder / "receipt.json"
            original = receipt.read_bytes()
            for invalid in (b'{"inputs":true,' + original[1:], original.replace(b"false", b"0"), b"[]"):
                receipt.write_bytes(invalid)
                self.assertEqual(self.run_batch().failed, 1)
                self.assertEqual(receipt.read_bytes(), invalid)
            receipt.write_bytes(original)
            path = folder / "export" / "actors.parquet"
            path.write_bytes(b"changed")
            self.assertEqual(self.run_batch().failed, 1)
            self.assertEqual(path.read_bytes(), b"changed")
            run.assert_called_once()

    def test_changed_replay_or_executable_and_cancelled_run(self):
        for target in (self.source, self.program):

            def change(args, marker, target=target):
                target.write_bytes(b"changed")
                return self.produce(args, marker)

            with self.subTest(target=target.name), patch(BATCH + ".run_child", side_effect=change):
                self.assertEqual(self.run_batch().failed, 1)
                self.assertFalse(list(self.output.iterdir()))
        with patch(BATCH + ".run_child", side_effect=KeyboardInterrupt):
            self.assertEqual(self.run_batch().status, 130)
        self.assertFalse(list(self.output.iterdir()))

    def test_competing_writer(self):
        def collision(args, marker):
            self.produce(args, marker)
            key = (
                atomic_io.sha256_file(self.source) + "-" + atomic_io.sha256_file(self.program)[:16] + "-main"
            )
            (self.output / key).mkdir()
            return 0

        with patch(BATCH + ".run_child", side_effect=collision):
            self.assertEqual(self.run_batch().failed, 1)
        (other,) = self.output.iterdir()
        self.assertFalse(list(other.iterdir()))

    def test_watch_requires_stability_and_retries_a_failed_export(self):
        polls = []

        def sleep(n):
            polls.append(n)
            if len(polls) == 3:
                self.source.write_bytes(b"longer")
            if len(polls) == 5:
                raise KeyboardInterrupt

        def flaky(*args):
            return 1 if len(polls) == 1 else self.produce(*args)

        with patch(BATCH + ".time.sleep", sleep), patch(BATCH + ".run_child", side_effect=flaky) as launch:
            result = self.run_batch(watch_seconds=5)
        self.assertEqual(launch.call_count, 3)
        self.assertEqual(polls, [5] * 5)
        self.assertEqual((result.exported, result.failed, result.cancelled), (2, 1, 1))
        self.assertEqual(len(self.events), 4)
        self.assertEqual(len(list(self.output.iterdir())), 2)

    def test_watch_never_opens_a_growing_file(self):
        n = 0

        def sleep(_):
            nonlocal n
            n += 1
            self.source.write_bytes(b"v" * n)
            if n == 4:
                raise KeyboardInterrupt

        with patch(BATCH + ".time.sleep", sleep), patch(BATCH + ".run_child") as run:
            self.assertEqual(self.run_batch(watch_seconds=7).status, 130)
            run.assert_not_called()
        for invalid in (True, 1, 0, 1e20, -1, 10**30):
            with self.subTest(interval=invalid), self.assertRaises(UsageError):
                self.run_batch(watch_seconds=invalid)

    def test_cli_exit_codes_and_private_output(self):
        def invoke(expected, *extra, out=None):
            with redirect_stdout(io.StringIO()) as stdout, redirect_stderr(io.StringIO()) as stderr:
                code = cli.main(
                    [
                        "export-replays",
                        "--corpus",
                        str(self.inputs),
                        "--out",
                        str(out or self.output),
                        "--exe",
                        str(self.program),
                        *extra,
                    ]
                )
            self.assertEqual(code, expected, stderr.getvalue())
            for marker in ("CANARY", str(self.root), self.source.name):
                self.assertNotIn(marker, stdout.getvalue() + stderr.getvalue())
            return stdout.getvalue()

        invoke(2, "--watch", "4")
        invoke(2, out=self.inputs / "existing")
        self.assertFalse((self.inputs / "existing").exists())
        with patch(BATCH + ".run_child", return_value=1):
            self.assertIn("failed 1", invoke(1))
        with patch(BATCH + ".run_child", side_effect=self.produce):
            self.assertIn("exported 1", invoke(0))
            self.assertIn("unchanged 1", invoke(0))
        self.source.unlink()
        self.assertIn("replays 0", invoke(1))


class CancellationTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory()))
        self.marker = self.root / "cancel"
        self.child = MagicMock()
        self.child.__enter__.return_value = self.child
        self.child.returncode = None

    def test_actual_child_and_cancellation_marker(self):
        code = (
            "import pathlib,sys,time\n"
            "cancel=pathlib.Path(sys.argv[1])\n"
            "end=time.monotonic()+4\n"
            "while not cancel.exists() and time.monotonic()<end: time.sleep(.01)\n"
            "if cancel.exists(): cancel.with_suffix('.ack').touch()\n"
        )
        cancel = threading.Event()
        cancel.set()
        with self.assertRaises(KeyboardInterrupt):
            run_child([sys.executable, "-B", "-S", "-c", code, str(self.marker)], self.marker, cancel=cancel)
        self.assertTrue(self.marker.with_suffix(".ack").is_file())

    def test_signal_during_launch_is_deferred_until_child_can_stop(self):
        self.child.wait.return_value = 1
        original = signal.getsignal(signal.SIGINT)
        self.addCleanup(signal.signal, signal.SIGINT, original)
        signal.signal(signal.SIGINT, signal.default_int_handler)

        def launch(command, **options):
            signal.raise_signal(signal.SIGINT)
            return self.child

        with (
            process.signals(),
            patch.object(subprocess, "Popen", side_effect=launch),
            self.assertRaises(KeyboardInterrupt),
        ):
            run_child(["test"], self.marker)
        self.assertTrue(self.marker.is_file())
        self.child.wait.assert_called_once()
        self.child.__exit__.assert_called_once()
        self.assertIs(signal.getsignal(signal.SIGINT), signal.default_int_handler)

    def test_marker_failure_terminates_and_reaps(self):
        self.child.wait.side_effect = [KeyboardInterrupt, 0]
        with (
            patch.object(subprocess, "Popen", return_value=self.child) as proc,
            self.assertRaises(KeyboardInterrupt),
        ):
            run_child(["test"], self.root / "absent" / "marker")
        self.assertEqual(self.child.wait.call_count, 2)
        self.child.terminate.assert_called_once()
        args = proc.call_args.kwargs
        self.assertEqual((args["stdout"], args["stderr"]), (subprocess.DEVNULL, subprocess.DEVNULL))
        self.assertIn("creationflags" if os.name == "nt" else "start_new_session", args)

    def test_second_interrupt_or_expired_grace_forces_cleanup(self):
        for reason in (KeyboardInterrupt(), subprocess.TimeoutExpired("test", 0)):
            self.child.wait.side_effect = [KeyboardInterrupt, reason]
            with (
                patch.object(subprocess, "Popen", return_value=self.child),
                patch(BATCH + ".kill_tree") as kill,
                patch(BATCH + ".CANCEL_GRACE_SECONDS", 0),
                self.assertRaises(KeyboardInterrupt),
            ):
                run_child(["test"], self.marker)
            kill.assert_called_once_with(self.child)
            self.assertTrue(self.marker.exists())
            self.marker.unlink()
