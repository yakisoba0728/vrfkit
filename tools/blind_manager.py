"""Read ActiveBlinds in its own declaration and actor population.

Older exports may omit changed leaves for indexed sources. Offsets refer
to the parent. Keep readable array syntax separate from the measured shape.
"""
from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

from ability_lineage import Position
from combat_reports import COORDS, _typed
from continuous_effects import INDEXED_SOURCE, PREFIX, SOURCE_FIRST
import continuous_values as payload
from inventory_slots import BUILDS, reference
from wire_bits import ExactBits, MAX_ELEMENTS, WireError, field_scope, same_array_source, same_coordinates, valid_window

GROUP = "/Script/ShooterGame.BlindManagerComponent"
GLOBAL_13_11 = PREFIX + "13.11"
COLUMNS = [*COORDS, "field_name", "handle", "compatible_checksum", "bit_count", "raw_bits",
           "value_i64", "value_bool", "value_f64", "value_str"]
COMPONENT = "BlindManagerComponent"
ARRAY = "ActiveBlinds"
LONGEST = "LongestActiveBlindDuration"
UNOBSERVED = {PREFIX + n for n in ("12.10", "12.11", "13.00")}
MEMBERS = {
    2: (ARRAY, 3853965310), 3: ("BlindId", 2836858544), 4: ("EffectID", 3321413110),
    5: ("SourceID", 4130766059), 6: ("bLocalEffect", 2802682995), 7: ("bTransient", 815378154),
    8: ("InitialDuration", 1370668337), 9: ("StartNetMovementTime", 2358118895),
    10: ("BlindConfig", 4121438116), 11: ("CausingActor", 2370661694),
    13: (LONGEST, 3668710569),
}
KEYS = frozenset(MEMBERS[h][0] for h in range(3, 12))


def window(i, row):
    """Preserve coordinates without copying unrelated payloads on a rejected route."""
    return {"physical_row_ordinal": i, **{k: row.get(k) for k in (
        "checkpoint_index", *COORDS, "field_name", "handle", "compatible_checksum", "bit_count")}}


def _fourth_append(changed, leaves):
    if leaves is None:
        # Decoder.array already checked each member and its wire order.
        if not isinstance(changed, dict) or changed.keys() != {3}:
            return False
        slot = changed[3]
        return slot.keys() == KEYS and bool(slot["CausingActor"]["value"])
    if changed != 1 or [(j, h) for j, h, *_ in leaves] != [(3, h) for h in range(3, 12)]:
        return False
    try:
        for _, handle, width, data in leaves:
            _, value = _member(MEMBERS[handle][0], data, width, False)
            if handle == 11 and not value:
                return False
    except WireError:
        return False
    return True


def shape_issue(size, changed, extra_zero, *, build=None, leaves=None):
    """Only global 13.11 has a measured fourth slot, as one complete append."""
    if size > 3 and not (size == 4 and build == GLOBAL_13_11 and _fourth_append(changed, leaves)):
        return "blind_profile_capacity"
    if (size > 0 and not changed) != extra_zero:
        return "blind_profile_extra_zero" if extra_zero else "blind_profile_missing_zero"
    return None


def _member(name, raw, width, indexed):
    window = {"raw_bits": raw, "bit_count": width, "value_i64": None, "value_str": None,
              "value_f64": None, "value_bool": None}
    if name == "BlindId":
        return "value_i64", payload.scalar(window, "<I", "value_i64")
    if name == "EffectID":
        number = payload.scalar(window, "<q", "value_i64")
        if number <= 0:
            raise WireError("blind_effect_id")
        return "value_i64", number
    if name == "SourceID":
        return "value_str", payload.source(window, indexed)
    if name in ("bLocalEffect", "bTransient"):
        if payload.small(window, 1, "value_bool"):
            raise WireError("blind_effect_flag")
        return "value_bool", False
    if name in ("InitialDuration", "StartNetMovementTime"):
        seconds = payload.scalar(window, "<f", "value_f64")
        if name == "InitialDuration" and seconds <= 0:
            raise WireError("blind_duration")
        if name == "StartNetMovementTime" and (seconds < 0 or (seconds * 128) % 1):
            raise WireError("blind_clock")
        return "value_f64", seconds
    guid = reference(raw, width)
    if name == "BlindConfig":
        if width != 16 or not guid & 1:
            raise WireError("blind_config")
    elif width not in (8, 16, 24) or guid & 1:
        raise WireError("blind_causer")
    return "value_i64", guid


def _check_child(parent, pair, j, h, name, raw, width, key, value):
    i, row = pair
    if (not same_array_source(row, parent)
            or row["field_name"] != f"{ARRAY}[{j}].{name}" or row["handle"] != h
            or row["compatible_checksum"] is not None or not valid_window(row["raw_bits"], row["bit_count"], width)
            or row["raw_bits"] != raw):
        raise WireError("blind_child")
    _typed(row, key)
    if row[key] != value:
        raise WireError("blind_child_value")
    return i


class Decoder:
    def __init__(self, build, declared, registry, actors, *, checkpoint_index=None, slots=None):
        self.registry, self.actors = registry, actors
        self.scope = checkpoint_index
        self.fields = MEMBERS.copy()
        if build in SOURCE_FIRST:
            self.fields[4], self.fields[5] = self.fields[5], self.fields[4]
        self.indexed = build in INDEXED_SOURCE
        self.valid = (build in BUILDS - UNOBSERVED and declared.get(GROUP) == self.fields
                      and slots == (15 if self.scope is not None else None))

    def _component(self, row, handle):
        a, obj = row["actor_net_guid"], row["object_net_guid"]
        if obj and obj == a:
            raise WireError("blind_component")
        if (not self.valid or not field_scope(row, self.scope) or not same_coordinates(row, row)
                or row["group_path"] != GROUP or row["handle"] != handle
                or self.fields[handle] != (row["field_name"], row["compatible_checksum"])):
            raise WireError("blind_declaration")
        if (not self.actors.on_channel(row) or a & 1 or not obj or obj & 1
                or self.registry.get(obj) != (COMPONENT, a)):
            raise WireError("blind_component")

    def duration(self, row):
        self._component(row, 13)
        _typed(row, "value_f64")
        value = payload.scalar(row, "<f", "value_f64")
        if value < 0:
            raise WireError("blind_longest")
        return value

    def array(self, rows):
        if not rows or any(i != rows[0][0] + k for k, (i, _) in enumerate(rows)):
            raise WireError("blind_sequence")
        _, parent = rows[-1]
        self._component(parent, 2)
        _typed(parent, None)
        bits = ExactBits(parent["raw_bits"], parent["bit_count"])
        bits.check_padding("blind_padding")
        size = bits.packed()
        if size > MAX_ELEMENTS:
            raise WireError("blind_size")
        writes = {}
        previous = -1
        children = iter(rows[:-1])
        while code := bits.packed():
            j = code - 1
            if j <= previous or j >= size:
                raise WireError("blind_index")
            previous = j
            patch = writes[j] = {}
            last = 2
            while slot := bits.packed():
                h = slot - 1
                if h <= last or h > 11:
                    raise WireError("blind_member")
                last = h
                name = self.fields[h][0]
                width = bits.packed()
                if not 1 <= width <= 297:
                    raise WireError("blind_width")
                start = bits.pos
                raw = bits.take_bytes(width)
                key, value = _member(name, raw, width, self.indexed)
                ordinal = None
                # Older indexed sources may carry only the parent. When
                # children exist they must cover the complete delta.
                if not self.indexed or len(rows) > 1:
                    child = next(children, None)
                    if child is None:
                        raise WireError("blind_missing_child")
                    ordinal = _check_child(parent, child, j, h, name, raw, width, key, value)
                patch[name] = {"value": value, "start_bit": start, "bit_count": width,
                               "handle": h, "row_ordinal": ordinal}
            if not patch:
                raise WireError("blind_empty_item")
        if next(children, None) is not None:
            raise WireError("blind_extra_child")
        extra = not writes and bits.remaining() == 8
        if extra and bits.read(8):
            raise WireError("blind_trailer")
        bits.finish()
        return {"size": size, "writes": writes, "extra_zero": extra}


@dataclass(frozen=True, slots=True)
class Command:
    """One unique EffectManager call on the same recipient before an array endpoint."""
    first: Position
    last_row: int
    movement_time: float | None
    difference_ticks: int | None


@dataclass(frozen=True, slots=True)
class Interval:
    """Recipient membership. Never extend this through a lost delta or nominal expiry."""
    first: Position
    last: Position
    end: Position | None
    invalidated_at: int | None
    moves: int
    causer_clear: Position | None
    blind_id: int
    effect_id: int
    source_id: str
    local: bool
    transient: bool
    config: int
    causer: int
    causer_path: str | None
    duration: float
    start_net_movement_time: float
    play: Command | None
    stop: Command | None
    final_location: tuple[float, float, float] | None

    def causer_at_row(self, row: int) -> int | None:
        """A zero means an observed clear. None means membership is unproved."""
        if (row < self.first.row or self.end and row >= self.end.row
                or self.invalidated_at is not None and row >= self.invalidated_at):
            return None
        return 0 if self.causer_clear and row >= self.causer_clear.row else self.causer


@dataclass(frozen=True, slots=True)
class Evidence:
    windows: int
    intervals: tuple[Interval, ...]
    refused: tuple[tuple[int, str], ...]

    def departures(self):
        return ((i, e.end) for i, e in enumerate(self.intervals) if e.end is not None)

    def for_recipient(self, actor: int):
        return ((i, e) for i, e in enumerate(self.intervals) if e.first.actor == actor)


def _interval(entry, at, roster, calls, effects, rule):
    def boundary(key):
        value = entry[key]
        return at[value["parent_row_ordinal"]] if value else None

    v = entry["values"]
    source = roster.actors.at(v["CausingActor"], entry)
    path = source["class_path"] if source and rule and source["class_path"] in rule.causers else None
    link = effects.connect(entry, rule if path else None)

    def command(key, delta):
        row = link[key]
        if row is None:
            return None
        call = calls[row]
        return Command(Position.read(row, call), call["last_row_ordinal"],
                       call["event"]["movement_time"], link[delta])

    return Interval(at[entry["first_parent_ordinal"]], at[entry["last_parent_ordinal"]],
                    boundary("end"), entry["invalidated_at"], entry["moves"], boundary("causer_clear"),
                    v["BlindId"], v["EffectID"], v["SourceID"], v["bLocalEffect"], v["bTransient"],
                    v["BlindConfig"], v["CausingActor"], path, v["InitialDuration"], v["StartNetMovementTime"],
                    command("play_row", "start_difference"), command("stop_row", "stop_difference"),
                    tuple(link["location"]) if link["location"] is not None else None)


def evidence(export: Path | str, *, roster=None) -> Evidence:
    """Read main-stream updates and unique earlier play and stop witnesses.

    Checks independent of the departure include effect identity, original
    configuration and live causing class. A missing command leaves the
    observed array removal intact. Saved populations are never mixed in.
    """
    # The higher-level readers import this module for their scalar decoder.
    import blind_assets
    import blind_effects
    import blind_populations
    import combat_stream

    export = Path(export)
    roster = roster if roster is not None else combat_stream.roster(export)
    population = blind_populations.main_stream(export, roster)
    effects = blind_effects.Effects.read(export, roster, population.entries)
    calls = {call["first_row_ordinal"]: call for call in effects.calls}
    positions = {w["last_row_ordinal"]: Position.read(w["last_row_ordinal"], w)
                 for w in population.writes if w["kind"] == "array" and w["status"] == "decoded"}
    intervals = tuple(_interval(e, positions, roster, calls, effects, blind_assets.CONFIGS.get(e["config_path"]))
                      for e in population.entries)
    refused = tuple((w["last_row_ordinal"], w["status"]) for w in population.writes if w["status"] != "decoded")
    return Evidence(len(positions), intervals, refused)
