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
from collections.abc import Iterable, Iterator
from dataclasses import dataclass
from importlib import import_module
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
STANDALONE = ("vrfkit-ffi", "vrfkit-py", "vrfkit-node", "vrf-synth-suite", "vrf-resilience-tests")
WORKSPACES = (".", *("crates/" + name for name in STANDALONE))
FFI = "crates/vrfkit-ffi/src/lib.rs"
HEADERS = ("vrfkit.h", "vrfkit_bytes.h")
SDK_FILES = frozenset({
    "vrfkit/__init__.py", "vrfkit/__init__.pyi", "vrfkit/dataframes.py", "vrfkit/py.typed",
})
SYMBOLS = frozenset("vrfkit_" + name for name in (
    "abi_version", "status_message", "version", "inspect_path", "validate_path",
    "gameplay_path", "vrfview_path", "buffer_free",
    "inspect_bytes", "validate_bytes", "gameplay_bytes", "vrfview_bytes",
))
STATUSES = ("OK", "NULL_POINTER", "INVALID_UTF8", "INVALID_RATE", "IO", "REPLAY", "SERIALIZATION", "INTERNAL_PANIC")
# Only regular, tracked source files enter the audit. Bind the read-only inputs
# to their original path and bytes, including the deliberately dormant table.
ANCHORS = {
    "vendor/oozextract/": "2afe64c140f87f009bd0a3470dfdb6b349a5ca90b91160f5b7a2892daedf2a95",
    "crates/vrf-data/data/": "2901a02c5f93093728223d86061fedb3888f8c62f771187960ea602a0f99f5af",
}
APACHE = "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30"
ARTIFACT = re.compile(
    r"(?i)(?:^|/)(?:\.?cache|__pycache__|\.pytest_cache|\.mypy_cache|\.ruff_cache|\.venv|"
    r"node_modules|target(?:-[^/]*)?|out|dist|tmp|temp|exports?|\.refsrc)(?:/|$)|"
    r"\.(?:vrf|replay|parquet|arrow|feather|jsonl|ndjson|vrfview|wasm|glb|gltf|py[co]|cache|tmp|"
    r"temp|bak|zip|gz|tgz|tar|7z|rar|exe|dll|so|dylib|pdb|bin|dmp|dump|pak|ucas|utoc|uasset|umap|"
    r"uexp|ubulk|db|sqlite3?|log|pem|key|pfx|p12|whl)$|"
    r"(?:^|/)(?:\.env(?:\..*)?|\.DS_Store|Thumbs\.db|id_rsa|manifest\.json)$|~$"
)
_EXAMPLE = re.compile(
    r"(?i)(?:-?[a-z]|file|input|example|sample(?:-[123])?|match|replay|missing|test|other|synthetic)\.vrf"
)
_RULES = {
    "private-path": re.compile(
        r"""(?i)(?:/(?:home|Users)/|[a-z]:[\\/]+Users[\\/]+)[^\s"'<>\x60]+"""
        r"""|(?:^|[\\/])(?:vrf-archive|private[-_]replays)[\\/][^\s"'<>\x60]*"""
    ),
    "baseline": re.compile(
        r"(?i)(?:(?:golden|private|vrfkit[-_]rewrite)[-_]baseline|private[-_]index\.json|"
        r"corpus[-_]baseline[.]sqlite|baseline[-_]report\.md|perf[-_]benchmark[-_]29\.json|"
        r"\bbaselines?[\\/]|(?:\bgolden[ _-])?\bbaselines?(?:[-_][\w.-]+)?\."
        r"(?:jsonl?|ndjson|sqlite3?|csv|tsv|parquet|zip|tar|gz)\b)"
    ),
    "replay": re.compile(r"""(?i)(?<![\w.-])[\w.-]+(?:\.vrf\b|\.replay(?=["'\x60\s]|$))"""),
    "uuid": re.compile(r"(?i)[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}|(?i:(?<![a-f0-9])[a-f0-9]{32}(?![a-f0-9]))"),
    "identity": re.compile(
        r"""(?i)\b(?:puuid|riot_?id|player_?(?:name|subject)|game_?name|tag_?line|account_?id|match_?id)"""
        r"""["']?\s*[:=]\s*(?:["'][^"'\r\n]{2,128}["']|[a-z0-9_-]{16,})"""
        r"""|\bsubject["']?\s*[:=]\s*["'][a-z0-9_-]{20,}["']"""
    ),
    "riot-tag": re.compile(r"(?<![\w./])\w{3,16}#\w{3,5}(?!\w)"),
    "puuid": re.compile(r"(?<![\w-])[a-zA-Z0-9_-]{70,90}(?![\w-])"),
    "email": re.compile(r"[\w.+%-]{1,64}@[\w.-]{1,253}\.[a-zA-Z]{2,63}"),
    "credential": re.compile(
        r"(?i)(?:gh[pousr]_[\w]{20,}|github_pat_[\w]{20,}|(?:AKIA|ASIA)[A-Z0-9]{16}|"
        r"RGAPI-[a-f0-9-]{32,}|sk-[\w-]{20,}|xox[baprs]-[\w-]{12,}|AIza[\w-]{35}|"
        r"-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----|eyJ[\w-]{8,}\.[\w-]{8,}\.[\w-]{8,}|"
        r"bearer\s+[\w./+=-]{12,}|https?://[^/\s:@]+:[^/\s@]+@|"
        r"""\b(?:token|password|passwd|secret|api[_-]?key|access[_-]?key)["']?\s*[:=]\s*"""
        r"""(?:["'][^"'\r\n]{8,}["']|[\w/+=-]{8,}(?![\w.(])))"""
    ),
    "license-header": re.compile(
        r"(?i)SPDX-License-Identifier\x3a(?!\s*Apache-2\.0\s*(?:$|\n|\*/))\s*\S+|"
        r"licensed under (?:the )?(?:MIT|[AL]?GPL|BSD)\b"
    ),
    "binary-dump": re.compile(
        r"(?:0[xX][\da-fA-F]{2},\s*){32,}|(?:\\x[\da-fA-F]{2}){32,}|"
        r"[a-zA-Z0-9+/]{256,}={0,2}|version https://git-lfs\.github\.com/spec/v1"
    ),
}

# Blueprint field names end with a format GUID. Review the entire name, not
# every GUID-shaped value in a catalog, snapshot, or source file.
_PROPERTIES = {
    "03654c88a16391e4d40ef5922e94a6a4fbad38a2495543433e76e7bce9a48cb5",
    "16747c233b5d17fad3db12ed3eb83dfac777e480fb2072e4b662dc4491dee208",
    "6e165df1b9c6e038a528c84723a656bc7ce2db49b41524ba7789a9b8d81fdb16",
    "85582da0b3255213c42729fa28406e642e196553781f0c14dfb4816552c4b308",
    "8c911634fc3636d1bf1a6ab46d776464ea1a778da731c3c861da4340e9723db5",
    "8f83118f8d352cf940e1f45c3c19fb60987507bce27514e13f5b9ae719199fa9",
    "94cf181b601c433e8f35654715ebafdd54b97171e3edb27b1c2132c3541737b5",
    "ab1093453598983a1cdfc80b86394726de6527d2faba783b10ecbb3bf94d0643",
    "b911536b2fd0aef1c67867ac09a2d7d14f134393eee494ed57b3f25d52c57e9a",
    "d2172dd2b75fcf768dd93bdb0a932559c9b651be1dd6e08e6cc906b4bc0c3678",
    "d4733b5de766eeb8bbea66264c465d393c7e8a86b526e22fe4eb74cefc5b5de6",
    "e44a8f0fe6c88523af5434678ccf8b667449402e850a3bebcac2fb80fe7e9e53",
    "e5d88dc06725273288849e987b67509a4f69936ed25062fab602593b7d05aa14",
    "ebfbfc16d9a202384480c53c23a4d95297472a163a543db769706764a76fd351",
    "eeebf6c60810661b9cd714469d66aaaabffd4890a8690f51896fe4c02adb9d47",
    "f7df8a877c2057b16d473755051e3c8a25efcb3a406e2a6df735f761251e7cd1",
}


def _property(text: str, offset: int, value: str) -> bool:
    prefix = re.search(r"\b[A-Za-z][A-Za-z0-9]*_\d{1,4}_$", text[max(0, offset - 64):offset])
    return bool(prefix and hashlib.sha256((prefix[0] + value).encode()).hexdigest() in _PROPERTIES)


@dataclass(frozen=True, slots=True)
class Finding:
    """Index in git ls-files order. Never echo paths, excerpts or matched values."""

    index: int
    rule: str
    line: int = 0
    column: int = 0


def _tracked(root: Path) -> list[str]:
    result = subprocess.run(["git", "ls-files", "--stage", "-z"], cwd=root, capture_output=True,
                            check=True, timeout=60)
    names = []
    for record in result.stdout.split(b"\0"):
        if not record:
            continue
        metadata, raw = record.split(b"\t", 1)
        mode, _, stage = metadata.split()
        name = raw.decode()
        source = root / name
        if (mode not in (b"100644", b"100755") or stage != b"0" or not source.is_file()
                or source.is_symlink() or source.resolve() != source):
            raise ValueError("missing, unmerged or redirected source")
        names.append(name)
    if not names:
        raise ValueError("empty source index")
    return names


def _hits(text: str) -> Iterator[tuple[str, int, str]]:
    for rule, pattern in _RULES.items():
        if (rule == "email" and "@" not in text) or (rule == "riot-tag" and "#" not in text):
            continue
        for match in pattern.finditer(text):
            value = match[0]
            if rule == "replay" and _EXAMPLE.fullmatch(value):
                continue
            if rule == "uuid" and len(value) == 32 and _property(text, match.start(), value):
                continue
            if rule == "puuid" and not all(any(predicate(c) for c in value)
                                           for predicate in (str.isdigit, str.isupper, str.islower)):
                continue
            yield rule, match.start(), value


# The four portable Arrow schemas contain no record batches. Pin the entire
# file, including the final LF, since PUUID-shaped fragments overlap the dump.
_IPC_SCHEMAS = {
    "crates/vrf-export/src/ipc/actors.b64":
        "d1ba5ab9781ea384036e412b183c26d03db53bcfdc1aa3e0837d7e52195a1c9c",
    "crates/vrf-export/src/ipc/checkpoint_actors.b64":
        "8b7bd9b116f49cdff11cb35d628a50402966843ccd688443c4e562a5cc27fe08",
    "crates/vrf-export/src/ipc/checkpoint_fields.b64":
        "5da04e88eb0fdcae6f89fa9cb9942ae3f60bd8d5c1554edad1c067cef7d5fbc3",
    "crates/vrf-export/src/ipc/fields.b64":
        "1a710c8f73856a0368297bf6f94f591d6d4364432928ba5e43a7f32e25a88c1d",
}

# Pin complete source lines, in order, for two synthetic field names, the
# 48 u128 rows of the fixed byte permutations and three rejected output names.
_RUST_LITERALS = {
    "crates/vrf-data/tests/contract/catalog.rs": (
        "uuid", '"Effects_16_', "e2364005bb7c97197f75463afcd713ed04d3f4ea778df384f989d94764f34b72"),
    "crates/vrf-data/tests/contract/declarations.rs": (
        "uuid", 'let field = "Generated_', "e4a84eb0f6f6606d87d9c69f29e2d52c36855f23c5ca1467b19a875f1d8e2210"),
    "crates/vrf-net/src/transform/tables.rs": (
        "uuid", "0x", "68d35f6d27187549ce85f4af90b244ba430e04224b88186a10fff5b86006ee9e"),
    "crates/vrfkit/tests/contract/reports.rs": (
        "replay", "for bad in [", "ec5e1ad40bd86a9427e29fae881e80ace42fa4f930037006bfb843a7c279a417"),
}


def _reviewed_lines(name: str, data: bytes, text: str) -> set[tuple[str, int]]:
    """Bind each exception to its rule and source line, even if a copy occurs earlier."""
    if name in _IPC_SCHEMAS and hashlib.sha256(data).hexdigest() == _IPC_SCHEMAS[name]:
        return {("binary-dump", 1), ("puuid", 1)}
    if name in _RUST_LITERALS:
        rule, prefix, expected = _RUST_LITERALS[name]
        rows = {n: line for n, line in enumerate(text.split("\n"), 1) if line.lstrip().startswith(prefix)}
        if hashlib.sha256("\n".join(rows.values()).encode()).hexdigest() == expected:
            return {(rule, n) for n in rows}
    return set()


def _reviewed(name: str) -> Counter[tuple[str, str]]:
    # A single reviewed occurrence cannot excuse another occurrence, another
    # file, or a modified value. Keep local policy paths out of this source.
    if name == "AGENTS.md":
        return Counter({("private-path", "41a23f767b18d42f0816a2690d4ee3221b4a7161a4d2bbc2b496f968edd1d536"): 1})
    if name == "vendor/oozextract/src/decoder/huffman.rs":
        return Counter({("binary-dump", "1abc5f3b28bb71105bed682f0421d8f677c74576cf7ad2fcb2ac4f4b64253280"): 1})
    if name == "crates/vrf-container/src/error.rs":
        # Static Unreal LocalFileReplay format identifier in the version diagnostic.
        return Counter({("uuid", "8e77e8e6e614c220ed3c9846b97cdbf6975454ccb525c6fca02aa5067fc5905b"): 1})
    if name in (
        "crates/vrf-game/src/abilities/window/declaration.rs",
        "crates/vrf-game/tests/contract/abilities.rs",
    ):
        # Two static UE4 Blueprint reflection property suffixes (Effects_16_* and AffectedTargetsArray_29_*).
        return Counter({
            ("uuid", "449d4d06ac28c260c0c4159884a31d4472a2ed019fd97a78415a13ddf5352490"): 1,
            ("uuid", "a1c116637b061047e0c40b38312fe8665089578912e59c925d575e7f8fb3f91c"): 1,
        })
    if name == "tests/stdlib/test_core.py":
        return Counter(("replay", hashlib.sha256(value.encode()).hexdigest())
                       for value in ("out." + "VRF", "out." + "Replay"))
    if name == "tests/stdlib/test_batch.py":
        # Synthetic input written in the batch suite's temporary directory.
        return Counter({("replay", "8bb8300768df5ec4d674108e7dac351c3ba3c664c47716207a1feeb458a50b63"): 1})
    if name == "vrfkit_tools/ops/smoke.py":
        from .smoke import FIXTURES, PUBLIC_REPLAYS

        manifest = "\n".join([PUBLIC_REPLAYS, *(f"{key}:{item.filename}:{item.sha256}"
                                               for key, item in FIXTURES.items())])
        if hashlib.sha256(manifest.encode()).hexdigest() != (
            "d9b6452e9eb1b4eaf0e8e4c2cedce87c08ab33d5950ce9dffe7d58145eeacdb3"
        ):
            raise ValueError("unreviewed public fixture revision, name or checksum")
        return Counter((rule, hashlib.sha256(value.encode()).hexdigest())
                       for item in FIXTURES.values() for rule, value in (
                           ("replay", item.filename), ("uuid", item.filename.split(".")[0])))
    return Counter()


def scan_file(name: str, data: bytes, *, index: int = 1) -> list[Finding]:
    """Check a tracked filename and its contents without exposing either."""
    issues = []
    if ARTIFACT.search(name):
        issues.append(Finding(index, "artifact"))
    if next(_hits(name), None):
        issues.append(Finding(index, "sensitive-path"))
    if b"\0" in data or data.startswith((b"MZ", b"\x7fELF", b"glTF", b"PK\x03\x04")):
        return issues + [Finding(index, "binary")]
    try:
        text = data.decode("utf-8-sig").replace("\r\n", "\n")
    except UnicodeDecodeError:
        return issues + [Finding(index, "binary")]
    allowed = _reviewed(name)
    reviewed_lines = _reviewed_lines(name, data, text)
    notice = Path(name).name in {"LICENSE", "NOTICE.md"} or name.startswith("dev/licenses/")
    pos, line = 0, 1
    for rule, offset, value in sorted(_hits(text), key=lambda item: item[1]):
        if notice and rule in {"license-header", "email"}:
            continue
        key = (rule, hashlib.sha256(value.encode()).hexdigest())
        if allowed[key]:
            allowed[key] -= 1
            continue
        line += text.count("\n", pos, offset)
        pos = offset
        if (rule, line) not in reviewed_lines:
            issues.append(Finding(index, rule, line))
    return issues


def ascii_violations(data: bytes, *, index: int = 1) -> list[Finding]:
    return [Finding(index, "non-ascii", line, col)
            for line, raw in enumerate(data.split(b"\n"), 1) if not raw.isascii()
            for col, byte in enumerate(raw, 1) if byte > 127]


def audit_sources(root: os.PathLike[str] | str = ROOT, *, ascii_only: bool = False) -> list[Finding]:
    checkout = Path(root).resolve()
    files = _tracked(checkout)
    issues: list[Finding] = []
    rust = 0
    for index, name in enumerate(files, 1):
        if ascii_only:
            if name.endswith(".rs"):
                rust += 1
                issues.extend(ascii_violations((checkout / name).read_bytes(), index=index))
        else:
            issues.extend(scan_file(name, (checkout / name).read_bytes(), index=index))
    if ascii_only and rust == 0:
        raise ValueError("no Rust sources in the index")
    return issues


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


# Remove comments, ordinary and raw strings before recognizing actual Rust
# attributes. Preserve the ABI string as a token, never a comment's contents.
_TOKEN = re.compile(
    r'//[^\n]*|/\*|\*/|(?:b|c)?r(?P<hash>#{0,255})".*?"(?P=hash)|'
    r"""(?:b|c)?"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])'""", re.DOTALL
)


def _code(text: str) -> str:
    pieces = []
    pos = 0
    while match := _TOKEN.search(text, pos):
        pieces.append(text[pos:match.start()])
        pos = match.end()
        if match[0] == "/*":
            depth = 1
            while depth:
                token = re.search(r"/\*|\*/", text[pos:])
                if token is None:
                    raise ValueError("unterminated Rust comment")
                depth += 1 if token[0] == "/*" else -1
                pos += token.end()
        pieces.append('"C"' if match[0] == '"C"' else " ")
    pieces.append(text[pos:])
    return "".join(pieces)


def check_rust_source(name: str, text: str, *, target: bool = True) -> None:
    code = _code(text)
    initial = re.match(r"(?:\s*#\s*!\s*\[[^\]]*\])*", code)
    attributes = re.sub(r"\s+", "", initial[0] if initial else "")
    if name == FFI:
        for lint in ("unsafe_op_in_unsafe_fn", "clippy::undocumented_unsafe_blocks"):
            if f"#![deny({lint})]" not in attributes:
                raise ValueError("missing FFI deny lint")
        export = r'pub\s+(?:unsafe\s+)?extern\s+"C"\s+fn\s+(\w+)'
        attribute = r"#\s*\[\s*unsafe\s*\(\s*no_mangle\s*\)\s*\]\s*(?:#\s*\[[^\]]*\]\s*)*"
        if (Counter(re.findall(export, code)) != Counter(SYMBOLS)
                or Counter(re.findall(attribute + export, code)) != Counter(SYMBOLS)
                or len(re.findall(r"\bno_mangle\b", code)) != len(SYMBOLS)
                or re.search(r"\b(?:export_name|link_section)\b", code)):
            raise ValueError("invalid FFI export boundary")
        return
    if (target or name.startswith("crates/vrfkit-ffi/src/")) and "#![forbid(unsafe_code)]" not in attributes:
        raise ValueError("missing crate-level unsafe prohibition")
    if re.search(r"\bunsafe\b|#\s*!?\s*\[\s*(?:allow|expect)\s*\([^)]*\bunsafe_code\b", code):
        raise ValueError("unsafe code outside the FFI boundary")


def check_headers(directory: Path) -> None:
    check_header(*((directory / name).read_text(encoding="ascii") for name in HEADERS))


def check_header(text: str, extension: str) -> None:
    header, buffers = (re.sub(r"/\*.*?\*/|//[^\n]*", " ", source, flags=re.DOTALL)
                       for source in (text, extension))
    for source, include, is_bytes in ((header, "vrfkit_bytes.h", False), (buffers, "vrfkit.h", True)):
        declared = re.findall(r"\b(vrfkit_\w+)\s*\(", source)
        expected = [name for name in SYMBOLS if name.endswith("_bytes") == is_bytes]
        if (Counter(declared) != Counter(expected) or 'extern "C"' not in source
                or not re.search(rf'(?m)^\s*#include\s+"{re.escape(include)}"\s*$', source)):
            raise ValueError("unexpected ABI header inventory")
    status_codes = re.findall(r"(?m)^[ \t]*#define\s+VRFKIT_STATUS_(\w+)\s+(\d+)[uU]?\s*$", header)
    if (sorted(status_codes) != sorted((status, str(i)) for i, status in enumerate(STATUSES))
            or not re.search(r"\btypedef\s+uint32_t\s+VrfkitStatus\s*;", header)
            or not re.search(r"(?m)^\s*#define\s+VRFKIT_ABI_VERSION\s+1[uU]?\s*$", header)
            or not re.search(r"(?m)^\s*#define\s+VRFKIT_MAX_INPUT_BYTES\s+"
                             r"\(256u\s*\*\s*1024u\s*\*\s*1024u\)\s*$", buffers)
            or not re.search(r"uint8_t\s*\*\s*ptr\s*;\s*size_t\s+len\s*;", header)):
        raise ValueError("unexpected ABI header")
    # Parameter names are local to the C client. Pin the argument types, their
    # order and the by-value buffer transfer independently of the export table.
    output, path = r"VrfkitBuffer\s*\*", r"const\s+char\s*\*"
    data = r"const\s+uint8_t\s*\*"
    status = "VrfkitStatus"
    signatures = {
        "abi_version": ("uint32_t", ["void"]),
        "status_message": (path, [status]),
        "version": (status, [output]),
        "inspect_path": (status, [path, "bool", output]),
        "validate_path": (status, [path, output]),
        "gameplay_path": (status, [path, output]),
        "vrfview_path": (status, [path, "uint16_t", "bool", output]),
        "inspect_bytes": (status, [data, "size_t", "bool", output]),
        "validate_bytes": (status, [data, "size_t", output]),
        "gameplay_bytes": (status, [data, "size_t", output]),
        "vrfview_bytes": (status, [data, "size_t", "uint16_t", "bool", output]),
        "buffer_free": ("void", ["VrfkitBuffer"]),
    }
    for name, (result, params) in signatures.items():
        args = r"\s*,\s*".join(t + r"(?:\s*\b[A-Za-z_]\w*)?" for t in params)
        source = buffers if name.endswith("_bytes") else header
        if not re.search(rf"\b{result}\s*\bvrfkit_{name}\s*\(\s*{args}\s*\)\s*;", source):
            raise ValueError("unexpected C prototype")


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
