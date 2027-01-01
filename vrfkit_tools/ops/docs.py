"""Offline Markdown checks and safe publication of a portable Markdown manual."""

from __future__ import annotations

import argparse
import ast
import json
import re
import shlex
import subprocess
import sys
import tomllib
from dataclasses import dataclass
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.parse import unquote, urlsplit

from ..core import atomic_io
from . import audit, notices

ROOT = Path(__file__).resolve().parents[2]
INVENTORY = (
    "README.md", "CLAUDE.md", "CONTRIBUTING.md", "CHANGELOG.md", "NOTICE.md", "llms.txt",
    "docs/USAGE.md", "docs/RUST_API.md", "docs/HISTORIES.md", "docs/BINDINGS.md",
    "docs/REVIEW_V1.md", "docs/PATCH_ONBOARDING.md",
    "docs/AI_GUIDE.md", "docs/AGENT_SKILL.md", "docs/RELEASE.md", "dev/licenses/README.md",
)
# These pages link to checkout-only headers, test inputs and build instructions.
# Check their links without shipping the files or treating snippets as manual examples.
_CHECKOUT_LINKS = (
    "AGENTS.md", "bindings/*/README.md", "crates/*/README.md",
    "crates/vrfkit-wasm/WASM_CONTRACT.md", "crates/vrf-synth-suite/SUITE.md",
)
_MAIN = "https://github.com/yakisoba0728/vrfkit/blob/main/"
_NATIVE = {"scan", "inspect", "validate", "diag", "gameplay", "timeline", "vrfview", "export"}
_PYTHON = {
    "aggregate", "tactical", "card", "export-formats", "diff", "map", "session",
    "extract", "match-report", "jsonl", "valplay", "export-replays", "review",
    "patch onboard", "patch drift", "mode inspect", "mode verify",
    "release version", "release create", "release verify", "docs build", "docs check",
    "notices generate", "notices check", "audit ascii", "audit privacy", "audit graph",
    "audit licenses", "audit shims", "smoke cli", "smoke public", "smoke corpus",
}
_SHIMS = frozenset(
    "extract_" + stem + ".py" for stem in (
        "rounds spike_carrier active_effects damage_events map_targeting spike_interactions "
        "engagements ability_resources lives firing blinds armor patch_geometry ground_volumes "
        "cellular_patches wall_paths match_observations ultimate_balance item_custody effect_phases"
    ).split()
) | {"ultimate_evidence.py", "ability_lineage.py", "combat_evidence.py", "projectile_contacts.py"}
_FENCE = re.compile(r"^ {0,3}(`{3,}|~{3,})\s*([\w+-]*)\s*$")
_INLINE = re.compile(r"(`+)(.+?)\1")
_HEADING = re.compile(r"^ {0,3}#{1,6}\s+(.+?)\s*$")
_HISTORY_ROW = re.compile(
    r"(?m)^\| `([a-z_]+(?:::[a-z_]+)*)` \| `(read(?:_[a-z_]+)?)` \| `(ALL|EXTENDED)` \|"
)
_LINK = re.compile(r"""\]\(\s*(?:<([^>]+)>|((?:[^\s()]|\([^()\s]*\))+))(?:\s+["'][^"']*["'])?\s*\)""")
_REFERENCE = re.compile(r"^ {0,3}\[([^\]]+)\]:\s*(?:<([^>]+)>|(\S+))")
_PRIVATE = re.compile(
    r"""(?i)(?:\bfile:/+|(?<!\w)[a-z]:[\\/]|/(?:mnt|media|private|root|tmp|var/tmp)/)"""
    r"""|\b(?:puuid|riot[_ ]?id|match[_ ]?id|player[_ ]?name|game[_ ]?name|tag[_ ]?line)"""
    r"""["']?\s*[:=]\s*["']?[\w@#.-]{2,}"""
)


class DocError(ValueError):
    """A fixed diagnostic with a public document name and optional line number."""


def _require(ok: object, message: str) -> None:
    if not ok:
        raise DocError(message)


@dataclass(frozen=True, slots=True)
class Block:
    language: str
    body: str
    line: int


@dataclass(frozen=True, slots=True)
class Document:
    headings: set[str]
    links: list[tuple[int, str]]
    blocks: list[Block]


def _parse(text: str) -> Document:
    """Recognize the repository's ATX headings, inline/reference links and fenced samples."""
    headings, links, blocks = set(), [], []
    references, used = set(), set()
    opening = language = ""
    body = []
    start = 0
    for number, line in enumerate(text.splitlines(), 1):
        mark = _FENCE.fullmatch(line)
        if opening:
            if mark and not mark[2] and mark[1].startswith(opening):
                _require(any(s.strip() for s in body), f"empty fence on line {start}")
                blocks.append(Block(language, "\n".join(body), start))
                opening = ""
                body = []
            else:
                body.append(line)
            continue
        if mark:
            opening, language, start = mark[1], mark[2].lower(), number
            continue
        _require(not line.lstrip().startswith(("```", "~~~")), f"invalid fence on line {number}")
        if title := _HEADING.match(line):
            label = re.sub(r"\s+#+$", "", title[1])
            label = re.sub(r"\[([^\]]*)\]\([^)]+\)", r"\1", label)
            slug = re.sub(r"[^\w -]", "", label.lower()).replace(" ", "-")
            key = slug
            suffix = 0
            while key in headings:
                suffix += 1
                key = f"{slug}-{suffix}"
            headings.add(key)
        visible = _INLINE.sub("", line)
        if definition := _REFERENCE.match(visible):
            key = definition[1].casefold()
            _require(key not in references, f"duplicate link label on line {number}")
            references.add(key)
            links.append((number, definition[2] or definition[3]))
            continue
        for match in re.finditer(r"\[([^\]]+)\]\[([^\]]*)\]", visible):
            used.add((match[2] or match[1]).casefold())
        for match in _LINK.finditer(visible):
            links.append((number, match[1] or match[2]))
        _require("](" not in _LINK.sub("", visible), f"malformed link on line {number}")
    _require(not opening, f"unclosed fence on line {start}")
    _require(used <= references, "undefined reference link")
    _require(headings, "missing document heading")
    return Document(headings, links, blocks)


def _links(root: Path, documents: dict[str, Document]) -> None:
    for name, document in documents.items():
        for line, destination in document.links:
            issue = f"{name} line {line} has a broken or unsafe link"
            current = root / name
            if destination.startswith(_MAIN):
                current = root / "README.md"
                destination = destination[len(_MAIN):]
            url = urlsplit(destination)
            if url.scheme:
                _require(url.scheme in {"https", "http"} and url.hostname and not url.username, issue)
                continue
            path = unquote(url.path, errors="strict")
            _require(not url.netloc and not path.startswith("/") and "\\" not in path
                     and "\0" not in path and ":" not in path, issue)
            target = current.parent / path if path else current
            resolved = target.resolve()
            _require(resolved.is_relative_to(root) and resolved.is_file() and not target.is_symlink(), issue)
            if url.fragment:
                key = resolved.relative_to(root).as_posix()
                headings = (documents[key].headings if key in documents
                            else _parse(resolved.read_text(encoding="utf-8")).headings)
                _require(unquote(url.fragment, errors="strict") in headings, issue)


def _balance(code: str, language: str) -> None:
    """Catch truncated samples without executing snippets or requiring a compiler."""
    pattern = r'//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\])*"'
    if language != "rust":
        pattern += r"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`"
    clean = re.sub(pattern, "", code, flags=re.DOTALL)
    stack = []
    pairs = {")": "(", "]": "[", "}": "{"}
    for char in clean:
        if char in "([{":
            stack.append(char)
        elif char in pairs:
            _require(stack and stack.pop() == pairs[char], "unbalanced delimiter")
    _require(not stack and '"' not in clean and "/*" not in clean, "incomplete code block")


def _shell(body: str, parser: argparse.ArgumentParser, available: set[str]) -> None:
    for line in body.replace("\\\n", " ").splitlines():
        words = shlex.split(line, comments=True)
        if not words:
            continue
        _require(words[-1] not in {"|", ">", "&&", "||"}, "unfinished shell command")
        if words[0] == "vrfkit":
            _require(len(words) > 1 and words[1] in _NATIVE | {"--help", "--version", "-V", "-h"},
                     "unknown native command")
            if "--sample-hz" in words:
                rate = int(words[words.index("--sample-hz") + 1])
                _require(0 <= rate <= 1000, "bad sample rate")
            continue
        if words[0] == "vrfkit-tools":
            args = words[1:]
        elif words[0] in ("python", "python3") and "-m" in words:
            index = words.index("-m")
            if words[index + 1] != "vrfkit_tools":
                continue
            args = words[index + 2:]
        else:
            continue
        if args in (["--help"], ["-h"]):
            continue
        _require(args and args[0] in {r.split()[0] for r in _PYTHON}, "unknown tools command")
        # A partial source checkout may not have the optional conversion adapters.
        # Every registered example is parsed. Integrated checks require all routes.
        if args[0] not in available:
            _require(args[0] in {"extract", "match-report", "jsonl", "valplay"}, "missing tools command")
        elif not set(args).intersection({"--help", "-h"}):
            parser.parse_args(args)


def _examples(documents: dict[str, Document], *, integrated: bool) -> None:
    from ..cli import build_parser

    parser = build_parser()
    available = next(set(a.choices) for a in parser._actions if isinstance(a, argparse._SubParsersAction))
    if integrated:
        _require({r.split()[0] for r in _PYTHON} <= available, "missing tools route")
    for name, doc in documents.items():
        for block in doc.blocks:
            code = block.body
            try:
                if block.language in ("py", "python"):
                    compile(code, "<example>", "exec")
                elif block.language in ("sh", "bash", "shell"):
                    _shell(code, parser, available)
                elif block.language == "json":
                    json.loads(code)
                elif block.language == "toml":
                    tomllib.loads(code)
                elif block.language in ("c", "cpp", "rust", "js", "javascript"):
                    _balance(code, block.language)
                else:
                    _require(block.language in ("", "text"), "unsupported code block")
            except (SyntaxError, ValueError, LookupError, SystemExit, OverflowError):
                raise DocError(f"{name} line {block.line} has an invalid code example") from None
    heroes = documents["README.md"].blocks[:5]
    expected = (
        ("sh", "vrfkit gameplay --json -- match.vrf"),
        ("rust", "vrfkit::gameplay::stream_path(path, &mut sink)?"),
        ("python", "vrfkit.stream_gameplay(path, print)"),
        ("js", "convert_vrf_to_vrfview_json(size, readAt, progress, true)"),
        ("c", "vrfkit_gameplay_path(path, &out)"),
    )
    _require(len(heroes) == 5 and all(
        block.language == language and call in block.body and len(block.body.splitlines()) == 3
        and all(line.strip() for line in block.body.splitlines())
        for block, (language, call) in zip(heroes, expected, strict=True)
    ), "missing three-line quick start")
    _require("VRFKIT_STATUS_OK" in heroes[4].body and "vrfkit_buffer_free(out)" in heroes[4].body,
             "incorrect C result or ownership example")


def _compiled(root: Path, documents: dict[str, Document], *, history_guide: str = "") -> None:
    """Type-check against locked Rust metadata and the shipping C header. Never run examples."""
    def run(command: list[str], label: str, code: str = "") -> bytes:
        try:
            return subprocess.run(command, input=code.encode(), cwd=root, capture_output=True,
                                  check=True, timeout=300).stdout
        except (OSError, subprocess.SubprocessError):
            raise DocError(f"{label} failed validation with {command[0]}") from None

    output = run(["cargo", "+1.86.0", "check", "-p", "vrfkit", "--lib", "--locked",
                  "--no-default-features", "--features", "vrfview", "--message-format=json"],
                 "Rust library")
    metadata = []
    for line in output.splitlines():
        event = json.loads(line)
        if (event["reason"] == "compiler-artifact" and event["target"]["name"] == "vrfkit"
                and "lib" in event["target"]["kind"]):
            metadata.extend(Path(p) for p in event["filenames"] if p.endswith(".rmeta"))
    _require(len(metadata) == 1 and metadata[0].is_file(), "missing facade metadata")
    library = metadata[0]

    def rust(code: str, label: str) -> None:
        with TemporaryDirectory() as folder:
            run(["rustc", "+1.86.0", "--edition=2024", "--crate-type=lib", "--emit=metadata",
                 "--extern", f"vrfkit={library}", "-L", f"dependency={library.parent}",
                 "-o", str(Path(folder) / "example.rmeta"), "-"], label,
                "#![forbid(unsafe_code)]\n" + code)

    if history_guide:
        # The reader table documents two call forms per module without
        # repeating all the signatures in fenced examples.
        calls = ["fn readers(bytes: &[u8], path: &str) {"]
        for module, reader, _ in _HISTORY_ROW.findall(history_guide):
            prefix = f"vrfkit::gameplay::{module}::{reader}"
            calls.extend((f"let _ = {prefix}(bytes);", f"let _ = {prefix}_path(path);"))
        rust("\n".join([*calls, "}"]), "docs/HISTORIES.md reader table")

    for name, document in documents.items():
        for block in document.blocks:
            label = f"{name} line {block.line}"
            code = block.body
            if block.language == "rust":
                if name == "README.md":
                    code = ("use vrfkit::gameplay::GameplayEvent;\n"
                            "fn run() -> Result<(), vrfkit::ReadError<()>> {\n"
                            + code + "\nOk(())\n}\n")
                rust(code, label)
            elif block.language in ("c", "cpp"):
                if name == "README.md":
                    code = ('#include <stdio.h>\n#include "vrfkit.h"\n'
                            "int publish(const char *path) {\n" + code + "\n}\n")
                for compiler, standard, language in (("cc", "c11", "c"), ("c++", "c++17", "c++")):
                    if block.language == "c" or language == "c++":
                        run([compiler, "-std=" + standard, "-Icrates/vrfkit-ffi/include",
                             "-Wall", "-Wextra", "-Werror", "-fsyntax-only", "-x", language, "-"],
                            label, code)
            elif block.language in ("js", "javascript"):
                run(["node", "--input-type=module", "--check"], label, code)
            elif block.language in ("bash", "sh", "shell"):
                run(["bash", "-n"], label, code)


def _sdk_api(source: bytes) -> None:
    """Validate calls documented for the SDK without importing the extension."""
    try:
        functions = {n.name: n.args for n in ast.parse(source).body if isinstance(n, ast.FunctionDef)}
    except SyntaxError:
        raise DocError("invalid SDK stub") from None
    limit = {"max_input_bytes": {"...", "MAX_INPUT_BYTES", str(256 << 20)}}
    redacted = {**limit, "redact_identifiers": {"...", "True"}}
    methods = {
        "inspect": redacted, "inspect_json": redacted,
        "gameplay": redacted, "gameplay_json": redacted,
        "validate": limit, "stream_gameplay": limit,
        "to_vrfview_bytes": {**limit, "sample_hz": {"...", "12"}, "gzip": {"...", "False"}},
    }
    for name, keywords in methods.items():
        _require(name in functions, "SDK stub missing documented functions")
        args = functions[name]
        positional = 2 if name == "stream_gameplay" else 1
        defaults = {k.arg: ast.unparse(d) for k, d in zip(args.kwonlyargs, args.kw_defaults, strict=True)
                    if d is not None}
        _require(len(args.posonlyargs + args.args) == positional and not args.defaults
                 and len(defaults) == len(args.kwonlyargs)
                 and all(defaults.get(k) in values for k, values in keywords.items()),
                 f"SDK {name} signature or default drift")


def _timeline_registry(source: str, base: set[str], extended: set[str]) -> None:
    entries = re.findall(r'(?m)^\s*(\d+)\s+([A-Z_]+)\s+\w+\s+"(\w+)"\s*\{', source)
    # Earlier registries expose the additional histories only through
    # independent readers. Once extended masks exist, require every bit.
    expected = base | extended if "EXTENDED_ALL" in source else base
    _require(len(entries) == len(expected)
             and {int(bit) for bit, _, _ in entries} == set(range(len(expected)))
             and {name for _, flag, name in entries if flag == name.upper()} == expected
             and {name for bit, _, name in entries if int(bit) < len(base)} == base,
             "timeline registry differs from history table")


def _histories(root: Path, guide: str, index: str, *, integrated: bool) -> None:
    """Check reader membership, the original mask and the optional extension as distinct sets."""
    rows = _HISTORY_ROW.findall(guide)
    original = {name.rsplit("::", 1)[-1] for name, _, mask in rows if mask == "ALL"}
    extended = {name for name, _, mask in rows if mask == "EXTENDED"}
    histories = original | extended
    # These categories are separate from the independent readers in the table.
    other = {"gameplay", "damage", "firing", "spike", "economy", "doors"}
    _require(original and extended and len(rows) == len(histories) and other.isdisjoint(histories),
             "invalid gameplay history table")
    base = original | other
    masks = {"ALL": len(base), "EXTENDED": len(extended), "EXTENDED_ALL": len(base | extended)}
    _require(f"The {len(histories)} modules" in " ".join(guide.split()) and all(
        f"| `EventMask::{mask}` | {count} |" in guide for mask, count in masks.items()
    ), "docs/HISTORIES.md history count drift")
    _require(re.search(rf"\b{len(histories)} opt-in gameplay history modules\b", index)
             and re.search(rf"\b{len(original)} from those modules and {len(other)} others\b", index)
             and f"`EventMask::ALL` keeps {len(base)} selectable categories" in index
             and f"`EventMask::EXTENDED` selects {len(extended)} additional categories" in index
             and f"`EventMask::EXTENDED_ALL` selects all {masks['EXTENDED_ALL']}." in index,
             "llms.txt history count drift")

    game = root / "crates/vrf-game/src"
    registry = game / "timeline/model.rs"
    if integrated or registry.is_file():
        _timeline_registry(registry.read_text(encoding="ascii"), base, extended)
    library = game / "lib.rs"
    if integrated or library.is_file():
        source = library.read_text(encoding="ascii")
        modules = set(re.findall(r"(?m)^pub mod (\w+);", source))
        for group in re.findall(r"(?m)^pub use \w+::\{([^{}]+)\};", source):
            modules.update(name.strip() for name in group.split(","))
        _require(all(name.partition("::")[0] in modules for name, _, _ in rows),
                 "missing public history module")


def _api_counts(root: Path, pages: dict[str, str], *, integrated: bool) -> None:
    """Cross-check the short guides against the history table, event registry and C inventory."""
    index = " ".join(pages["llms.txt"].split())
    _histories(root, pages["docs/HISTORIES.md"], index, integrated=integrated)
    total = len(audit.SYMBOLS)
    readers = sum(name.endswith("_bytes") for name in audit.SYMBOLS)
    _require(re.search(rf"\b{total} symbols\b", index), "llms.txt ABI count drift")
    boundary = f"{total}-export C ABI 1 boundary ({total - readers} base functions and {readers} byte readers)"
    _require(re.search(r"\b" + re.escape(boundary), " ".join(pages["CLAUDE.md"].split())),
             "CLAUDE.md ABI count drift")


def _contracts(root: Path, pages: dict[str, str], *, integrated: bool) -> None:
    from ..core.builds import SAMPLED_29, SHARED_BRANCHES
    from ..review import FAMILIES, SPATIAL

    usage = pages["docs/USAGE.md"]
    _require(all(f"### {cmd}\n" in usage for cmd in _NATIVE), "missing native command documentation")
    _require(all(re.search(rf"(?<![\w-]){re.escape(route)}(?![\w-])", usage)
                 for route in _PYTHON), "missing Python command documentation")
    review = pages["docs/REVIEW_V1.md"]
    _require(all(f"`{key}`" in review for key in FAMILIES + SPATIAL), "missing Review family")
    names = re.findall(r"(?m)^\| `([\w]+\.py)` \|", review)
    _require(len(names) == len(_SHIMS) and set(names) == _SHIMS, "incorrect adapter inventory")
    if integrated or (root / "tools").is_dir():
        _require({p.name for p in (root / "tools").glob("*.py")} == _SHIMS, "adapter layout drift")

    builds = sorted(SAMPLED_29)
    labels = [item.removeprefix("++Ares-Core+release-") for item in builds]
    _require(len(labels) == 29 and " ".join(labels) in " ".join(pages["docs/PATCH_ONBOARDING.md"].split()),
             "incorrect build inventory")
    contract = root / "vrfkit_tools/contracts/routes.v1.json"
    if integrated or contract.is_file():
        from ..core.catalog import load_catalog

        catalog = load_catalog(contract)
        tables = catalog.snapshot["tables"]
        _require(list(catalog.builds) == builds and len(tables) == 20
                 and all("dormant.tsv" not in table["path"] for table in tables),
                 "catalog differs from documented scope")
        _require(list(catalog.snapshot["browser_policy"]["builds"]) == builds + sorted(SHARED_BRANCHES),
                 "browser policy differs from supported branches")

    _api_counts(root, pages, integrated=integrated)
    include = root / "crates/vrfkit-ffi/include"
    if integrated or include.is_dir():
        audit.check_headers(include)
    stub = root / "crates/vrfkit-py/python/vrfkit/__init__.pyi"
    if integrated or stub.is_file():
        _sdk_api(stub.read_bytes())


def check(root: Path = ROOT, *, integrated: bool = False) -> dict[str, str]:
    """Return the portable pages after checking manual and checkout links."""
    root = root.resolve()
    pages, documents = {}, {}
    local = {path.relative_to(root).as_posix() for pattern in _CHECKOUT_LINKS for path in root.glob(pattern)}
    for name in (*INVENTORY, *sorted(local)):
        path = root / name
        _require(path.resolve() == path and path.is_file(), f"missing or redirected {name}")
        _require(path.stat().st_size <= 4 << 20, f"oversized {name}")
        data = path.read_bytes()
        _require(data.endswith(b"\n") and b"\r" not in data, f"{name} requires LF")
        text = data.decode()
        # Internal policy gets the repository audit, including its reviewed exceptions.
        public_issue = name != "AGENTS.md" and _PRIVATE.search(text)
        _require(not audit.scan_file(name, data) and not public_issue, f"privacy issue in {name}")
        if name == "README.md":
            _require("<!--" not in text and "https://github.com/yakisoba0728/vrfkit" in text
                     and "## Optional note for AI coding assistants" in text, "missing visible README note")
        try:
            documents[name] = _parse(text)
        except DocError as error:
            raise DocError(f"{name} has an {error}") from None
        if name in INVENTORY:
            pages[name] = text
    _links(root, documents)
    manual = {name: documents[name] for name in pages}
    _examples(manual, integrated=integrated)
    _contracts(root, pages, integrated=integrated)
    notices.check(root)
    if integrated:
        _compiled(root, manual, history_guide=pages["docs/HISTORIES.md"])
    return pages


def build(out: Path, root: Path = ROOT, *, integrated: bool = False) -> None:
    """Stage a new, portable Markdown tree. Local contributor policy stays in the checkout."""
    root = root.resolve()
    pages = check(root, integrated=integrated)
    pages["LICENSE"] = (root / "LICENSE").read_text(encoding="utf-8")
    with atomic_io.staged_directory(out) as stage:
        for name, text in pages.items():
            target = stage / name
            target.parent.mkdir(parents=True, exist_ok=True)
            # Link to the canonical repository policy without copying local operational paths.
            text = re.sub(r"\]\((?:\.\./)*AGENTS\.md\)", f"]({_MAIN}AGENTS.md)", text)
            target.write_bytes(text.encode())


def _dispatch(args: argparse.Namespace) -> int:
    try:
        if args.docs_command == "build":
            build(args.out, ROOT, integrated=args.integrated)
        else:
            check(ROOT, integrated=args.integrated)
    except (DocError, notices.NoticeError) as error:
        print(f"Documentation check failed. {error}.", file=sys.stderr)
        return 1
    except (OSError, TypeError, ValueError, LookupError, AttributeError, RuntimeError, ImportError):
        print("Documentation check failed. Check the source tree and output directory.", file=sys.stderr)
        return 1
    print("Built vrfkit manual." if args.docs_command == "build" else "Verified vrfkit documentation.")
    return 0


def register(subparsers: argparse._SubParsersAction) -> None:
    parent = subparsers.add_parser("docs", help="check and assemble the Markdown manual")
    commands = parent.add_subparsers(dest="docs_command", required=True)
    parent.set_defaults(func=_dispatch)
    for action, description in (("check", "validate the manuals"), ("build", "stage a verified copy")):
        task = commands.add_parser(action, help=description)
        task.add_argument("--integrated", action="store_true",
                          help="require the full checkout and check examples with native tools")
        if action == "build":
            task.add_argument("--out", type=Path, default=Path("build/docs"),
                              help="new destination directory (default build/docs)")
