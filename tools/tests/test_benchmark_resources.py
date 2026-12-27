"""Resource measurements must describe equivalent work, including failure paths."""

import contextlib
import io
import json
import signal
import subprocess
import sys
from types import SimpleNamespace
import unittest
from unittest import mock

from support import TempDirTestCase, denied_lstat, denied_stat
import benchmark_resources as bench
import summary_counters as sc

# A Windows venv's python.exe is a launcher that starts the real interpreter as a
# child, and only the launcher's own process is measured: use the interpreter itself.
MEASURED_PYTHON = sys._base_executable if sys.platform == "win32" else sys.executable


def valid_manifest(checkpoints=False):
    def scope():
        net = dict.fromkeys(bench.NET_ZERO, 0)
        net.update(content_blocks=1, rpc_stream_failures=0, unresolved_rpc_payloads_preserved=0)
        sink = dict.fromkeys(bench.SINK_ZERO, 0)
        sink.update(overlay_decoded_ok=1, **dict.fromkeys(sc.MOVEMENT_COUNTERS, 0))
        sink.update(movement_component_streams=1, movement_component_complete=1,
                    movement_component_envelopes=1, movement_component_payload_bytes=30,
                    movement_component_unused_bits=5, movement_component_input_headers=1,
                    movement_component_discrepancy_headers=1)
        for a, b in bench.TALLIES:
            sink[a] = net[b] = 1
        return {"net": net, "sink": sink}

    quality = {**dict.fromkeys(bench.QUALITY_ZERO, 0), **scope(),
               "overlay_errors_unattributed": 0, "checkpoints_enabled": checkpoints, "checkpoints": None}
    if checkpoints:
        quality["checkpoints"] = {**scope(), "checkpoint_chunks": 1,
                                  **dict.fromkeys(sc.CHECKPOINT_ZERO, 0)}
        quality["checkpoints"]["sink"]["rpc_suffix_bits_dropped"] = 0
    return {**dict.fromkeys(sc.MANIFEST_ZERO, 0), "source_file": "/private/example.vrf", "elapsed_ms": 1,
            "source_size_bytes": 6, "quality": quality,
            "players": [{"subject": "private-player-marker"}], "replay_build": "synthetic"}


def valid_log(checkpoints=False, decoded=1, **overrides):
    counters = dict.fromkeys(sc.WHERE, 0)
    counters["overlay_decoded_ok"] = counters["overlay_rows_offered"] = decoded
    counters.update(overrides)
    return "\n".join(sc.render(line, counters) for line in sc.SPEC
                     if checkpoints or not line.keys[0].startswith("cp_"))


class MeasurementTests(TempDirTestCase):
    def test_the_zero_counters_are_the_shared_definition(self):
        self.assertIs(bench.NET_ZERO, sc.NET_ZERO)
        self.assertIs(bench.SINK_ZERO, sc.SINK_ZERO)

    def test_known_rss_units_and_missing_resources(self):
        usage = SimpleNamespace(ru_utime=2.0, ru_stime=1.0, ru_maxrss=42,
                                ru_inblock=7, ru_oublock=9)
        linux = bench.resource_metrics(usage, 2.0, "Linux")
        self.assertEqual(linux["peak_rss_bytes"], 42 * 1024)
        self.assertEqual(linux["cpu_total_seconds"], 3.0)
        self.assertEqual(linux["cpu_utilization_percent"], 150.0)
        self.assertEqual(bench.resource_metrics(usage, 2.0, "Darwin")["peak_rss_bytes"], 42)
        self.assertIsNone(bench.resource_metrics(usage, 2.0, "Unknown")["peak_rss_bytes"])
        self.assertTrue(all(v is None for v in bench.resource_metrics(None, 2.0, "Windows").values()))

    def test_windows_usage_is_bytes_with_unmeasured_block_io_and_zero_peak_is_null(self):
        usage = SimpleNamespace(ru_utime=1.5, ru_stime=0.5, ru_maxrss=123456,
                                ru_inblock=None, ru_oublock=None)
        values = bench.resource_metrics(usage, 4.0, "Windows")
        self.assertEqual((values["peak_rss_bytes"], values["cpu_total_seconds"],
                          values["cpu_utilization_percent"]), (123456, 2.0, 50.0))
        self.assertIsNone(values["io_input_blocks"])
        self.assertIsNone(values["io_output_blocks"])
        bench.validate_measurements({"wall_seconds": 4.0, **values})
        usage.ru_maxrss = 0
        self.assertIsNone(bench.resource_metrics(usage, 4.0, "Windows")["peak_rss_bytes"])

    def test_worker_measures_positive_cpu_and_peak_rss(self):
        # Count time on CPU even when other test workers preempt this child.
        code = ("x=bytearray(b'x')*(48*1024*1024)\n"
                "import time\nend=time.process_time()+0.2\n"
                "while time.process_time()<end: sum(range(1000))\n")
        result = bench.run_worker([MEASURED_PYTHON, "-c", code], self.tmp(), 30)
        values = result["measurements"]
        self.assertEqual((result["status"], result["exit_code"]), ("completed", 0))
        self.assertGreater(values["cpu_user_seconds"] + values["cpu_system_seconds"], 0.1)
        self.assertAlmostEqual(values["cpu_total_seconds"],
                               values["cpu_user_seconds"] + values["cpu_system_seconds"])
        self.assertGreater(values["cpu_utilization_percent"], 0)
        self.assertGreater(values["peak_rss_bytes"], 48 * 1024 * 1024)
        if sys.platform == "win32":
            self.assertIsNone(values["io_input_blocks"])
            self.assertIsNone(values["io_output_blocks"])
        bench.validate_measurements(values)

    def test_windows_measurement_failure_is_null_not_zero(self):
        if sys.platform == "win32":
            self.assertIsNone(bench.windows_usage(SimpleNamespace(_handle=0)))
        for failure in (OSError("denied"), AttributeError("no handle")):
            with self.subTest(failure=failure), \
                    mock.patch.object(bench.sys, "platform", "win32"), \
                    mock.patch.object(bench, "windows_usage", side_effect=failure):
                result = bench.measure([MEASURED_PYTHON, "-c", "pass"], self.tmp() / "p.log", 30)
            self.assertEqual((result["status"], result["exit_code"]), ("completed", 0))
            values = result["measurements"]
            self.assertGreater(values["wall_seconds"], 0)
            self.assertTrue(all(values[key] is None for key in bench.resource_metrics(None, 1.0, "Windows")))
            bench.validate_measurements(values)

    @contextlib.contextmanager
    def mock_measurement(self, wait, *, nt=False, fire=False):
        popen = mock.MagicMock()
        process = popen.return_value
        process.__enter__.return_value = process
        process.pid, process.returncode, process.poll.return_value = 4321, None, None
        process.wait.side_effect = wait
        # Keep pathlib on its host platform while exercising both group APIs.
        system = SimpleNamespace(name="nt" if nt else "posix", killpg=mock.Mock())
        with mock.patch.object(bench.subprocess, "Popen", popen), \
                mock.patch.object(bench.threading, "Timer") as timer, \
                mock.patch.object(signal, "SIGKILL", 9, create=True), \
                mock.patch.object(bench.subprocess, "run") as taskkill, \
                mock.patch.object(sc, "os", system), \
                mock.patch.object(bench.subprocess, "CREATE_NEW_PROCESS_GROUP", 0x200, create=True), \
                mock.patch.object(bench.sys, "platform", "win32" if nt else "linux"), \
                mock.patch.object(bench.platform, "system", return_value="Windows" if nt else "Linux"), \
                mock.patch.object(bench, "windows_usage") as windows_usage:
            windows_usage.return_value = None
            if fire:
                timer.return_value.start.side_effect = lambda: timer.call_args.args[1]()
            yield popen, process, timer, system.killpg, taskkill, windows_usage

    def _assert_killed(self, popen, process, killpg, taskkill, nt):
        options = popen.call_args.kwargs
        if nt:
            self.assertEqual(options.get("creationflags"), 0x200)
            self.assertNotIn("start_new_session", options)
            taskkill.assert_called_once()
            self.assertEqual(taskkill.call_args.args[0],
                             ["taskkill", "/T", "/F", "/PID", str(process.pid)])
            self.assertGreater(taskkill.call_args.kwargs["timeout"], 0)
        else:
            self.assertIs(options.get("start_new_session"), True)
            killpg.assert_any_call(process.pid, signal.SIGKILL)
        process.kill.assert_called()

    def test_cleanup_on_timeout_and_interrupt(self):
        for nt in (False, True):
            for outcome in ("timeout", "interrupt"):
                with self.subTest(windows=nt, outcome=outcome):
                    log = self.tmp() / "m.log"
                    wait = (mock.Mock(return_value=9) if outcome == "timeout"
                            else mock.Mock(side_effect=[KeyboardInterrupt, 0]))
                    with self.mock_measurement(wait, nt=nt, fire=outcome == "timeout") as mocks:
                        popen, process, timer, killpg, taskkill, _ = mocks
                        if outcome == "timeout":
                            result = bench.measure(["measured"], log, 30)
                            self.assertEqual((result["status"], result["exit_code"]), ("timeout", 9))
                            self.assertEqual(timer.call_args.args[0], 30)
                            if nt:
                                process.wait.assert_called_once_with(timeout=0.05)
                            else:
                                process.wait.assert_called_once_with()
                        else:
                            with self.assertRaises(KeyboardInterrupt):
                                bench.measure(["measured"], log, 30)
                            self.assertEqual(process.wait.call_count, 2)
                            self.assertGreater(process.wait.call_args.kwargs["timeout"], 0)
                        self._assert_killed(popen, process, killpg, taskkill, nt)

    def test_measure_timer_setup_interrupt_kills_group(self):
        with self.mock_measurement(mock.Mock(return_value=0)) as mocks:
            popen, process, timer, killpg, taskkill, _ = mocks
            timer.side_effect = KeyboardInterrupt
            with self.assertRaises(KeyboardInterrupt):
                bench.measure(["measured"], self.tmp() / "m.log", 30)
            self._assert_killed(popen, process, killpg, taskkill, False)

    def test_signal_during_popen_stops_the_worker_or_its_measured_group(self):
        for nt in (False, True):
            for worker in (False, True):
                handlers = {signal.SIGINT: signal.default_int_handler}
                with (self.subTest(windows=nt, worker=worker),
                      self.mock_measurement(mock.Mock(return_value=0), nt=nt) as mocks,
                      mock.patch.multiple(signal, signal=handlers.__setitem__, getsignal=handlers.get,
                                          SIGHUP=1, SIGBREAK=21, create=True),
                      sc.termination_signals()):
                    popen, process, _, killpg, taskkill, _ = mocks

                    def start(*args, **kwargs):
                        handlers[signal.SIGINT](signal.SIGINT, None)
                        return process

                    popen.side_effect = start
                    with self.assertRaises(KeyboardInterrupt):
                        if worker:
                            bench.run_worker(["measured"], self.tmp(), 30)
                        else:
                            bench.measure(["measured"], self.tmp() / "m.log", 30)
                    if worker:
                        self.assertFalse(taskkill.called or killpg.called or process.kill.called)
                        self.assertEqual(process.terminate.call_count, int(not nt))
                    else:
                        self._assert_killed(popen, process, killpg, taskkill, nt)
                    self.assertGreater(process.wait.call_args.kwargs["timeout"], 0)

    def test_windows_measure_reads_usage_before_exit_and_does_not_kill(self):
        log = self.tmp() / "m.log"
        usage = SimpleNamespace(ru_utime=1.5, ru_stime=0.5, ru_maxrss=2048,
                                ru_inblock=None, ru_oublock=None)
        with self.mock_measurement(mock.Mock(return_value=0), nt=True) as mocks:
            popen, process, timer, killpg, taskkill, windows_usage = mocks

            def read_usage(proc):
                self.assertIs(proc, process)
                self.assertFalse(popen.return_value.__exit__.called)
                return usage

            windows_usage.side_effect = read_usage
            result = bench.measure(["measured"], log, 30)
        self.assertEqual((result["status"], result["exit_code"]), ("completed", 0))
        self.assertEqual(popen.call_args.kwargs.get("creationflags"), 0x200)
        self.assertNotIn("start_new_session", popen.call_args.kwargs)
        self.assertEqual(result["measurements"]["peak_rss_bytes"], 2048)
        self.assertEqual(result["measurements"]["cpu_total_seconds"], 2.0)
        self.assertFalse(taskkill.called or killpg.called or process.kill.called)

    def test_windows_discarded_exit_peak_retains_live_bound_and_final_cpu_only(self):
        def usage(peak, cpu):
            return SimpleNamespace(ru_utime=cpu, ru_stime=0., ru_maxrss=peak, ru_inblock=None, ru_oublock=None)

        for final, expected, cpu in ((usage(0, 3.), 4096, 3.), (usage(8192, 3.), 8192, 3.), (None, 4096, None)):
            wait = mock.Mock(side_effect=[subprocess.TimeoutExpired("child", .05)] * 3 + [0])
            with self.subTest(final=final), self.mock_measurement(wait, nt=True) as mocks:
                mocks[-1].side_effect = [OSError("unavailable"), usage(4096, 1.), usage(4096, 2.), final]
                result = bench.measure(["child"], self.tmp() / "m.log", 30)
                values = result["measurements"]
                self.assertEqual(values["peak_rss_bytes"], expected)
                self.assertEqual(values["cpu_total_seconds"], cpu)
                self.assertEqual(result["status"], "completed")
                bench.validate_measurements(values)

    def test_run_worker_parent_interruption_stops_only_worker_with_bounded_grace(self):
        for nt in (False, True):
            for failure in (None, bench.subprocess.TimeoutExpired("worker", 1), OSError("wait")):
                with self.subTest(windows=nt, failure=failure):
                    directory = self.tmp()
                    popen = mock.MagicMock()
                    worker = popen.return_value
                    worker.__enter__.return_value = worker
                    worker.pid, worker.returncode, worker.poll.return_value = 4321, None, None
                    waits = [KeyboardInterrupt()]
                    if failure:
                        waits.append(failure)
                    worker.wait.side_effect = waits + [0]
                    with (mock.patch.object(bench.subprocess, "Popen", popen),
                          mock.patch.object(bench.subprocess, "run") as run,
                          mock.patch.object(bench.os, "killpg", create=True) as killpg,
                          mock.patch.object(bench.sys, "platform", "win32" if nt else "linux")):
                        with self.assertRaises(KeyboardInterrupt):
                            bench.run_worker(["measured"], directory, 30)
                    run.assert_not_called()
                    killpg.assert_not_called()
                    worker.__exit__.assert_called_once()
                    if nt:
                        worker.terminate.assert_not_called()
                    else:
                        worker.terminate.assert_called_once_with()
                    self.assertGreater(worker.wait.call_args_list[1].kwargs["timeout"], 0)
                    self.assertEqual(worker.kill.call_count, int(failure is not None))
                    if failure:
                        self.assertGreater(worker.wait.call_args_list[2].kwargs["timeout"], 0)

    def test_worker_captures_private_output_and_process_failure(self):
        directory = self.tmp()
        result = bench.run_worker([sys.executable, "-c", "print('PRIVATE'); raise SystemExit(7)"], directory, 10)
        self.assertEqual(result["exit_code"], 7)
        self.assertNotIn("PRIVATE", json.dumps(result))
        self.assertIn("PRIVATE", (directory / "parser.log").read_text(encoding="utf-8"))
        self.assertGreater(result["measurements"]["wall_seconds"], 0)

    def test_worker_timeout_fails_and_reaps_the_process(self):
        result = bench.run_worker([MEASURED_PYTHON, "-c", "import time; time.sleep(10)"], self.tmp(), 0.1)
        self.assertEqual(result["status"], "timeout")
        self.assertNotEqual(result["exit_code"], 0)
        self.assertLess(result["measurements"]["wall_seconds"], 5)

    def test_worker_missing_executable_is_explicit(self):
        result = bench.run_worker([str(self.tmp() / "absent")], self.tmp(), 10)
        self.assertEqual(result["status"], "launch_error")
        self.assertIsNone(result["exit_code"])

    def test_worker_rss_is_not_a_previous_childs_high_water_mark(self):
        high = bench.run_worker([MEASURED_PYTHON, "-c", "x=bytearray(b'x')*(64*1024*1024); print(len(x))"], self.tmp(), 10)
        low = bench.run_worker([MEASURED_PYTHON, "-c", "print('small')"], self.tmp(), 10)
        high_rss, low_rss = (x["measurements"]["peak_rss_bytes"] for x in (high, low))
        if high_rss is not None and low_rss is not None:
            self.assertGreater(high_rss - low_rss, 32 * 1024 * 1024)
        else:
            self.assertIsNone(high_rss)
            self.assertIsNone(low_rss)

    def test_paired_order_warmups_and_statistics(self):
        self.assertEqual(list(bench.plan(1, 2)), [
            ("warmup", 0, "baseline"), ("warmup", 0, "candidate"),
            ("measured", 0, "baseline"), ("measured", 0, "candidate"),
            ("measured", 1, "candidate"), ("measured", 1, "baseline")])
        rows = [{"phase": phase, "round": n, "variant": variant,
                 "measurements": {"wall_seconds": wall, "cpu_total_seconds": 0, "peak_rss_bytes": None}}
                for phase, n, variant, wall in (
                    ("warmup", 0, "baseline", 1000), ("measured", 0, "baseline", 4),
                    ("measured", 0, "candidate", 2), ("measured", 1, "candidate", 4),
                    ("measured", 1, "baseline", 8))]
        summary = bench.summarize(rows)
        self.assertEqual(summary["baseline"]["wall_seconds"]["median"], 6)
        self.assertEqual(summary["candidate"]["wall_seconds"]["median_absolute_deviation"], 1)
        ratios = bench.paired_ratios(rows)
        self.assertEqual(ratios["wall_seconds"]["candidate_over_baseline"], [0.5, 0.5])
        self.assertIsNone(ratios["cpu_total_seconds"])
        self.assertIsNone(ratios["peak_rss_bytes"])

    def test_invalid_measurement_and_partial_cpu_values_are_rejected(self):
        values = {"wall_seconds": 1.0, **bench.resource_metrics(None, 1.0, "Windows")}
        bench.validate_measurements(values)
        cases = [("wall_seconds", float("nan")), ("wall_seconds", 0),
                 ("peak_rss_bytes", -1), ("cpu_total_seconds", 1.0),
                 ("io_input_blocks", True)]
        cases.extend((key, 10**500) for key in
                     ("wall_seconds", "cpu_user_seconds", "cpu_system_seconds",
                      "cpu_total_seconds", "cpu_utilization_percent",
                      "peak_rss_bytes", "io_input_blocks", "io_output_blocks"))
        for key, value in cases:
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                bench.validate_measurements({**values, key: value})


class EquivalenceTests(TempDirTestCase):
    def make_export(self, checkpoints=False):
        directory = self.tmp()
        for table in bench.MAIN_TABLES + (bench.CHECKPOINT_TABLES if checkpoints else ()):
            (directory / (table + ".parquet")).write_bytes(b"PAR1syntheticPAR1")
        (directory / "manifest.json").write_text(json.dumps(valid_manifest(checkpoints)), encoding="utf-8")
        log = self.tmp() / "parser.log"
        log.write_text(valid_log(checkpoints), encoding="utf-8")
        return directory, log

    def test_hashes_cover_raw_tables_and_private_manifest_values(self):
        directory, log = self.make_export()
        original = bench.fingerprint(directory, log, False, 6)
        self.assertNotIn("private-player-marker", json.dumps(original))
        self.assertNotIn("example.vrf", json.dumps(original))
        manifest = valid_manifest()
        manifest["source_file"] = "/another/private/path.vrf"
        manifest["elapsed_ms"] = 200
        (directory / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        changed = bench.fingerprint(directory, log, False, 6)
        self.assertTrue(bench.same_output(original, changed))
        manifest["players"][0]["subject"] = "changed-private-player"
        (directory / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        self.assertFalse(bench.same_output(original, bench.fingerprint(directory, log, False, 6)))
        (directory / "fields.parquet").write_bytes(b"PAR1MUTATION!PAR1")
        self.assertNotEqual(original["tables"]["fields.parquet"], bench.fingerprint(directory, log, False, 6)["tables"]["fields.parquet"])

    def test_runs_differing_only_in_summary_counters_are_not_equivalent(self):
        directory, log = self.make_export()
        original = bench.fingerprint(directory, log, False, 6)
        log.write_text(valid_log(decoded=2), encoding="utf-8")
        changed = bench.fingerprint(directory, log, False, 6)
        self.assertEqual((changed["tables"], changed["manifest_sha256"]),
                         (original["tables"], original["manifest_sha256"]))
        self.assertNotEqual(changed["counters"], original["counters"])
        self.assertFalse(bench.same_output(original, changed))

    def test_manifest_from_a_different_input_size_is_rejected(self):
        directory, log = self.make_export()
        bench.fingerprint(directory, log, False, 6)
        for size in (5, 7):
            with self.subTest(size=size), self.assertRaisesRegex(ValueError, "input size"):
                bench.fingerprint(directory, log, False, size)

    def test_missing_tables_and_invalid_envelopes_are_rejected(self):
        for action in ("missing", "magic", "extra"):
            with self.subTest(action=action):
                directory, log = self.make_export()
                if action == "missing":
                    (directory / "fields.parquet").unlink()
                elif action == "magic":
                    (directory / "fields.parquet").write_bytes(b"not parquet")
                else:
                    (directory / "unexpected.txt").write_text("extra", encoding="utf-8")
                with self.assertRaises(ValueError):
                    bench.fingerprint(directory, log, False, 6)

    def test_manifest_count_is_a_u64_and_not_a_bool(self):
        self.assertEqual(bench.count({"x": sc.U64_MAX}, "x"), sc.U64_MAX)
        for value in (sc.U64_MAX + 1, True, False, -1, 1.0, "0"):
            with self.subTest(value=value), self.assertRaises(ValueError):
                bench.count({"x": value}, "x")

    def test_manifest_u64_overflow_is_rejected(self):
        for value, accepted in ((sc.U64_MAX, True), (sc.U64_MAX + 1, False)):
            with self.subTest(value=value):
                directory, log = self.make_export()
                manifest = valid_manifest()
                net, sink = manifest["quality"]["net"], manifest["quality"]["sink"]
                net["content_blocks"] = sink["sink_content_blocks"] = value
                (directory / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
                if accepted:
                    bench.fingerprint(directory, log, False, 6)
                else:
                    with self.assertRaises(ValueError):
                        bench.fingerprint(directory, log, False, 6)

    def test_raw_manifest_is_strictly_parsed_before_count_checks(self):
        directory, log = self.make_export()
        manifest = (directory / "manifest.json").read_text(encoding="utf-8")
        for raw in (manifest.replace('"source_size_bytes": 6',
                                     '"source_size_bytes": 6, "source_size_bytes": 6'),
                    manifest.replace('"elapsed_ms": 1', '"elapsed_ms": NaN')):
            (directory / "manifest.json").write_text(raw, encoding="utf-8")
            with self.assertRaises(ValueError):
                bench.fingerprint(directory, log, False, 6)

    def test_missing_invalid_and_error_counters_are_rejected(self):
        for mutation in ("missing", "negative", "boolean", "error", "lost_rpc", "no_work", "unused_bits", "tally"):
            with self.subTest(mutation=mutation):
                manifest = valid_manifest()
                net, sink = manifest["quality"]["net"], manifest["quality"]["sink"]
                if mutation == "missing":
                    del net["malformed_packets"]
                elif mutation == "negative":
                    net["malformed_packets"] = -1
                elif mutation == "boolean":
                    net["malformed_packets"] = False
                elif mutation == "error":
                    sink["array_errors"] = 1
                elif mutation == "lost_rpc":
                    net["rpc_stream_failures"] = 1
                elif mutation == "no_work":
                    sink["overlay_decoded_ok"] = 0
                elif mutation == "unused_bits":
                    sink["movement_component_unused_bits"] = 8
                elif mutation == "tally":
                    sink["sink_rpcs_emitted"] = 2
                with self.assertRaises((ValueError, KeyError)):
                    bench.quality_check(manifest, False)

    def test_checkpoint_evidence_and_mode_are_required(self):
        manifest = valid_manifest(True)
        bench.quality_check(manifest, True)
        with self.assertRaises(ValueError):
            bench.quality_check(manifest, False)
        manifest["quality"]["checkpoints"]["checkpoint_chunks"] = 0
        with self.assertRaises(ValueError):
            bench.quality_check(manifest, True)

    def test_obsolete_movement_contract_is_not_an_equivalent_benchmark(self):
        for checkpoint in (False, True):
            manifest = valid_manifest(checkpoint)
            sink = (manifest["quality"]["checkpoints"] if checkpoint
                    else manifest["quality"])["sink"]
            for key in sc.MOVEMENT_COUNTERS:
                del sink[key]
            sink.update(dict.fromkeys(sc.LEGACY_MOVEMENT_COUNTERS, 0))
            with self.assertRaisesRegex(ValueError, "obsolete movement counter contract"):
                bench.quality_check(manifest, checkpoint)

    def test_summary_missing_line_or_unreconciled_counters_fail(self):
        directory, log = self.make_export()
        original = valid_log()
        for text in ("\n".join(original.splitlines()[1:]),
                     original.replace("Rows offered: 1", "Rows offered: 2"),
                     original.replace("Array leaf errs: 0", "Array leaf errs: 1"),
                     original + "\nArray leaf errs: 1"):
            log.write_text(text, encoding="utf-8")
            with self.assertRaises(ValueError):
                bench.fingerprint(directory, log, False, 6)

    def test_bad_checkpoint_suffix_trailing_bytes_movement_or_tallies_invalidate_sample(self):
        directory, log = self.make_export(True)
        for key in ("cp_rpc_suffix_bits_dropped", "cp_trailing_bytes", "movement_component_streams",
                    "cp_movement_component_input_headers", "cp_sink_actor_opens", "rpcs_emitted"):
            log.write_text(valid_log(True, **{key: 1}), encoding="utf-8")
            with self.subTest(key=key), self.assertRaises(ValueError):
                bench.fingerprint(directory, log, True, 6)

    def test_printed_network_errors_invalidate_an_otherwise_clean_sample(self):
        directory, log = self.make_export()
        for key in (*sc.NET_ZERO, "rpc_payloads_lost"):
            if key in sc.WHERE:
                with self.subTest(key=key):
                    log.write_text(valid_log(**{key: 1}), encoding="utf-8")
                    with self.assertRaisesRegex(ValueError, "summary error counter"):
                        bench.fingerprint(directory, log, False, 6)
        log.write_text(valid_log(unresolved_rpc_payloads_preserved=2, rpc_suffix_bits_dropped=3,
                                 skipped_bits=4), encoding="utf-8")
        bench.fingerprint(directory, log, False, 6)

    def test_quality_and_checkpoint_loss_counters_are_required_and_zero(self):
        manifest = valid_manifest(True)
        quality = manifest["quality"]
        cp = quality["checkpoints"]
        quality["net"].update(rpc_stream_failures=3, unresolved_rpc_payloads_preserved=3)
        quality["sink"]["rpc_suffix_bits_dropped"] = 4
        cp["checkpoint_movement_rows_dropped"] = 7
        bench.quality_check(manifest, True)
        for scope, key in ((quality, "overlay_errors_unattributed"), (cp, "checkpoint_actor_rows_dropped"),
                           (cp["sink"], "rpc_suffix_bits_dropped")):
            for value in (1, True, -1, "0", None):
                with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                    scope[key] = value
                    bench.quality_check(manifest, True)
            del scope[key]
            with self.subTest(key=key, missing=True), self.assertRaisesRegex(KeyError, key):
                bench.quality_check(manifest, True)
            scope[key] = 0

    def test_nonfinite_and_duplicate_json_are_rejected(self):
        for text in ('{"x":NaN}', '{"x":Infinity}', '{"x":1,"x":2}'):
            with self.subTest(text=text), self.assertRaises(ValueError):
                bench.strict_json(text)


class MainTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()
        self.replay = self.root / "private-replay-marker.vrf"
        self.replay.write_bytes(b"replay")

    def executable(self, name, mutation="", *, checkpoints=False):
        script = self.root / (name + ".py")
        tables = bench.MAIN_TABLES + (bench.CHECKPOINT_TABLES if checkpoints else ())
        manifest = json.dumps(valid_manifest(checkpoints))
        script.write_text(
            "import os, sys\n"
            "out=sys.argv[sys.argv.index('--out')+1]; os.mkdir(out)\n"
            f"tables={tables!r}\n"
            "for table in tables:\n"
            "    with open(os.path.join(out,table+'.parquet'),'wb') as f: f.write(b'PAR1syntheticPAR1')\n"
            f"text={valid_log(checkpoints)!r}\n" + mutation + "\n"
            f"with open(os.path.join(out,'manifest.json'),'w',encoding='utf-8') as f: f.write({manifest!r})\n"
            "print(text)\n", encoding="utf-8")
        return script

    def run_benchmark(self, baseline, candidate, *, warmups=1, repeats=2, extra=()):
        output = self.root / "report.json"
        work = self.root / "private-work"
        real_worker = bench.run_worker

        def python_script(command, directory, timeout):
            return real_worker([MEASURED_PYTHON, *command], directory, timeout)

        argv = ["--baseline-exe", str(baseline), "--candidate-exe", str(candidate),
                "--replay", str(self.replay), "--work-dir", str(work), "--output", str(output),
                "--warmups", str(warmups), "--repeats", str(repeats)]
        with mock.patch.object(bench, "run_worker", side_effect=python_script), contextlib.redirect_stdout(io.StringIO()) as stdout:
            result = bench.main([*argv, *extra])
        return result, json.loads(output.read_text(encoding="utf-8")), stdout.getvalue()

    def test_complete_run_is_paired_private_and_preserves_input(self):
        check = "assert '--low-resource' not in sys.argv"
        result, report, stdout = self.run_benchmark(self.executable("baseline", check),
                                                    self.executable("candidate", check))
        self.assertEqual(result, 0, stdout)
        self.assertFalse(report["configuration"]["low_resource"])
        self.assertTrue(report["equivalent"])
        self.assertEqual(report["status"], "completed")
        self.assertEqual(len(report["samples"]), 6)
        self.assertEqual(report["summary"]["baseline"]["wall_seconds"]["samples"], 2)
        self.assertEqual(report["provenance_before"], report["provenance_after"])
        self.assertEqual(self.replay.read_bytes(), b"replay")
        combined = json.dumps(report) + stdout
        for marker in (str(self.root), json.dumps(str(self.root))[1:-1],
                       "private-replay-marker", "private-player-marker"):
            self.assertNotIn(marker, combined)
        work = self.root / "private-work"
        self.assertFalse(list(work.glob("*/export")))
        requests = [json.loads(p.read_text(encoding="utf-8"))["command"]
                    for p in work.glob("*/request.json")]
        self.assertEqual(len(requests), 6)
        outputs = {cmd[cmd.index("--out") + 1] for cmd in requests}
        self.assertEqual(len(outputs), 6)
        self.assertEqual(len({len(path) for path in outputs}), 1)

    def test_low_resource_applies_to_both_exporters_including_warmups(self):
        check = "assert sys.argv.count('--low-resource') == sys.argv.count('--checkpoints') == 1"
        result, report, stdout = self.run_benchmark(
            self.executable("baseline", check, checkpoints=True),
            self.executable("candidate", check, checkpoints=True),
            repeats=1, extra=["--low-resource", "--checkpoints"])
        self.assertEqual(result, 0, stdout)
        self.assertTrue(report["configuration"]["low_resource"])
        self.assertTrue(report["configuration"]["checkpoints"])
        self.assertEqual([(sample["phase"], sample["variant"]) for sample in report["samples"]],
                         [("warmup", "baseline"), ("warmup", "candidate"),
                          ("measured", "baseline"), ("measured", "candidate")])
        self.assertEqual(len(report["reference_output"]["tables"]), 13)

    def test_changed_raw_output_invalidates_even_equal_counters(self):
        mutation = "with open(os.path.join(out,'fields.parquet'),'wb') as f: f.write(b'PAR1MUTATION!PAR1')"
        result, report, _ = self.run_benchmark(self.executable("baseline"), self.executable("candidate", mutation))
        self.assertEqual(result, 1)
        self.assertFalse(report["equivalent"])
        self.assertIsNone(report["comparison"])
        self.assertEqual(report["samples"][-1]["exit_code"], 0)
        self.assertEqual((self.root / "private-work" / "warmup-000-test" / "error.txt")
                         .read_text(encoding="utf-8"), "export outputs or counters differ")
        self.assertNotIn("reference_output", report)

    def test_real_failed_export_does_not_become_a_fast_sample(self):
        result, report, _ = self.run_benchmark(self.executable("baseline"), self.executable("candidate", "raise SystemExit(9)"))
        self.assertEqual(result, 1)
        self.assertFalse(report["equivalent"])
        self.assertIsNone(report["comparison"])
        self.assertEqual(report["samples"][-1]["exit_code"], 9)

    def test_missing_summary_counter_prevents_comparison(self):
        result, report, _ = self.run_benchmark(self.executable("baseline"), self.executable("candidate", "text='missing summaries'"))
        self.assertEqual(result, 1)
        self.assertFalse(report["equivalent"])
        self.assertIsNone(report["comparison"])
        self.assertEqual(report["samples"][-1]["exit_code"], 0)
        self.assertEqual((self.root / "private-work" / "warmup-000-test" / "error.txt")
                         .read_text(encoding="utf-8"),
                         "summary counter is missing, duplicated or out of range")

    def test_input_mutation_is_detected_after_measurements(self):
        mutation = "with open(sys.argv[2],'wb') as f: f.write(b'CHANGED')"
        result, report, _ = self.run_benchmark(self.executable("baseline"), self.executable("candidate", mutation),
                                               warmups=0, repeats=1)
        self.assertEqual(result, 1)
        self.assertFalse(report["equivalent"])
        self.assertNotEqual(report["provenance_before"]["input"], report["provenance_after"]["input"])
        self.assertIsNone(report["comparison"])

    def test_inconsistent_worker_results_never_reach_the_public_report(self):
        exe = self.executable("baseline")
        data = {"wall_seconds": 1.0, **bench.resource_metrics(None, 1.0, "Linux")}
        worker = {"status": "completed", "exit_code": 0, "measurements": data}
        valid = {"tables": {}, "manifest_sha256": "a", "counters": {}, "output_bytes": 1, "parquet_bytes": 1}
        args = SimpleNamespace(checkpoints=False, low_resource=False, timeout=10, keep_exports=False)
        for bad in ({"exit_code": False}, {"status": "private/path"},
                    {"measurements": data | {"unrecognized": "private/path"}},
                    {"measurements": data | {"io_input_blocks": 0.5}},
                    {"measurements": data | {"cpu_total_seconds": 3.0, "cpu_user_seconds": 1.0,
                                               "cpu_system_seconds": 1.0, "cpu_utilization_percent": 200.0}},
                    {"measurements": data | {"cpu_total_seconds": 2.0, "cpu_user_seconds": 1.0,
                                               "cpu_system_seconds": 1.0, "cpu_utilization_percent": 300.0}}):
            with (self.subTest(bad=bad), mock.patch.object(bench, "run_worker", return_value=worker | bad),
                  mock.patch.object(bench, "fingerprint", return_value=valid)):
                args.work_dir = self.tmp()
                sample, failure, _ = bench._run_sample(args, {"baseline": exe, "input": self.replay},
                                                        6, ("measured", 0, "baseline"), None)
                self.assertNotIn("private/path", json.dumps(sample))
                self.assertIsNotNone(failure)
                self.assertFalse(sample["valid"])

    def test_invalid_arguments_never_start_an_export(self):
        exe = self.executable("baseline")
        saved = self.root / "saved.json"
        saved.write_bytes(b"previous")
        blocker = self.root / "blocker"
        blocker.write_bytes(b"not a directory")
        disguised = self.root / "missing" / ".."
        common = ["--baseline-exe", str(exe), "--candidate-exe", str(exe),
                  "--replay", str(self.replay), "--output", str(self.root / "report.json"),
                  "--work-dir", str(self.root / "private-work")]
        for extra in (["--repeats", "0"], ["--warmups", "-1"], ["--timeout", "nan"], ["--timeout", "1e30"],
                      ["--output", str(disguised / saved.name)],
                      ["--work-dir", str(disguised / saved.name)],
                      ["--timeout", "0"], ["--output", str(self.replay)],
                      ["--output", str(self.root / "private-work" / "report.json")],
                      ["--output", str(blocker / "report.json"),
                       "--work-dir", str(self.root / "blocked-direct")],
                      ["--output", str(blocker / "sub" / "report.json"),
                       "--work-dir", str(self.root / "blocked-ancestor")],
                      ["--work-dir", str(blocker / "work")],
                      ["--output", str(self.root / "new-root"), "--work-dir", str(self.root / "new-root" / "private")],
                      ["--output", str(self.root / "private-work" / "warmup-000-base" / "request.json")]):
            with self.subTest(extra=extra), mock.patch.object(bench, "run_worker") as run, contextlib.redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit) as exc:
                    bench.main([*common, *extra])
                self.assertEqual(exc.exception.code, 2)
                run.assert_not_called()
        self.assertEqual(saved.read_bytes(), b"previous")
        self.assertEqual(blocker.read_bytes(), b"not a directory")
        self.assertFalse((self.root / "missing").exists())
        self.assertFalse((self.root / "private-work").exists())
        self.assertFalse((self.root / "blocked-direct").exists())
        self.assertFalse((self.root / "blocked-ancestor").exists())

    def test_denied_existing_output_is_refused_without_overwrite(self):
        exe = self.executable("baseline")
        output = self.root / "report.json"
        output.write_bytes(b"previous")
        work = self.root / "private-work"
        argv = ["--baseline-exe", str(exe), "--candidate-exe", str(exe),
                "--replay", str(self.replay), "--output", str(output),
                "--work-dir", str(work), "--warmups", "0", "--repeats", "1"]
        fake = {"status": "failed", "exit_code": 1, "measurements": {}}
        with (denied_stat(output), denied_lstat(output),
              mock.patch.object(bench, "run_worker", return_value=fake) as run,
              contextlib.redirect_stdout(io.StringIO()),
              contextlib.redirect_stderr(io.StringIO()) as errors):
            code = bench.main(argv)
        self.assertEqual(output.read_bytes(), b"previous")
        self.assertEqual(code, 1)
        self.assertIn("FAILED:", errors.getvalue())
        self.assertNotIn("Traceback", errors.getvalue())
        run.assert_not_called()
        self.assertFalse(work.exists())


if __name__ == "__main__":
    unittest.main()
