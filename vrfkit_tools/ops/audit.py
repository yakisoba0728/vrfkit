"""Read-only source, Rust boundary, lockfile and attribution checks."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import tomllib
from collections import Counter
from collections.abc import Iterable
from importlib import import_module
from pathlib import Path
from typing import Any

from ._audit_rust import (
    FFI,
    HEADERS,
    STATUSES as STATUSES,
    SYMBOLS as SYMBOLS,
    check_header as check_header,
    check_headers,
    check_rust_source,
)
from ._audit_sources import (
    ARTIFACT as ARTIFACT,
    ROOT,
    Finding as Finding,
    _tracked,
    ascii_violations as ascii_violations,
    audit_sources,
    scan_file as scan_file,
)

STANDALONE = ("vrfkit-ffi", "vrfkit-py", "vrfkit-node", "vrf-synth-suite", "vrf-resilience-tests")
WORKSPACES = (".", *("crates/" + name for name in STANDALONE))
SDK_FILES = frozenset({
    "vrfkit/__init__.py", "vrfkit/__init__.pyi", "vrfkit/dataframes.py", "vrfkit/py.typed",
})
# Only regular, tracked source files enter the audit. Bind the read-only inputs
# to their original path and bytes, including the deliberately dormant table.
ANCHORS = {
    "vendor/oozextract/": "2afe64c140f87f009bd0a3470dfdb6b349a5ca90b91160f5b7a2892daedf2a95",
    "crates/vrf-data/data/": "2901a02c5f93093728223d86061fedb3888f8c62f771187960ea602a0f99f5af",
}
APACHE = "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30"


# A crate may use a subset of these direct internal dependencies. Resolve
# dependency renames and target-specific edges through Cargo's own metadata.
_L0 = {"vrf-base", "vrf-data", "vrf-records", "vrf-container"}
_L1 = {"vrf-net", "vrf-decode"}
_LOW = {"vrf-base", "vrf-data", "vrf-records"}
_ALLOWED = {
    "vrf-base": set(), "vrf-data": set(), "vrf-records": {"vrf-base"},
    "vrf-container": {"vrf-base", "oozextract"},
    "vrf-net": _LOW, "vrf-decode": _LOW, "vrf-engine": _L0 | _L1,
    "vrf-game": _LOW | {"vrf-decode", "vrf-engine"},
    "vrf-view": _LOW | {"vrf-decode", "vrf-engine", "vrf-game"},
    "vrf-export": {"vrf-base", "vrf-container", "vrf-records", "vrf-net"},
    "vrfkit": _L0 | _L1 | {"vrf-engine", "vrf-game", "vrf-view", "vrf-export"},
    "vrf-testkit": set(), "extract-component-classes": {"oozextract"},
    "vrfkit-wasm": {"vrfkit"}, "vrfkit-ffi": {"vrfkit"}, "vrfkit-py": {"vrfkit"},
    "vrfkit-node": {"vrfkit", "vrf-container"},
}
_MEMBERS = frozenset(_ALLOWED) - set(STANDALONE)
_TESTS = {"vrf-synth-suite", "vrf-resilience-tests"}
_LOCAL = _MEMBERS | set(STANDALONE) | {"oozextract"}


def check_edges(package: dict[str, Any]) -> None:
    name = package["name"]
    if name not in _LOCAL - {"oozextract"}:
        raise ValueError("unknown package")
    for dep in package["dependencies"]:
        other = dep["name"]
        if name == "vrf-testkit" or other in {"cxx", "cxx-build", "cmake"}:
            raise ValueError("forbidden dependency")
        if (other in _LOCAL) != bool(dep.get("path")):
            raise ValueError("unexpected dependency origin")
        if other not in _LOCAL:
            continue
        if name in _TESTS or dep["kind"] == "dev":
            if other not in _MEMBERS | {"oozextract"}:
                raise ValueError("unexpected test dependency")
        elif other not in _ALLOWED[name]:
            raise ValueError("forbidden crate edge")
        if name in {"vrfkit-ffi", "vrfkit-py", "vrfkit-node", "vrfkit-wasm"} and other == "vrfkit":
            expected = "vrfview-browser" if name == "vrfkit-wasm" else "vrfview-gzip"
            if dep["uses_default_features"] or dep["features"] != [expected]:
                raise ValueError("binding activates an unexpected feature")


def _cargo(root: Path, *args: str) -> str:
    result = subprocess.run(["cargo", "+1.86.0", *args], cwd=root, capture_output=True,
                            check=True, timeout=300)
    return result.stdout.decode("utf-8")


def _metadata(directory: Path, *, full: bool) -> dict[str, Any]:
    args = ("metadata", "--locked", "--all-features", "--format-version", "1")
    metadata = json.loads(_cargo(directory, *args, *(() if full else ("--no-deps",))))
    if Path(metadata["workspace_root"]).resolve() != directory:
        raise ValueError("unexpected workspace root")
    return metadata


def audit_graph(root: os.PathLike[str] | str = ROOT) -> None:
    checkout = Path(root).resolve()
    tracked = set(_tracked(checkout))
    with (checkout / "Cargo.toml").open("rb") as source:
        workspace = tomllib.load(source)["workspace"]
    # The Node manifest declares its own nested workspace without a root exclusion.
    excluded = (set(WORKSPACES[1:]) - {"crates/vrfkit-node"}) | {"vendor/oozextract"}
    if (workspace["lints"]["rust"]["unsafe_code"] != "forbid"
            or set(workspace["exclude"]) != excluded):
        raise ValueError("unexpected workspace lint or exclusion")
    targets = set()
    locations: dict[str, Path] = {"oozextract": checkout / "vendor/oozextract"}
    edges: list[tuple[str, Path]] = []
    for workspace_path in WORKSPACES:
        packages = _metadata(checkout / workspace_path, full=False)["packages"]
        expected = _MEMBERS if workspace_path == "." else {Path(workspace_path).name}
        if {pkg["name"] for pkg in packages} != expected:
            raise ValueError("unexpected crate membership")
        for package in packages:
            check_edges(package)
            manifest = Path(package["manifest_path"]).resolve()
            locations[package["name"]] = manifest.parent
            edges.extend((dep["name"], Path(dep["path"]).resolve()) for dep in package["dependencies"]
                         if dep.get("path"))
            if manifest.relative_to(checkout).as_posix() not in tracked:
                raise ValueError("missing tracked manifest")
            with manifest.open("rb") as source:
                config = tomllib.load(source)
            if workspace_path == "." and config["lints"].get("workspace") is not True:
                raise ValueError("inherited workspace lints are required")
            if package["name"] == "vrfkit-ffi" and not {"staticlib", "cdylib"} <= set(config["lib"]["crate-type"]):
                raise ValueError("missing FFI library type")
            for target in package["targets"]:
                path = Path(target["src_path"]).resolve()
                if not path.is_relative_to(manifest.parent) or path.relative_to(checkout).as_posix() not in tracked:
                    raise ValueError("missing or foreign crate target")
                targets.add(path.relative_to(checkout).as_posix())
    if any(locations[name] != actual for name, actual in edges):
        raise ValueError("local dependency does not use its reviewed package")
    if not {FFI, "crates/vrfkit/tests/contract.rs", "crates/vrf-decode/tests/contract.rs"} <= targets:
        raise ValueError("missing FFI or optimized integration test target")
    for name in sorted(tracked):
        if name.endswith(".rs") and not name.startswith("vendor/"):
            check_rust_source(name, (checkout / name).read_text(encoding="ascii"), target=name in targets)
        if name.endswith("CMakeLists.txt") or name.endswith((".cpp", ".cc", ".cxx")) and "/tests/" not in name:
            raise ValueError("unexpected native implementation")
    include = "crates/vrfkit-ffi/include"
    if {p for p in tracked if p.startswith(include + "/")} != {f"{include}/{name}" for name in HEADERS}:
        raise ValueError("unexpected tracked ABI headers")
    check_headers(checkout / include)
    sdk = "crates/vrfkit-py/python/"
    if {p.removeprefix(sdk) for p in tracked if p.startswith(sdk)} != SDK_FILES:
        raise ValueError("unexpected SDK source inventory")


Package = tuple[str, str, str]  # Cargo package name, version, registry checksum or empty for a path
_OUTPUT_PINS = {
    "serde": "1.0.230", "serde_json": "1.0.157", "flate2": "1.2.0", "miniz_oxide": "0.9.1",
    "parquet": "59.1.0", "arrow-array": "59.1.0", "wasm-bindgen": "0.2.126", "js-sys": "0.3.103",
}


def _packages(locked: list[dict[str, Any]]) -> set[Package]:
    result = set()
    for entry in locked:
        name, version = entry["name"], entry["version"]
        registry = "source" in entry
        if (registry == (name in _LOCAL)
                or registry and (entry["source"] != "registry+https://github.com/rust-lang/crates.io-index"
                                 or not re.fullmatch("[a-f0-9]{64}", entry["checksum"]))):
            raise ValueError("unreviewed dependency origin")
        pin = _OUTPUT_PINS["parquet"] if name.startswith("arrow-") else _OUTPUT_PINS.get(name)
        if pin is not None and version != pin:
            raise ValueError("output-sensitive dependency drift")
        result.add((name, version, entry["checksum"] if registry else ""))
    if not result or len(result) != len(locked):
        raise ValueError("empty or duplicate Cargo resolution")
    return result


def _verify_lock(directory: Path) -> set[Package]:
    metadata = _metadata(directory, full=True)
    with (directory / "Cargo.lock").open("rb") as source:
        locked = tomllib.load(source)["package"]

    def identities(packages: Iterable[dict[str, Any]]) -> Counter[tuple[str, str, str]]:
        return Counter((p["name"], p["version"], p.get("source") or "") for p in packages)

    if identities(metadata["packages"]) != identities(locked):
        raise ValueError("resolved dependency graph differs from lock")
    for package in metadata["packages"]:
        if package["source"] is None:
            license_id = "MIT" if package["name"] == "oozextract" else "Apache-2.0"
            if package["name"] not in _LOCAL or package["license"] != license_id:
                raise ValueError("unexpected local package or license")
        elif not package["license"] and not package["license_file"]:
            raise ValueError("registry package has no declared license")
    return _packages(locked)


def _check_resolutions(checkout: Path) -> set[Package]:
    root = _verify_lock(checkout)
    if not set(_OUTPUT_PINS) <= {name for name, _, _ in root}:
        raise ValueError("incomplete root dependency graph")
    with (checkout / "dev/ci/oozextract.lock").open("rb") as source:
        vendor = _packages(tomllib.load(source)["package"])
    if not vendor <= root or ("oozextract", "0.5.4", "") not in vendor:
        raise ValueError("vendor test lock differs from the shipped graph")
    for workspace in WORKSPACES[1:]:
        standalone = _verify_lock(checkout / workspace)
        for name, version, digest in standalone - root:
            if ((not digest and name != Path(workspace).name) or name in _OUTPUT_PINS
                    or name.startswith(("arrow-", "zstd", "serde_", "wasm-bindgen-"))):
                raise ValueError("standalone and root resolutions disagree")
    return root


def _check_native_notice(checkout: Path, target: str, locked: set[Package], notice: str) -> None:
    text = _cargo(checkout, "tree", "--locked", "-p", "vrfkit", "--target", target, "--edges", "normal",
                  "--prefix", "none", "--format", "{p}", "--color", "never")
    packages = {(name, version.removeprefix("v")) for name, version, *_ in
                (line.split() for line in text.splitlines() if line.strip())}
    if (not {"vrfkit", "oozextract", "parquet", "flate2", "zstd"} <= {name for name, _ in packages}
            or not packages <= {(name, version) for name, version, _ in locked}):
        raise ValueError("native release graph differs from the root lock")
    # The notices generator owns license selection and target-specific text.
    # Independently require a name and the resolved version on a common line.
    for name, version in packages:
        if name not in _LOCAL and not re.search(
                rf"(?<![\w-]){re.escape(name)}(?![\w-])[^\n]*?(?<![\d.]){re.escape(version)}(?![\w.+-])", notice):
            raise ValueError(f"missing {target} release attribution for {name} {version}")


def audit_licenses(root: os.PathLike[str] | str = ROOT) -> None:
    checkout = Path(root).resolve()
    sources = _tracked(checkout)
    if hashlib.sha256((checkout / "LICENSE").read_bytes()).hexdigest() != APACHE:
        raise ValueError("project license changed")
    for prefix, expected in ANCHORS.items():
        digest = hashlib.sha256()
        for name in sorted(s for s in sources if s.startswith(prefix)):
            digest.update(name.encode() + b"\0" + hashlib.sha256((checkout / name).read_bytes()).digest())
        if digest.hexdigest() != expected:
            raise ValueError("immutable source changed")
    if {p for p in sources if Path(p).name == "Cargo.lock"} != {
        (Path(workspace) / "Cargo.lock").as_posix() for workspace in WORKSPACES
    }:
        raise ValueError("unexpected Cargo lock inventory")
    locked = _check_resolutions(checkout)
    # The native trees below omit SDK-only packages and build dependencies.
    from . import notices

    notices.check(checkout)
    notice = (checkout / "NOTICE.md").read_text(encoding="utf-8")
    vendor = (checkout / "vendor/oozextract/LICENSE").read_text(encoding="utf-8")
    if not all(item in notice for item in (vendor.strip(), "Michel Giehl", "ValorantReplayParser",
                                           "df428f6c", "oozextract", "BakaFT/vrfkit",
                                           "Monesy696/ValorantReplayParser-CN", "PR #29")):
        raise ValueError("missing upstream attribution")
    for target in ("x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu"):
        _check_native_notice(checkout, target, locked, notice)


def check_shims(*, root=None) -> bool:
    """Verify the generated adapters, optionally under a separate root."""
    from ..wire import InputError

    bridge = import_module("vrfkit_tools.cli.bridge")
    options = {} if root is None else {"root": root}
    if not bridge.sync_shims(write=False, **options):
        raise InputError("Bridge adapters are stale. Run audit shims --write")
    return True


def _run_shims(args: argparse.Namespace) -> int:
    from ..wire import InputError

    try:
        if args.write:
            if not import_module("vrfkit_tools.cli.bridge").sync_shims(write=True):
                raise InputError("Package changed during adapter generation.")
        else:
            check_shims()
    except InputError as exc:
        print(f"Shim audit failed. {exc}", file=sys.stderr)
        return 1
    except (ImportError, OSError, ValueError):
        print("Shim audit incomplete. Check the adapter and package directories.", file=sys.stderr)
        return 1
    return 0


def _dispatch(args: argparse.Namespace) -> int:
    try:
        task = args.audit_command
        if task == "graph":
            audit_graph()
        elif task == "licenses":
            audit_licenses()
        else:
            issues = audit_sources(ascii_only=task == "ascii")
            for issue in issues[:50]:
                print(f"Tracked file {issue.index}, line {issue.line}, column {issue.column} "
                      f"failed {issue.rule}", file=sys.stderr)
            if issues:
                print(f"Found {len(issues)} source violations", file=sys.stderr)
                return 1
    except (OSError, ValueError, TypeError, KeyError, AttributeError, ImportError, subprocess.SubprocessError):
        print("Audit incomplete. Check source index, policy, toolchain and generated inputs.", file=sys.stderr)
        return 1
    print(f"Passed {task} audit")
    return 0


def _commands(subparsers: argparse._SubParsersAction) -> argparse._SubParsersAction:
    # The dispatcher can register the bridge before this module. Share its audit
    # parser, including the shims handler, in either registration order.
    parser = subparsers.choices.get("audit") or subparsers.add_parser(
        "audit", help="check source hygiene and delivery contracts"
    )
    commands = next((action for action in parser._actions
                     if isinstance(action, argparse._SubParsersAction)), None)
    if commands is None:
        commands = parser.add_subparsers(dest="audit_command", required=True)
    return commands


def register_shims(subparsers: argparse._SubParsersAction) -> None:
    commands = _commands(subparsers)
    if "shims" in commands.choices:
        return
    shims = commands.add_parser("shims", help="verify or regenerate the 24 bridge adapters")
    shims.set_defaults(audit_command="shims", func=_run_shims)
    mode = shims.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true")
    mode.add_argument("--write", action="store_true")


def register(subparsers: argparse._SubParsersAction) -> None:
    commands = _commands(subparsers)
    for command in ("ascii", "privacy", "graph", "licenses"):
        if command not in commands.choices:
            commands.add_parser(command).set_defaults(audit_command=command, func=_dispatch)
    register_shims(subparsers)
