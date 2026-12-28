"""Check documented build evidence, overlay sizes and platform-specific test counts."""
from __future__ import annotations

import re

from summary_counters import is_u64_count


BUILD_METHOD = "Validation + checkpoints + typed/raw"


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


def suite_platform(cfg: str) -> str | None:
    """Map Cargo's target cfg to a documented 64-bit Rust test count."""
    widths = re.findall(r'^target_pointer_width="([0-9]+)"$', cfg, re.M)
    systems = re.findall(r'^target_os="([^"]+)"$', cfg, re.M)
    if not widths or len(widths) != len(systems):
        raise ValueError("incomplete Cargo test target cfg")
    if widths != ["64"]:  # Other widths and multi-target totals have no quoted count.
        return None
    families = re.findall(r'^target_family="([^"]+)"$', cfg, re.M)
    if "windows" in families:
        return "Windows"
    if "unix" in families:
        return "Linux" if systems == ["linux"] else "other Unix"
    return None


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
                      platform: str | None = None, python_only: bool = False) -> list[tuple[int, str]]:
    """`(line number, quoted count)` for every suite-size claim not in `live`
    (both suites' counts in both spellings): presence is not agreement. A claim
    that names its suite must be that suite's, when `by_suite` gives it."""
    return [(i, quoted)
            for i, quoted, suite in test_count_claims(text, platform)
            if (not python_only or suite == "Python") and quoted not in ((by_suite or {}).get(suite) or live)]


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
