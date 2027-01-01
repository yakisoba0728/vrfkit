"""Exercise the clients that consume built C, Python and browser bindings."""

from __future__ import annotations

import gzip
import json
import os
import re
import shlex
import subprocess
import sys
import tempfile
from collections import Counter
from itertools import pairwise
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
CARGO = ("cargo", "+1.86.0")


def _target(crate: Path) -> Path:
    result = subprocess.check_output([*CARGO, "metadata", "--locked", "--no-deps", "--format-version", "1"],
                                     cwd=crate)
    return Path(json.loads(result)["target_directory"])


def exports(output: str, *, msvc: bool) -> list[str]:
    if msvc:
        return re.findall(r"(?m)^\s*\d+\s+[A-F0-9]+\s+[A-F0-9]{8,16}\s+(\S+)", output, re.IGNORECASE)
    return [line.split()[0] for line in output.splitlines() if line.strip()]


def native_libs(output: str) -> list[str]:
    flags = re.findall(r"(?m)native-static-libs:[ \t]*([^\r\n]+)", re.sub(r"\x1b\[[0-9;]*m", "", output))
    if len(flags) != 1:
        raise ValueError("rustc did not report native static library dependencies")
    return shlex.split(flags[0])


def ffi() -> None:
    from dev.ci.build import tree
    from vrfkit_tools.ops.audit import SYMBOLS, check_headers

    crate = ROOT / "crates/vrfkit-ffi"
    tree("vrfkit-ffi", cwd=crate)
    check_headers(crate / "include")
    result = subprocess.run([*CARGO, "rustc", "--locked", "--color", "never", "--lib", "--", "--print=native-static-libs"],
                            cwd=crate, capture_output=True, check=True)
    libraries = native_libs((result.stdout + result.stderr).decode("utf-8"))
    lib = _target(crate) / "debug"
    msvc = os.name == "nt"
    dll: list[str | Path]
    listing: list[str | Path]
    if msvc:
        shared = lib / "vrfkit_ffi.dll"
        dll = [lib / "vrfkit_ffi.dll.lib"]
        archive = lib / "vrfkit_ffi.lib"
        listing = ["dumpbin.exe", "/nologo", "/exports", shared]
    else:
        shared = lib / "libvrfkit_ffi.so"
        dll = [shared, f"-Wl,-rpath,{lib}"]
        archive = lib / "libvrfkit_ffi.a"
        listing = ["nm", "-D", "--defined-only", "-P", shared]
    names = exports(subprocess.check_output(listing, text=True), msvc=msvc)
    if Counter(names) != Counter(SYMBOLS):
        raise ValueError(f"shared library must export exactly {len(SYMBOLS)} ABI 1 symbols")
    source = crate / "tests/c_smoke.c"
    for language, linkage in (("c", "shared"), ("c", "static"), ("cpp", "shared")):
        cmd: list[str | Path]
        binary = lib / (language + "_" + linkage + (".exe" if msvc else ""))
        linked = dll if linkage == "shared" else [archive, *libraries]
        if msvc:
            flag = "/Tc" if language == "c" else "/Tp"
            standard = ["/std:c11"] if language == "c" else ["/std:c++17", "/EHsc"]
            # /WX alone lets cl ignore linker switches such as rustc's /defaultlib:msvcrt.
            cmd = ["cl.exe", "/nologo", "/options:strict", "/W4", "/WX", "/MD", *standard,
                   "/I", crate / "include", f"{flag}{source}", "/Fe:" + str(binary), "/link", *linked]
        else:
            standard = ["cc", "-std=c11"] if language == "c" else ["c++", "-std=c++17", "-x", "c++"]
            cmd = [*standard, "-Wall", "-Wextra", "-Werror", "-I", crate / "include", source, "-x", "none",
                   *linked, "-o", binary]
        subprocess.run(cmd, cwd=lib, check=True)
        subprocess.run([binary], cwd=lib, timeout=60, check=True)
        print(f"Passed {language} {linkage} client")


def installed_sdk(path: Path) -> None:
    import vrfkit
    from vrfkit import dataframes

    if Path(vrfkit.__file__).resolve().is_relative_to(ROOT) or Path.cwd().is_relative_to(ROOT):
        raise ValueError("SDK smoke must run outside the source tree")
    info = vrfkit.abi_info()
    if info["binding_api"] != 1 or info["python_abi"] != "cp311-abi3":
        raise ValueError("incorrect installed ABI")
    if "time_ms" not in dataframes.list_tick_fields() or "kills" not in dataframes.list_event_tables():
        raise ValueError("incomplete installed DataFrame API")
    events: list[Any] = []
    counts = vrfkit.stream_gameplay(path, events.append)
    if not events or counts is None or not all(b.ordinal == a.ordinal + 1 for a, b in pairwise(events)):
        raise ValueError("expected ordered streaming events")
    if vrfkit.gameplay(path)["coverage"]["block_verdict"] != "passed":
        raise ValueError("invalid gameplay coverage")
    if gzip.decompress(vrfkit.to_vrfview_bytes(path, gzip=True)) != vrfkit.to_vrfview_bytes(path):
        raise ValueError("SDK gzip differs from the plain bundle")
    rejected = []

    class Stop(Exception):
        pass

    failure = Stop()

    def reject(event: object) -> None:
        rejected.append(event)
        raise failure

    try:
        vrfkit.stream_gameplay(path.read_bytes(), reject)
    except Stop as error:
        if error is failure and rejected == events[:1]:
            return
    raise ValueError("stream failed to preserve callback error or stop immediately")


def sdk() -> None:
    from dev.ci.build import remap_flags, tree
    from vrfkit_tools.ops.notices import verify_artifact
    from vrfkit_tools.ops.smoke import public_fixture

    crate = ROOT / "crates/vrfkit-py"
    tree("vrfkit-py", cwd=crate)
    with tempfile.TemporaryDirectory() as temp, public_fixture("12.10") as replay:
        folder = Path(temp)
        # The SDK wheel audit rejects absolute build paths and stale legal documents.
        env = dict(os.environ, CARGO_ENCODED_RUSTFLAGS="\x1f".join(remap_flags()))
        subprocess.run([sys.executable, "-m", "maturin", "build", "--locked", "--release",
                        "--interpreter", sys.executable, "--out", folder], cwd=crate, env=env, check=True)
        wheel, = folder.glob("*.whl")
        verify_artifact(wheel)
        python = [sys.executable, "-I", "-B", "-W", "error"]
        subprocess.run([*python, crate / "tests/audit_wheel.py", wheel], cwd=folder, check=True)
        subprocess.run([sys.executable, "-m", "pip", "install", "--no-index", "--no-deps",
                        "--force-reinstall", wheel], cwd=folder, check=True)
        subprocess.run([sys.executable, "-m", "pip", "check"], cwd=folder, check=True)
        subprocess.run([*python, Path(__file__).resolve(), "installed", replay], cwd=folder, check=True)
        tests = subprocess.run([*python, "-m", "unittest", "discover", "-s", crate / "tests"],
                               cwd=folder, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, check=False)
        sys.stdout.buffer.write(tests.stdout)
        tests.check_returncode()
        if not re.search(rb"(?m)^Ran [1-9][0-9]* tests? in ", tests.stdout):
            raise ValueError("no Python SDK tests were discovered")


def browser() -> None:
    from vrfkit_tools.ops.smoke import public_fixture

    linked = _target(ROOT) / "wasm32-unknown-unknown/release/vrfkit_wasm.wasm"
    with tempfile.TemporaryDirectory() as temp, public_fixture("12.10") as replay:
        pkg = Path(temp)
        subprocess.run(["wasm-bindgen", "--target", "web", "--out-dir", pkg, linked], check=True)
        (pkg / "package.json").write_text('{"type":"module"}\n', encoding="utf-8")
        bound = pkg / "vrfkit_wasm_bg.wasm"
        intermediate = bound.rename(pkg / "bound.wasm")
        subprocess.run(["wasm-opt", intermediate, "-O3", "--strip-debug", "--strip-producers", "-o", bound],
                       check=True)
        subprocess.run(["node", ROOT / "dev/ci/browser.mjs", pkg, replay], cwd=pkg, check=True)


if __name__ == "__main__":
    if sys.argv[1] == "installed":
        installed_sdk(Path(sys.argv[2]))
    else:
        {"ffi": ffi, "sdk": sdk, "browser": browser}[sys.argv[1]]()
