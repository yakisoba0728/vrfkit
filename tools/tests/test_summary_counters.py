"""The summary-counter spec against the Rust that prints the summary.

Every line must be one summary.rs prints, each key must name the argument at
its position (read off summary.rs, not the spec), each pattern must match
exactly one printed line, and a line that is not printed must read as missing.
"""
import os
import re
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from support import REPO, TempDirTestCase, run_cli
import summary_counters as sc

DRIVER = REPO / "crates" / "vrfkit" / "src"
SUMMARY_RS = DRIVER / "driver" / "summary.rs"
REPORT_RS = DRIVER / "report.rs"

#: Keys whose Rust argument is spelled differently; every other key, `cp_`
#: dropped, equals its argument with the receiver path joined by `_`.
RUST_NAMES = {
    "chunks": "chunks_processed", "packets": "total_packets", "cp_frame_packets": "packets",
    "frame_non_finite_times": "non_finite_frame_times",
    "cp_frame_non_finite_times": "non_finite_frame_times",
    "overlay_decode_errors": "overlay_decoded_err", "cp_overlay_decode_errors": "overlay_decoded_err",
    "overlay_raw_skip": "overlay_raw_or_skip", "cp_overlay_raw_skip": "overlay_raw_or_skip",
    "overlay_rows_offered": "total",
    **{f"{cp}sink_{name}": name for cp in ("", "cp_")
       for name in ("actor_opens", "actor_closes", "content_blocks")},
}


def split_args(text: str) -> list[str]:
    """Top-level comma-separated arguments."""
    args, depth, current = [], 0, ""
    for ch in text:
        depth += (ch in "([") - (ch in ")]")
        if ch == "," and depth == 0:
            args.append(current.strip())
            current = ""
        else:
            current += ch
    return [a for a in args + [current.strip()] if a]


def printed_lines() -> list[tuple[str, list[str], bool]]:
    """`(format, argument expressions, in print_checkpoints)` for every
    `report_line!` in summary.rs, whitespace collapsed, each `report::` formatter
    expanded into its own format string and arguments, inline `{name}`
    placeholders taking `name` as their argument."""
    source = SUMMARY_RS.read_text(encoding="utf-8")
    formatters = {name: (fmt, split_args(args)) for name, fmt, args in re.findall(
        r'pub fn (\w+)\([^)]*\) -> String \{\s*format!\(\s*"([^"]*)",(.*?)\)\s*\}',
        REPORT_RS.read_text(encoding="utf-8"), re.S)}
    assert "frame_skips" in formatters, "report.rs formatters were not found"
    # route_counts() uses the descriptor order, shared by both passes.
    routes = (DRIVER / "sink" / "measured_routes.rs").read_text(encoding="utf-8")
    rows = re.findall(r'=>\s*(route_children_\w+),\s*"([^"]+)",', routes)
    assert len(rows) == len(sc.ROUTES), "measured routes were not found"
    formatters["route_children"] = (" / ".join("{} " + label for _, label in rows),
                                    ["sink." + field for field, _ in rows])
    # Expand the two calls at their actual positions, retaining their literal prefixes.
    shared = re.search(r"fn print_array_exceptions\([^{]*\) \{(.*?)\n}", source, re.S).group(1)
    source = re.sub(r'print_array_exceptions\(out, sink, "(.*?)"\);',
                    lambda m: shared.replace("{prefix}", m[1]), source.replace(shared, ""))
    start = source.index("fn print_checkpoints(")
    end = source.index("\nfn ", start + 1)
    out = []
    for m in re.finditer(r'report_line!\(\s*out,\s*"((?:[^"\\]|\\.)*)"(.*?)\);', source, re.S):
        fmt, args = " ".join(m.group(1).split()), split_args(m.group(2))
        if args and args[0].startswith("report::"):
            call = re.match(r"report::(\w+)\(", args[0]).group(1)
            fmt = fmt.replace("{}", formatters[call][0], 1)
            args = formatters[call][1] + args[1:]
        named = iter(args)
        args = [next(named) if p == "{}" else p[1:-1] for p in sc.PLACEHOLDER.findall(fmt)]
        out.append((fmt, args, start < m.start() < end))
    assert len(out) > 100, "summary.rs literals were not found"
    return out


def rust_name(expr: str) -> str:
    expr = re.sub(r"^report::count_or_unknown\((.*)\(\)\)$", r"\1", expr)
    expr = re.sub(r"^&?(totals|net_stats|stats|cp)\.", "", expr)
    expr = re.sub(r"^(sink|net)\.", "", expr).replace("skips.", "frame_")
    return expr.replace(".", "_")


class BaselineInputs(unittest.TestCase):
    def test_default_executables_follow_the_host_platform(self):
        import check_corpus_baseline
        import check_export_baseline
        import check_metrics_baseline
        import validate_metrics_corpus

        native = "vrfkit.exe" if os.name == "nt" else "vrfkit"
        for script, exe in ((check_corpus_baseline, check_corpus_baseline.DEFAULT_EXE),
                            (check_export_baseline, check_export_baseline.DEFAULT_EXE),
                            (check_metrics_baseline, check_metrics_baseline.DEFAULT_EXE),
                            (validate_metrics_corpus, validate_metrics_corpus.VRFKIT)):
            with self.subTest(script=script.__name__):
                self.assertEqual(exe, REPO / "target" / "release" / native)

    def test_both_stored_separator_styles_resolve_under_the_corpus_directory(self):
        root = Path("corpus")
        with mock.patch.dict(os.environ, {"VRFKIT_CORPUS_DIR": str(root)}):
            for label in (r"build_0000\match.vrf", "build_0000/match.vrf"):
                with self.subTest(label=label):
                    self.assertEqual(sc.baseline_input(None, label), root / "build_0000" / "match.vrf")
                    self.assertEqual(sc.baseline_input(Path("other.vrf"), label), root / "other.vrf")

    def test_cross_platform_anchors_do_not_get_written_to_a_new_baseline(self):
        for path in ("/local/match.vrf", r"C:\local\match.vrf", r"\\host\path\match.vrf"):
            with self.subTest(path=path):
                self.assertTrue(sc.machine_path(Path(path), "", "replay", Path("baseline.json")))
        self.assertIsNone(sc.machine_path(Path("match.vrf"), "", "replay", Path("baseline.json")))

    @mock.patch.dict(os.environ, VRFKIT_REQUIRE_CORPUS="")
    def test_missing_input_escapes_an_unencodable_path_for_skip_and_required(self):
        message = "replay not present (corpus-\uacb0\uacfc/match.vrf)"
        for require, code, marker in ((False, 0, "SKIP:"), (True, 2, "REQUIRED INPUT MISSING")):
            with self.subTest(require=require):
                got, out, err = run_cli(lambda args: sc.missing_input(message, require),
                                        encoding="cp1252")
                self.assertEqual((got, bool(err)), (code, require))
                self.assertIn(marker, out + err)
                self.assertIn("\\uacb0\\uacfc", out + err)


class SpecTests(unittest.TestCase):
    def test_optional_whitespace_indentation_and_crlf_for_every_format(self):
        for line in sc.SPEC:
            values = dict.fromkeys(line.keys, 1)
            rendered = sc.render(line, values)
            for text in (rendered, rendered + "\r\n", "\t" + rendered.replace(" ", "\t") + " \t\r",
                         " \t " + rendered.replace(" ", "  ") + " \t\r\n"):
                with self.subTest(line=line.fmt, text=text):
                    self.assertEqual(sc.read(text, line.keys), values)

    def test_read_accepts_a_one_shot_wanted_iterable(self):
        self.assertEqual(sc.read("Chunks: 4\nPackets: 9\n", (k for k in ("chunks", "packets"))),
                         {"chunks": 4, "packets": 9})

    def test_unrecognized_continuation_and_quoted_or_prefixed_labels_are_ignored(self):
        wanted = ("chunks", "packets")
        for text in ("Chunks 4\n", "Other: 4\n", "'Chunks': 4\n",
                     "note: Chunks: 4\n", "Chunks: 4 trailing\n", "continued text\n"):
            with self.subTest(text=text):
                self.assertEqual(sc.read(text, wanted), dict.fromkeys(wanted))
        self.assertEqual(sc.read("error: Chunks: 0\ncontinued text\nChunks: 4\n", wanted),
                         {"chunks": 4, "packets": None})

    def test_counters_must_be_unambiguous_whole_line_u64_values(self):
        for text in ("Chunks:\n4", "Chunks: 4\nChunks: 7", "Chunks: 4\r\nChunks: 4",
                     "Chunks: " + str(2**64), "Chunks: " + "9" * 5000):
            with self.subTest(sample=text[:40]):
                self.assertIsNone(sc.read(text, ["chunks"])["chunks"])
        self.assertEqual(sc.read(f"\tChunks:\t{2**64-1}\r\n", ["chunks"]), {"chunks": 2**64-1})

    def test_an_exact_label_with_a_malformed_duplicate_is_ambiguous_in_either_order(self):
        for broken in ("Chunks: -1", "Chunks: 1.5", "Chunks: unknown", "Chunks: " + "9" * 30):
            for text in ("Chunks: 2\n" + broken, broken + "\nChunks: 2"):
                with self.subTest(text=text):
                    self.assertIsNone(sc.read(text, ["chunks"])["chunks"])

    def test_diagnostic_tail_counts_only_nonblank_lines(self):
        self.assertEqual(sc.tail("one\n\t\ntwo\r\nthree\n\n \n", 2), "two | three")

    def test_tail_keeps_the_final_failure_and_last_characters_when_truncated(self):
        for text in ("A" * 300 + "\nFATAL\n", "x" * 300 + "FATAL\n"):
            tail = sc.tail(text, width=40)
            self.assertTrue(tail.endswith("FATAL"), tail)
            self.assertLessEqual(len(tail), 40)

    def test_tail_with_zero_width_or_lines_is_empty(self):
        for lines, width in ((0, 200), (3, 0)):
            self.assertEqual(sc.tail("a\nb\n", lines, width), "")

    def test_every_line_is_printed_and_each_key_names_its_argument(self):
        printed = {fmt: (args, checkpoint) for fmt, args, checkpoint in printed_lines()}
        for line in sc.SPEC:
            with self.subTest(line=line.fmt):
                self.assertIn(line.fmt, printed, "summary.rs prints no such line")
                args, checkpoint = printed[line.fmt]
                self.assertEqual(len(args), len(line.keys))
                for key, arg in zip(line.keys, args):
                    self.assertEqual(key.startswith("cp_"), checkpoint, key)
                    self.assertEqual(RUST_NAMES.get(key, key.removeprefix("cp_")),
                                     rust_name(arg), f"{key} reads {arg}")

    def test_diagnostics_outside_the_counter_table_still_appear_in_rust(self):
        # Cover the reverse direction too. Named auxiliary lines can carry loss
        # diagnostics even when the machine-readable guard uses the manifest.
        # Count only the simple placeholders that printed_lines expands.
        extras = {"Elapsed": 0, "ReplayData frames": 1, "Partial causes": 9, "Diagnostics": 2,
                  "ReplayData unread": 1, "Event unread": 1, "Struct blob err": 1, "Movement err": 1,
                  "Event layout msg": 1, "MultiContents items": 1, "Checkpoint causes": 9,
                  "Checkpoint raw": 1, "Checkpoint diag": 2, "Dropped": 2, "Checkpoint blob error": 1,
                  "Checkpoint movement": 1, "Checkpoint movement error": 1, "Checkpoint MultiContents": 1,
                  "manifest.json": 1, "DROPPED TABLE": 1, "Typed": 1, "Handle conflicts": 1}
        known = {line.fmt for line in sc.SPEC}
        actual = [(fmt.partition(":")[0], len(args)) for fmt, args, _ in printed_lines()
                  if fmt not in known and re.match(r"[A-Za-z][^:]+: ", fmt)]
        self.assertCountEqual(actual, extras.items())

    def test_each_pattern_matches_exactly_one_printed_line(self):
        """A pattern matching two lines reads whichever comes first."""
        rendered = [sc.PLACEHOLDER.sub("7", fmt) for fmt, _, _ in printed_lines()]
        for line in sc.SPEC:
            with self.subTest(line=line.fmt):
                hits = [text for text in rendered if line.pattern.search("  " + text + "\n")]
                self.assertEqual(len(hits), 1, hits)

    def test_each_key_reads_its_own_number_and_a_dropped_line_reads_as_missing(self):
        numbers = {key: 11 + 13 * i for i, key in enumerate(sc.WHERE)}
        printed = ["  " + sc.render(line, numbers).replace(",", "") for line in sc.SPEC]
        self.assertEqual(sc.read("\n".join(printed), sc.WHERE), numbers)
        for i, line in enumerate(sc.SPEC):
            with self.subTest(line=line.fmt):
                got = sc.read("\n".join(printed[:i] + printed[i + 1:]), sc.WHERE)
                self.assertEqual(got, {k: None if k in line.keys else v
                                       for k, v in numbers.items()})

    def test_a_label_quoted_in_free_text_is_not_read(self):
        """`Struct blob err:` prints free text; a quoted 0 ahead of the real
        line would pass a replay with 7 leaf errors."""
        quoted = "  Struct blob err:  stopped near Array leaf errs: 0 / Trailing bytes: 0\n"
        real = "  Array leaf errs:  7\n  Trailing bytes:   9\n"
        wanted = ("array_leaf_decode_errors", "cp_trailing_bytes")
        for text in (quoted + real, real + quoted):
            self.assertEqual(sc.read(text, wanted), dict(zip(wanted, (7, 9))))
        self.assertEqual(sc.read(quoted, wanted), dict.fromkeys(wanted))

    def test_labels_name_the_line_and_the_count(self):
        self.assertEqual([sc.label(k) for k in ("overlay_decode_errors", "array_errors",
                                                "movement_component_errors",
                                                "cp_overlay_decode_errors",
                                                "cp_array_leaf_decode_errors")],
                         ["Decode errors", "Array decode errors", "Movement components errors",
                          "Checkpoint Overlay errors", "Checkpoint leaf typed decode errors"])


class MovementContractTests(unittest.TestCase):
    def counters(self):
        return dict(zip(sc.MOVEMENT_COUNTERS, (4, 2, 2, 1, 3, 80, 9, 2, 1)),
                    movement_rpc_errors=3)

    def test_failed_prefixes_empty_components_and_orphans_reconcile(self):
        counters = self.counters()
        self.assertEqual(sc.movement_contract_errors(counters, require_work=True), [])
        checkpoint = {"cp_" + key: value for key, value in counters.items()}
        self.assertEqual(sc.movement_contract_errors(checkpoint, "cp_"), [])
        empty = dict.fromkeys((*sc.MOVEMENT_COUNTERS, "movement_rpc_errors"), 0)
        self.assertEqual(sc.movement_contract_errors(empty), [])
        self.assertIn("no movement component decoding evidence",
                      " ".join(sc.movement_contract_errors(empty, require_work=True)))

    def test_each_native_counter_is_required_and_must_be_a_nonnegative_integer(self):
        for key in (*sc.MOVEMENT_COUNTERS, "movement_rpc_errors"):
            for value in (None, True, -1, "0", 0.0, "absent"):
                with self.subTest(key=key, value=value):
                    counters = self.counters()
                    if value == "absent":
                        del counters[key]
                    else:
                        counters[key] = value
                    self.assertIn(key, " ".join(sc.movement_contract_errors(counters)))

    def test_each_native_component_order_relation_has_its_own_diagnostic(self):
        for changes in ({"empty": 3}, {"envelopes": 1}, {"envelopes": 5}):
            counters = self.counters()
            with self.subTest(changes=changes):
                counters.update({"movement_component_" + k: v for k, v in changes.items()})
                self.assertIn("expected empty <= complete <= validated envelopes <= attempted",
                              " ".join(sc.movement_contract_errors(counters)))

    def test_bookkeeping_cannot_claim_unobserved_headers_or_discarded_bits(self):
        for key, value in (("streams", 5), ("complete", 4), ("empty", 3),
                           ("envelopes", 5), ("payload_bytes", 1), ("unused_bits", 15),
                           ("input_headers", 0), ("input_headers", 3),
                           ("discrepancy_headers", 3)):
            with self.subTest(key=key, value=value):
                counters = self.counters()
                counters["movement_component_" + key] = value
                self.assertTrue(sc.movement_contract_errors(counters))
        counters = self.counters()
        counters["movement_rpc_errors"] = 1
        self.assertTrue(sc.movement_contract_errors(counters))

    def test_legacy_counters_are_never_converted_or_accepted_as_extra_keys(self):
        for prefix in ("", "cp_"):
            for key in sc.LEGACY_MOVEMENT_COUNTERS:
                counters = {prefix + key: value for key, value in self.counters().items()}
                counters[prefix + key] = 0
                self.assertEqual(sc.movement_contract_errors(counters, prefix),
                                 [sc.OBSOLETE_MOVEMENT_CONTRACT])


class PinOrDiffTests(unittest.TestCase):
    def test_a_refused_update_writes_nothing_and_drift_fails(self):
        def diff(want, got):
            return [] if want == got else ["moved"]
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "baseline.json"
            self.assertEqual(sc.pin_or_diff(path, {}, {"n": 1}, True, ["unmeasured"], diff), 1)
            self.assertFalse(path.exists())
            self.assertEqual(sc.pin_or_diff(path, {}, {"n": 1}, False, [], diff), 2)
            self.assertEqual(sc.pin_or_diff(path, {}, {"n": 1}, True, [], diff), 0)
            stored = sc.load_baseline(path)
            self.assertIsNone(sc.pin_or_diff(path, stored, {"n": 1}, False, [], diff))
            self.assertEqual(sc.pin_or_diff(path, stored, {"n": 2}, False, [], diff), 1)

    def test_update_escapes_an_unencodable_baseline_on_a_strict_console(self):
        path = Path(self.enterContext(tempfile.TemporaryDirectory())) / "baseline-\uacb0\uacfc.json"
        code, out, err = run_cli(
            lambda args: sc.pin_or_diff(path, {}, {"n": 1}, True, [], lambda a, b: []),
            encoding="cp1252")
        self.assertEqual((code, err, path.is_file()), (0, "", True))
        self.assertIn("baseline-\\uacb0\\uacfc.json", out)


class TerminationSignalTests(unittest.TestCase):
    def test_rearm_once_nested_in_cleanup_and_preserve_ignored_signals(self):
        sig = sc.signal
        original = dict.fromkeys(sc._stop_signals(), sig.SIG_IGN)
        original[sig.SIGINT] = sig.default_int_handler
        current = original.copy()
        with mock.patch.multiple(sig, signal=current.__setitem__, getsignal=current.get):
            with sc.termination_signals():
                outer = current.copy()
                with self.assertRaises(KeyboardInterrupt):
                    current[sig.SIGINT](sig.SIGINT, None)
                with sc.rearmed_signals():
                    for signum in current.keys() - {sig.SIGINT}:
                        self.assertEqual(current[signum], sig.SIG_IGN)
                    with self.assertRaises(KeyboardInterrupt):
                        current[sig.SIGINT](sig.SIGINT, None)
                    current[sig.SIGINT](sig.SIGINT, None)
                self.assertEqual(current, outer)
                current[sig.SIGINT](sig.SIGINT, None)
        self.assertEqual(current, original)

    def test_partial_install_restores_only_changed_handlers(self):
        sig = sc.signal
        first, second, *_ = sc._stop_signals()
        original = {first: sig.default_int_handler, second: sig.SIG_DFL}
        for changed in (False, True):
            current = original.copy()

            def install(signum, handler):
                if signum == second and handler != original[second]:
                    if changed:
                        current[signum] = handler
                    raise OSError("install failed")
                self.assertIsNot(current[signum], handler)
                current[signum] = handler

            with (self.subTest(changed=changed), self.assertRaisesRegex(OSError, "install failed"),
                  mock.patch.multiple(sig, signal=install, getsignal=current.get), sc.termination_signals()):
                self.fail("entered despite failure")
            self.assertEqual(current, original)

    def test_worker_leaves_process_signals_untouched(self):
        with (mock.patch.object(sc.threading, "current_thread", return_value=object()),
              mock.patch.object(sc, "_stop_signals") as stop, sc.termination_signals(), sc.rearmed_signals()):
            stop.assert_not_called()

    def test_only_default_handlers_are_replaced_and_the_first_signal_wins(self):
        sig = sc.signal
        interrupt, terminate = sig.SIGINT, sig.SIGTERM
        hangup, ctrl_break = 1, 21
        custom = mock.Mock()
        for platform, other in (("posix", hangup), ("nt", ctrl_break)):
            original = {interrupt: sig.default_int_handler, other: sig.SIG_DFL,
                        terminate: sig.SIG_DFL if platform == "posix" else custom}
            for trigger in original:
                if original[trigger] is custom:
                    continue
                current = original.copy()
                with (self.subTest(platform=platform, trigger=trigger),
                      mock.patch.object(os, "name", platform),
                      mock.patch.multiple(sig, signal=current.__setitem__, getsignal=current.get,
                                          SIGHUP=hangup, SIGBREAK=ctrl_break, create=True)):
                    with sc.termination_signals():
                        error = KeyboardInterrupt if trigger == interrupt else SystemExit
                        with self.assertRaises(error) as caught:
                            current[trigger](trigger, None)
                        if error is SystemExit:
                            self.assertEqual(caught.exception.code, 128 + trigger)
                        current[interrupt](interrupt, None)  # cleanup is already in progress
                    self.assertEqual(current, original)
        with (mock.patch.object(os, "name", "posix"),
              mock.patch.multiple(sig, getsignal={interrupt: sig.SIG_IGN, terminate: custom,
                                                 hangup: sig.SIG_IGN}.get, SIGHUP=hangup, create=True),
              mock.patch.object(sig, "signal") as change,
              sc.termination_signals()):
            change.assert_not_called()


class LoadBaselineTests(TempDirTestCase):
    def test_missing_file_is_an_empty_baseline(self):
        self.assertEqual(sc.load_baseline(self.tmp() / "absent.json"), {})

    def test_unreadable_or_non_object_baseline_raises_value_error(self):
        path = self.tmp() / "baseline.json"
        for name, content in (
                ("bad utf-8", b'{"replay": "\xff"}'),
                ("malformed JSON", b'{"replay": '),
                ("duplicate", b'{"replay": "old", "replay": "new"}'),
                ("nonfinite", b'{"counter": 1e309}'),
                ("array", b"[1]"),
                ("string", b'"x"'),
                ("null", b"null")):
            with self.subTest(name):
                path.write_bytes(content)
                with self.assertRaises(ValueError):
                    sc.load_baseline(path)
        path.write_text('{"replay": "m.vrf"}', encoding="utf-8")
        self.assertEqual(sc.load_baseline(path), {"replay": "m.vrf"})
