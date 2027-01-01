"""Read-only MCP stdio server for a single directory of local replays."""

from __future__ import annotations

import argparse
import json
import os
import re
import secrets
import selectors
import stat
import subprocess
import sys
import time
from collections import Counter
from typing import BinaryIO

from .core.builds import SUPPORTED_BRANCHES
from .core.json_io import strict_json_loads
from .core.privacy import PLAYED, TEAMS, allowed, anonymous_slot, public_build, unsigned

MAX_MESSAGE = 256 * 1024
MAX_REPORT = 16 * 1024 * 1024
MAX_ENTRIES = 100_000
PAGE = 100
TIMEOUT = 120
VERSIONS = ("2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05")
COMMANDS = {
    "vrf_inspect": ("inspect", "--json", "--redact-identifiers"),
    "vrf_validate": ("validate", "--redact-identifiers"),
    "vrf_gameplay_summary": ("gameplay", "--json"),
    "vrf_round_breakdown": ("gameplay", "--json"),
}
DESCRIPTIONS = {
    "vrf_list_replays": "List opaque replay slots in this session. Continue with next_offset if present.",
    "vrf_inspect": "Read duration, header versions and exact local build catalog compatibility.",
    "vrf_validate": "Check the ReplayData grammar oracle verdict and block counts.",
    "vrf_gameplay_summary": "Read anonymous players, score including awards, rounds, spike and combat.",
    "vrf_round_breakdown": "Read one played round, deaths, spike times and observed credit rewards.",
}


def _tool(name, description):
    props = {"slot": {"type": "string", "pattern": "^r_[0-9a-f]{24}$"}}
    required = ["slot"]
    if name == "vrf_list_replays":
        props = {"offset": {"type": "integer", "minimum": 0, "maximum": MAX_ENTRIES}}
        required = []
    elif name == "vrf_round_breakdown":
        props["round"] = {"type": "integer", "minimum": 1, "description": "One-based played round"}
        required.append("round")
    return {
        "name": name,
        "description": description,
        "inputSchema": {"type": "object", "properties": props, "required": required,
                        "additionalProperties": False},
        "annotations": {"readOnlyHint": True, "destructiveHint": False, "openWorldHint": False},
    }


TOOLS = [_tool(*item) for item in DESCRIPTIONS.items()]


def _identity(info):
    if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
        raise ValueError
    return info.st_dev, info.st_ino, info.st_ctime_ns, info.st_size


def _scan(root):
    # Slot lookup is the only input route. No client string becomes a path.
    slots = {}
    with os.scandir(root) as entries:
        for index, entry in enumerate(entries):
            if index >= MAX_ENTRIES:
                raise ValueError
            if entry.name.lower().endswith(".vrf"):
                try:
                    identity = _identity(entry.stat(follow_symlinks=False))
                except (FileNotFoundError, ValueError):
                    continue
                slots["r_" + secrets.token_hex(12)] = entry.name, identity
    return slots


def _decode(binary, command, fd):
    # Hand the child the already checked file. Reopening the original name
    # would allow a concurrent replacement to redirect the CLI.
    path = f"/proc/self/fd/{fd}" if sys.platform.startswith("linux") else f"/dev/fd/{fd}"
    if not os.path.samestat(os.stat(path), os.fstat(fd)):
        raise ValueError
    argv = [binary, *command, "--", path]
    with subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, pass_fds=(fd,)) as child:
        deadline = time.monotonic() + TIMEOUT
        data = bytearray()
        try:
            with selectors.DefaultSelector() as events:
                events.register(child.stdout, selectors.EVENT_READ)
                while True:
                    remaining = deadline - time.monotonic()
                    if remaining <= 0 or not events.select(remaining):
                        raise TimeoutError
                    block = os.read(child.stdout.fileno(), 65536)
                    if not block:
                        break
                    if len(data) + len(block) > MAX_REPORT:
                        raise ValueError
                    data.extend(block)
            return child.wait(timeout=deadline - time.monotonic()), data
        finally:
            if child.poll() is None:
                child.kill()


def _number(value):
    if value is not None and not unsigned(value):
        raise ValueError
    return value


def _numbers(row, *keys):
    return {key: _number(row.get(key)) for key in keys}


def _inspect(data):
    header = data["header"]
    version = header["replay_version"]
    branch = version.get("branch")
    return {
        "duration_ms": _number(data["replay_info"]["length_in_ms"]),
        "build": public_build(branch),
        "compatibility": "catalogued" if allowed(branch, SUPPORTED_BRANCHES) else "unknown",
        "version": _numbers(version, "major", "minor", "patch", "changelist"),
        "header": _numbers(header, "network_version", "engine_network_protocol_version",
                           "game_network_protocol_version", "flags"),
    }


def _legacy_blocks(code, text):
    """Extract total, scored and passed counts from the text oracle."""
    labels = ("PASS", "FAIL", "CANNOT VALIDATE")
    verdicts = re.findall(r"(?m)^[ \t]*VERDICT: (PASS|FAIL|CANNOT VALIDATE) - [^\n]+$", text)
    if verdicts != [labels[code]]:
        raise ValueError
    total, = re.findall(r"(?m)^[ \t]*Total content blocks: *([0-9]{1,20})$", text)
    rates = re.findall(r"(?m)^ *ORACLE PASS RATE: +[0-9.]+% +\(([0-9]{1,20}) / "
                       r"([0-9]{1,20}) blocks passed\)$", text)
    if code == 2:
        if rates or "No content blocks found - cannot validate." not in text:
            raise ValueError
        return int(total), 0, 0
    rate, = rates
    passed, scored = map(int, rate)
    return int(total), scored, passed


def _json_blocks(code, verdict, text):
    report = strict_json_loads(text, max_depth=32)
    if not isinstance(report, dict) or report.get("verdict") != verdict:
        raise ValueError
    version = report.get("schema_version", 1)
    status = report.get("exit_code", code)
    success = code == 0
    if (type(version) is not int or version != 1 or not unsigned(status, 2) or status != code
            or report.get("passed", success) is not success):
        raise ValueError
    # CLI JSON calls the score denominator total_blocks. The text report
    # and the MCP result use the raw count, including deletions, as total.
    scored = report.get("total_blocks")
    return report.get("content_blocks", scored), scored, report.get("passed_blocks")


def _validation(code, raw):
    # A process failure can also exit 1. Require the oracle's own verdict.
    if not unsigned(code, 2):
        raise ValueError
    verdict = ("passed", "failed", "no_content_blocks")[code]
    text = raw.decode("utf-8")
    if text.lstrip().startswith(("{", "[")):
        total, scored, passed = _json_blocks(code, verdict, text)
    else:
        total, scored, passed = _legacy_blocks(code, text.replace("\r\n", "\n"))
    # Deletions count toward the total but have no stream to score. Other
    # replay losses can fail validation even when every scored block passed.
    if (not all(unsigned(n, (1 << 64) - 1) for n in (total, scored, passed))
            or not passed <= scored <= total or (scored == 0) != (code == 2)
            or code == 0 and passed != scored):
        raise ValueError
    return {"verdict": verdict, "total_blocks": total, "scored_blocks": scored, "passed_blocks": passed}


def _economy(rewards, row, players):
    # Gameplay v1 preserves the nine raw reward words. Word 1 is a signed
    # credit amount (see parquet.reward_arrays.Reward.credits). Slot lives
    # can span rounds, so expose first observations, never inferred balances.
    start, end = _number(row["open_ms"]), _number(row.get("next_open_ms"))
    observations = []
    for reward in rewards:
        when = _number(reward["first_ms"])
        if when < start or (end is not None and when >= end):
            continue
        words = reward["word_bits"]
        if not isinstance(words, list) or len(words) != 9:
            raise ValueError
        credits = _number(words[1])
        if credits is not None and credits >= 2**31:
            credits -= 2**32
        observations.append({"first_ms": when, "credits": credits,
                             "player": players.get(_number(reward.get("player_state_net_guid")))})
    return {"reward_observations": observations}


def _gameplay(data, requested):
    if type(data["schema_version"]) is not int or data["schema_version"] != 1:
        raise ValueError
    for key in ("players", "rounds", "deaths", "rewards", "awarded"):
        if not isinstance(data[key], list):
            raise ValueError
    players = {}
    bodies = dict.fromkeys(_number(ref) for ref in data.get("conflicting_bodies", []))
    roster = []
    for index, player in enumerate(data["players"], 1):
        ref = _number(player["actor_net_guid"])
        if not ref or ref in players:
            raise ValueError
        players[ref] = anonymous_slot(index)
        roster.append({"player": players[ref], "team": allowed(player.get("team"), TEAMS)})
        for body in player.get("character_net_guids", []):
            if _number(body):
                bodies[body] = players[ref] if body not in bodies else None

    coverage = data["coverage"]
    verdict = allowed(coverage["block_verdict"], ("passed", "failed", "no_content_blocks"))
    if verdict is None:
        raise ValueError
    result = {"coverage": {"block_verdict": verdict,
                           **_numbers(coverage, "decode_errors", "partial_rows", "unknown_events")}}
    rounds = data["rounds"]
    numbers = Counter(_number(row.get("round_number")) for row in rounds)
    kills = []
    for death in data["deaths"]:
        event = _numbers(death, "time_ms", "round_number")
        for role in ("killer", "victim"):
            event[role] = players.get(_number(death[role].get("player_state_ref")))
        kills.append(event)

    per_round = Counter(k["round_number"] for k in kills)
    summaries = []
    for index, row in enumerate(rounds, 1):
        source = row.get("round_number")
        resolved = source is not None and numbers[source] == 1
        info = {"round": index, "winner": allowed(row.get("winning_team"), TEAMS),
                "attack": allowed(row.get("attacker_team"), TEAMS),
                "result": allowed(row.get("result"), (*PLAYED, "surrendered")),
                "deaths": per_round[source] if resolved else None,
                **_numbers(row, "open_ms", "buy_end_ms", "post_round_ms",
                           "plant_ms", "plant_site", "defuse_ms", "explode_ms")}
        if index == requested:
            events = [{k: v for k, v in kill.items() if k != "round_number"}
                      for kill in kills if resolved and kill["round_number"] == source]
            return {**result, **info, "kills": events, "round_resolved": resolved,
                    "planter": bodies.get(_number(row.get("planter_guid"))),
                    "defuser": bodies.get(_number(row.get("defuser_guid"))),
                    **_numbers(row, "start_ms", "plant_attempts", "defuse_taps", "ultimates_used"),
                    "economy": _economy(data["rewards"], row, players)}
        summaries.append(info)
    if requested is not None:
        raise ValueError

    winners = Counter(row["winner"] for row in summaries)
    winners.update(allowed(row.get("winning_team"), TEAMS) for row in data["awarded"])
    for role, label in (("killer", "kills"), ("victim", "deaths")):
        counts = Counter(k[role] for k in kills)
        for player in roster:
            player[label] = counts[player["player"]]
    return {**result, "players": roster, "rounds": summaries, "awarded": len(data["awarded"]),
            "scores": {team: winners[team] for team in TEAMS}, "unknown_winners": winners[None],
            "combat": {"deaths": len(kills), "unresolved_killers": sum(k["killer"] is None for k in kills),
                       "unplaced_deaths": sum(k["round_number"] is None or numbers[k["round_number"]] != 1
                                              for k in kills)},
            "spike": {label: sum(r[key] is not None for r in summaries)
                      for label, key in (("plants", "plant_ms"), ("defuses", "defuse_ms"),
                                         ("explosions", "explode_ms"))}}


def _call(root, binary, slots, name, args):
    if name == "vrf_list_replays":
        offset = args.get("offset", 0)
        if not unsigned(offset, MAX_ENTRIES) or args.keys() - {"offset"}:
            raise ValueError
        end = offset + PAGE
        return {"slots": list(slots)[offset:end], "next_offset": end if end < len(slots) else None}
    requested = None
    if name == "vrf_round_breakdown":
        requested = args["round"]
        if not unsigned(requested) or requested == 0:
            raise ValueError
    if args.keys() != ({"slot", "round"} if requested else {"slot"}):
        raise ValueError
    filename, identity = slots[args["slot"]]
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_NOCTTY
    fd = os.open(filename, flags, dir_fd=root)
    try:
        if _identity(os.fstat(fd)) != identity:
            raise ValueError
        code, raw = _decode(binary, COMMANDS[name], fd)
        if _identity(os.fstat(fd)) != identity:
            raise ValueError
    finally:
        os.close(fd)
    if name == "vrf_validate":
        return _validation(code, raw)
    if code:
        raise ValueError
    data = strict_json_loads(raw, max_depth=32)
    return _inspect(data) if name == "vrf_inspect" else _gameplay(data, requested)


def _error(request_id, code, message):
    return {"jsonrpc": "2.0", "id": request_id, "error": {"code": code, "message": message}}


def _json(value):
    return json.dumps(value, separators=(",", ":"), allow_nan=False)


def _dispatch(request, root, binary, slots):
    invalid = _error(None, -32600, "Invalid Request")
    if not isinstance(request, dict) or request.get("jsonrpc") != "2.0":
        return invalid
    method = request.get("method")
    if not isinstance(method, str):
        return invalid
    if "id" not in request:
        # Includes notifications/initialized. Never run tools for notifications.
        return None
    rid = request["id"]
    if type(rid) not in (int, str) or (isinstance(rid, str) and len(rid) > 256):
        return invalid
    params = request.get("params", {})
    bad_params = _error(rid, -32602, "Invalid params")
    if not isinstance(params, dict):
        return bad_params
    if method == "initialize":
        version = params.get("protocolVersion", VERSIONS[0])
        if not isinstance(version, str):
            return bad_params
        result = {"protocolVersion": version if version in VERSIONS else VERSIONS[0],
                  "capabilities": {"tools": {"listChanged": False}},
                  "serverInfo": {"name": "vrfkit-mcp", "version": "1.0.0"}}
    elif method == "ping":
        result = {}
    elif method == "tools/list":
        result = {"tools": TOOLS}
    elif method == "tools/call":
        name = params.get("name")
        args = params.get("arguments", {})
        if not isinstance(name, str) or name not in DESCRIPTIONS or not isinstance(args, dict):
            return bad_params
        try:
            data = _call(root, binary, slots, name, args)
            result = {"content": [{"type": "text", "text": _json(data)}], "isError": False}
        except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError, AttributeError, IndexError):
            result = {"content": [{"type": "text", "text": "Invalid arguments or replay unavailable."}],
                      "isError": True}
    else:
        return _error(rid, -32601, "Method not found")
    return {"jsonrpc": "2.0", "id": rid, "result": result}


def _frame(stream: BinaryIO, first: bytes):
    # The optional legacy transport has exactly one decimal length, a blank
    # line and that many UTF-8 bytes. Never guess boundaries after bad framing.
    match = re.fullmatch(rb"(?i:Content-Length):[ \t]*([0-9]{1,9})\r?\n", first)
    if not match or int(match[1]) > MAX_MESSAGE:
        raise ValueError
    if stream.readline(3) not in (b"\n", b"\r\n"):
        raise ValueError
    size = int(match[1])
    body = stream.read(size)
    if len(body) != size:
        raise ValueError
    return body


def _write(out: BinaryIO, reply, framed):
    body = _json(reply).encode("ascii")
    if len(body) > MAX_MESSAGE:
        body = _json(_error(reply["id"], -32000, "Response too large")).encode("ascii")
    if framed:
        out.write(f"Content-Length: {len(body)}\r\n\r\n".encode("ascii") + body)
    else:
        out.write(body + b"\n")
    out.flush()


def serve(root: int, binary: str, stream: BinaryIO, out: BinaryIO):
    slots = _scan(root)
    parse_error = _error(None, -32700, "Parse error")
    while first := stream.readline(MAX_MESSAGE + 3):
        framed = first.lower().startswith(b"content-length")
        if framed:
            try:
                body = _frame(stream, first)
            except ValueError:
                _write(out, parse_error, True)
                return
        else:
            body = first.removesuffix(b"\n").removesuffix(b"\r")
            if len(body) > MAX_MESSAGE or not first.endswith(b"\n"):
                _write(out, parse_error, False)
                return
        try:
            request = strict_json_loads(body, max_depth=32)
        except ValueError:
            reply = parse_error
        else:
            reply = _dispatch(request, root, binary, slots)
        if reply is not None:
            _write(out, reply, framed)


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--root", required=True, help="directory containing authorized replays")
    parser.add_argument("--vrfkit-bin", default="vrfkit", help="trusted local vrfkit executable")
    args = parser.parse_args()
    if os.name != "posix" or os.scandir not in os.supports_fd or os.open not in os.supports_dir_fd:
        parser.error("a POSIX descriptor filesystem is required")
    try:
        root = os.open(args.root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            serve(root, args.vrfkit_bin, sys.stdin.buffer, sys.stdout.buffer)
        finally:
            os.close(root)
    except BrokenPipeError:
        return 0
    except (ValueError, OSError):
        parser.error("cannot open replay directory or stdio")
    return 0


if __name__ == "__main__":
    sys.exit(main())
