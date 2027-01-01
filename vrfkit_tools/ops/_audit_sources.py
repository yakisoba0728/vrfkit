"""Check tracked sources for artifacts, private data and non-ASCII Rust text."""

from __future__ import annotations

import hashlib
import os
import re
import subprocess
from collections import Counter
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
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
    if name == "vendor/oozextract/src/decoder/huffman.rs":
        return Counter({("binary-dump", "1abc5f3b28bb71105bed682f0421d8f677c74576cf7ad2fcb2ac4f4b64253280"): 1})
    if name == "crates/vrf-container/src/error.rs":
        # Static Unreal LocalFileReplay format identifier in the version diagnostic.
        return Counter({("uuid", "8e77e8e6e614c220ed3c9846b97cdbf6975454ccb525c6fca02aa5067fc5905b"): 1})
    if name in (
        "crates/vrf-game/src/abilities/window/declaration.rs",
        "crates/vrf-game/src/utility/abilities/window/declaration.rs",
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
