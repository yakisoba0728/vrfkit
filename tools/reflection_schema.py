"""Lookup of exact receiver and parameter declarations shared with Rust.

Read rows with the Declarations of their own stream or checkpoint. Main
manifests omit slot counts. For these, require one measured binding and
verify that every populated handle fits. Checkpoint bounds are mandatory.
These checks concern already framed fields, never a SerializedInt width.
"""
from __future__ import annotations

from collections import defaultdict
from functools import cache
from pathlib import Path
import re
from typing import NamedTuple

from checksum_model import compatible_checksum
from export_scan import RELEASE_PREFIX, SAMPLED_29, is_u32
from wire_bits import WireError

_DIR = Path(__file__).resolve().parents[1] / "crates" / "vrfkit" / "src" / "wire" / "reflection"
BUILDS = tuple(sorted(SAMPLED_29))
_INDEX = {v: i for i, v in enumerate(BUILDS)}
_CNC = "_ClassNetCache"


class Argument(NamedTuple):
    function_checksum: int
    group: str
    handle: int
    slots: int


class Binding(NamedTuple):
    checksum: int
    name: str
    kind: str
    receiver: str
    component: bool
    handle: int
    slots: int
    argument: Argument | None
    coverage: str

    @property
    def field_group(self):
        return self.argument.group if self.argument else self.receiver

    @property
    def field_handle(self):
        return self.argument.handle if self.argument else self.handle


def rows(name):
    """Internal checked-in declaration facts, in canonical release order."""
    if not name.isidentifier():
        raise ValueError("invalid table name")
    with (_DIR / f"{name}.tsv").open(encoding="utf-8") as source:
        next(source)
        versions = next(source).removeprefix("# ").split()
        if tuple(RELEASE_PREFIX + v for v in versions) != BUILDS:
            raise ValueError("reflection build order")
        for row in source:
            if not row.startswith("#"):
                yield row.rstrip("\n").split("\t")


def measured(coverage, build, saved):
    return (type(saved) is bool and build in _INDEX
            and coverage[_INDEX[build]] in ("BC" if saved else "BM"))


@cache
def _index(table):
    result = defaultdict(lambda: defaultdict(list))
    for crc, label, kind, path, owner, h, slots, fn, params, ph, plen, mask in rows(table):
        arg = None if params == "-" else Argument(int(fn), params, int(ph), int(plen))
        binding = Binding(int(crc), label, kind, path, owner == "component", int(h), int(slots), arg, mask)
        result[binding.checksum][path].append(binding)
    return result


def bindings(table, build, checksum, *, saved):
    """Available signatures. A match still needs the live group and raw bits."""
    for candidates in _index(table).get(checksum, {}).values():
        for spec in candidates:
            if measured(spec.coverage, build, saved):
                yield spec


def owned(row, component):
    actor, obj = row["actor_net_guid"], row["object_net_guid"]
    if not is_u32(actor) or not actor:
        return False
    return (is_u32(obj) and obj != 0 and obj != actor) if component else obj is None


def group_fields(declarations, path, slots, saved):
    fields = declarations.members.get(path)
    if fields is None:
        return None
    declared = declarations.slots.get(path)
    if declared is None:
        if saved:
            return None
    elif not is_u32(declared) or declared != slots:
        return None
    if not all(is_u32(h) and h < slots for h in fields):
        return None
    return fields


def parameter_group(members, receiver, function):
    """Prefer the exact class, then only a unique inherited declaration."""
    own = receiver.removesuffix(_CNC) + ":" + function
    if own in members:
        return own
    matches = [path for path in members if path.endswith(":" + function)]
    return matches[0] if len(matches) == 1 else None


def declares(fields, h, name, crc):
    pair = fields.get(h)
    return pair == (name, crc) and is_u32(pair[1])


def spelling(actual, name, fingerprint):
    if fingerprint is None:
        return actual == name
    return (isinstance(actual, str) and name.endswith("*") and actual.startswith(name[:-1])
            and re.fullmatch("[a-fA-F0-9]{32}", actual[len(name) - 1:]) is not None
            and compatible_checksum(actual, "TArray") == fingerprint)


@cache
def _spellings():
    return {int(crc): int(fp) for crc, fp in rows("spellings")}


def parameter_name(actual, expected, crc):
    if expected.endswith("*"):
        fp = _spellings().get(crc)
        return fp is not None and spelling(actual, expected, fp)
    return actual == expected


def _matches(b, row, declarations, saved):
    label = row["field_name"]
    if row["handle"] != b.handle or not isinstance(label, str) or not owned(row, b.component):
        return False
    fields = group_fields(declarations, b.receiver, b.slots, saved)
    if not fields:
        return False
    if b.argument is None:
        return label == b.name and declares(fields, b.handle, b.name, b.checksum)
    arg = b.argument
    function, name = b.name.split(".", 1)
    f, dot, actual = label.partition(".")
    if (not dot or f != function or not parameter_name(actual, name, b.checksum)
            or not declares(fields, b.handle, function, arg.function_checksum)
            or parameter_group(declarations.members, b.receiver, function) != arg.group):
        return False
    params = group_fields(declarations, arg.group, arg.slots, saved)
    expected = actual, b.checksum
    return bool(params and declares(params, arg.handle, actual, b.checksum)
                and sum(pair == expected for pair in params.values()) == 1)


def resolve(table, row, build, declarations, *, saved):
    """Return None for unrelated rows. Reject selected rows with drift or ambiguity."""
    if build not in _INDEX:
        return None
    crc = row["compatible_checksum"]
    by_path = _index(table).get(crc)
    if not by_path:
        return None
    if not is_u32(crc) or not is_u32(row["handle"]) or type(saved) is not bool:
        raise WireError("field_identity")
    hits = [b for b in by_path.get(row["group_path"], ())
            if measured(b.coverage, build, saved) and _matches(b, row, declarations, saved)]
    if len(hits) != 1:
        raise WireError("field_declaration")
    return hits[0]
