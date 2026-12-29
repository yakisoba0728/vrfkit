"""Resolve framed properties and RPC arguments against live and measured declarations."""
from __future__ import annotations

import re
from collections import defaultdict
from functools import cache
from typing import NamedTuple

from ..wire import InputError, WireError, is_u32
from . import _catalog
from ._catalog import BUILDS
from .property_ids import compatible_checksum
from .parameters import CACHE
from .replication_schema import Declarations

_INDEX = {name: i for i, name in enumerate(BUILDS)}
_KEYS = ("checksum", "name", "kind", "receiver", "owner", "handle", "slots", "function_crc",
         "argument_group", "argument_handle", "argument_slots", "coverage")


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
        return self.receiver if self.argument is None else self.argument.group

    @property
    def field_handle(self):
        return self.handle if self.argument is None else self.argument.handle


def _table(name):
    if not isinstance(name, str) or not name.isidentifier():
        raise InputError("invalid reflection table name")
    try:
        return _catalog.load().tables[f"data/reflection/{name}.tsv"]
    except (KeyError, FileNotFoundError) as exc:
        raise InputError("unavailable reflection table") from exc


def rows(name):
    for record in _table(name).records:
        yield list(record)


def measured(coverage, build, saved):
    index = _INDEX.get(build)
    return (type(saved) is bool and index is not None and isinstance(coverage, str)
            and len(coverage) == len(BUILDS) and coverage[index] in ("BC" if saved else "BM"))


def _index_value(text):
    if not text.isascii() or not text.isdigit() or len(text) > 10 or not is_u32(int(text)):
        raise InputError("invalid declaration coordinate")
    return int(text)


def _coordinate(handle, count):
    slot, slots = _index_value(handle), _index_value(count)
    if slot >= slots:
        raise InputError("coordinate outside reflection group")
    return slot, slots


def _entry(values):
    checksum, label, kind, path, owner, slot, count, fn, params, member, size, mask = values
    arg = None
    if params == "-":
        if (fn, member, size) != ("-", "-", "-"):
            raise InputError("incomplete RPC argument")
    else:
        arg = Argument(_index_value(fn), params, *_coordinate(member, size))
        if not path.endswith(CACHE) or "." not in label or not params.endswith(":" + label.partition(".")[0]):
            raise InputError("invalid function declaration")
    if owner not in ("actor", "component"):
        raise InputError("invalid declaration owner")
    return Binding(_index_value(checksum), label, kind, path, owner == "component", *_coordinate(slot, count), arg, mask)


@cache
def _index(table):
    if _table(table).columns != _KEYS:
        raise InputError("not a reflection signature table")
    index = {}
    for values in rows(table):
        b = _entry(values)
        index.setdefault(b.checksum, defaultdict(list))[b.receiver].append(b)
    return index


def bindings(table, build, checksum, *, saved):
    for entries in _index(table).get(checksum, {}).values():
        yield from (b for b in entries if measured(b.coverage, build, saved))


def owned(row, component):
    actor, obj = row.get("actor_net_guid"), row.get("object_net_guid")
    if not is_u32(actor) or actor == 0 or "object_net_guid" not in row:
        return False
    return is_u32(obj) and obj not in (0, actor) if component else obj is None


def group_fields(declarations: Declarations, path, slots, saved):
    members = declarations.members.get(path)
    size = declarations.slots.get(path)
    if members is None or (size is None and saved) or (size is not None and (not is_u32(size) or slots != size)):
        return None
    return members if all(is_u32(h) and h < slots for h in members) else None


def parameter_group(members, receiver, function):
    direct = receiver.removesuffix(CACHE) + ":" + function
    if direct in members:
        return direct
    options = [path for path in members if path.endswith(":" + function)]
    return options[0] if len(options) == 1 else None


def declares(fields, h, name, crc):
    expected = fields.get(h)
    return expected == (name, crc) and is_u32(expected[1])


def spelling(actual, name, fingerprint):
    if fingerprint is None:
        return actual == name
    prefix = name.removesuffix("*")
    return (prefix != name and isinstance(actual, str) and actual.startswith(prefix)
            and re.fullmatch("[0-9a-fA-F]{32}", actual[len(prefix):]) is not None
            and compatible_checksum(actual, "TArray") == fingerprint)


@cache
def _spellings():
    signatures = {}
    for identity, fingerprint in rows("spellings"):
        checksum = _index_value(identity)
        if checksum in signatures:
            raise InputError("duplicate generated argument")
        signatures[checksum] = _index_value(fingerprint)
    return signatures


def parameter_name(actual, expected, crc):
    if not expected.endswith("*"):
        return actual == expected
    fingerprint = _spellings().get(crc)
    return fingerprint is not None and spelling(actual, expected, fingerprint)


def _accept(b, row, declarations, saved):
    field = row.get("field_name")
    if row["handle"] != b.handle or not isinstance(field, str) or not owned(row, b.component):
        return False
    declared = group_fields(declarations, b.receiver, b.slots, saved)
    if not declared:
        return False
    argument = b.argument
    if argument is None:
        return field == b.name and declares(declared, b.handle, field, b.checksum)
    method, expected = b.name.split(".", 1)
    fn, sep, actual = field.partition(".")
    if not (sep and fn == method and parameter_name(actual, expected, b.checksum)
            and declares(declared, b.handle, fn, argument.function_checksum)
            and parameter_group(declarations.members, b.receiver, fn) == argument.group):
        return False
    parameters = group_fields(declarations, argument.group, argument.slots, saved)
    return bool(parameters and declares(parameters, argument.handle, actual, b.checksum)
                and list(parameters.values()).count((actual, b.checksum)) == 1)


def resolve(table, row, build, declarations: Declarations, *, saved) -> Binding | None:
    """Ignore unrelated checksums. A selected field must have one complete witness."""
    if build not in _INDEX:
        return None
    checksum = row.get("compatible_checksum")
    groups = _index(table).get(checksum)
    if not groups:
        return None
    if not is_u32(checksum) or not is_u32(row.get("handle")) or type(saved) is not bool:
        raise WireError("field_identity")
    matches = [b for b in groups.get(row.get("group_path"), ())
               if measured(b.coverage, build, saved) and _accept(b, row, declarations, saved)]
    if len(matches) != 1:
        raise WireError("field_declaration")
    return matches[0]
