"""Build a common, self-contained notice from reviewed license and Cargo inputs."""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
import tarfile
import tomllib
import zipfile
from dataclasses import dataclass
from pathlib import Path, PurePosixPath

from ..core import atomic_io
from .audit import SDK_FILES, STANDALONE

ROOT = Path(__file__).resolve().parents[2]
LEDGER = Path("dev/licenses")
TARGETS = LEDGER / "targets.tsv"
REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
WINDOWS = "x86_64-pc-windows-msvc"
LINUX = "x86_64-unknown-linux-gnu"
WASM = "wasm32-unknown-unknown"
_MEMBERS = frozenset(
    "vrf-base vrf-data vrf-container vrf-records vrf-net vrf-decode vrf-engine "
    "vrf-game vrf-view vrf-export vrfkit vrfkit-wasm vrf-testkit extract-component-classes".split()
)
_MAX_SOURCE = 4 << 20
Package = tuple[str, str]


class NoticeError(ValueError):
    """Only fixed, public diagnostics cross the CLI boundary."""


def _require(ok: object, reason: str) -> None:
    if not ok:
        raise NoticeError(reason)


def _sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _read(path: Path, expected: str | None = None) -> bytes:
    _require(path.is_file() and path.resolve() == path, "missing or redirected source")
    with path.open("rb") as stream:
        data = stream.read(_MAX_SOURCE + 1)
    _require(0 < len(data) <= _MAX_SOURCE and b"\0" not in data and b"\r" not in data,
             "invalid text input")
    _require(expected is None or _sha(data) == expected, "changed attribution input needs review")
    return data


@dataclass(frozen=True)
class Review:
    sources: str
    vendor: str
    texts: dict[str, tuple[str, str]]
    packages: dict[Package, tuple[str, str, str, tuple[str, ...]]]


def _review(root: Path) -> Review:
    base = root / LEDGER
    pins = tomllib.loads(_read(base / "review.toml").decode())
    _require(pins["version"] == 1, "unknown review format")
    _read(root / "LICENSE", pins["project"])
    _read(root / "vendor/oozextract/README.md", pins["vendor_readme"])
    vendor = _read(root / "vendor/oozextract/LICENSE", pins["vendor"]).decode()
    sources = _read(base / "sources.md", pins["sources"]).decode()
    _require(all(label in sources for label in (
        "Michel Giehl", "michel-giehl/ValorantReplayParser", "PR #27", "PR #28", "PR #29", "b51d6742",
        "BakaFT/vrfkit", "Monesy696/ValorantReplayParser-CN", "China 13.10",
        "df428f6ca4ce050589f77ff0cbb545787440f341", pins["origins"]["oozextract_0_5_4"],
    )), "incomplete source attribution")

    titles, *rows = _read(base / "texts.tsv", pins["texts"]).decode().splitlines()
    _require(titles == "text\tsha256\tsource", "invalid text ledger")
    texts = {}
    for row in rows:
        key, digest, origin = row.split("\t")
        _require(re.fullmatch(r"[a-z0-9][a-z0-9.-]+", key) and key not in texts and origin,
                 "duplicate or invalid attribution")
        text = _read(base / "texts" / (key + ".txt"), digest).decode()
        _require(text.strip() and "```" not in text, "invalid license text")
        texts[key] = origin, text
    _require({p.name for p in (base / "texts").iterdir()} == {k + ".txt" for k in texts},
             "unreviewed license text")
    _require({"vrfkit-mit", "valorant-replay-parser", "valorant-replay-parser-cn",
              "bindgen-glue", "rust-compiler-builtins",
              "rust-unicode"} <= texts.keys(), "missing required source text")

    titles, *rows = _read(base / "registry.tsv", pins["registry"]).decode().splitlines()
    _require(titles == "package\tversion\tsha256\tdeclared\tselected\ttexts", "invalid registry ledger")
    packages = {}
    for row in rows:
        name, version, digest, declared, selected, refs = row.split("\t")
        ids = () if refs == "-" else tuple(refs.split(","))
        _require((name, version) not in packages and re.fullmatch("[a-f0-9]{64}", digest)
                 and name and version and declared and selected and set(ids) <= texts.keys()
                 and (ids or selected == "Apache-2.0"), "invalid or incomplete package review")
        packages[name, version] = digest, declared, selected, ids
    return Review(sources, vendor, texts, packages)


@dataclass(frozen=True)
class Graph:
    workspace: str
    package: str
    target: str
    features: str = "default"

    def flags(self) -> list[str]:
        if self.features == "default":
            return []
        if self.features == "core":
            return ["--no-default-features"]
        return ["--no-default-features", "--features", self.features]


@dataclass(frozen=True)
class Resolution:
    inputs: str
    locked: dict[str, set[Package]]
    graphs: dict[str, Graph]


def _resolution(root: Path, review: Review) -> Resolution:
    """Bind offline results to manifests as well as lock bytes. Never relax a pin."""
    fingerprint = hashlib.sha256()

    def load(relative: str) -> dict:
        raw = _read(root / relative)
        fingerprint.update(relative.encode() + b"\0" + hashlib.sha256(raw).digest())
        return tomllib.loads(raw.decode())

    load("dev/licenses/review.toml")
    workspace = load("Cargo.toml")["workspace"]
    versions = {}
    for directory in workspace["members"]:
        _require(re.fullmatch(r"(crates|dev)/[a-z0-9_-]+", directory), "unrecognized member path")
        pkg = load(directory + "/Cargo.toml")["package"]
        version = pkg["version"]
        if version == {"workspace": True}:
            version = workspace["package"]["version"]
        versions[pkg["name"]] = version
    _require(versions.keys() == _MEMBERS and len(workspace["members"]) == len(versions),
             "unreviewed workspace package")
    vendor = load("vendor/oozextract/Cargo.toml")["package"]
    _require((vendor["name"], vendor["version"], vendor["license"]) == ("oozextract", "0.5.4", "MIT"),
             "unexpected vendor package")
    versions["oozextract"] = vendor["version"]
    paths = {"root": "Cargo.lock", "vendor-test": "dev/ci/oozextract.lock"}
    for name in STANDALONE:
        pkg = load(f"crates/{name}/Cargo.toml")["package"]
        _require(pkg["name"] == name, "mismatched standalone manifest")
        versions[name] = pkg["version"]
        paths[name] = f"crates/{name}/Cargo.lock"
    _require(all(p.relative_to(root).as_posix() in paths.values()
                 for p in (root / "crates").glob("*/Cargo.lock")), "unexpected crate lock")

    locked = {}
    used = set()
    for key, relative in paths.items():
        packages = set()
        lock = load(relative)
        _require(lock["version"] == 4, "unsupported Cargo lock format")
        for item in lock["package"]:
            pair = name, version = item["name"], item["version"]
            _require(pair not in packages, "duplicate package in lock")
            if "source" in item:
                _require(item["source"] == REGISTRY and pair in review.packages
                         and item["checksum"] == review.packages[pair][0],
                         "unreviewed registry package, version, source or checksum")
                used.add(pair)
            else:
                _require(versions.get(name) == version and "checksum" not in item
                         and (name not in STANDALONE or name == key), "unreviewed local package")
            packages.add(pair)
        expected = _MEMBERS | {"oozextract"} if key == "root" else {
            "oozextract" if key == "vendor-test" else key
        }
        _require(expected <= {n for n, _ in packages}, "incomplete lock")
        locked[key] = packages
    _require(locked["vendor-test"] <= locked["root"], "vendor test lock diverged")
    _require(used == review.packages.keys(), "stale reviewed package")
    graphs = {
        "win": Graph("root", "vrfkit", WINDOWS),
        "linux": Graph("root", "vrfkit", LINUX),
        "core": Graph("root", "vrfkit", LINUX, "core"),
        "view": Graph("root", "vrfkit", LINUX, "vrfview"),
        "gzip": Graph("root", "vrfkit", LINUX, "vrfview-gzip"),
        "portable": Graph("root", "vrfkit", WASM, "core"),
        "browser": Graph("root", "vrfkit-wasm", WASM),
    }
    for name, short in (("vrfkit-ffi", "ffi"), ("vrfkit-py", "py"), ("vrfkit-node", "node")):
        for tag, target in (("win", WINDOWS), ("linux", LINUX)):
            graphs[f"{short}-{tag}"] = Graph(name, name, target)
    return Resolution(fingerprint.hexdigest(), locked, graphs)


def _build_inputs(directory: Path, graph: Graph, active: set[Package], host: str) -> set[Package]:
    """Follow the non-dev dependencies of build tools present in the selected tree."""
    command = ["cargo", "+1.86.0", "metadata", "--locked", "--format-version", "1",
               "--filter-platform", host, *graph.flags()]
    data = json.loads(subprocess.run(command, cwd=directory, capture_output=True, check=True, timeout=180).stdout)
    packages = {p["id"]: (p["name"], p["version"]) for p in data["packages"]}
    edges = {node["id"]: node["deps"] for node in data["resolve"]["nodes"]}
    # Metadata covers the whole workspace. Seed only active build edges.
    pending = [dep["pkg"] for owner, deps in edges.items() if packages[owner] in active
               for dep in deps if packages[dep["pkg"]] in active
               and any(k["kind"] == "build" for k in dep["dep_kinds"])]
    seen = set()
    while pending:
        package = pending.pop()
        if package in seen:
            continue
        seen.add(package)
        pending.extend(dep["pkg"] for dep in edges[package]
                       if any(k["kind"] in (None, "build") for k in dep["dep_kinds"]))
    return {packages[p] for p in seen}


def _cargo_tree(root: Path, graph: Graph) -> set[Package]:
    directory = root if graph.workspace == "root" else root / "crates" / graph.workspace
    command = [
        "cargo", "+1.86.0", "tree", "--locked", "-p", graph.package, "--target", graph.target,
        "--edges", "normal,build", "--prefix", "none", "--format", "{p}", "--color", "never",
        *graph.flags(),
    ]
    data = subprocess.run(command, cwd=directory, capture_output=True, check=True, timeout=180)
    packages = set()
    for line in data.stdout.decode().splitlines():
        match = re.match(r"^([\w-]+) v([\w.+-]+)(?: |$)", line)
        _require(match, "unknown Cargo tree output")
        packages.add((match[1], match[2]))
    if sys.platform == "win32" and graph.target == WINDOWS:
        # Cargo evaluates build tools for the host even with --target. The
        # reviewed Windows inventory also covers the Linux CI host. Retain
        # the entire live tree and supplement only the host-specific delta.
        packages |= (_build_inputs(directory, graph, packages, LINUX)
                     - _build_inputs(directory, graph, packages, WINDOWS))
    return packages


def _targets(root: Path, resolution: Resolution, *, live: bool) -> tuple[str, dict[str, set[Package]]]:
    rows = ["inputs-sha256\t" + resolution.inputs, "target\tpackage\tversion"]
    if live:
        graphs = {tag: _cargo_tree(root, graph) for tag, graph in resolution.graphs.items()}
    else:
        recorded = _read(root / TARGETS).decode()
        graphs = {tag: set() for tag in resolution.graphs}
        for line in recorded.splitlines()[2:]:
            tag, name, version = line.split("\t")
            _require(tag in graphs, "unknown or obsolete target")
            graphs[tag].add((name, version))

    for tag, graph in resolution.graphs.items():
        packages = graphs[tag]
        names = {n for n, _ in packages}
        _require(packages <= resolution.locked[graph.workspace]
                 and {graph.package, "vrfkit", "oozextract"} <= names,
                 "target missing or outside its lock")
        if tag in ("win", "linux"):
            _require({"parquet", "zstd", "zstd-sys", "arrow-array", "flate2"} <= names,
                     "incomplete native graph")
        else:
            _require(not names.intersection({"parquet", "zstd", "arrow-array"}),
                     "export dependencies in a portable graph")
            gzip = tag == "gzip" or graph.package in {"vrfkit-ffi", "vrfkit-py", "vrfkit-node"}
            _require(("flate2" in names) == gzip, "incorrect gzip feature graph")
        if tag == "browser":
            _require({"js-sys", "wasm-bindgen"} <= names, "incorrect browser graph")
        if tag.startswith("py-"):
            _require("pyo3" in names, "incomplete SDK graph")
        if tag.startswith("node-"):
            _require({"napi", "napi-derive", "napi-build"} <= names, "incomplete Node graph")
        rows.extend(f"{tag}\t{name}\t{version}" for name, version in sorted(packages))
    snapshot = "\n".join(rows) + "\n"
    if not live:
        _require(snapshot == recorded, "stale target graph, regenerate after reviewing the change")
    return snapshot, graphs


def _render(review: Review, resolution: Resolution, graphs: dict[str, set[Package]]) -> str:
    chunks = [review.sources.rstrip("\n")]

    def include(title: str, data: str) -> None:
        end = "" if data.endswith("\n") else "\n"
        chunks.append(f"### {title}\n\n```text\n{data}{end}```")

    for key in ("vrfkit-mit", "valorant-replay-parser", "valorant-replay-parser-cn"):
        include(*review.texts[key])
    include("oozextract 0.5.4 / vendor/oozextract/LICENSE", review.vendor)
    chunks.append("## Locked dependency inventory")
    chunks.append(
        "Each row gives the crates.io package and exact version, its declared license, "
        "the terms selected here, lock coverage and target membership. Apache-2.0 "
        "is supplied in `LICENSE`. Text references identify the additional notices "
        "below. A dash in the target column denotes a lock-only entry. "
        "These are normal and build dependency trees, including procedural macros. "
        "Tree membership alone cannot identify which objects survived linking."
    )
    chunks.append(
        "The root tree includes the Wasm member. The vendor-test lock is for "
        "the isolated portable codec tests. Standalone lock labels use package names. "
        "The Windows ZIP uses the `win` graph."
    )
    specs = ["| Target | Root package | Triple | Facade features |", "| --- | --- | --- | --- |"]
    for tag, graph in resolution.graphs.items():
        feature = {"vrfkit-wasm": "vrfview-browser", "vrfkit-ffi": "vrfview-gzip",
                   "vrfkit-py": "vrfview-gzip", "vrfkit-node": "vrfview-gzip"}.get(graph.package, graph.features)
        specs.append(f"| {tag} | {graph.package} | {graph.target} | {feature} |")
    chunks.append("\n".join(specs))
    packages = set().union(*resolution.locked.values()) & review.packages.keys()
    lines = [
        "| Package | Version | Declared | Selected | Locks | Targets | Texts |",
        "| --- | --- | --- | --- | --- | --- | --- |",
    ]
    extras = {k for k in review.texts if k.startswith("rust-")} | {"bindgen-glue"}
    for pair in sorted(packages):
        _, declared, selected, ids = review.packages[pair]
        extras.update(ids)
        locks = ", ".join(key for key, lock in resolution.locked.items() if pair in lock)
        tags = ", ".join(key for key, graph in graphs.items() if pair in graph)
        cells = (*pair, declared, selected, locks, tags or "-", ", ".join(ids) or "-")
        lines.append("| " + " | ".join(cells) + " |")
    chunks.append("\n".join(lines))
    chunks.append("## Additional license texts and acknowledgments")
    for key in sorted(extras):
        title, data = review.texts[key]
        include(f"{key} / {title}", data)
    return "\n\n".join(chunks) + "\n"


def _outputs(root: Path, *, live: bool) -> tuple[str, str]:
    review = _review(root)
    resolution = _resolution(root, review)
    snapshot, graphs = _targets(root, resolution, live=live)
    return snapshot, _render(review, resolution, graphs)


def check(root: Path = ROOT, *, trees: bool = False) -> None:
    """Verify offline, optionally re-resolving every locked target without compiling."""
    root = root.resolve()
    snapshot, notice = _outputs(root, live=trees)
    _require(_read(root / TARGETS) == snapshot.encode(), "stale Cargo target inventory")
    _require(_read(root / "NOTICE.md") == notice.encode(), "NOTICE.md differs from the reviewed inputs")


def generate(root: Path = ROOT) -> None:
    """Publish both outputs together. Review decisions are never inferred from metadata."""
    root = root.resolve()
    snapshot, notice = _outputs(root, live=True)
    atomic_io.write_pair(root / TARGETS, root / "NOTICE.md", text=snapshot, other_text=notice)


def _artifact_files(path: Path, root: Path) -> dict[str, bytes]:
    """Read only small license documents. Never extract an archive."""
    documents = {}
    seen = set()

    def record(name, size, read, *, browser=False):
        key = PurePosixPath(name)
        _require(not key.is_absolute() and ".." not in key.parts and "\\" not in name
                 and key.as_posix() == name and name not in seen and len(seen) < 1024,
                 "duplicate or invalid package entry")
        seen.add(name)
        if browser and name == "package/vendor/oozextract/LICENSE":
            _require(0 < size <= _MAX_SOURCE and read() == _read(root / "vendor/oozextract/LICENSE"),
                     "stale browser vendor license")
        elif browser and name == "package/THIRD-PARTY-NOTICES.md":
            _require(0 < size <= _MAX_SOURCE, "invalid browser dependency notices")
        elif key.name in ("LICENSE", "NOTICE.md"):
            _require(key.name not in documents and 0 < size <= _MAX_SOURCE, "invalid package notices")
            documents[key.name] = read()

    _require(not path.is_symlink(), "linked package input")
    if path.is_dir():
        for name in ("LICENSE", "NOTICE.md"):
            documents[name] = _read(path.resolve() / name)
        return documents
    _require(path.is_file() and path.stat().st_size <= 256 << 20,
             "invalid package input")
    if zipfile.is_zipfile(path):
        with zipfile.ZipFile(path) as bundle:
            for item in bundle.infolist():
                _require((item.external_attr >> 16) & 0o170000 != 0o120000, "linked package entry")
                if not item.is_dir():
                    record(item.filename, item.file_size, lambda: bundle.read(item))
        if path.suffix == ".whl":
            names = [n for n in seen if n.endswith(".dist-info/licenses/LICENSE")]
            _require(len(names) == 1 and names[0].removesuffix("LICENSE") + "NOTICE.md" in seen
                     and SDK_FILES <= seen
                     and sum(n.startswith("vrfkit/_native.") and n.endswith((".so", ".pyd"))
                             for n in seen) == 1, "incomplete Python wheel")
        else:
            _require(seen == {"vrfkit.exe", "build-info.json", "LICENSE", "NOTICE.md"},
                     "unexpected Windows package layout")
    else:
        with tarfile.open(path, "r|gz") as archive:
            total = 0
            for entry in archive:
                total += entry.size
                _require(total <= 256 << 20 and (entry.isfile() or entry.isdir()),
                         "invalid browser package")
                if entry.isfile():
                    record(entry.name, entry.size, lambda: archive.extractfile(entry).read(), browser=True)
        _require({"package/LICENSE", "package/NOTICE.md", "package/package.json",
                  "package/vendor/oozextract/LICENSE", "package/THIRD-PARTY-NOTICES.md",
                  "package/vrfkit_wasm.js", "package/vrfkit_wasm_bg.wasm"} <= seen,
                 "incomplete browser package")
    return documents


def verify_artifact(path: Path, root: Path = ROOT) -> None:
    """Compare an unpacked pair, Windows ZIP, SDK wheel or browser tarball."""
    root = root.resolve()
    expected = {name: _read(root / name) for name in ("LICENSE", "NOTICE.md")}
    _require(_artifact_files(path, root) == expected, "missing or stale artifact notices")


def _dispatch(args: argparse.Namespace) -> int:
    try:
        if args.notices_command == "generate":
            if args.bundle is None:
                generate(ROOT)
            else:
                check(ROOT)
                with atomic_io.staged_directory(args.bundle) as stage:
                    for name in ("LICENSE", "NOTICE.md"):
                        (stage / name).write_bytes(_read(ROOT / name))
        else:
            check(ROOT, trees=args.trees)
            if args.artifact is not None:
                verify_artifact(args.artifact, ROOT)
    except NoticeError as error:
        print(f"Notice check failed. {error}.", file=sys.stderr)
        return 1
    except (OSError, ValueError, TypeError, LookupError, EOFError, AttributeError, RuntimeError,
            subprocess.SubprocessError, tarfile.TarError, zipfile.BadZipFile):
        print("Notice check failed. Verify the reviewed ledger, locks, Cargo and package inputs.",
              file=sys.stderr)
        return 1
    print("Verified vrfkit notices." if args.notices_command == "check" else "Generated vrfkit notices.")
    return 0


def register(subparsers: argparse._SubParsersAction) -> None:
    parent = subparsers.add_parser("notices", help="verify and assemble reviewed license notices")
    commands = parent.add_subparsers(dest="notices_command", required=True)
    parent.set_defaults(func=_dispatch)
    verify = commands.add_parser("check", help="compare the ledger, locks and notice")
    verify.add_argument("--trees", action="store_true", help="recheck target graphs with locked Cargo")
    verify.add_argument("--artifact", type=Path, help="also verify a package or directory")
    create = commands.add_parser("generate", help="refresh Cargo trees and NOTICE.md")
    create.add_argument("--bundle", type=Path, metavar="DIR",
                        help="copy the verified pair to a new directory without regenerating")


if __name__ == "__main__":
    # The CI docs job also checks the resolved Cargo trees independently.
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true", required=True)
    parser.parse_args()
    raise SystemExit(_dispatch(argparse.Namespace(notices_command="check", trees=True, artifact=None)))
