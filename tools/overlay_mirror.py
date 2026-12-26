"""vrf-decode's overlay tables, parsed, and `overlay::resolve_entry`.

The one copy check_checksum_types.py and check_entry_survival.py share. The
parsers return each `FieldType`'s source text; each tool keeps its own
spelling, since both appear in their reports. A table must parse whole -- the
declared length, the literals and the parsed entries agree and no key repeats
-- or `ParseError` names it: an entry the pattern missed would go unchecked.
"""

from __future__ import annotations

import re
from pathlib import Path

from atomic_io import strict_json_loads

REPO = Path(__file__).resolve().parents[1]
DECODE_SRC = REPO / "crates" / "vrf-decode" / "src"
TABLE_RS = DECODE_SRC / "table.rs"
SCOPED_RS = DECODE_SRC / "scoped_types.rs"
CHECKSUM_RS = DECODE_SRC / "checksum_table.rs"
OVERLAY_RS = DECODE_SRC / "overlay.rs"

#: A Rust string literal's body. `\\.` also takes a backslash-newline
#: continuation, which `unescape` then removes.
STR = r'"([^"\\]*(?:\\.[^"\\]*)*)"'
FIELD_TYPE = r"(FieldType::\w+(?:\s*\{[^}]*\})?)"

_ESCAPE = re.compile(r"\\(\r?\n[ \t\r\n]*|x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)")
_SIMPLE = {"n": "\n", "r": "\r", "t": "\t", "0": "\0", '"': '"', "'": "'", "\\": "\\"}
_STRING = re.compile(STR, re.S)
_OVERLAY_PATTERN = re.compile(
    r"OverlayEntry \{\s*group_path: " + STR + r",\s*field_name: " + STR
    + r",\s*field_type: " + FIELD_TYPE + r",?\s*\}", re.S)
_HANDLE_PATTERN = re.compile(
    r"OverlayHandleEntry \{\s*group_path: " + STR + r",\s*handle: (\d+),\s*"
    r"field_name: " + STR + r",?\s*\}", re.S)
_SCOPED_PATTERN = re.compile(
    r"\(\s*" + STR + r",\s*" + STR + r",\s*(\d+),\s*" + FIELD_TYPE
    + r",?\s*\)", re.S)
_CHECKSUM_PATTERN = re.compile(
    r"\(\s*(\d+),\s*" + FIELD_TYPE + r",?\s*\)", re.S)
_PAIR_PATTERN = re.compile(
    r"\(\s*" + STR + r",\s*" + STR + r",?\s*\)", re.S)
_ALIAS_HEADER = re.escape("const GROUP_ALIASES: &[(&str, &str)] = &[")
_ENGINE_PATTERN = r"const ENGINE_OBJECT_REFS: \[&str; (\d+)\] = \[([^\]]*)\];"


class ParseError(ValueError):
    """A Rust table did not parse completely: fail rather than check fewer."""


def expected_records(path, keys, *, error=ValueError):
    """Read a guard's reasoned exceptions. Only the checksum can be non-text."""
    try:
        data = strict_json_loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        raise error(f"{path}: {exc}") from exc
    items = data.get("expected") if isinstance(data, dict) else None
    if not isinstance(items, list):
        raise error(f"{path}: no `expected` list")
    for i, row in enumerate(items):
        where = f"{path}: item {i}"
        if not isinstance(row, dict) or row.keys() != keys:
            raise error(f"{where} must have exactly the keys {sorted(keys)}")
        for key, value in row.items():
            if key != "checksum" and (not isinstance(value, str) or not value.strip()):
                raise error(f"{where} has no {key}")
    return items


def unescape(raw: str) -> str:
    """The value of a Rust string literal body.

    A backslash before a newline drops the newline and the next line's leading
    whitespace -- `GROUP_ALIASES` splits its paths that way.
    """
    if "\\" not in raw:
        return raw

    def substitute(match):
        token = match[1]
        if token in _SIMPLE:
            return _SIMPLE[token]
        if token.startswith(("\r", "\n")):
            return ""
        if token.startswith("x") and len(token) == 3 and int(token[1:], 16) < 128:
            return chr(int(token[1:], 16))
        if token.startswith("u{"):
            digits = token[2:-1].replace("_", "")
            if 1 <= len(digits) <= 6 and token[2] != "_":
                value = int(digits, 16)
                if value <= 0x10FFFF and not 0xD800 <= value <= 0xDFFF:
                    return chr(value)
        raise ParseError(f"invalid Rust string escape {match[0]!r}")

    return _ESCAPE.sub(substitute, raw)


def declaration(src, pattern, what, missing="not found"):
    """Generated declarations begin a line. Never take an example in a // comment."""
    matches = (m for m in re.finditer(pattern, src)
               if not src[src.rfind("\n", 0, m.start()) + 1:m.start()].strip())
    match = next(matches, None)
    if match is None and missing is not None:
        raise ParseError(f"{what}: {missing}")
    if next(matches, None):
        raise ParseError(f"{what}: multiple declarations")
    return match


def _body(src, start, what):
    if src.startswith("];", start):
        return ""
    end = src.find("\n];", start)
    if end < 0:
        raise ParseError(f"{what}: array end not found")
    return src[start:end]


def array_body(src: str, header: str | re.Pattern, what: str) -> tuple[int, str]:
    """Declared length and body of a Rust array including rustfmt's one-line empty form."""
    match = declaration(src, header, what, "array header not found")
    return u32_literal(match[1]), _body(src, match.end(), what)


def check_count(what: str, declared: int, literal: int, parsed: int) -> None:
    if not declared == literal == parsed:
        raise ParseError(
            f"{what}: the source declares {declared} entries and holds {literal} "
            f"literals, but {parsed} parsed -- the rest would go unchecked")


def require_unique(what: str, keys, *, ordered=False) -> None:
    seen = set()
    previous = None
    for key in keys:
        if key in seen:
            raise ParseError(f"{what}: {key!r} is declared twice")
        if ordered and seen and key < previous:
            raise ParseError(f"{what}: binary search requires sorted keys")
        seen.add(key)
        previous = key


def u32_literal(value):
    """Decode a decimal Rust u32, including a long run of leading zeros."""
    if not value.isascii() or not value.isdecimal():
        raise ParseError(f"not an ASCII decimal u32: {value!r}")
    value = value.lstrip("0") or "0"
    if len(value) > 10 or int(value) > 0xFFFFFFFF:
        raise ParseError(f"out of range u32: {value}")
    return int(value)


def check_literals(what, declared, body, token, parsed):
    literals = body.count(token) if token else parsed
    if literals != parsed:
        literals = _STRING.sub("", body).count(token)
    check_count(what, declared, literals, parsed)


def array_items(what, body, pattern, declared=None, token=None):
    """Check the gaps as well as the number of matches. An item can use no literals."""
    if "//" in body:
        body = re.sub(STR + r"|//[^\n]*", lambda m: m[0] if m[1] is not None else "", body, flags=re.S)
    matches = list(pattern.finditer(body))
    if declared is not None:
        check_literals(what, declared, body, token, len(matches))
    end = 0
    for match in matches:
        gap = body[end:match.start()].strip()
        if gap != ("," if end else ""):
            raise ParseError(f"{what}: unexpected text between entries")
        end = match.end()
        yield match.groups()
    tail = body[end:].strip()
    if tail and (not end or tail != ","):
        raise ParseError(f"{what}: unparsed array entry")


def _table(src, name, item_type, pattern, token, decode, *, ordered=False):
    prefix = r"(?:pub\(crate\) )?" if name == "SCOPED_TYPES" else "pub "
    header = prefix + re.escape(f"static {name}: [{item_type}; ") + r"(\d+)\] = \["
    declared, body = array_body(src, header, name)
    entries = [decode(*values) for values in array_items(name, body, pattern, declared, token)]
    require_unique(name, (row[0] if len(row) == 2 else row[:-1] for row in entries), ordered=ordered)
    return entries


def overlay_entries(src: str) -> list[tuple[str, str, str]]:
    """Group, field name and FieldType text."""
    return _table(src, "OVERLAY_TABLE", "OverlayEntry", _OVERLAY_PATTERN, "OverlayEntry {",
                  lambda g, n, t: (unescape(g), unescape(n), t))


def handle_entries(src: str) -> list[tuple[str, int, str]]:
    """Group, handle and field name."""
    return _table(src, "OVERLAY_HANDLE_TABLE", "OverlayHandleEntry", _HANDLE_PATTERN,
                  "OverlayHandleEntry {", lambda g, h, n: (unescape(g), u32_literal(h), unescape(n)))


def scoped_entries(src: str) -> list[tuple[str, str, int, str]]:
    """Field name, group, checksum and FieldType text."""
    return _table(src, "SCOPED_TYPES", "(&str, &str, u32, FieldType)", _SCOPED_PATTERN, "FieldType::",
                  lambda n, g, c, t: (unescape(n), unescape(g), u32_literal(c), t), ordered=True)


def checksum_entries(src: str) -> list[tuple[int, str]]:
    """Checksum and FieldType text."""
    return _table(src, "CHECKSUM_TYPES", "(u32, FieldType)", _CHECKSUM_PATTERN, "FieldType::",
                  lambda c, t: (u32_literal(c), t), ordered=True)


def group_aliases(src: str) -> list[tuple[str, str]]:
    """Source group and canonical group."""
    name = "GROUP_ALIASES"
    body = _body(src, declaration(src, _ALIAS_HEADER, name).end(), name)
    pairs = [(unescape(a), unescape(b)) for a, b in array_items(name, body, _PAIR_PATTERN)]
    if not pairs:
        raise ParseError(f"{name}: parsed no pair")
    require_unique(name, (a for a, _ in pairs))
    return pairs


def engine_object_refs(src: str) -> list[str]:
    """The field names ENGINE_OBJECT_REFS types as object references."""
    name = "ENGINE_OBJECT_REFS"
    m = declaration(src, _ENGINE_PATTERN, name)
    names = [unescape(n) for n, in array_items(name, m[2], _STRING, u32_literal(m[1]))]
    require_unique(name, names)
    return names


def is_fname_index(name: str | None) -> bool:
    """`overlay::is_unresolved_fname_index`: a bare decimal names nothing."""
    return bool(name) and name.isascii() and name.isdigit()


#: Every step `Resolver.resolve` can name.
RESOLUTION_STEPS = tuple(prefix + step for prefix in ("", "alias ")
                         for step in ("name", "b-prefix", "handle")) + (
    "scoped", "engine reference", "checksum table")


class Resolver:
    """`overlay::resolve_entry` over parsed tables, whatever each key maps to.

    `entries` {(group, name): value}, `handles` {(group, handle): field
    name}, `scoped` {(name, group, checksum): value},
    `checksums` {checksum: value}, `aliases` {group: canonical group},
    `engine_refs` the names typed as engine object references, which resolve
    to `engine_value`.
    """

    engine_value = None

    def __init__(self, entries, handles, scoped, checksums, aliases, engine_refs):
        self.entries, self.handles = entries, handles
        self.scoped, self.checksums = scoped, checksums
        self.aliases, self.engine_refs = aliases, engine_refs

    def in_group(self, group, name, handle):
        """`(value, step)` in one group: the name, then `b` + name, then the
        handle, which is refused when the wire declares another real name
        there. `(None, None)` when none resolves."""
        if name is not None:
            for probe, step in ((name, "name"), ("b" + name, "b-prefix")):
                value = self.entries.get((group, probe))
                if value is not None:
                    return value, step
        if handle is None:
            return None, None
        named = self.handles.get((group, handle))
        if named is None:
            return None, None
        if name is not None and name != named and not is_fname_index(name):
            return None, None  # refused: the wire declares something else here
        value = self.entries.get((group, named))
        return (value, "handle") if value is not None else (None, None)

    def resolve(self, group, name, handle, checksum):
        """`(value, step)` as vrfkit resolves the declaration, or `(None, None)`.

        `step` is `name`, `b-prefix` or `handle` -- prefixed `alias ` when found
        in the group `GROUP_ALIASES` names -- `scoped`, `engine reference` or
        `checksum table`.
        """
        value, step = self.in_group(group, name, handle)
        if value is not None:
            return value, step
        aliased = self.aliases.get(group)
        if aliased is not None:
            value, step = self.in_group(aliased, name, handle)
            if value is not None:
                return value, "alias " + step
        if name is None:
            return None, None
        if checksum is not None:
            value = self.scoped.get((name, group, checksum))
            if value is not None:
                return value, "scoped"
        if name in self.engine_refs:
            return self.engine_value, "engine reference"
        if checksum is not None and checksum in self.checksums:
            return self.checksums[checksum], "checksum table"
        return None, None
