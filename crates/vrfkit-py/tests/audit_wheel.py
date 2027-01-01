"""Offline wheel audit for a release built with remapped source paths."""

import base64
import csv
import hashlib
import io
import os
import re
import sys
from pathlib import Path
from zipfile import ZipFile

GUID = re.compile(rb"(?i)[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}")
MACHINE = re.compile(rb"(?i)file://|/(?:home|users|tmp|private/var)/|[a-z]:[\\/]users[\\/]")


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def scan(data, native):
    for match in GUID.finditer(data):
        # The container's fixed diagnostic names the LocalFileReplay format
        # version. Only this public header constant in its diagnostic is valid.
        prefix = b"missing LocalFileReplay custom version (GUID "
        token = bytes.fromhex(match[0].replace(b"-", b"").decode("ascii"))
        require(native and data[:match.start()].endswith(prefix)
                and token == bytes.fromhex("95a4f03e 7e0b49e4 ba43d356 94ff87d9"),
                "unexpected identifier in wheel")
    require(not MACHINE.search(data), "build path or local URL")
    for root in (Path.home(), Path.cwd(), os.environ.get("CARGO_TARGET_DIR")):
        if root and len(os.fsencode(root)) > 3:
            require(os.fsencode(root) not in data, "local build directory")


def audit(path):
    require("-cp311-abi3-" in path.name, "incorrect ABI tag")
    with ZipFile(path) as wheel:
        names = wheel.namelist()
        require(len(names) == len(set(names)), "duplicate wheel member")
        record, = (n for n in names if n.endswith(".dist-info/RECORD"))
        native, = (n for n in names if n.startswith("vrfkit/_native.") and n.endswith((".so", ".pyd")))
        prefix = record.removesuffix("RECORD")
        expected = {native, record, "vrfkit/__init__.py", "vrfkit/__init__.pyi",
                    "vrfkit/dataframes.py", "vrfkit/py.typed",
                    prefix + "METADATA", prefix + "WHEEL", prefix + "licenses/LICENSE",
                    prefix + "licenses/NOTICE.md"}
        require(set(names) == expected, "unexpected wheel contents")
        rows = list(csv.reader(io.StringIO(wheel.read(record).decode("utf-8"))))
        require(sorted(row[0] for row in rows) == sorted(names), "incomplete RECORD")
        for name, digest, length in rows:
            body = wheel.read(name)
            if name == record:
                require(not digest and not length, "unexpected RECORD self-hash")
            else:
                encoded = base64.urlsafe_b64encode(hashlib.sha256(body).digest()).rstrip(b"=")
                require(digest == "sha256=" + encoded.decode("ascii") and length == str(len(body)),
                        "wheel member hash or size mismatch")
            scan(body, name == native)
        for name in ("LICENSE", "NOTICE.md"):
            original = Path(__file__).resolve().parents[3] / name
            require(wheel.read(prefix + "licenses/" + name) == original.read_bytes(),
                    "stale license document")
    print("Wheel layout, license documents, RECORD and privacy checks passed")


if __name__ == "__main__":
    audit(Path(sys.argv[1]))
