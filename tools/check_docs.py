"""Assert that the prose docs still describe THIS repo.

A number measured once gets quoted forever, and a stale sentence compiles and
passes every test. So this reads the repo and the docs and compares:

  1. every tools/*.py script is mentioned in USAGE, and every one it names exists
  2. every crate has a row in USAGE's layer table
  3. README and USAGE quote the live overlay table sizes, and no quoted size
     in `ALL_DOCS` is stale
  4. README and USAGE quote the live test counts, and no stale count sits
     beside a live one; `--fast` keeps only `contradicting_test_counts`
  5. no `MEASURED_RE` count in `ALL_DOCS` is stale, and a count that could not
     be measured is reported rather than skipped
  6. every relative link in `ALL_DOCS`, docs/*.md, CHANGELOG.md and the PR
     template resolves; a link inside a fenced code block is sample text
  7. CONTRIBUTING and the PR template name every generated target
  8. USAGE's export rows/bytes match the committed baseline JSON, whose five
     overlay buckets still partition `overlay_rows_offered`; no quoted overlay
     counter or `Typed` ratio is stale, and README still carries the block
  9. README's build table covers exactly the registered payload transforms,
     with the audit's clean/checked counts and one verification method; and
     BUILD_VERIFICATION.md's arithmetic-evidence paragraph counts the
     registered builds, each vector group's builds and its cases per build as
     crates/vrf-transform/tests/data holds them
 10. every `#anchor` a doc links, and every `docs/<name>.md[#<anchor>]` a
     tracked .rs, .py or .json file names, exists by GitHub's slug rules;
     Setext headings are not read, so a link to one is reported
 11. README, docs/ADOPTION.md and docs/USAGE.md quote the Cargo workspace
     version wherever they name the current release

A number is guarded when something in the repo can be *run* to produce it;
DATA.md's measurements come from analysis runs, so they are not. (8) reads
committed JSON, so no `.vrf` is needed. (4) runs `cargo test` and the tools
suite; CI runs the full guard in the Windows MSRV job and `--fast` on the
Python matrix.

Usage:
    python tools/check_docs.py
    python tools/check_docs.py --fast     # skip (4)'s suite runs

Every run also refuses Hangul and U+FFFD in a checked doc (a mis-decoded
byte); `--check-mojibake` is accepted and does nothing extra.

VRFKIT_CARGO_TOOLCHAIN overrides the `+1.86.0` toolchain (4) runs cargo with;
set it empty for the default toolchain.
"""
from __future__ import annotations

import argparse
import functools
import io
import os
import re
import subprocess
import sys
import tempfile
import threading
import unicodedata
from concurrent.futures import CancelledError, ThreadPoolExecutor
from contextlib import ExitStack, contextmanager
from pathlib import Path, PureWindowsPath
from urllib.parse import unquote

from atomic_io import console, path_exists, strict_json_loads, walk_directories
from package_release import workspace_version
import summary_counters
from summary_counters import is_u64_count, kill_tree, managed_process, termination_signals

REPO = Path(__file__).resolve().parent.parent
README = REPO / "README.md"
USAGE = REPO / "docs" / "USAGE.md"
EXPORT_BASELINE = REPO / "tools" / "baselines" / "export_02d4d478.json"

GENERATED_INVENTORY = {
    "crates/vrf-decode/src/checksum_table.rs": "tools/extract_checksum_types.py",
    "crates/vrf-decode/src/scoped_types.rs": "tools/generate_scoped_types.py",
    "crates/vrf-transform/tests/data/native_vectors.rs": "tools/capture_native_transforms.py",
}
GENERATED_INVENTORY_DOCS = (
    "CONTRIBUTING.md",
    ".github/PULL_REQUEST_TEMPLATE.md",
)

#: Named in the docs but not shipped here.
EXTERNAL_SCRIPTS = {"compute_metrics.py", "python_interop.py"}

BUILD_AUDIT = REPO / "tools/fixtures/build_verification.json"
BUILD_METHOD = "Validation + checkpoints + typed/raw"
TRANSFORM_VECTORS = REPO / "crates/vrf-transform/tests/data"

LINK_RE = re.compile(
    r"!?\[([^\]]*)\]\(\s*(?:<([^>\n]*)>|((?:[^\s()]|\([^\s()]*\))+))"
    r"(?:\s+(?:\"[^\"]*\"|'[^']*'|\([^)]*\)))?\s*\)"
)
SCRIPT_RE = re.compile(r"`?([a-z_][a-z0-9_]*\.py)`?")


def read(path: Path) -> str:
    # The mojibake check reports the affected Markdown line for each replacement.
    errors = "replace" if path.suffix.lower() == ".md" else "strict"
    return path.read_text(encoding="utf-8-sig", errors=errors)


def read_object(path: Path) -> dict:
    try:
        value = strict_json_loads(read(path))
    except ValueError as error:
        raise ValueError(f"{path.name}: {error}") from error
    if not isinstance(value, dict):
        raise ValueError(f"{path.name}: expected a JSON object")
    return value


def registry_versions(registry: str) -> list[str]:
    """Require exactly one registry, with both version identifiers agreeing with each label."""
    blocks = re.findall(r"^transforms! \{$(.*?)^\}$", registry, re.S | re.M)
    if len(blocks) != 1:
        return []
    versions = []
    *entries, tail = re.sub(r"//[^\n]*", "", blocks[0]).split(";")
    if tail.strip():
        return []
    for entry in entries:
        match = re.match(r'\s*(\w+)\s+(\w+)\s+"((?:china-)?[0-9]{2}\.[0-9]{2})"\s+', entry)
        if not match:
            return []
        variant, module, version = match.groups()
        tag = "V" + version.replace("china-", "China")
        if variant != tag.replace(".", "") or module != tag.replace(".", "_"):
            return []
        versions.append(version)
    return versions


def check_build_verification(readme: str, usage: str, registry: str, report: dict) -> list[str]:
    """README's build table must cover exactly the registered transforms with the
    audit's clean/checked counts and one acceptance rule; USAGE's layer table
    must count the same builds."""
    problems = []
    names = registry_versions(registry)
    if not names:
        return ["cannot read supported transform registry"]
    versions = set(names)
    if len(versions) != len(names):
        problems.append("supported transform registry repeats a build")
    if not isinstance(report, dict):
        return ["build audit report is malformed"]
    builds = report.get("builds", {})
    if not isinstance(builds, dict):
        problems.append("build audit expected an object for builds")
        builds = {}
    prefix = "++Ares-Core+release-"
    measured = {branch[len(prefix):]: row for branch, row in builds.items()
                if isinstance(branch, str) and branch.startswith(prefix)}
    if len(measured) != len(builds) or set(measured) != versions:
        problems.append("build audit does not cover exactly the supported registry")
    problems.extend(_audit_problems(report, measured))
    layers = re.findall(r"Payload transform \((\d+) builds\)", readme + usage)
    if not layers:
        problems.append("transform layer: no `Payload transform (N builds)` count to check")
    for quoted in layers:
        if measured_digits(quoted) != str(len(versions)):
            problems.append(f"transform layer lists {quoted} builds, registry has {len(versions)}")
    rows = {}
    for line in readme.splitlines():
        cells = [cell.strip().replace("**", "") for cell in line.strip().strip("|").split("|")]
        if not cells or not re.fullmatch(r"(?:china-)?\d{2}\.\d{2}", cells[0]):
            continue
        version = cells[0]
        if version in rows:
            problems.append(f"README: duplicate build row {version}")
        rows[version] = cells
    if set(rows) != versions:
        problems.append("README: support table differs from supported registry")
    for version in sorted(versions & set(rows) & set(measured)):
        cells, actual = rows[version], measured[version]
        if not isinstance(actual, dict) or any(
                type(actual.get(key)) is not int for key in ("passed", "replays")):
            continue
        expected = f"{actual['passed']}/{actual['replays']}"
        if len(cells) != 4 or cells[2] != expected:
            problems.append(f"README: {version} clean/checked must be {expected}")
        if cells[-1] != BUILD_METHOD:
            problems.append(f"README: {version} uses a different verification method")
        if len(cells) < 2 or cells[1] != f"`release-{version}`":
            problems.append(f"README: {version} branch label differs")
    return problems


def _audit_problems(report, measured):
    """Check the primary audit only. Each replay belongs to exactly one build."""
    problems = []
    if report.get("executable_changed") is not False:
        problems.append("build audit executable changed or its integrity result is absent")
    for key, reason in (("build_errors", "build-level errors"), ("failures", "replay failures")):
        failures = report.get(key)
        if not isinstance(failures, list):
            problems.append(f"build audit {key} must be a list")
        elif failures:
            problems.append(f"build audit has unresolved {reason}")
    inputs = set()
    for version, row in measured.items():
        if not isinstance(row, dict):
            problems.append(f"build audit {version}: malformed build row")
            continue
        counts = [row.get(key) for key in ("replays", "passed", "failed")]
        if not all(map(is_u64_count, counts)) or not counts[0] or sum(counts[1:]) != counts[0]:
            problems.append(f"build audit {version}: invalid replay accounting")
            continue
        hashes = row.get("input_sha256", [])
        if (not isinstance(hashes, list) or len(hashes) != counts[0]
                or not all(isinstance(h, str) and re.fullmatch("[0-9a-f]{64}", h) for h in hashes)
                or len(set(hashes)) != len(hashes) or not inputs.isdisjoint(hashes)):
            problems.append(f"build audit {version}: input hashes do not match replay count")
        else:
            inputs.update(hashes)
        work = row.get("counts", {})
        checkpoint_counts = [
            work.get(key) if isinstance(work, dict) else None
            for key in ("checkpoint_content_blocks", "checkpoint_overlay_decoded_ok")]
        if (row.get("checkpoint_evidence") != "observed"
                or any(not is_u64_count(value) or not value for value in checkpoint_counts)):
            problems.append(f"build audit {version}: no positive checkpoint decoding evidence")
    return problems


NUMBER_WORDS = {word: i for i, word in enumerate(
    "zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen "
    "fifteen sixteen seventeen eighteen nineteen".split())}
NUMBER_WORDS.update({word: 10 * i for i, word in enumerate(
    "twenty thirty forty fifty sixty seventy eighty ninety".split(), 2)})
#: One vector tuple per line, `("++Ares-Core+release-11.06", ...` or `(287, "...`.
BRANCH_TUPLE_RE = re.compile(r'^\s*\("\+\+Ares-Core\+release-(\d\d\.\d\d)",', re.M)
BIT_TUPLE_RE = re.compile(r'^\s*\(\d+,\s*"', re.M)
RECOVERED_RE = re.compile(r"recovered_(?:(china)_)?(\d\d)(\d\d)_vectors\.rs")


def number(text: str) -> int | None:
    """`79`, `eleven` or `twenty-seven` as an int; None for anything else."""
    text = text.lower()
    if re.fullmatch("[0-9]{1,20}", text):
        return int(text)
    tens, _, unit = text.partition("-")
    if unit:
        return (NUMBER_WORDS[tens] + NUMBER_WORDS[unit]
                if NUMBER_WORDS.get(tens, 0) >= 20 and 0 < NUMBER_WORDS.get(unit, 0) < 10 else None)
    return NUMBER_WORDS.get(text)


def vector_cases(vectors: dict[str, str]) -> dict[str, dict[str, int]]:
    """`{source: {build: cases}}` read off the transform test data files:
    `native` and `golden` by branch, `recovered` by file name."""
    out = {"native": {}, "golden": {}, "recovered": {}}
    for name, text in vectors.items():
        if name in ("native_vectors.rs", "golden_vectors.rs"):
            source = out[name.removesuffix("_vectors.rs")]
            for version in BRANCH_TUPLE_RE.findall(text):
                source[version] = source.get(version, 0) + 1
        elif match := RECOVERED_RE.fullmatch(name):
            prefix = f"{match[1]}-" if match[1] else ""
            out["recovered"][f"{prefix}{match[2]}.{match[3]}"] = len(BIT_TUPLE_RE.findall(text))
    return out


def check_transform_evidence(build_doc: str, registry: str,
                             vectors: dict[str, str]) -> list[str]:
    """BUILD_VERIFICATION.md's arithmetic-evidence paragraph against the
    registry and the vector files: the total, each group's build count and
    range, and its per-build case count. Every claim must parse; a group
    nobody claims, or a build no group covers, fails."""
    order = sorted(set(registry_versions(registry)))
    if not order:
        return ["BUILD_VERIFICATION.md: cannot read the transform registry"]
    section = re.search(r"^## Arithmetic evidence$(.*?)(?=^## |\Z)", build_doc, re.S | re.M)
    if not section:
        return ["BUILD_VERIFICATION.md: no '## Arithmetic evidence' section"]
    text = " ".join(section[1].split())
    problems = []

    total = re.findall(r"cover all (\S+) registered builds", text)
    if len(total) != 1 or number(total[0]) != len(order):
        problems.append(f"BUILD_VERIFICATION.md: transform tests must claim all "
                        f"{len(order)} registered builds, found {total}")

    def expand(listed: str) -> list[str]:
        builds = []
        for first, last in re.findall(
            r"((?:china-)?\d\d\.\d\d)(?:--((?:china-)?\d\d\.\d\d))?", listed
        ):
            last = last or first
            if first not in order or last not in order:
                problems.append(f"BUILD_VERIFICATION.md: {first}--{last} is not registered")
                continue
            if order.index(first) > order.index(last):
                problems.append(f"BUILD_VERIFICATION.md: {first}--{last} is reversed")
            builds += order[order.index(first):order.index(last) + 1]
        return builds

    claims = [("native" if "native" in kind else "golden", count, listed, cases)
              for count, listed, cases, kind in re.findall(
                  r"[Tt]he (\S+) builds ((?:\d\d\.\d\d|--|, | and )+?) have (\S+) "
                  r"([\w -]*?) cases each", text)]
    claims += [("recovered", "one", version, cases) for version, cases in re.findall(
        r"((?:china-)?\d\d\.\d\d) has (\S+) fixed boundary vectors", text)]
    data = vector_cases(vectors)
    covered: list[str] = []
    for source, count, listed, cases in claims:
        builds = expand(listed)
        covered += builds
        where = f"BUILD_VERIFICATION.md: {source} group {listed}"
        if not builds or number(count) != len(builds):
            problems.append(f"{where} says {count} builds, lists {len(builds)}")
        # A listed build its source lacks has no count, so it fails here; with
        # every registered build listed exactly once, no vector goes unclaimed.
        expected = number(cases)
        wrong = sorted(b for b in builds if not expected or data[source].get(b) != expected)
        if wrong:
            problems.append(f"{where} says {cases} cases each; {wrong} have "
                            f"{[data[source].get(b) for b in wrong]}")
    if sorted(covered) != order:
        problems.append(f"BUILD_VERIFICATION.md: no group lists "
                        f"{sorted(set(order) - set(covered))}; listed twice: "
                        f"{sorted({b for b in covered if covered.count(b) > 1})}")
    return problems


def _tools() -> set[str]:
    return {p.name for p in (REPO / "tools").iterdir() if p.match("*.py")}


def _crates() -> set[str]:
    return {p.name for p in (REPO / "crates").iterdir() if path_exists(p / "Cargo.toml")}


def check_tools(usage: str, shipped=None) -> list[str]:
    """Every shipped tool is documented, and every documented tool ships."""
    problems = []
    if shipped is None:
        shipped = _tools()
    named = {n for n in SCRIPT_RE.findall(usage) if not n.startswith("test_")}

    for name in sorted(shipped - named):
        problems.append(f"tools/{name} exists but docs/USAGE.md never mentions it")
    for name in sorted(named - shipped - EXTERNAL_SCRIPTS):
        problems.append(f"docs/USAGE.md names tools/{name}, which does not exist")
    return problems


def check_crates(usage: str, crates=None) -> list[str]:
    if crates is None:
        crates = _crates()
    rows = "\n".join(line for line in usage.splitlines() if line.lstrip().startswith("|"))
    return [f"crate {c} has no row in the docs/USAGE.md layer table"
            for c in sorted(crates) if f"`{c}`" not in rows]


ROUTE_COUNT_RE = re.compile(r"\b(\d+)\s+measured\s+routes\b")


def check_route_count(docs: dict[str, str]) -> list[str]:
    """Each doc states the measured array route count summary_counters prints."""
    live = len(summary_counters.ROUTES)
    problems = []
    for name, text in docs.items():
        quoted = ROUTE_COUNT_RE.findall(text)
        if not quoted:
            problems.append(f"{name}: states no measured route count (\"{live} measured routes\")")
        problems += [f"{name}: says {n} measured routes; there are {live}"
                     for n in quoted if measured_digits(n) != str(live)]
    return problems


def local_links(text: str) -> list[tuple[int, str]]:
    """Local destinations and line numbers, outside fenced blocks and inline code."""
    if "](" not in text:
        return []
    links = []

    def scan(first: int, block: list[str]) -> None:
        joined = "\n".join(block)
        for match in LINK_RE.finditer(joined):
            target = match[2] or match[3]
            if target and not target.startswith(("http://", "https://", "mailto:")):
                links.append((first + joined.count("\n", 0, match.start()), target))

    block: list[str] = []
    start = 0
    for number, line in unfenced_lines(text):
        line = CODE_SPAN_RE.sub(" ", line)
        if block and (not line.strip() or number != start + len(block)):
            scan(start, block)
            block = []
        if not block:
            start = number
        block.append(line)
        # Link text may wrap: keep collecting while a "[" is still open.
        if sum(part.count("[") - part.count("]") for part in block) <= 0:
            scan(start, block)
            block = []
    if block:
        scan(start, block)
    return links


def local_target(path: Path, target: str) -> Path:
    """Resolve local names relative to their doc on every host."""
    target = unquote(target)
    if PureWindowsPath(target).anchor or "\0" in target:
        raise ValueError("expected a relative link")
    return path.parent / target


def check_links(path: Path, text: str) -> list[str]:
    """Relative links of one doc that do not resolve. Fenced code blocks and
    inline code spans are blanked first (as `broken_markdown_anchors` skips
    them): a `[x](y)` in a sample is not a link. Titles and angle brackets are
    stripped and percent-escapes decoded before checking the file."""
    return unresolved_links(path, local_links(text))


def unresolved_links(path: Path, links: list[tuple[int, str]]) -> list[str]:
    problems = []
    for _, target in links:
        if target.startswith("#"):
            continue
        target = target.split("#", 1)[0]
        try:
            dest = local_target(path, target)
            found = dest.is_file() if dest.suffix.lower() == ".md" else dest.exists()
        except (OSError, ValueError):
            found = False
        if not found:
            problems.append(f"{path.name}: link -> {target} does not resolve")
    return problems


def table_lengths() -> tuple[str, str] | None:
    table = read(REPO / "crates" / "vrf-decode" / "src" / "table.rs")
    entries = re.search(r"OVERLAY_TABLE: \[OverlayEntry; (\d+)\]", table)
    handles = re.search(r"OVERLAY_HANDLE_TABLE: \[OverlayHandleEntry; (\d+)\]", table)
    return (entries.group(1), handles.group(1)) if entries and handles else None


def check_table_sizes(docs: dict[str, str]) -> list[str]:
    """The overlay table's declared lengths, as quoted in prose."""
    lengths = table_lengths()
    if lengths is None:
        return ["table.rs: could not read the declared slice lengths"]

    problems = []
    for n, what, where in ((lengths[0], "overlay table", ("README.md", "USAGE.md")),
                           (lengths[1], "handle table", ("USAGE.md",))):
        pretty = f"{int(n):,}"
        for name in where:
            if not quotes_number(docs[name], n) and not quotes_number(docs[name], pretty):
                problems.append(f"{name}: {what} is {pretty}, not quoted")
    return problems


def quotes_number(text: str, number: str) -> bool:
    """Whether `number` appears as a whole number: `1133` is not in `11330`,
    `21133` or `1,1330`, and `1,133` is not in `11,133` or `1,133,000`."""
    return re.search(rf"(?<!\d)(?<!\d,){re.escape(number)}(?!\d)(?!,\d)", text) is not None


# Match the whole candidate before checking comma placement. A build range
# such as "12.01--12.05 handles ..." makes no claim about a table size.
# Allow Markdown emphasis around the claim while excluding identifier suffixes.
INTEGER_CLAIM = r"(?<![\w.,/+-])_*([+-]?\d[\d,]*)"
MEASURED_CLAIM = r"(?<![\w.,+-])_*([+-]?\d(?:[\d,.]*\d)?)"


def count_digits(raw: str) -> str | None:
    """Compare as strings so even a very long malformed claim can be reported."""
    if re.fullmatch(r"[0-9]+|[0-9]{1,3}(?:,[0-9]{3})+", raw):
        return raw.replace(",", "")
    return None


def measured_digits(raw: str) -> str | None:
    """Measured figures compare numerically, including zero-padded counters."""
    digits = count_digits(raw)
    return None if digits is None else digits.lstrip("0") or "0"


#: How prose states the two table sizes, narrow enough that a match is always
#: that claim; every match must be live, so a stale figure cannot hide beside a
#: correct one.
TABLE_CLAIM_RE = (
    ("overlay table", 0, "entries", re.compile(INTEGER_CLAIM + r"\s+entries_*\b")),
    ("overlay table", 0, "handles", re.compile(INTEGER_CLAIM + r"\s+\+\s+[\d,]+\s+handles_*\b")),
    ("handle table", 1, "handles", re.compile(INTEGER_CLAIM + r"\s+handles_*\b")),
)


def stale_table_size_claims(docs: dict[str, str], lengths) -> list[str]:
    """Every quoted table size, in any doc, that is not the live one."""
    if lengths is None:
        return ["table.rs: could not read the declared slice lengths"]
    return [
        f"{name}:{i}: says {quoted} {what.split()[0]} entries/handles, but the "
        f"{what} holds {int(lengths[index]):,}"
        for name, text in docs.items()
        for i, line in enumerate(text.splitlines(), 1)
        for what, index, literal, pattern in TABLE_CLAIM_RE if literal in line
        for quoted in pattern.findall(line)
        if count_digits(quoted) != lengths[index]
    ]


#: How the docs state a suite size, narrow enough that a match is always a
#: claim about one of the two suites; the suite may sit between the number and
#: the noun ("807 Rust tests").
TEST_COUNT_RE = re.compile(INTEGER_CLAIM + r"\s+(?:(Rust|Python)\s+)?(?:tests|passing)_*\b")


def suite_platform(name: str) -> str:
    """Two CLI tests use Linux's /dev/full in addition to the Unix tests."""
    if name == "win32":
        return "Windows"
    return "Linux" if name.startswith("linux") else "other Unix"


def test_count_claims(text: str, platform: str | None = None) -> list[tuple[int, str, str]]:
    """Suite counts, optionally scoped by a following platform qualifier.
    Unqualified claims apply on every platform."""
    claims = []
    for i, line in enumerate(text.splitlines(), 1):
        if "tests" not in line and "passing" not in line:
            continue
        for match in TEST_COUNT_RE.finditer(line):
            scope = re.match(r"\s+\((Windows|Linux|other Unix|non-Windows)\)", line[match.end():])
            if (platform is None or scope is None or scope.group(1) == platform
                    or scope.group(1) == "non-Windows" and platform != "Windows"):
                claims.append((i, match.group(1), match.group(2) or ""))
    return claims


def stale_test_counts(text: str, live: set[str],
                      by_suite: dict[str, set[str]] | None = None, *,
                      platform: str | None = None) -> list[tuple[int, str]]:
    """`(line number, quoted count)` for every suite-size claim not in `live`
    (both suites' counts in both spellings): presence is not agreement. A claim
    that names its suite must be that suite's, when `by_suite` gives it."""
    return [(i, quoted)
            for i, quoted, suite in test_count_claims(text, platform)
            if quoted not in ((by_suite or {}).get(suite) or live)]


def unquoted_test_counts(docs: dict[str, str], counts: dict[str, int], *,
                         platform: str | None = None) -> list[str]:
    """Each doc must quote each live suite size in a `TEST_COUNT_RE` claim, in
    either spelling; a longer number that contains it quotes nothing."""
    suites = {"rust": "Rust", "tools": "Python"}
    return [f"{name}: {label} test count is {count}, not quoted"
            for label, count in counts.items()
            for name, text in docs.items()
            if not any(count_digits(q) == str(count) and (not suite or suite == suites.get(label))
                       for _i, q, suite in test_count_claims(text, platform))]


def contradicting_test_counts(docs: dict[str, str]) -> list[str]:
    """Suite-size claims that cannot all be true at once.

    `stale_test_counts` needs the real numbers, so it runs only in full mode;
    this survives `--fast`. It cannot know which number is right and need not:
    there are exactly two suites, so a third distinct value is a
    contradiction. Blind to a count wrong the same way everywhere.
    """
    for platform in ("Windows", "Linux", "other Unix"):
        seen = [(name, i, quoted, suite) for name, text in docs.items()
                for i, quoted, suite in test_count_claims(text, platform)]
        distinct = {count_digits(q) for _, _, q, _ in seen}
        if None in distinct:
            return [f"{name}:{i}: malformed test count {q}"
                    for name, i, q, _ in seen if count_digits(q) is None]
        conflicting = any(len({count_digits(q) for _, _, q, kind in seen if kind == suite}) > 1
                          for suite in ("Rust", "Python"))
        if len(distinct) > 2 or conflicting:
            sites = ", ".join(f"{name}:{i} says {q}" for name, i, q, _ in seen)
            return [f"conflicting test counts for {platform} -- {sites}"]
    return []


#: Every doc this guard reads. README and USAGE must *quote* the live numbers;
#: the rest only must not contradict them (CLAUDE.md quotes no counts by
#: design, so this tier adds no obligation there).
ALL_DOCS = ("README.md", "docs/USAGE.md", "docs/DATA.md", "CONTRIBUTING.md",
            "CLAUDE.md")

#: Docs whose relative links are checked beyond `ALL_DOCS` and docs/*.md. They
#: carry links only: no count obligation, so they are not in `ALL_DOCS`.
LINK_ONLY_DOCS = ("CHANGELOG.md", ".github/PULL_REQUEST_TEMPLATE.md")

#: Where a doc states the release it describes. Each pattern captures the
#: version it quotes; every capture must equal the Cargo workspace version, and
#: a doc with none is reported, so the check cannot pass by finding nothing.
RELEASE_VERSION = r"[0-9]+\.[0-9]+\.[0-9]+(?:[\w.+-]*[\w+-])?"
RELEASE_CLAIM_RES = (
    re.compile(rf"(?:These examples target|The current release is) \[?\*\*({RELEASE_VERSION})\*\*"),
    re.compile(rf"(?:releases/tag/|--branch |Select the `|\(tag `)v({RELEASE_VERSION})"),
    re.compile(rf"(?:describes release|target release) ({RELEASE_VERSION})"),
)
RELEASE_DOCS = ("README.md", "docs/ADOPTION.md", "docs/USAGE.md")

#: Numbers quoted in prose *and* produced by something runnable, as `(required
#: literal, count pattern, context, window)`, narrow enough that a match is always
#: that claim. With a context, the count counts only when the context sits on
#: its line or within `window` lines above (prose wraps: "`ADDITIONS` ..." then
#: "currently 142 of them").
MEASURED_RE = {
    "corrections": ("corrections", re.compile(MEASURED_CLAIM + r" corrections"), None, 0),
    "additions": ("currently", re.compile(rf"currently {MEASURED_CLAIM} of them"),
                  re.compile(r"ADDITIONS"), 2),
    "golden": ("golden vectors", re.compile(MEASURED_CLAIM + r" mechanically extracted golden vectors"), None, 0),
    # "N builds" is generic, so only on a line naming the semantic guard.
    "metrics_builds": ("builds", re.compile(MEASURED_CLAIM + r" builds_*\b"),
                       re.compile(r"check_metrics_baseline"), 0),
}

GOLDEN_LEN_RE = re.compile(r"pub const VECTORS: \[\(&str, usize, &str\); (\d+)\]")


def link_checked_docs() -> list[Path]:
    """Every doc whose relative links are checked: `ALL_DOCS`, docs/*.md and
    `LINK_ONLY_DOCS`."""
    paths = {REPO / name for name in (*ALL_DOCS, *LINK_ONLY_DOCS)}
    for _, entries, _ in walk_directories(REPO / "docs"):
        paths.update(path for path in entries if path.match("*.md"))
    return sorted(paths)


#: Hangul (jamo, compatibility jamo, syllables) and U+FFFD: what a CP949 or
#: otherwise mis-decoded Korean byte leaves in a document written in English.
MOJIBAKE_RE = re.compile("[\u1100-\u11ff\u3130-\u318f\uac00-\ud7a3\ufffd]")


def mojibake_lines(text: str) -> list[tuple[int, str]]:
    """`(line number, the offending characters)` for each line of an English
    doc holding Hangul or the replacement character. Fenced code is not exempt:
    nothing in this repo's docs quotes Korean."""
    if not MOJIBAKE_RE.search(text):
        return []
    return [(i, "".join(MOJIBAKE_RE.findall(line)))
            for i, line in enumerate(text.splitlines(), 1) if MOJIBAKE_RE.search(line)]


def check_mojibake(docs: dict[str, str]) -> list[str]:
    """One problem per doc line a mis-decoded byte reached."""
    return [f"{name}:{i}: contains {chars!r}, likely a mis-decoded byte"
            for name, text in sorted(docs.items()) for i, chars in mojibake_lines(text)]


def cargo_toolchain() -> list[str]:
    """`cargo`'s toolchain selector: `+1.86.0`, CI's, unless VRFKIT_CARGO_TOOLCHAIN
    names another (`+stable`) or is set empty to use the default toolchain."""
    chosen = os.environ.get("VRFKIT_CARGO_TOOLCHAIN", "+1.86.0")
    return [chosen] if chosen else []


def check_release_version(docs: dict[str, str], version: str) -> list[str]:
    """Every release version a doc quotes as the current one is `version`, the
    Cargo workspace version, and each doc quotes at least one."""
    # As in package_release, tags can omit or vary SemVer build metadata.
    expected = re.compile(re.escape(version.partition("+")[0])
                          + r"(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?")
    problems = []
    for name, text in docs.items():
        quoted = [(i, found) for i, line in enumerate(text.splitlines(), 1)
                  for pattern in RELEASE_CLAIM_RES for found in pattern.findall(line)]
        if not quoted:
            problems.append(f"{name}: names no release version; expected {version}")
        problems += [f"{name}:{i}: says release {found}, but the workspace version is {version}"
                     for i, found in quoted if not expected.fullmatch(found)]
    return problems


FENCE_OPEN_RE = re.compile(r"^ {0,3}(`{3,}|~{3,})")
FENCE_CLOSE_RE = re.compile(r"^ {0,3}(`{3,}|~{3,})[ \t]*$")
ATX_HEADING_RE = re.compile(r"^ {0,3}#{1,6}(?:[ \t]+(.*?))?(?:[ \t]+#+)?[ \t]*$")
CODE_SPAN_RE = re.compile(r"(?<!`)(`+)(?!`)(.+?)(?<!`)\1(?!`)")
INLINE_LINK_RE = re.compile(r"!?\[([^\]]*)\]\([^)]*\)")
#: A source or fixture naming a doc, with or without a heading. A slug never
#: holds a dot, so a sentence-ending `.` is not read as part of it.
CODE_ANCHOR_RE = re.compile(r"\b(docs/(?:[\w.-]+/)*[\w.-]+\.md)(?:#([\w-]+))?")


def blank_fenced_lines(text: str) -> str:
    """`text` with every line of a fenced code block emptied, so line numbers
    and the text around the block are unchanged."""
    lines = text.splitlines()
    keep = {i for i, _ in unfenced_lines(text)}
    return "\n".join(line if i in keep else "" for i, line in enumerate(lines, 1))


def unfenced_lines(text: str):
    """`(line number, line)` for every line outside a fenced code block, where
    a `#` line is a comment and a `[x](y)` is sample text, not a link."""
    fence = None
    for i, line in enumerate(text.splitlines(), 1):
        if fence:
            close = FENCE_CLOSE_RE.match(line)
            if close and close.group(1)[0] == fence[0] and len(close.group(1)) >= len(fence):
                fence = None
            continue
        opened = FENCE_OPEN_RE.match(line)
        if opened:
            fence = opened.group(1)
            continue
        yield i, line


def github_slug(heading: str) -> str:
    """The anchor GitHub renders for a heading: the rendered text (code spans
    keep their content, links their text, images drop out) lowercased, every
    character that is not a letter, mark, digit, `_`, `-` or space removed,
    and each space turned into `-`. Underscore emphasis is not rendered."""
    def outside_code(segment: str) -> str:
        return INLINE_LINK_RE.sub(
            lambda m: "" if m.group(0).startswith("!") else m.group(1), segment)

    parts, pos = [], 0
    for span in CODE_SPAN_RE.finditer(heading):
        parts.append(outside_code(heading[pos:span.start()]))
        code = span.group(2)
        if code.startswith(" ") and code.endswith(" ") and code.strip():
            code = code[1:-1]
        parts.append(code)
        pos = span.end()
    parts.append(outside_code(heading[pos:]))
    return "".join(
        ch for ch in "".join(parts).lower()
        if ch in " -" or unicodedata.category(ch) in ("Nd", "Pc")
        or unicodedata.category(ch)[0] in "LM").replace(" ", "-")


def heading_anchors(text: str) -> set[str]:
    """Every anchor a document's ATX headings give, with GitHub's `-1`, `-2`
    suffixes on repeats."""
    seen: dict[str, int] = {}
    anchors = set()
    for _, line in unfenced_lines(text):
        if "#" not in line:
            continue
        heading = ATX_HEADING_RE.match(line)
        if not heading:
            continue
        slug = github_slug((heading.group(1) or "").strip())
        count = seen.get(slug, 0)
        anchor = slug
        while anchor in anchors:
            count += 1
            anchor = f"{slug}-{count}"
        anchors.add(anchor)
        seen[slug] = count
    return anchors


def anchors_of(path: Path) -> frozenset[str] | None:
    """The anchors of a markdown file on disk; `None` when it does not exist."""
    return frozenset(heading_anchors(read(path))) if path.is_file() else None


def broken_markdown_anchors(path: Path, text: str, lookup=anchors_of,
                            checked: list | None = None) -> list[str]:
    """Links in one doc whose `#anchor` names no heading of their target;
    each link checked is appended to `checked`. A missing target file is
    `check_links`'s report, and an anchor on a non-markdown target (a `#L10`
    line link) is GitHub's, not a heading."""
    return unresolved_anchors(path, local_links(text), lookup, checked)


def unresolved_anchors(path: Path, links: list[tuple[int, str]], lookup, checked) -> list[str]:
    problems = []
    for i, target in links:
        if "#" not in target:
            continue
        file_part, fragment = target.split("#", 1)
        try:
            dest = local_target(path, file_part).resolve() if file_part else path
            if not fragment or dest.suffix.lower() != ".md":
                continue
            anchors = lookup(dest)
        except (OSError, ValueError, RuntimeError):
            problems.append(f"{path.name}:{i}: cannot read link target {file_part}")
            continue
        if anchors is None:
            continue
        if checked is not None:
            checked.append(target)
        if unquote(fragment) not in anchors:
            problems.append(f"{path.name}:{i}: link -> {target}: "
                            f"{dest.name} has no heading #{unquote(fragment)}")
    return problems


def broken_code_anchors(name: str, text: str, lookup=anchors_of,
                        checked: list | None = None) -> list[str]:
    """`docs/<name>.md[#<anchor>]` references in one file that name a doc or
    a heading that does not exist; each one is appended to `checked`. Paths
    are repository-relative."""
    if "docs/" not in text:
        return []
    problems = []
    for i, line in enumerate(text.splitlines(), 1):
        if "docs/" not in line:
            continue
        for doc, fragment in CODE_ANCHOR_RE.findall(line):
            cite = f"{doc}#{fragment}" if fragment else doc
            if checked is not None:
                checked.append(cite)
            anchors = lookup((REPO / doc).resolve())
            if anchors is None:
                problems.append(f"{name}:{i}: cites {cite}, but {doc} does not exist")
            elif fragment and fragment not in anchors:
                problems.append(f"{name}:{i}: cites {cite}, but {doc} has no such heading")
    return problems


def anchor_problems(checked: dict[str, list] | None = None, *, links=None) -> list[str]:
    """Every broken anchor in the link-checked docs, and every missing doc or
    heading the tracked Rust, Python and JSON files cite. `checked["docs"]`
    and `checked["code"]` receive every reference read, so a run that read
    none can say so. A source list that cannot be read, a listed file that
    cannot be read or decoded, or a failed listing command is reported, not
    treated as an empty one."""
    checked = {} if checked is None else checked
    docs, code = checked.setdefault("docs", []), checked.setdefault("code", [])
    lookup = functools.cache(anchors_of)
    if links is None:
        links = {path: local_links(read(path)) for path in link_checked_docs()}
    problems = [p for path, targets in links.items()
                for p in unresolved_anchors(path, targets, lookup, docs)]
    try:
        code_rc, output = _run(
            ["git", "-C", str(REPO), "ls-files", "-z",
             "--", "*.rs", "*.py", "*.json"],
            120, stdout_only=True)
    except subprocess.SubprocessError as exc:
        code_rc, output = 127, f"could not run git ls-files: {exc}"
    if code_rc != 0:
        return problems + [
            f"could not list the sources: git ls-files exited "
            f"{code_rc} ({output.strip()[:120]}); every code reference went unchecked"]
    # -z preserves spaces, newlines and non-ASCII names without Git quoting.
    for name in output.split("\0"):
        if not name:
            continue
        try:
            text = read(REPO / name)
        except (OSError, UnicodeDecodeError) as exc:
            problems.append(f"{name}: could not read tracked source ({exc}); "
                            f"its references to docs went unchecked")
            continue
        problems += broken_code_anchors(name, text, lookup, checked=code)
    # A scan that read nothing would otherwise pass.
    problems += [f"anchor check read no {what}" for what, found in
                 (("doc links", docs), ("code references to docs", code)) if not found]
    return problems


def check_generated_inventory(docs: dict[str, str]) -> list[str]:
    """Every live generated target is named wherever contributors check it."""
    problems = []
    for name, text in docs.items():
        for target, generator in GENERATED_INVENTORY.items():
            target_claim = Path(target).name if name.endswith("PULL_REQUEST_TEMPLATE.md") else target
            if f"`{target_claim}`" not in text:
                problems.append(f"{name}: generated inventory is missing `{target_claim}`")
            if (
                not name.endswith("PULL_REQUEST_TEMPLATE.md")
                and f"`{generator}`" not in text
            ):
                problems.append(f"{name}: generated inventory is missing `{generator}`")
    return problems


def baseline_table_figures(export: dict | None = None) -> dict[str, tuple[int, int]]:
    """Rows and bytes promised by the committed reference export baselines:
    the main tables from the export baseline (the docs quote the default
    main-only run), every `checkpoint_*` table from the checkpoint baseline."""
    checkpoint = EXPORT_BASELINE.with_name("checkpoint_02d4d478.json")
    figures = {}
    for path, prefix in ((EXPORT_BASELINE, ""), (checkpoint, "checkpoint_")):
        document = export if export is not None and not prefix else read_object(path)
        tables = document.get("parquet")
        if not isinstance(tables, dict) or not any(name.startswith(prefix) for name in tables):
            raise ValueError(f"{path.name}: missing Parquet figures")
        for name, values in tables.items():
            if not name.startswith(prefix):
                continue
            if not isinstance(values, dict) or not all(is_u64_count(values.get(k)) for k in ("rows", "bytes")):
                raise ValueError(f"{path.name}: invalid row or byte count for {name}")
            figures[f"{name}.parquet"] = values["rows"], values["bytes"]
    return figures


def check_baseline_figures(
    docs: dict[str, str], figures: dict[str, tuple[int, int]]
) -> list[str]:
    """Every measured export row in active docs must match the live baseline."""
    problems = []
    for doc_name, text in docs.items():
        for table_name, expected in figures.items():
            pattern = re.compile(
                rf"^\|\s*`?{re.escape(table_name)}`?\s*\|"
                r"\s*([+-]?[\d,.]+)\s*\|\s*([+-]?[\d,.]+)\s*\|",
                re.MULTILINE,
            )
            matches = list(pattern.finditer(text))
            if not matches:
                problems.append(
                    f"{doc_name}: measured export table is missing {table_name}"
                )
                continue
            for match in matches:
                if tuple(map(measured_digits, match.groups())) != tuple(map(str, expected)):
                    line = text.count("\n", 0, match.start()) + 1
                    problems.append(
                        f"{doc_name}:{line}: {table_name} says {match[1]} rows / "
                        f"{match[2]} bytes, baseline says {expected[0]:,} / "
                        f"{expected[1]:,}"
                    )
    return problems


#: The overlay summary block README reprints, keyed by the label as printed and
#: mapped to the baseline counter it quotes (no `.vrf` needed). `Decode errors`
#: is absent on purpose: "Decode errors: 0" names a failure mode in CLAUDE.md,
#: DATA and USAGE, not this replay's value.
OVERLAY_COUNTER_KEYS = {
    "Decoded OK": "overlay_decoded_ok",
    "Raw/Skip": "overlay_raw_skip",
    "Not in table": "overlay_not_in_table",
    "No field name": "overlay_no_field_name",
    "Effect blobs": "effect_blobs_decoded",
}

#: The five buckets `print_overlay` (crates/vrfkit/src/driver/summary.rs) sums
#: to print `Rows offered`. Their sum is `overlay_rows_offered` exactly, so a
#: break means a bucket was added or one stopped counting.
#: `overlay_decode_errors` belongs here although `OVERLAY_COUNTER_KEYS` excludes
#: it: that exclusion is about doc prose, not arithmetic, and without it the
#: check would pass only while the pinned decode-error count is 0.
OVERLAY_PARTITION = ("overlay_decoded_ok", "overlay_decode_errors",
                     "overlay_raw_skip", "overlay_not_in_table",
                     "overlay_no_field_name")

#: `Typed` is not stored: it is `Decoded OK / Rows offered` as a percentage,
#: derived rather than pinned so it cannot drift from the two counters.
TYPED_RE = re.compile(r"Typed:\s*([+-]?[\d,.]+)%")


def overlay_partition_problems(counters: dict[str, int]) -> list[str]:
    """The buckets must still add up, and the keys must still be there: a
    missing key would leave every line quoting it unchecked while
    `stale_overlay_counters` skipped it and this printed OK."""
    problems = []
    needed = set(OVERLAY_PARTITION) | {"overlay_rows_offered"} | set(
        OVERLAY_COUNTER_KEYS.values())
    for key in sorted(needed - counters.keys()):
        problems.append(
            f"export_02d4d478.json: counters.{key} is missing, so every doc "
            f"line quoting it went unchecked")
    if needed - counters.keys():
        return problems

    total = sum(counters[k] for k in OVERLAY_PARTITION)
    offered = counters["overlay_rows_offered"]
    if not offered:
        problems.append("export_02d4d478.json: cannot check Typed with zero rows offered")
    if total != offered:
        problems.append(
            f"export_02d4d478.json: the five overlay buckets sum to {total:,} "
            f"but counters.overlay_rows_offered is {offered:,}; they are "
            f"documented as a partition of every row offered "
            f"({' + '.join(k.removeprefix('overlay_') for k in OVERLAY_PARTITION)})")
    return problems


def stale_overlay_counters(docs: dict[str, str],
                           counters: dict[str, int]) -> list[str]:
    """Every quoted overlay counter, in any doc, that is not the live one.

    Scoped to the printed `Label: N` form, so prose that merely names a bucket
    (README's "most of `Not in table` is RPC parameters") is not a quote.
    """
    problems = []
    label_patterns = [
        (label, key, re.compile(rf"{re.escape(label)}:\s*{MEASURED_CLAIM}"))
        for label, key in OVERLAY_COUNTER_KEYS.items()
        if key in counters
    ]
    check_typed = "overlay_decoded_ok" in counters and counters.get("overlay_rows_offered", 0) > 0
    for name, text in docs.items():
        for i, line in enumerate(text.splitlines(), 1):
            for label, key, pattern in label_patterns:
                if f"{label}:" not in line:
                    continue
                for quoted in pattern.findall(line):
                    if measured_digits(quoted) != str(counters[key]):
                        problems.append(
                            f"{name}:{i}: says {label} {quoted}, but "
                            f"counters.{key} is {counters[key]:,}")
            if not check_typed or "Typed:" not in line:
                continue
            for quoted in TYPED_RE.findall(line):
                if not re.fullmatch(r"[0-9]+(?:\.[0-9]+)?|\.[0-9]+", quoted):
                    problems.append(f"{name}:{i}: malformed Typed percentage {quoted}%")
                    continue
                # Compared at the precision the doc chose, so 75.1 and 75.10
                # are the same claim and 75.2 is not.
                places = len(quoted.partition(".")[2])
                live = round(
                    100 * counters["overlay_decoded_ok"]
                    / counters["overlay_rows_offered"], places)
                if float(quoted) != live:
                    problems.append(
                        f"{name}:{i}: says Typed {quoted}%, but "
                        f"overlay_decoded_ok / overlay_rows_offered is "
                        f"{live}% ({counters['overlay_decoded_ok']:,} / "
                        f"{counters['overlay_rows_offered']:,})")
    return problems


def check_overlay_counters_present(readme: str,
                                   counters: dict[str, int]) -> list[str]:
    """README must still carry the block, not merely not contradict it:
    deleting it would satisfy `stale_overlay_counters` with nothing quoted."""
    return [f"README.md: overlay summary block is missing `{label}:`"
            for label, key in OVERLAY_COUNTER_KEYS.items()
            if key in counters
            and not re.search(rf"{re.escape(label)}:\s*[\d,]+", readme)]


def measured_counts(problems: list[str] | None = None) -> dict[str, int]:
    """The live values, read from the things that produce them. A key that
    could not be measured is left out and, with `problems`, reported: a
    missing key would make `stale_measured_counts` check nothing."""
    import apply_type_corrections as atc

    counts = {"corrections": atc.expectation_count(read(atc.TABLE_RS)),
              # Imported, not line-counted: each entry spans a commented block.
              "additions": len(atc.ADDITIONS)}
    golden = GOLDEN_LEN_RE.search(read(
        REPO / "crates" / "vrf-transform" / "tests" / "data" / "golden_vectors.rs"))
    if golden:
        counts["golden"] = int(golden.group(1))
    metrics = read_object(EXPORT_BASELINE.with_name("metrics_builds.json"))
    if isinstance(metrics.get("replays"), dict) and metrics["replays"]:
        counts["metrics_builds"] = len(metrics["replays"])
    if problems is not None:
        problems += [f"could not measure the {what} count; every quoted one went unchecked"
                     for what in MEASURED_RE if what not in counts]
    return counts


def stale_measured_counts(docs: dict[str, str], live: dict[str, int]) -> list[str]:
    """Every quoted measured count that is not the live one.

    Every match must be right, so a file saying 85, 86 and 49 corrections
    reports two problems. A count is a claim only when its context is on the
    same line or within `window` lines above it (see `MEASURED_RE`).
    """
    problems = []
    for name, text in docs.items():
        lines = text.splitlines()
        for i, line in enumerate(lines, 1):
            for what, (literal, pattern, context, window) in MEASURED_RE.items():
                if literal not in line or what not in live:
                    continue
                claims = pattern.findall(line)
                if not claims:
                    continue
                if context is not None:
                    scope = lines[max(0, i - 1 - window):i]
                    if not any(context.search(ln) for ln in scope):
                        continue
                for quoted in claims:
                    if measured_digits(quoted) != str(live[what]):
                        problems.append(
                            f"{name}:{i}: says {quoted} {what}, but it is "
                            f"{live[what]}")
    return problems


class _Children:
    """Track only this check's children. Serialize launch with cancellation."""

    def __init__(self):
        self.lock = threading.Lock()
        self.active = set()
        self.cancelled = False

    @contextmanager
    def launch(self, cmd, **options):
        with ExitStack() as stack:
            with self.lock:
                if self.cancelled:
                    raise CancelledError
                child = stack.enter_context(managed_process(cmd, **options))
                self.active.add(child)
            try:
                yield child
            finally:
                with self.lock:
                    self.active.remove(child)

    def cancel(self):
        with self.lock:
            self.cancelled = True
            running = list(self.active)
        for child in running:
            kill_tree(child)  # The thread waiting for it owns the reap.


def _read_output(stream, *, partial=False):
    stream.seek(0)
    # A timeout can interrupt a UTF-8 sequence. Keep the original line endings
    # in partial diagnostics, as subprocess.TimeoutExpired does.
    if partial:
        return stream.read().decode("utf-8", "replace")
    with io.TextIOWrapper(stream, encoding="utf-8", errors="strict") as text:
        return text.read()


def _run(cmd: list[str], timeout: int, *, stdout_only=False, children=None) -> tuple[int, str]:
    env = None
    if cmd[0] == sys.executable:
        # A colour code before `OK (skipped=N)` would hide the skip.
        env = {**os.environ, "PYTHONIOENCODING": "utf-8", "PYTHON_COLORS": "0"}
    if children is None:
        children = _Children()
    try:
        # A descendant holding an inherited pipe cannot keep wait() blocked.
        with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
            try:
                with children.launch(cmd, cwd=REPO, stdout=out, stderr=err, env=env) as child:
                    code = child.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                partial = _read_output(out, partial=True) + _read_output(err, partial=True)
                return 124, f"{cmd[0]} timed out after {timeout}s\n{partial}"
            stdout, stderr = _read_output(out), _read_output(err)
            return code, stdout if stdout_only and code == 0 else stdout + stderr
    except UnicodeDecodeError as exc:
        return 126, f"could not decode {cmd[0]} output as UTF-8: {exc}"
    except OSError as exc:
        return 127, f"could not run {cmd[0]}: {exc}"


def pool_workers() -> int:
    """Pool size for `measure_tests`: an explicit positive VRFKIT_JOBS (capped
    at 16) replaces the default; invalid or non-positive values use the default."""
    default = min(8, os.cpu_count() or 1) + 1
    try:
        jobs = int(os.environ.get("VRFKIT_JOBS", "").strip())
    except ValueError:
        return default
    return min(jobs, 16) if jobs > 0 else default


def _measure_rust(*, children):
    # Match CI's toolchain and lockfile even when the default toolchain is newer.
    rc, out = _run(["cargo", *cargo_toolchain(), "test", "--workspace", "--locked", "--quiet"],
                   3600, children=children)
    problems = []
    results = re.findall(r"^test result: (.*)$", out, re.M)
    passed = re.findall(r"^test result: ok\. ([0-9]{1,20}) passed; 0 failed; 0 ignored; "
                        r"0 measured; 0 filtered out(?:;|$)", out, re.M)
    rust = sum(map(int, passed))
    if rc != 0:
        problems.append("cargo test did not pass; doc counts not checked against it\n" + out[-4000:])
    elif re.search(r"^test result: ok\. \d+ passed; \d+ failed; [1-9]\d* ignored;", out, re.M):
        problems.append("cargo test ignored tests despite the README's zero-ignored claim")
    elif len(passed) != len(results):
        problems.append("cargo test printed a failed, filtered or incomplete test summary")
    elif rust == 0:
        # No "N passed" line after exit 0 means the output format changed, not
        # that nothing ran; a defaulted 0 would fail every quoted count wrongly.
        problems.append("cargo test exited 0 but reported no passing test; the rust "
                        "test count was not measured")
    return rust, problems


def _measure_module(module, *, children):
    # Buffer passing tests so their output cannot resemble another summary.
    rc, out = _run([sys.executable, "-W", "error", "-m", "unittest", "discover", "-b",
                    "-s", "tools/tests", "-p", module], 1800, children=children)
    problems = []
    count = 0
    ran = re.findall(r"^Ran ([1-9][0-9]{0,19}) tests? in ", out, re.M)
    if rc != 0:
        problems.append(f"tools test module {module} did not pass\n" + out[-4000:])
    elif len(ran) != 1 or not out.rstrip().endswith("\nOK"):
        problems.append(f"tools test module {module} did not report one complete, "
                        "unskipped passing suite")
    else:
        count = int(ran[0])
    return count, problems


def measure_tests(modules: list[str] | None = None) -> tuple[int, int, list[str]]:
    """Run Cargo alongside the Python tools suite, one process per test module.

    Every run must exit 0 and print its count. Return the Rust and Python
    counts and any problems, including ignored Rust or skipped Python tests.
    """
    if modules is None:
        modules = sorted(p.name for p in (REPO / "tools" / "tests").iterdir() if p.match("test_*.py"))
    children = _Children()
    pool = ThreadPoolExecutor(max_workers=pool_workers())
    try:
        # Summarize on each worker so futures retain only counts and diagnostics.
        rust_run = pool.submit(_measure_rust, children=children)
        tool_runs = [pool.submit(_measure_module, module, children=children) for module in modules]
        rust, problems = rust_run.result()
        if not tool_runs:
            problems.insert(0, "found no tools test module")
        tools_n = 0
        for run in tool_runs:
            count, issues = run.result()
            tools_n += count
            problems.extend(issues)
        return rust, tools_n, problems
    except BaseException:
        children.cancel()
        raise
    finally:
        pool.shutdown(wait=True, cancel_futures=True)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--fast", action="store_true",
                    help="skip the test-count check (does not run the suites)")
    ap.add_argument("--check-mojibake", action="store_true",
                    help="accepted for compatibility; the mojibake check always runs")
    args = ap.parse_args()
    try:
        return check_docs(args.fast)
    except (OSError, ValueError) as error:
        console(f"FAILED: {error}", file=sys.stderr)
        return 2


def _suite_problems(docs, every):
    """Check both measured suites and all platform-specific claims."""
    rust, tools_n, run_problems = measure_tests()
    platform = suite_platform(sys.platform)
    run_problems += unquoted_test_counts(
        docs, {"rust": rust, "tools": tools_n}, platform=platform)
    by_suite = {suite: {str(c), f"{c:,}"}
                for suite, c in (("Rust", rust), ("Python", tools_n))}
    live = by_suite["Rust"] | by_suite["Python"]
    for name, text in every.items():
        run_problems += [
            f"{name}:{i}: says {quoted}; the suites are {rust} (Rust) "
            f"and {tools_n} (Python)"
            for i, quoted in stale_test_counts(text, live, by_suite, platform=platform)]
    print(f"tests: rust {rust} ({platform}), tools {tools_n}")
    return run_problems


def check_docs(fast: bool) -> int:
    if not USAGE.is_file():
        console(f"missing: {USAGE}", file=sys.stderr)
        return 2

    doc = functools.cache(read)
    readme, usage = doc(README), doc(USAGE)
    docs = {"README.md": readme, "USAGE.md": usage}
    #: Every doc, for the checks that only ask a number not to be wrong; `docs`
    #: (README+USAGE) for the ones that require a number to be *present*.
    every = {name: doc(REPO / name) for name in ALL_DOCS}
    generated_docs = {
        name: doc(REPO / name) for name in GENERATED_INVENTORY_DOCS
    }

    measurement_problems: list[str] = []
    live_counts = measured_counts(measurement_problems)
    export_baseline = read_object(EXPORT_BASELINE)
    overlay_counters = export_baseline.get("counters")
    if not isinstance(overlay_counters, dict) or not all(map(is_u64_count, overlay_counters.values())):
        raise ValueError(f"{EXPORT_BASELINE.name}: invalid or missing counters")
    try:
        version = workspace_version()
    except ValueError as error:
        raise ValueError(f"Cargo.toml: {error}") from error
    registry = read(REPO / "crates/vrf-transform/src/lib.rs")
    links = {path: local_links(doc(path)) for path in link_checked_docs()}
    anchors_checked: dict[str, list] = {}
    tools, crates = _tools(), _crates()

    # One entry per check: the summary prints len(checks), never a literal.
    checks = [
        check_tools(usage, tools),
        check_crates(usage, crates),
        check_route_count({**docs, "DATA.md": doc(REPO / "docs/DATA.md")}),
        check_table_sizes(docs),
        stale_table_size_claims(every, table_lengths()),
        contradicting_test_counts(every),
        measurement_problems,
        stale_measured_counts(every, live_counts),
        check_generated_inventory(generated_docs),
        check_baseline_figures({"USAGE.md": usage}, baseline_table_figures(export_baseline)),
        overlay_partition_problems(overlay_counters),
        stale_overlay_counters(every, overlay_counters),
        check_overlay_counters_present(readme, overlay_counters),
        [p for path, targets in links.items() for p in unresolved_links(path, targets)],
        check_release_version({name: doc(REPO / name) for name in RELEASE_DOCS}, version),
        check_build_verification(
            readme, usage, registry,
            read_object(BUILD_AUDIT)),
        check_transform_evidence(
            doc(REPO / "docs/BUILD_VERIFICATION.md"),
            registry,
            {path.name: read(path) for path in TRANSFORM_VECTORS.iterdir() if path.match("*.rs")}),
        anchor_problems(anchors_checked, links=links),
        check_mojibake({path.relative_to(REPO).as_posix(): doc(path) for path in links}),
    ]

    if not fast:
        checks.append(_suite_problems(docs, every))
    problems = [p for found in checks for p in found]

    print(f"docs: {len(ALL_DOCS)} files ({len(links)} link-checked)   "
          f"{len(tools)} tools, {len(crates)} crates, "
          f"{len(anchors_checked.get('docs', []))} doc links and "
          f"{len(anchors_checked.get('code', []))} code references to docs, "
          f"{len(checks)} checks")

    if problems:
        print(f"\nFAILED: {len(problems)} stale or missing doc claim(s)",
              file=sys.stderr)
        for p in problems:
            console(f"    {p}", file=sys.stderr)
        return 1

    print("\nOK: the docs still describe this repo")
    return 0


if __name__ == "__main__":
    with termination_signals():
        raise SystemExit(main())
