# SPDX-License-Identifier: Apache-2.0
"""Linux parity and peak-RSS harness. Only public branch labels and aggregates leave the runner.

Run from the installed-wheel environment with VRFKIT_CLI and VRFKIT_ARCHIVE set.
No output file, temporary replay, filename or report body is needed. Run once
per build for each backend in rotated order, using fresh interpreters to isolate
process high-water marks. Compare bytes by SHA-256 inside the runner.
"""

import collections
import gzip
import hashlib
import json
import os
import re
import resource
import subprocess
import sys
import time
from pathlib import Path

import vrfkit

COMMANDS = {
    "inspect": ["inspect", "--json", "--redact-identifiers"],
    "gameplay": ["gameplay", "--json"],
    "viewer": ["vrfview", "--sample-hz", "12"],
    "gzip": ["vrfview", "--sample-hz", "12", "--gzip"],
    "validate": ["validate", "--redact-identifiers"],
}
BACKENDS = ["cli", "path", "bytes"]


def require(condition):
    if not condition:
        raise RuntimeError("parity check failed")


def cli(path, operation):
    result = subprocess.run(
        [os.environ["VRFKIT_CLI"], *COMMANDS[operation], "--", path],
        capture_output=True,
        check=False,
        timeout=300,
    )
    if operation == "validate":
        require(b"VERDICT:" in result.stdout)
        return result.returncode, result.stdout
    require(result.returncode == 0 and not result.stderr)
    return result.stdout


def project(raw):
    """Independent allowlist for the redacted CLI inspection document."""
    doc = json.loads(raw)
    header = doc["header"]
    info = doc["replay_info"]
    return {
        "file_size_bytes": doc["file_size_bytes"],
        "chunks": doc["chunks"],
        "replay_info": {
            key: info[key]
            for key in (
                "length_in_ms",
                "network_version",
                "changelist",
                "friendly_name",
                "is_live",
                "timestamp_ticks",
                "compressed",
                "encrypted",
                "encryption_key_bytes",
            )
        },
        "header": {
            **{
                key: header[key]
                for key in (
                    "network_version",
                    "network_checksum",
                    "engine_network_protocol_version",
                    "game_network_protocol_version",
                    "guid",
                    "replay_version",
                    "trailing_bytes",
                    "game_specific_data_lengths",
                )
            },
            "platform": None,
        },
    }


def sdk(source, operation):
    if operation == "inspect":
        return vrfkit.inspect_json(source)
    if operation == "gameplay":
        return vrfkit.gameplay_json(source)
    if operation == "validate":
        return vrfkit.validate(source)
    return vrfkit.to_vrfview_bytes(source, gzip=operation == "gzip")


def normalize(operation, raw, backend):
    if operation == "inspect":
        return json.dumps(
            project(raw) if backend == "cli" else json.loads(raw), sort_keys=True
        ).encode()
    if operation == "validate":
        if backend == "cli":
            code, output = raw
            columns = [
                int(re.search(label + rb":\s*(\d+)", output)[1])
                for label in (
                    b"Total content blocks",
                    b"RepLayout",
                    b"ClassNetCache",
                    b"Malformed packets",
                )
            ]
        else:
            code = raw["exit_code"]
            require(raw["verdict"] == ("passed", "failed", "no_content_blocks")[code])
            columns = [
                raw[k]
                for k in (
                    "content_blocks",
                    "rep_layout_blocks",
                    "class_net_cache_blocks",
                    "malformed_packets",
                )
            ]
        return json.dumps([code, *columns]).encode()
    if operation == "gameplay":
        require(json.loads(raw)["schema_version"] == 1)
        return raw.encode() if isinstance(raw, str) else raw
    return raw


def sample(path, operation, backend):
    source = path.read_bytes() if backend == "bytes" else path
    start = time.perf_counter_ns()
    raw = cli(path, operation) if backend == "cli" else sdk(source, operation)
    elapsed = time.perf_counter_ns() - start
    who = resource.RUSAGE_CHILDREN if backend == "cli" else resource.RUSAGE_SELF
    rss = resource.getrusage(who).ru_maxrss
    data = normalize(operation, raw, backend)
    checks = [hashlib.sha256(data).hexdigest()]
    if operation == "gzip":
        checks.append(hashlib.sha256(gzip.decompress(data)).hexdigest())
    return [round(elapsed / 1e6, 3), rss, *checks]


def timed(path, operation, backend):
    # Send the path over a private pipe. Suppress all child diagnostics.
    result = subprocess.run(
        [sys.executable, "-I", __file__, operation, backend],
        input=os.fsencode(path),
        capture_output=True,
        timeout=330,
        check=False,
    )
    require(result.returncode == 0 and not result.stderr)
    return json.loads(result.stdout)


def groups():
    grouped = collections.defaultdict(list)
    known = set(vrfkit.abi_info()["supported_builds"])
    for path in Path(os.environ["VRFKIT_ARCHIVE"]).rglob("*.vrf"):
        doc = vrfkit.inspect(path)
        require(doc == project(cli(path, "inspect")))
        branch = doc["header"]["replay_version"]["branch"]
        require(branch in known)
        build = branch.removeprefix("++Ares-Core+release-")
        require(re.fullmatch(r"(china-)?\d\d\.\d\d", build))
        grouped[build].append(path)
    require(len(grouped) == 29)
    return grouped


def main():
    grouped = groups()
    print(
        json.dumps({"inspection": {k: len(v) for k, v in sorted(grouped.items())}}),
        flush=True,
    )
    for index, (build, paths) in enumerate(sorted(grouped.items())):
        path = sorted(paths, key=lambda p: (p.stat().st_size, p))[len(paths) // 2]
        record = {"build": build}
        viewer = None
        for offset, operation in enumerate(COMMANDS):
            rotation = (offset + index) % len(BACKENDS)
            result = {}
            for backend in BACKENDS[rotation:] + BACKENDS[:rotation]:
                result[backend] = timed(path, operation, backend)
            require(result["cli"][2:] == result["path"][2:] == result["bytes"][2:])
            if operation == "viewer":
                viewer = result["cli"][2]
            if operation == "gzip":
                require(result["cli"][3] == viewer)
            record[operation] = {key: values[:2] for key, values in result.items()}
        print(json.dumps(record), flush=True)


if __name__ == "__main__":
    try:
        if len(sys.argv) == 3:
            print(
                json.dumps(
                    sample(Path(os.fsdecode(sys.stdin.buffer.read())), *sys.argv[1:])
                )
            )
        else:
            main()
    except Exception:  # noqa: BLE001
        sys.exit("Replay verification failed. No input details retained.")
