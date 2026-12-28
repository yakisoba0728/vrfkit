"""Opt-in client class metadata beside the exact replay role catalog.

The snapshot has no build label. Measured groups can establish an actor
class, never a tuning value, active duration or cast. Static references
and UI slots do not change the associations in ability_classes.
"""

from __future__ import annotations

from collections import defaultdict
from dataclasses import dataclass
from functools import cache
import math
from pathlib import Path
from typing import NamedTuple

from ability_classes import ABILITY_CLASSES, CHARACTER_CLASSES, AbilityClass
from export_scan import is_u32
import reflection_enums as enums
import reflection_schema as schema
from wire_bits import WireError

CLIENT_BUILD = None
_DIR = Path(__file__).resolve().parents[1] / "crates" / "vrfkit" / "src" / "gameplay" / "classes" / "client"
_PRIMARY = {"radiusCm", "innerRadiusCm", "widthCm", "thicknessCm", "lengthCm",
            "heightCm", "windupMs", "activeDurationMs", "fadeMs"}
_SLOTS = {"Ability1", "Ability2", "Grenade", "Passive", "Ultimate"}
_CATEGORIES = {"blind", "ground", "projectile", "smoke", "summon", "trap", "wall"}


class Evidence(NamedTuple):
    """Separate observations anywhere in this build and stream, possibly in different files."""
    opened: bool
    static_reference: bool
    slots: int | None


class Measurement(NamedTuple):
    metric: str
    value: float
    unit: str
    source_asset: str
    field: str
    additional: bool


class Tuning(NamedTuple):
    table: str
    key: str
    unit: str
    value: float


class _Groups(NamedTuple):
    opens: str
    sizes: tuple[tuple[int, str], ...]

    def slots(self, build, saved):
        hits = [n for n, mask in self.sizes if schema.measured(mask, build, saved)]
        return hits[0] if len(hits) == 1 else None

    def registered(self, path, build, declarations, saved):
        slots = self.slots(build, saved)
        if slots is None:
            return False
        fields = schema.group_fields(declarations, path, slots, saved)
        return (fields is not None and schema.declares(fields, 3, "216", 4109980037)
                and schema.declares(fields, 12, "215", 1710918439))


@dataclass(frozen=True)
class Spec:
    path: str
    agent: str
    live: AbilityClass | None
    ui_slot: str | None
    client_category: str | None
    client_ability: str | None
    blueprint: bool
    measurements: tuple[Measurement, ...]
    _groups: _Groups
    _references: str

    def measurement(self, metric, *, additional=False):
        """A unique measurement only. The full tuple preserves repeated source fields."""
        hits = [m for m in self.measurements if m.metric == metric and m.additional is additional]
        return hits[0] if len(hits) == 1 else None

    def evidence(self, build, *, saved=False):
        if build not in schema.BUILDS or type(saved) is not bool:
            return None
        return Evidence(schema.measured(self._groups.opens, build, saved),
                        schema.measured(self._references, build, saved),
                        self._groups.slots(build, saved))


def _rows(name):
    with (_DIR / f"{name}.tsv").open(encoding="utf-8") as source:
        next(source)
        if name in {"classes", "bodies"}:
            versions = next(source).removeprefix("# ").split()
            if tuple(schema.RELEASE_PREFIX + v for v in versions) != schema.BUILDS:
                raise ValueError("client table build order")
        next(source)
        for row in source:
            yield row.rstrip("\n").split("\t")


def _coverage(mask):
    if len(mask) != len(schema.BUILDS) or set(mask) - set("BCM-"):
        raise ValueError("invalid client stream mask")
    return mask


def _groups(opens, sizes):
    pairs = []
    for pair in sizes.split(",") if sizes != "-" else ():
        slots, mask = pair.split("@")
        if int(slots) <= 12 or not mask.strip("-"):
            raise ValueError("invalid actor group")
        pairs.append((int(slots), _coverage(mask)))
    return _Groups(_coverage(opens), tuple(pairs))


def _quantity(value, unit):
    number = float(value)
    if unit not in {"cm", "ms"} or not math.isfinite(number) or number < 0:
        raise ValueError("invalid client measurement")
    return number


def _measurements():
    result = defaultdict(list)
    seen = set()
    for path, name, unit, value, owner, field in _rows("measurements"):
        additional = name.startswith("+")
        if not additional:
            if name not in _PRIMARY or not name.lower().endswith(unit) or (path, name) in seen:
                raise ValueError("invalid primary measurement")
            seen.add((path, name))
        result[path].append(Measurement(name.removeprefix("+"), _quantity(value, unit), unit,
                                        path if owner == "." else owner, field, additional))
    return result


@cache
def _index():
    readings = _measurements()
    result = {}
    for path, code, slot, category, ability, blueprint, opened, refs, sizes in _rows("classes"):
        agent = path.split("/")[3]
        live = ABILITY_CLASSES.get(path)
        if (path in result or not path.endswith("_C")
                or code != ("Aggrobot" if agent == "AggroBot" else agent)
                or agent not in CHARACTER_CLASSES.values() or blueprint not in {"0", "1"}
                or (live is None) != (sizes == "-") or (slot == "-") != (ability == "-")
                or (slot == "-" and (path in readings or live is None))
                or slot not in _SLOTS | {"-"} or category not in _CATEGORIES | {"-"}):
            raise ValueError("invalid client class link")
        result[path] = Spec(path, agent, live, None if slot == "-" else slot,
                            None if category == "-" else category, None if ability == "-" else ability,
                            blueprint == "1", tuple(readings.pop(path, ())),
                            _groups(opened, sizes), _coverage(refs))
    if readings or list(result) != sorted(result) or ABILITY_CLASSES.keys() - result.keys():
        raise ValueError("incomplete client registry")
    return result


@cache
def _bodies():
    result = {}
    for path, opened, sizes in _rows("bodies"):
        if path in result or path not in CHARACTER_CLASSES:
            raise ValueError("invalid character body")
        result[path] = _groups(opened, sizes)
    if result.keys() != CHARACTER_CLASSES.keys():
        raise ValueError("missing character body")
    return result


@cache
def tuning():
    """Client tuning rows sorted by (table, key)."""
    rows = tuple(Tuning(table, key, unit, _quantity(value, unit))
                 for table, key, unit, value in _rows("tuning"))
    keys = [(r.table, r.key) for r in rows]
    if keys != sorted(set(keys)):
        raise ValueError("invalid tuning table order or duplicate entry")
    return rows


def specs():
    """All live and metadata-only classes in exact path order."""
    return tuple(_index().values())


def lookup(path):
    return _index().get(path) if isinstance(path, str) else None


def registered(path, build, declarations, *, saved=False):
    """Require both live roles in the exact measured actor group.

    For main manifests without a slot count the measured bound must be
    unique and all populated handles must fit. Checkpoints require the
    actual stream-local bound.
    """
    spec = lookup(path)
    if spec and spec.live and spec._groups.registered(path, build, declarations, saved):
        return spec
    return None


def registered_agent(path, build, declarations, *, saved=False):
    groups = _bodies().get(path) if isinstance(path, str) else None
    if groups and groups.registered(path, build, declarations, saved):
        return CHARACTER_CLASSES[path]
    return None


def opens(actors, build, declarations, *, saved=False):
    """Measured, registered opens in physical order, including dormancy wakes."""
    for actor in actors:
        if (actor["event"] == "open" and is_u32(actor["actor_net_guid"])
                and actor["actor_net_guid"]):
            spec = registered(actor["class_path"], build, declarations, saved=saved)
            if spec and schema.measured(spec._groups.opens, build, saved):
                yield actor, spec


class OpeningCode(NamedTuple):
    """Physical row ordinal and numeric observation on a registered opening actor."""
    row_index: int
    actor: dict
    spec: Spec
    property: str
    value: int


_ESCAPE = "/Game/Characters/Vampire/S0/Ability_E/Ability_Vampire_E_Escape.Ability_Vampire_E_Escape_C"


def opening_codes(records, actors, build, declarations, *, saved=False):
    """Join verified smoke and resource codes to unique opens in one packet.

    Return only matches. For independent field errors use reflection_enums.direct.
    Neither a cast nor a UI hotkey follows from this association.
    """
    def key(row):
        idx = row.get("checkpoint_index")
        coords = row["packet_id"], row["channel_index"], row["actor_net_guid"]
        if idx is not None and (not saved or not is_u32(idx)):
            return None
        if all(map(is_u32, coords)):
            return idx, *coords
        return None

    opened = {}
    for actor in actors:
        if actor["event"] == "open" and (k := key(actor)) is not None:
            opened[k] = None if k in opened else actor
    for ordinal, row in enumerate(records):
        crc = row["compatible_checksum"]
        if crc not in (enums.STATE.checksum, enums.EXTERNAL.checksum):
            continue
        actor = opened.get(key(row))
        path = row["group_path"] if crc == enums.STATE.checksum else _ESCAPE
        if actor is None or actor["class_path"] != path:
            continue
        spec = registered(path, build, declarations, saved=saved)
        if spec is None or not schema.measured(spec._groups.opens, build, saved):
            continue
        try:
            result = enums.direct(row, build, declarations, saved=saved)
        except WireError:
            continue
        if result is not None:
            yield OpeningCode(ordinal, actor, spec, *result)
