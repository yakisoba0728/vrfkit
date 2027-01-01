"""Synthetic stdio, file containment and privacy contracts."""

import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from vrfkit_tools import mcp_server as mcp

PING = {"jsonrpc": "2.0", "id": 0, "method": "ping"}
LIST = "vrf_list_replays"
INSPECT = "vrf_inspect"
BREAKDOWN = "vrf_round_breakdown"
SUMMARY = "vrf_gameplay_summary"
VALIDATE = "vrf_validate"


def request(method, params=None):
    return {**PING, "method": method, "params": params or {}}


def call(name, **args):
    return request("tools/call", {"name": name, "arguments": args})


def line(message):
    return json.dumps(message).encode() + b"\n"


def frame(body):
    return f"Content-Length: {len(body)}\r\n\r\n".encode() + body


def content(response):
    result = response["result"]
    if result["isError"]:
        raise AssertionError("unexpected tool refusal")
    return json.loads(result["content"][0]["text"])


# Every string outside a closed vocabulary must stay in the child.
MOCK = r'''
import json, sys, time
from pathlib import Path

assert sys.argv[-2] == "--"
mode = Path(sys.argv[-1]).read_text()
secret = "PRIVATE"
print(secret, file=sys.stderr)
if mode == "timeout":
    time.sleep(30)
if mode == "oversize":
    print("x" * 65536)
    sys.exit()
if mode == "error":
    print(secret)
    sys.exit(1)
if mode == "invalid":
    print("[]")
    sys.exit()
if sys.argv[1] == "validate":
    assert sys.argv[2:-2] == ["--redact-identifiers"]
    if mode == "json":
        print(json.dumps(dict(schema_version=1, verdict="failed", passed=False, exit_code=1,
                              passed_blocks=4, total_blocks=5, content_blocks=6, detail=secret)))
        sys.exit(1)
    code = int(mode)
    print("  Total content blocks:", 0 if code == 2 else 5)
    if code == 2:
        print("  No content blocks found - cannot validate.")
    else:
        print("  ORACLE PASS RATE:     %d%% (%d / 5 blocks passed)" % (100 - code * 20, 5 - code))
    print("  VERDICT:", ("PASS", "FAIL", "CANNOT VALIDATE")[code], "-", secret)
    sys.exit(code)
if sys.argv[1] == "inspect":
    assert sys.argv[2:-2] == ["--json", "--redact-identifiers"]
    branch = secret if mode == "unknown" else "++Ares-Core+release-13.11"
    if mode == "regional":
        branch = "++Ares-Core+release-china-13.10"
    print(json.dumps(dict(
        replay_info=dict(length_in_ms=12345, friendly_name=secret),
        header=dict(guid=[888888], platform=secret,
                    replay_version=dict(branch=branch, major=5, changelist=42)))))
else:
    assert sys.argv[1:-2] == ["gameplay", "--json"]
    print(json.dumps(dict(
        schema_version=1, replay_build=secret, path=secret, account=secret,
        coverage=dict(block_verdict="passed", partial_rows=3, decode_errors=0),
        players=[dict(team="Blue", actor_net_guid=888888, name=secret, character_net_guids=[100, 200]),
                 dict(team=secret, actor_net_guid=777777, character_net_guids=[200])],
        rounds=[dict(round_number=0, winning_team="Blue", result="defuse", open_ms=0,
                     next_open_ms=100, plant_ms=50, defuse_ms=90, ceremony=secret,
                     planter_guid=100, defuser_guid=200),
                dict(round_number=1, winning_team="Red", result=secret, open_ms=100)],
        awarded=[dict(winning_team="Red")],
        deaths=[dict(round_number=n, time_ms=when, killer=dict(player_state_ref=ref),
                     victim=dict(player_state_ref=777777))
                for n, when, ref in [(0, 30, 888888), (1, 110, None), (None, 100, None)]],
        rewards=[dict(first_ms=t, player_state_net_guid=888888, reward_name=secret,
                      word_bits=[None, amount] + [None]*7)
                 for t, amount in [(20, 800), (100, 2**32 - 1)]])))
'''


class PlatformAndProtocol(unittest.TestCase):
    def exchange(self, wire):
        out = io.BytesIO()
        with patch.object(mcp, "_scan", return_value={}):
            mcp.serve(0, "vrfkit", io.BytesIO(wire), out)
        data = out.getvalue()
        for needle in (b"PRIVATE", b"888888", b"777777"):
            self.assertNotIn(needle, data)
        return data

    def replies(self, wire):
        return [json.loads(raw) for raw in self.exchange(wire).splitlines()]

    def test_cross_platform_handshake_framing_and_errors(self):
        init = request("initialize", {"protocolVersion": "2024-11-05"})
        notice = {"jsonrpc": "2.0", "method": "notifications/initialized"}
        hello, listing, pong = self.replies(b"".join(map(line, (init, notice, request("tools/list"), PING))))
        self.assertEqual(hello["result"]["protocolVersion"], "2024-11-05")
        self.assertEqual({t["name"] for t in listing["result"]["tools"]},
                         {LIST, INSPECT, VALIDATE, SUMMARY, BREAKDOWN})
        self.assertEqual(pong, {"jsonrpc": "2.0", "id": 0, "result": {}})
        bad, ok = self.replies(b"{\n" + line(PING))
        self.assertEqual(bad["error"]["code"], -32700)
        self.assertEqual(ok["result"], {})
        raw = json.dumps(dict(PING, id="\u2603"), ensure_ascii=False).encode()
        wire = io.BytesIO(self.exchange(frame(raw)))
        header = wire.readline()
        self.assertRegex(header, rb"^Content-Length: [0-9]+\r\n$")
        self.assertEqual(wire.readline(), b"\r\n")
        self.assertEqual(json.loads(wire.read(int(header.split()[1])))["id"], "\u2603")

    def test_cross_platform_projections_and_refusal(self):
        data = dict(schema_version=1, players=[], awarded=[], coverage={"block_verdict": "passed"},
                    rounds=[{"round_number": 0, "open_ms": 10}] * 2, rewards=[],
                    deaths=[dict(round_number=0, time_ms=20, killer={}, victim={})])
        result = mcp._gameplay(data, 1)
        self.assertFalse(result["round_resolved"])
        self.assertIsNone(result["deaths"])
        self.assertEqual(result["kills"], [])
        if os.name != "posix":
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory) / "PRIVATE"
                root.mkdir()
                cmd = [sys.executable, "-B", "-S", "-W", "error", "-m", "vrfkit_tools.mcp_server",
                       "--root", str(root)]
                refused = subprocess.run(cmd, input=b"", capture_output=True, timeout=10)
                self.assertNotEqual(refused.returncode, 0)
                self.assertEqual(refused.stdout, b"")
                self.assertNotIn(b"PRIVATE", refused.stderr)
                self.assertIn(b"POSIX", refused.stderr)


class Validation(unittest.TestCase):
    def test_json_and_legacy_verdicts_have_the_same_projection(self):
        for code, verdict, label, passed, total in (
            (0, "passed", "PASS", 5, 5),
            (1, "failed", "FAIL", 4, 5),
            (1, "failed", "FAIL", 5, 5),
            (2, "no_content_blocks", "CANNOT VALIDATE", 0, 0),
        ):
            report = dict(verdict=verdict, total_blocks=total, passed_blocks=passed)
            expected = dict(report, scored_blocks=total)
            rate = (f"ORACLE PASS RATE: {passed * 20}% ({passed} / {total} blocks passed)"
                    if total else "No content blocks found - cannot validate.")
            text = f"  Total content blocks: {total}\r\n  {rate}\r\n  VERDICT: {label} - PRIVATE\r\n"
            with self.subTest(verdict=verdict, passed=passed):
                raw = b"\n  " + line(dict(report, detail="PRIVATE"))
                self.assertEqual(mcp._validation(code, bytearray(raw)), expected)
                full = dict(report, schema_version=1, exit_code=code, passed=code == 0, content_blocks=total)
                self.assertEqual(mcp._validation(code, line(full)), expected)
                self.assertEqual(mcp._validation(code, text.encode()), expected)
                for wrong_code in (-1, (code + 1) % 3, 3):
                    for response in (raw, text.encode()):
                        with self.assertRaises(ValueError):
                            mcp._validation(wrong_code, response)

    def test_deleted_blocks_are_excluded_from_the_score(self):
        report = dict(verdict="passed", content_blocks=5, total_blocks=3, passed_blocks=3)
        expected = dict(verdict="passed", total_blocks=5, scored_blocks=3, passed_blocks=3)
        text = (b"Total content blocks: 5\nORACLE PASS RATE: 100.000000% (3 / 3 blocks passed)\n"
                b"VERDICT: PASS - done\n")
        self.assertEqual(mcp._validation(0, line(report)), expected)
        self.assertEqual(mcp._validation(0, text), expected)
        report.update(verdict="no_content_blocks", total_blocks=0, passed_blocks=0)
        expected.update(verdict="no_content_blocks", scored_blocks=0, passed_blocks=0)
        text = (b"Total content blocks: 5\nNo content blocks found - cannot validate.\n"
                b"VERDICT: CANNOT VALIDATE - done\n")
        self.assertEqual(mcp._validation(2, line(report)), expected)
        self.assertEqual(mcp._validation(2, text), expected)

    def test_invalid_reports_are_refused_without_falling_back_to_embedded_text(self):
        valid = dict(verdict="passed", content_blocks=5, total_blocks=4, passed_blocks=4)
        for key in ("verdict", "total_blocks", "passed_blocks"):
            partial = valid.copy()
            del partial[key]
            with self.subTest(missing=key), self.assertRaises(ValueError):
                mcp._validation(0, line(partial))
        for key in ("passed_blocks", "total_blocks", "content_blocks"):
            for value in (True, None, 4.0, "4", -1, 2**64):
                with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                    mcp._validation(0, line({**valid, key: value}))
        for override in ({"verdict": "PRIVATE"}, {"passed_blocks": 5}, {"passed_blocks": 3},
                         {"content_blocks": 3}, {"total_blocks": 0, "passed_blocks": 0},
                         {"schema_version": True}, {"schema_version": 2}, {"exit_code": 1},
                         {"exit_code": False}, {"passed": 1}, {"passed": False}):
            with self.subTest(change=override), self.assertRaises(ValueError):
                mcp._validation(0, line({**valid, **override}))
        for raw in (
            b'{"verdict":"passed","passed_blocks":1,"passed_blocks":1,"total_blocks":1}',
            b'{"verdict":"passed","passed_blocks":1,"total_blocks":1,"extra":NaN}',
            b'{\nTotal content blocks: 1\nORACLE PASS RATE: 100% (1 / 1 blocks passed)\nVERDICT: PASS - done\n',
            b'[\nTotal content blocks: 1\nORACLE PASS RATE: 100% (1 / 1 blocks passed)\nVERDICT: PASS - done\n]',
            b"[]", b"{}", b"\xff", b"VERDICT: PASS - missing counts\n",
        ):
            with self.assertRaises(ValueError):
                mcp._validation(0, raw)


class Server(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.base = Path(directory.name)
        self.root = self.base / "root"
        self.root.mkdir()
        self.binary = self.base / "mock cli"
        self.binary.write_text(f"#!{sys.executable}\n" + MOCK, encoding="ascii")
        self.binary.chmod(0o700)
        self.fd = os.open(self.root, os.O_RDONLY | os.O_DIRECTORY)
        self.addCleanup(os.close, self.fd)
        self.source = self.root / ("-PRIVATE" + ".vrf")
        self.source.write_text("0")

    def exchange(self, wire):
        out = io.BytesIO()
        mcp.serve(self.fd, str(self.binary), io.BytesIO(wire), out)
        data = out.getvalue()
        for needle in (b"PRIVATE", b"888888", b"777777", bytes(self.base)):
            self.assertNotIn(needle, data)
        return data

    def replies(self, wire):
        return [json.loads(raw) for raw in self.exchange(wire).splitlines()]

    def run_tool(self, name, mode="0", **kwargs):
        self.source.write_text(mode)
        with patch.object(mcp.secrets, "token_hex", return_value="e" * 24):
            return self.replies(line(call(name, slot="r_" + "e" * 24, **kwargs)))[0]

    def test_module_stdio_and_required_root(self):
        cmd = [sys.executable, "-B", "-S", "-W", "error", "-m", "vrfkit_tools.mcp_server"]
        for extra in ([], ["--root", str(self.source)], ["--root", str(self.base / "PRIVATE")]):
            bad = subprocess.run(cmd + extra, input=b"", capture_output=True, timeout=10)
            self.assertNotEqual(bad.returncode, 0)
            self.assertEqual(bad.stdout, b"")
            self.assertNotIn(b"PRIVATE", bad.stderr)
        cmd.extend(["--root", str(self.root), "--vrfkit-bin", str(self.binary)])
        with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
            try:
                proc.stdin.write(line(request("initialize")) + line(call(LIST)))
                proc.stdin.flush()
                self.assertIn("capabilities", json.loads(proc.stdout.readline())["result"])
                slot, = content(json.loads(proc.stdout.readline()))["slots"]
                proc.stdin.write(line(call(VALIDATE, slot=slot)))
                proc.stdin.flush()
                self.assertEqual(content(json.loads(proc.stdout.readline()))["verdict"], "passed")
                self.assertEqual(proc.communicate(timeout=10), (b"", b""))
                self.assertEqual(proc.returncode, 0)
            finally:
                if proc.poll() is None:
                    proc.kill()

    def test_handshake_notifications_and_discovery(self):
        init = request("initialize", {"protocolVersion": "2024-11-05"})
        notice = {"jsonrpc": "2.0", "method": "notifications/initialized"}
        responses = self.replies(b"".join(map(line, (init, notice, request("tools/list"), PING))))
        hello, listing, pong = responses
        self.assertEqual(hello["result"]["protocolVersion"], "2024-11-05")
        self.assertIn("tools", hello["result"]["capabilities"])
        tools = listing["result"]["tools"]
        self.assertEqual({t["name"] for t in tools}, {LIST, INSPECT, VALIDATE, SUMMARY, BREAKDOWN})
        for tool in tools:
            self.assertTrue(tool["annotations"]["readOnlyHint"])
            self.assertFalse(tool["inputSchema"]["additionalProperties"])
        self.assertEqual(pong, {"jsonrpc": "2.0", "id": 0, "result": {}})
        unsupported = request("initialize", {"protocolVersion": "PRIVATE"})
        self.assertIn(self.replies(line(unsupported))[0]["result"]["protocolVersion"], mcp.VERSIONS)

    def test_byte_length_and_mixed_transports(self):
        raw = json.dumps(dict(PING, id="\u2603"), ensure_ascii=False).encode()
        result = self.exchange(frame(raw) + frame(b"{") + line(PING))
        wire = io.BytesIO(result)
        for expected in ("\u2603", None):
            header = wire.readline()
            self.assertRegex(header, rb"^Content-Length: [0-9]+\r\n$")
            self.assertEqual(wire.readline(), b"\r\n")
            message = json.loads(wire.read(int(header.split()[1])))
            self.assertEqual(message["id"], expected)
        self.assertEqual(json.loads(wire.read())["result"], {})

    def test_malformed_input_recovers_at_known_boundaries(self):
        for malformed in (b"{", b"\xff", b"NaN", b'{"a":1,"a":2}', b"[" * 33 + b"]" * 33):
            bad, ok = self.replies(malformed + b"\n" + line(PING))
            self.assertEqual(bad["error"]["code"], -32700)
            self.assertEqual(ok["result"], {})
        for message, code in (([], -32600), (dict(PING, id=True), -32600),
                              (dict(PING, params=[]), -32602), (request("PRIVATE"), -32601),
                              (call("PRIVATE"), -32602), (request("tools/call", {"name": []}), -32602)):
            self.assertEqual(self.replies(line(message))[0]["error"]["code"], code)

    def test_bad_or_oversize_frames_stop_without_dispatch(self):
        for bad in (b"Content-Length: -1\r\n\r\n", b"Content-Length: 3\r\nContent-Length: 4\r\n\r\n",
                    b"Content-Length: 2\r\n\r\n{", b"Content-Length: 999999999\r\n\r\n",
                    b" " * (mcp.MAX_MESSAGE + 1) + b"\n" + line(PING)):
            response = self.exchange(bad)
            self.assertEqual(json.loads(response.split(b"\r\n\r\n")[-1])["error"]["code"], -32700)

    def test_private_slots_and_containment(self):
        outside = self.base / self.source.name
        outside.write_text("PRIVATE")
        (self.root / "a.vrf").symlink_to(outside)
        (self.root / "b.vrf").symlink_to(self.base, target_is_directory=True)
        (self.root / "c.vrf").hardlink_to(outside)
        (self.root / "d.vrf").mkdir()
        os.mkfifo(self.root / "e.vrf")
        (self.root / "other.txt").touch()
        first, second = self.replies(line(call(LIST)) * 2)
        self.assertEqual(first, second)
        slot, = content(first)["slots"]
        self.assertRegex(slot, r"^r_[0-9a-f]{24}$")
        with patch.object(mcp, "_decode") as decoder:
            for value in ("../" + outside.name, str(outside), "a.vrf", "b.vrf/a.vrf", "..", None, []):
                for key in ("slot", "path"):
                    response, = self.replies(line(call(INSPECT, **{key: value})))
                    self.assertTrue(response["result"]["isError"])
            slots = mcp._scan(self.fd)
            self.source.unlink()
            self.source.symlink_to(outside)
            response = mcp._dispatch(call(INSPECT, slot=next(iter(slots))), self.fd, "", slots)
            self.assertTrue(response["result"]["isError"])
            decoder.assert_not_called()

    def test_readonly_arguments_paging_and_snapshot(self):
        (self.root / "a.vrf").touch()
        with patch.object(mcp, "PAGE", 1):
            pages = self.replies(line(call(LIST)) + line(call(LIST, offset=1)))
            first, second = map(content, pages)
            self.assertEqual(first["next_offset"], 1)
            self.assertIsNone(second["next_offset"])
            self.assertNotEqual(first["slots"], second["slots"])
        for args in ({"path": ".."}, {"offset": True}, {"offset": -1}):
            self.assertTrue(self.replies(line(call(LIST, **args)))[0]["result"]["isError"])
        for args in ({"round": 0}, {"round": True}, {"round": 3}, {"round": 1, "redact": False}, {}):
            self.assertTrue(self.run_tool(BREAKDOWN, **args)["result"]["isError"])

    def test_inspect_build_projection(self):
        info = content(self.run_tool(INSPECT))
        self.assertEqual(info["duration_ms"], 12345)
        self.assertEqual(info["version"]["changelist"], 42)
        self.assertEqual(info["build"], "13.11")
        self.assertEqual(info["compatibility"], "catalogued")
        regional = content(self.run_tool(INSPECT, "regional"))
        self.assertEqual(regional["build"], "china-13.10")
        self.assertEqual(regional["compatibility"], "catalogued")
        unknown = content(self.run_tool(INSPECT, "unknown"))
        self.assertIsNone(unknown["build"])
        self.assertEqual(unknown["compatibility"], "unknown")

    def test_validation_exit_semantics(self):
        for code, expect in enumerate(("passed", "failed", "no_content_blocks")):
            result = content(self.run_tool(VALIDATE, str(code)))
            self.assertEqual(result["verdict"], expect)
            self.assertEqual(result["passed_blocks"], (5, 4, 0)[code])
        self.assertEqual(content(self.run_tool(VALIDATE, "json")),
                         dict(verdict="failed", total_blocks=6, scored_blocks=5, passed_blocks=4))
        self.assertTrue(self.run_tool(VALIDATE, "error")["result"]["isError"])

    def test_gameplay_and_round_join(self):
        game = content(self.run_tool(SUMMARY))
        self.assertEqual(game["scores"], {"Blue": 1, "Red": 2})
        self.assertEqual(game["awarded"], 1)
        self.assertEqual(game["combat"]["deaths"], 3)
        self.assertEqual(game["combat"]["unplaced_deaths"], 1)
        self.assertEqual(game["spike"], {"plants": 1, "defuses": 1, "explosions": 0})
        self.assertEqual(game["rounds"][0]["deaths"], 1)
        self.assertEqual(game["players"][0]["kills"], 1)
        self.assertIsNone(game["players"][1]["team"])
        self.assertIsNone(game["rounds"][1]["result"])
        first = content(self.run_tool(BREAKDOWN, round=1))
        self.assertEqual(first["kills"], [{"time_ms": 30, "killer": "P1", "victim": "P2"}])
        self.assertEqual((first["plant_ms"], first["defuse_ms"]), (50, 90))
        self.assertEqual(first["planter"], "P1")
        self.assertIsNone(first["defuser"])
        self.assertEqual(first["economy"]["reward_observations"],
                         [{"first_ms": 20, "player": "P1", "credits": 800}])
        second = content(self.run_tool(BREAKDOWN, round=2))
        self.assertEqual(len(second["kills"]), 1)
        self.assertIsNone(second["kills"][0]["killer"])
        self.assertEqual(second["economy"]["reward_observations"][0]["credits"], -1)

    def test_untrusted_fields_and_unresolved_rounds(self):
        data = dict(schema_version=1, players=[], awarded=[], coverage={"block_verdict": "passed"},
                    rounds=[{"round_number": 0, "open_ms": 10}] * 2, rewards=[],
                    deaths=[dict(round_number=0, time_ms=20, killer={}, victim={})])
        result = mcp._gameplay(data, 1)
        self.assertFalse(result["round_resolved"])
        self.assertIsNone(result["deaths"])
        self.assertEqual(result["kills"], [])
        for value in (True, -1, 2**32, "PRIVATE", {"private": "PRIVATE"}):
            data["rounds"][0]["plant_ms"] = value
            with self.assertRaises(ValueError):
                mcp._gameplay(data, 1)

    def test_decoder_receives_pinned_file_across_rename(self):
        slots = mcp._scan(self.fd)
        outside = self.base / "other.vrf"
        outside.write_text("error")
        decode = mcp._decode

        def replace(binary, command, fd):
            self.source.unlink()
            self.source.symlink_to(outside)
            code, data = decode(binary, command, fd)
            self.assertEqual(code, 0)
            self.assertIn(b"VERDICT: PASS", data)
            return code, data

        with patch.object(mcp, "_decode", side_effect=replace) as decoder:
            response = mcp._dispatch(call(VALIDATE, slot=next(iter(slots))), self.fd, str(self.binary), slots)
            decoder.assert_called_once()
            self.assertTrue(response["result"]["isError"])

    def test_cli_failures_and_budgets(self):
        for mode in ("error", "invalid"):
            self.assertTrue(self.run_tool(SUMMARY, mode)["result"]["isError"])
        with patch.object(mcp, "MAX_REPORT", 256):
            self.assertTrue(self.run_tool(INSPECT, "oversize")["result"]["isError"])
        with patch.object(mcp, "TIMEOUT", 0.1):
            self.assertTrue(self.run_tool(INSPECT, "timeout")["result"]["isError"])
        with patch.object(mcp, "MAX_MESSAGE", 256):
            self.assertEqual(self.run_tool(SUMMARY)["error"]["code"], -32000)


if os.name != "posix":
    del Server
