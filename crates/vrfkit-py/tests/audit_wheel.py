# SPDX-License-Identifier: Apache-2.0
"""Inspect the wheel itself before installation. Never print a matching value."""

import base64
import csv
import hashlib
import io
import os
import re
import sys
import zipfile
from pathlib import Path

IDENTIFIER = re.compile(rb"[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}", re.IGNORECASE)
BUILD_PATH = re.compile(
    rb"(?:file://|/(?:home|Users|tmp|private/var)/|[A-Z]:[\\/]Users[\\/])",
    re.IGNORECASE,
)


def check(ok, message):
    if not ok:
        raise SystemExit(message)


def audit(path):
    check("-cp311-abi3-" in path.name, "unexpected ABI tag")
    roots = {os.fsencode(Path.home()), os.fsencode(Path.cwd())}
    roots.update(
        os.fsencode(os.environ[k])
        for k in ("CARGO_TARGET_DIR", "RUNNER_TEMP")
        if os.environ.get(k)
    )
    with zipfile.ZipFile(path) as wheel:
        names = wheel.namelist()
        check(len(set(names)) == len(names), "duplicate member")
        for suffix in (
            "/licenses/LICENSE",
            "/licenses/NOTICE.md",
            "/METADATA",
            "/WHEEL",
            "/RECORD",
            "vrfkit/__init__.py",
            "vrfkit/__init__.pyi",
            "vrfkit/py.typed",
        ):
            check(
                sum(name.endswith(suffix) for name in names) == 1,
                "missing package member",
            )
        check(
            sum(
                name.startswith("vrfkit/_native.") and name.endswith((".so", ".pyd"))
                for name in names
            )
            == 1,
            "expected one native module",
        )
        record = next(name for name in names if name.endswith("/RECORD"))
        rows = list(csv.reader(io.StringIO(wheel.read(record).decode())))
        check(sorted(row[0] for row in rows) == sorted(names), "inconsistent RECORD")
        for name, digest, length in rows:
            check(
                not name.endswith((".vrf", ".parquet", ".pyc")), "unexpected data file"
            )
            data = wheel.read(name)
            if name != record:
                sha = (
                    base64.urlsafe_b64encode(hashlib.sha256(data).digest())
                    .rstrip(b"=")
                    .decode()
                )
                check(
                    (digest, length) == ("sha256=" + sha, str(len(data))),
                    "invalid RECORD digest or size",
                )
            check(
                not any(root in data for root in roots if len(root) > 3),
                "build root found",
            )
            check(not BUILD_PATH.search(data), "local URL or path found")
            check(not IDENTIFIER.search(data), "identifier pattern found")
    print("Wheel layout, RECORD, paths and identifier patterns passed")


if __name__ == "__main__":
    audit(Path(sys.argv[1]))
