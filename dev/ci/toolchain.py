"""Install narrowly selected, hash-verified Linux command-line tools for CI."""

from __future__ import annotations

import argparse
import hashlib
import os
import shutil
import subprocess
import tarfile
import tempfile
import time
import urllib.request
from http.client import HTTPException
from pathlib import Path

TOOLS = {
    "actionlint": (
        "rhysd/actionlint/releases/download/v1.7.12/actionlint_1.7.12_linux_amd64.tar.gz",
        "8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8",
        "actionlint", "1.7.12",
    ),
    "wasm-bindgen": (
        "wasm-bindgen/wasm-bindgen/releases/download/0.2.126/wasm-bindgen-0.2.126-x86_64-unknown-linux-musl.tar.gz",
        "064948d58e2d6c0a745216477a639ba696216d6309aaa902939d1b865b1d869d",
        "wasm-bindgen-0.2.126-x86_64-unknown-linux-musl/wasm-bindgen", "wasm-bindgen 0.2.126",
    ),
    "wasm-opt": (
        "WebAssembly/binaryen/releases/download/version_123/binaryen-version_123-x86_64-linux.tar.gz",
        "e959f2170af4c20c552e9de3a0253704d6a9d2766e8fdb88e4d6ac4bae9388fe",
        "binaryen-version_123/bin/wasm-opt", "wasm-opt version 123 (version_123)",
    ),
}


def install(name: str, directory: Path) -> None:
    url, expected, member, version = TOOLS[name]
    destination = directory / name
    with tempfile.TemporaryFile() as archive:
        for attempt in range(3):
            archive.seek(0)
            archive.truncate()
            try:
                with urllib.request.urlopen("https://github.com/" + url, timeout=60) as response:
                    while chunk := response.read(1024 * 1024):
                        if archive.write(chunk) != len(chunk) or archive.tell() > 256 * 1024**2:
                            raise ValueError("invalid tool download size")
                break
            except (OSError, HTTPException):
                if attempt == 2:
                    raise
                time.sleep(2**attempt)
        archive.seek(0)
        if hashlib.file_digest(archive, "sha256").hexdigest() != expected:
            raise ValueError(f"incorrect checksum for {name}")
        archive.seek(0)
        with tarfile.open(mode="r:gz", fileobj=archive) as bundle:
            item = bundle.getmember(member)
            if not item.isfile():
                raise ValueError("unexpected release asset")
            source = bundle.extractfile(item)
            if source is None:
                raise ValueError("missing tool executable")
            with source, destination.open("xb") as out:
                shutil.copyfileobj(source, out)
    destination.chmod(0o755)
    reported = subprocess.check_output([destination, "--version"], text=True, timeout=15).splitlines()[0]
    if reported != version:
        raise ValueError(f"unexpected {name} version")
    print(reported)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("tools", nargs="+", choices=TOOLS)
    args = parser.parse_args()
    directory = Path(os.environ["RUNNER_TEMP"]) / "vrfkit-tools"
    directory.mkdir()
    for name in args.tools:
        install(name, directory)
    with open(os.environ["GITHUB_PATH"], "a", encoding="utf-8") as path:
        print(directory, file=path)


if __name__ == "__main__":
    main()
