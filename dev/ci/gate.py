"""Require successful jobs and individual matrix receipts, including on reruns."""

from __future__ import annotations

import json
import os
import re
import sys
from collections.abc import Mapping
from itertools import product
from typing import Any

OS = ("ubuntu-24.04", "windows-2025")
RUST = ("1.86.0", "stable")
PYTHON = ("3.11", "3.12", "3.13", "3.14")
SINGLE = frozenset({
    "hygiene", "docs", "features", "clippy", "rustdoc", "doctests", "synth-suite",
    "resilience-tests", "wasm-browser", "vendor-oozextract", "public-linux",
    "windows-package", "windows-smoke", "go-cgo", "dotnet",
})


def _rows(**axes: tuple[str, ...]) -> list[dict[str, str]]:
    return [dict(zip(axes, values, strict=True)) for values in product(*axes.values())]


MATRICES = {
    "rust": _rows(os=OS, rust=RUST),
    "rust-core": _rows(os=OS, rust=RUST),
    "rust-default": _rows(os=OS),
    "ffi-c-abi": _rows(os=OS),
    "node-addon": _rows(os=OS),
    "python-sdk": _rows(os=OS),
    "python-bridge": _rows(os=OS, python=PYTHON),
    "bridge": _rows(os=OS),
    "windows-release-tests": _rows(suite=("lib", "contract")),
}
REQUIRED = SINGLE | MATRICES.keys()


def record(env: Mapping[str, str]) -> None:
    """Each matrix child sets a unique output. GitHub combines nonempty outputs."""
    family = env["GITHUB_JOB"]
    index = int(env["ROW_INDEX"])
    row = json.loads(env["ROW"])
    if row not in MATRICES[family] or index not in range(len(MATRICES[family])):
        raise ValueError("unexpected matrix configuration")
    with open(env["GITHUB_OUTPUT"], "a", encoding="utf-8", newline="\n") as out:
        out.write(f"row{index}={json.dumps(row, sort_keys=True)}\n")


def check(results: dict[str, Any]) -> None:
    if set(results) != REQUIRED:
        raise ValueError("missing or unexpected CI jobs")
    for job in sorted(REQUIRED):
        if results[job].get("result") != "success":
            raise ValueError(f"required job {job} did not pass")
        if job in MATRICES:
            actual = results[job]["outputs"]
            expected = MATRICES[job]
            if set(actual) != {f"row{i}" for i in range(len(expected))}:
                raise ValueError(f"incomplete matrix for {job}")
            received = [json.loads(output) for output in actual.values()]
            if any(row not in received for row in expected):
                raise ValueError(f"incorrect matrix membership for {job}")
    package = results["windows-package"]["outputs"]
    if not package.get("package_tag") or not re.fullmatch(r"[a-f0-9]{64}", package["windows_zip_sha256"]):
        raise ValueError("missing Windows package provenance")
    native, browser = (results[job]["outputs"].get("viewer_sha256", "") for job in ("public-linux", "wasm-browser"))
    if not re.fullmatch(r"[a-f0-9]{64}", native) or browser != native:
        raise ValueError("missing or unequal native and browser 12 Hz viewer hashes")


if __name__ == "__main__":
    if sys.argv[1:] == ["record"]:
        record(os.environ)
    elif not sys.argv[1:]:
        check(json.loads(os.environ["JOB_RESULTS"]))
        print(f"All {len(REQUIRED)} required jobs and {sum(map(len, MATRICES.values()))} matrix rows passed")
    else:
        raise SystemExit("expected record or no arguments")
