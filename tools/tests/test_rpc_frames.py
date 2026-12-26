"""Synthetic export commands and call windows for frame-level RPC checks."""
import copy
from dataclasses import replace
import io
import unittest

from contextlib import redirect_stderr, redirect_stdout
import sys
from unittest import mock
from support import CONSOLE_CASES, TempDirTestCase, malformed_manifests, run_cli
from check_rpc_frames import Trace, check, check_calls, main
import rpc_signatures as sig

TIMER = sig.TIMER + sig.CNC
OTHER = "/Script/Example.Other_ClassNetCache"
ARGS = sig.DURATION.path


def group(index, path, *fields):
    return {"path": path, "path_name_index": index,
            "fields": [{"handle": h, "name": n, "compatible_checksum": c} for h, n, c in fields]}


def manifest():
    return {"replay_build": sig.PREFIX + "13.01",
            "quality": {"export_groups": 3, "net": {"packets": 13},
                        "unknown_chunks": 0, "replay_data_trailing_bytes": 0, "frame_non_finite_times": 0},
            "net_field_export_groups": [
                group(21, TIMER, (1, "MulticastSetTimerDuration", 223095281),
                      (2, "MulticastStopTimer", 3257744030)),
                group(3, ARGS, (0, "NewDuration", 4069010149)),
                group(48, OTHER, (0, "Distractor", 3443), (1, "Other", 6543)),
            ]}


DATA = """vrfkit-field-exports\t1
D 0 120 0 3 0 21 3 3 1 223095281
D 0 120 0 3 1 3 2 2 0 4069010149
D 0 120 0 3 2 48 4 4 0 3443
D 1 120 3 3 0 21  3\t\t
D 2 120 3 10 0 21  3 2 3257744030
D 4 331 11 13 0 48  4 1 6543
S 5 13 6 5 3 0 0 0 0 0
""".replace(" ", "\t")


def read(data=DATA, source=None):
    return Trace.read(io.StringIO(data), manifest() if source is None else source)


def stop():
    return {"identity": {"time_ms": 120, "packet_id": 3, "group_path": sorted(sig.STOP_TIMERS)[0],
                         "bit_count": 10},
            "raw_bits_hex": "0200", "status": "decoded",
            "call": {"declaration_group": TIMER, "slots": 3, "function_handle": 2,
                     "function_checksum": 3257744030, "function": "MulticastStopTimer",
                     "body_bit_count": 0, "parameter_group": None, "parameters": []}}


def duration():
    # SerializeInt(1,3) uses one bit. The 57-bit body has one float member.
    z = stop()
    body = (2 << 1) | (64 << 9) | (0x3f800000 << 17)
    value = 1 | (114 << 1) | (body << 9)
    z["raw_bits_hex"] = value.to_bytes(9, "little").hex()
    z["identity"].update(packet_id=0, group_path="ExpandTimer", bit_count=66)
    z["call"].update(function="MulticastSetTimerDuration", function_handle=1, function_checksum=223095281,
                     body_bit_count=57, parameter_group=ARGS, parameters=[
                         {"handle": 0, "name": "NewDuration", "compatible_checksum": 4069010149}])
    return z


class FrameTraceTests(TempDirTestCase):
    def test_manifest_quality_counters_cannot_be_false_null_or_float_aliases(self):
        for key in ("unknown_chunks", "replay_data_trailing_bytes", "frame_non_finite_times",
                    "export_groups", "net"):
            for value in ((None, False, 0., "") if key not in {"export_groups", "net"} else (3.,)):
                source = manifest()
                source["quality"][key] = {"packets": 13.} if key == "net" else value
                with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                    read(source=source)

    def test_frame_checks_require_integer_coordinates_even_if_values_compare_equal(self):
        for part, field in (("identity", "packet_id"), ("identity", "time_ms"),
                            ("call", "slots"), ("call", "function_handle"), ("call", "function_checksum")):
            row = stop()
            row[part][field] = float(row[part][field])
            with self.subTest(field=field), self.assertRaises(ValueError):
                check_calls(read(), [row])
        record = duration()
        record["call"]["parameters"][0]["handle"] = False
        with self.assertRaises(ValueError):
            check_calls(read(), [record])

    def test_packetless_frame_and_equal_times(self):
        trace = read()
        self.assertEqual((trace.frames, trace.packets, trace.commands, len(trace.fields)), (5, 13, 6, 5))
        self.assertEqual(trace.fields[TIMER, 2].frame, 2)
        self.assertEqual(trace.fields[TIMER, 1].ordinal, 0)
        self.assertEqual(trace.fields[ARGS, 0].ordinal, 1)
        later = stop()
        later["identity"].update(packet_id=10, time_ms=200)
        counts = check_calls(trace, [duration(), stop(), later])
        self.assertEqual(counts["calls"], 3)
        self.assertEqual(counts["same_frame"], 2)
        self.assertEqual(counts["earlier_frame"], 1)
        self.assertEqual(counts["sole_matching_envelope"], 2)
        self.assertEqual(counts["parameters"], 1)

    def test_count_compatible_distractor_without_selecting_it(self):
        # At max=3 handle 1 needs one bit. Make the distractor carry
        # the same handle and bound as the stop in frame two.
        data = DATA.replace("D\t4\t331\t11\t13\t0\t48\t\t4\t1",
                            "D\t2\t120\t3\t10\t1\t48\t\t4\t2")
        m = manifest()
        m["net_field_export_groups"][2]["fields"][1]["handle"] = 2
        counts = check_calls(read(data, m), [stop()])
        self.assertEqual(counts["sole_matching_envelope"], 0)
        self.assertEqual(counts["multiple_matching_envelopes"], 1)

    def test_truncated_duplicate_and_noncanonical_commands(self):
        for data in [DATA[:-24], DATA + "S\n", DATA + "\n", DATA.replace("\t1\nD", "\t2\nD", 1),
                     DATA.replace("D\t0", "D\t00", 1), DATA.replace("D\t0", "D\t+0", 1),
                     DATA.replace("D\t0", "D\t-1", 1), DATA.replace("D\t0", "F\t0", 1),
                     DATA.replace("\t3443", "\t3443\t", 1), DATA.replace("3443", "", 1),
                     DATA.replace("3443", "4294967296", 1),
                     DATA.replace("3\t\t\n", "3\t1\t223095281\n")]:
            with self.subTest(tail=data[-50:]), self.assertRaises(ValueError):
                read(data)

    def test_frames_group_identity_and_intervals(self):
        for old, new in [
                ("0 120 0 3 0", "0 120 1 3 0"), ("120 0 3 1", "120 0 4 1"),
                ("120 0 3 1", "121 0 3 1"), ("120 0 3 1", "120 0 3 2"),
                ("120 3 3 0", "120 4 4 0"), ("120 3 3 0", "120 3 2 0"),
                ("120 3 10 0", "120 3 10 1"), ("4 331 11", "4 119 11"),
                ("4 331 11", "1 331 11"), ("4 331 11", "4 331 9"), ("331 11 13", "331 11 14"),
                ("21 3 3 1", "21  3 1"), ("21 3 3 1", "21 2 3 1"), ("21  3 2", "21 4 4 2"),
                ("21  3 2", "21  2 2"), ("21  3 2", "21  3 3"), ("21  3 2", "22  3 2"),
                ("3257744030", "3257744031")]:
            with self.subTest(old=old, new=new), self.assertRaises(ValueError):
                read(DATA.replace(old.replace(" ", "\t"), new.replace(" ", "\t"), 1))

    def test_every_summary_coordinate(self):
        parts = DATA.rstrip("\n").split("\n")
        for i in range(1, 11):
            summary = parts[-1].split("\t")
            summary[i] = "4" if i < 6 else "1"
            with self.subTest(index=i), self.assertRaises(ValueError):
                read("\n".join(parts[:-1] + ["\t".join(summary)]) + "\n")

    def test_missing_field_changing_declaration_or_unaccounted_packets(self):
        for data in [
            DATA.replace("\t1\t6543", "\t\t"),
            DATA.replace("\t3\t\t\n", "\t3\t1\t\n"),
            DATA.replace("21\t\t3\t2", "21\t4\t3\t2"),
            DATA.replace("120\t3\t10", "120\t4\t10"),
            DATA.replace("331\t11\t13", "331\t11\t14").replace("S\t5", "S\t6"),
        ]:
            with self.subTest(data=data), self.assertRaises(ValueError):
                read(data)

    def test_equal_time_does_not_extend_exclusive_packet_end(self):
        z = stop()
        z["identity"]["packet_id"] = 10
        self.assertEqual(check_calls(read(), [z])["earlier_frame"], 1)
        z["identity"]["time_ms"] = 119
        with self.assertRaises(ValueError):
            check_calls(read(), [z])

    def test_manifest_must_match_every_field_even_unrelated_ones(self):
        for key, value in [("unknown_chunks", 1), ("replay_data_trailing_bytes", 1),
                           ("frame_non_finite_times", 1), ("export_groups", 4), ("net", {"packets": 14})]:
            m = manifest()
            m["quality"][key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                read(source=m)
        for change in [lambda g: g[2].update(path_name_index=21),
                       lambda g: g[2].update(path=TIMER),
                       lambda g: g[2]["fields"].pop(),
                       lambda g: g[2]["fields"][0].update(compatible_checksum=21),
                       lambda g: g[2]["fields"].append(copy.deepcopy(g[2]["fields"][0])),
                       lambda g: g[2]["fields"].append(group(0, "", (3, "Extra", 2))["fields"][0])]:
            m = manifest()
            change(m["net_field_export_groups"])
            with self.assertRaises(ValueError):
                read(source=m)

    def test_manifest_rejects_aliased_path_name_index(self):
        for index, value, data in ((0, 21.0, DATA), (1, True, DATA.replace("\t1\t3\t2\t2", "\t1\t1\t2\t2"))):
            m = manifest()
            m["net_field_export_groups"][index]["path_name_index"] = value
            with self.subTest(index=index, value=value), self.assertRaises(ValueError):
                read(data, m)

    def test_function_must_already_exist_at_exact_packet_and_time(self):
        for key, value in [("packet_id", 2), ("packet_id", 13), ("time_ms", 119),
                           ("time_ms", 121), ("time_ms", 332)]:
            z = stop()
            z["identity"][key] = value
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                check_calls(read(), [z])

    def test_rejected_or_contradictory_records_never_pass(self):
        z = stop()
        z.update(call=None, status="bad")
        with self.assertRaises(ValueError):
            check_calls(read(), [z])
        for key, value in [("function_checksum", 4), ("function", "Other"), ("slots", 4),
                           ("declaration_group", OTHER), ("function_handle", 0)]:
            z = stop()
            z["call"][key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                check_calls(read(), [z])
        z = duration()
        z["call"]["parameters"][0]["compatible_checksum"] += 1
        with self.assertRaises(ValueError):
            check_calls(read(), [z])

    def test_present_parameter_may_not_be_declared_later(self):
        data = DATA.splitlines()
        param = data.pop(2).replace("0\t120\t0\t3\t1", "2\t120\t3\t10\t1")
        data[2] = data[2].replace("0\t3\t2\t48", "0\t3\t1\t48")
        data.insert(-2, param)
        with self.assertRaises(ValueError):
            check_calls(read("\n".join(data) + "\n"), [duration()])

    def test_present_array_also_checks_nested_member_timing(self):
        trace = read()
        # Narrow this test to the join. The normal decoder has already
        # validated the array and its enclosing bit windows.
        path = sig.MAP_CLASSES[sig.MAP] + sig.CNC
        arg = sig.POINTS.path
        trace.fields[path, 3] = replace(trace.fields[TIMER, 1], slots=12, handle=3,
                                        name=sig.POINTS.name, checksum=sig.POINTS.checksum)
        trace.fields[arg, 0] = replace(trace.fields[ARGS, 0], name="WorldLocation", checksum=2052180909)
        trace.fields[arg, 1] = replace(trace.fields[TIMER, 2], handle=1,
                                       name="WorldLocation", checksum=3965480401)
        record = duration()
        record["identity"].update(packet_id=10, time_ms=250, group_path=sig.MAP)
        record["call"].update(declaration_group=path, slots=12, function_handle=3,
                              function=sig.POINTS.name, function_checksum=sig.POINTS.checksum,
                              parameter_group=arg, parameters=[
                                  {"name": "WorldLocation", "handle": 0, "compatible_checksum": 2052180909}])
        self.assertEqual(check_calls(trace, [record])["nested_members"], 1)
        trace.fields[arg, 1] = replace(trace.fields[arg, 1], first=11, end=13, time_ms=331)
        with self.assertRaises(ValueError):
            check_calls(trace, [record])

    def test_malformed_manifest_is_rejected_before_reading_trace(self):
        root = self.tmp()
        path = root / "manifest.json"
        for label, text in malformed_manifests(manifest()):
            with self.subTest(label=label):
                path.write_text(text, encoding="utf-8")
                with self.assertRaises(ValueError):
                    check(root, root / "trace.tsv")

    def test_missing_export_root_escapes_on_a_restricted_console(self):
        root = self.tmp()
        for encoding, name, escaped in CONSOLE_CASES:
            with self.subTest(encoding=encoding):
                code, out, err = run_cli(main, "--export-dir", root / name,
                                         "--trace", root / "missing.trace",
                                         prog="check_rpc_frames", encoding=encoding)
                self.assertEqual((code, out, "Traceback" in err), (1, "", False))
                self.assertIn(escaped, err)

    def test_only_measured_envelope_can_match(self):
        for raw in ("0000", "0201"):
            z = stop()
            z["raw_bits_hex"] = raw
            with self.assertRaises(ValueError):
                check_calls(read(), [z])
        z = stop()
        z["identity"]["packet_id"] = -1
        with self.assertRaises(ValueError):
            check_calls(read(), [z])


class NothingCheckedTests(unittest.TestCase):
    def test_a_trace_with_no_recovered_call_is_not_a_pass(self):
        for calls, expected in ((0, 2), (1, 0)):
            with self.subTest(calls=calls), mock.patch("check_rpc_frames.check", return_value={"calls": calls}), \
                    mock.patch.object(sys, "argv", ["rpc", "--export-dir", "e", "--trace", "t"]):
                out, err = io.StringIO(), io.StringIO()
                with redirect_stdout(out), redirect_stderr(err):
                    code = main()
                self.assertEqual(code, expected, err.getvalue())
                self.assertIn('"calls": ', out.getvalue())


if __name__ == "__main__":
    unittest.main()
