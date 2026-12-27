#!/usr/bin/env python3
"""Reconstruct per-cast utility statistics from AbilityCastsThisRound updates.

Replay sparse writes by actor. Trim nested arrays to each raw window's length,
including an empty target update with an extra zero byte. A complete cast
initializer resets omitted arrays. Check typed EffectLocations against the
raw FVector array and apply each location once.

Indices shift as casts expire. At each packet, identify a cast by player,
slot, round, time, location and its rank from the end among identical casts.
Retain later effects on that cast. Count incomplete identities separately.
A malformed window clears the actor's array until identities are supplied
again. Already emitted casts retain their last observations.

Two short-recording layouts omit targets or both effects and targets.
Report undeclared_arrays and reject writes to absent arrays.
"""

from __future__ import annotations

import math
import re
import struct
from collections import Counter, defaultdict
from functools import lru_cache
from pathlib import Path

import pyarrow.compute as pc

from atomic_io import count_lines, non_null_line, load_manifest, run_json_cli
from extract_economy import declared_members
from player_identity import manifest_subjects
from export_scan import is_u32
from wire_bits import (InputError, VALUE_COLUMNS, array_window, check_typed_column, iter_selected,
                       parse_array, require_field_keys, text_mask, valid_array_index, vector_double)

SCHEMA_VERSION = 1
GROUP = ("/Game/Characters/_Core/Comp_AbilityStatisticsReplicator."
         "Comp_AbilityStatisticsReplicator_C")
ARRAY = "AbilityCastsThisRound"
_PATH = re.compile(
    rf"^{ARRAY}\[(\d+)\]\.(?:Effects\[(\d+)\]\.(?:AffectedTargetsArray\[(\d+)\]\.)?)?"
    r"([A-Za-z]+)_\d+_[0-9A-F]{32}(?:\[(\d+)\])?$")
CAST_MEMBERS = {"Player": "player", "Slot": "slot", "Round": "round", "RoundPhase": "round_phase",
                "CastTime": "cast_time", "CastLocation": "cast_location",
                "DestroyedCount": "destroyed_count"}
EFFECT_MEMBERS = {"Statistic": "statistic", "LocalizedStat": "localized_stat", "Value": "value",
                  "Time": "time"}
TARGET_MEMBERS = {"AffectedPlayer": "affected_player", "Value": "value"}
IDENTITY = ("player", "slot", "round", "cast_time")
VECTOR_WIDTH = 192
CAST_SIGNATURE = {
    2: (ARRAY, 576266545), 3: ("Player", 1654862958), 4: ("Slot", 4228208913),
    5: ("Round", 2136933654), 6: ("RoundPhase", 2267879547), 7: ("CastTime", 3411988874),
    8: ("CastLocation", 2086392256), 9: ("EffectLocations", 4177120669),
    10: ("EffectLocations", 157437919), 12: ("DestroyedCount", 3570241064),
}
EFFECT_SIGNATURE = {
    13: ("Effects", 4212215710), 14: ("Statistic", 1046360960), 15: ("LocalizedStat", 1501442154),
    16: ("Value", 1381242086), 17: ("Time", 3277153980),
}
INITIAL_WIDTHS = {3: 328, 4: 8, 5: 32, 6: 8, 7: 32, 8: 192, 12: 32}
_COLUMNS = ["time_ms", "packet_id", "actor_net_guid", "object_net_guid", "field_name", "bit_count", "raw_bits",
            *VALUE_COLUMNS]
PROJECTIONS = {
    **dict.fromkeys(("Slot", "Round", "RoundPhase", "DestroyedCount", "Statistic", "AffectedPlayer"), "value_i64"),
    **dict.fromkeys(("Player", "CastLocation", "LocalizedStat"), "value_str"),
    **dict.fromkeys(("CastTime", "Value", "Time"), "value_f64"),
    "EffectLocations": None,
}
COUNT_KEYS = (
    "child rows", "array windows", "array windows that did not parse",
    "AffectedTargetsArray windows with a zero trailer",
    "array windows with no child rows", "EffectLocations windows",
    "EffectLocations windows with a spared empty trailer",
    "EffectLocations windows that did not decode", "EffectLocations element rows",
    "EffectLocations element rows that disagree with their window", "unrecognised member rows",
    "elements without an identity", "casts that share an identity with an older cast",
    "affected players without a subject", "player ids not in the manifest",
    "exports whose build declares no ability statistics component",
)


def _finite(value):
    """A numeric value, or None when it is non-finite like an untyped row."""
    return value if value is None or math.isfinite(value) else None


class ActorState:
    """The AbilityCastsThisRound array of one component, as replayed."""

    __slots__ = ("casts", "last_ms", "effect_writes", "location_writes")

    def __init__(self):
        self.casts: list[dict] = []
        self.last_ms = None
        # Children arrive before the parent tells us which slots are new.
        self.effect_writes = defaultdict(list)
        self.location_writes = {}

    def cast(self, index):
        while len(self.casts) <= index:
            self.casts.append({"effects": [], "locations": []})
        return self.casts[index]

    @staticmethod
    def element(items, index, template):
        while len(items) <= index:
            items.append(template())
        return items[index]


def _short_declaration(manifest, members):
    """Allow only an exact measured prefix, with no extra checkpoint members."""
    if manifest.get("replay_build") != "++Ares-Core+release-13.01":
        return False
    groups = [g for g in manifest["net_field_export_groups"] if g["path"] == GROUP]
    if len(groups) != 1:
        return False
    fields = groups[0]["fields"]
    if len(fields) != len(members) or {f["handle"] for f in fields} != set(members):
        return False
    actual = {f["handle"]: (members[f["handle"]], f["compatible_checksum"]) for f in fields}
    return actual == CAST_SIGNATURE or actual == CAST_SIGNATURE | EFFECT_SIGNATURE


def _handles(export: Path, manifest: dict) -> dict:
    members = declared_members(export, manifest, "Comp_AbilityStatisticsReplicator_C")
    if not members:
        return None  # the build has no such component: no casts, counted
    wanted = {"Effects", "AffectedTargetsArray", "EffectLocations"}
    by_name = defaultdict(list)
    for handle, name in sorted(members.items()):
        if name in wanted:
            by_name[name].append(handle)
    if not by_name["AffectedTargetsArray"] and _short_declaration(manifest, members):
        return {"effects": 13 if by_name["Effects"] else None, "targets": None, "locations": 9, "location": 10}
    for name in ("Effects", "AffectedTargetsArray"):
        if len(by_name[name]) != 1:
            raise ValueError(f"the export declares {len(by_name[name])} {name} handles, not 1")
    if len(by_name["EffectLocations"]) != 2:
        raise ValueError("the export does not declare EffectLocations as an array and its element")
    main = {f["handle"]: (members.get(f["handle"]), f["compatible_checksum"])
            for group in manifest["net_field_export_groups"] if group["path"] == GROUP for f in group["fields"]}
    initial = all(main.get(h) == pair for h, pair in (CAST_SIGNATURE | {13: EFFECT_SIGNATURE[13]}).items())
    return {"effects": by_name["Effects"][0], "targets": by_name["AffectedTargetsArray"][0], "initial": initial,
            "locations": by_name["EffectLocations"][0],
            "location": by_name["EffectLocations"][1]}


def _apply_counts(state: ActorState, raw: bytes, bit_count: int, handles: dict, at=None) -> int:
    """Apply declared lengths atomically. Return the number of target trailers."""
    capacity, _, leaves = parse_array(raw, bit_count, canonical=True)
    nested = []
    initializers = defaultdict(dict)
    located = {}
    trailers = 0
    for index, handle, width, payload in leaves:
        if handles["targets"] is None and handle not in (3, 4, 5, 6, 7, 8, 9, 12, handles["effects"]):
            raise ValueError("undeclared cast member in short 13.01 layout")
        if handles.get("initial") and handle in INITIAL_WIDTHS:
            initializers[index][handle] = width
        if handle == handles.get("locations"):
            located[index] = payload, width
        if handle != handles["effects"]:
            continue
        effects, _, effect_leaves = parse_array(payload, width, canonical=True)
        targets = []
        for effect_index, effect_handle, effect_width, effect_payload in effect_leaves:
            if handles["targets"] is None and effect_handle not in (14, 15, 16, 17):
                raise ValueError("undeclared effect member in short 13.01 layout")
            if effect_handle == handles["targets"]:
                (target_count, _, _), extra = nested_window(effect_payload, effect_width)
                trailers += extra
                targets.append((effect_index, target_count))
        nested.append((index, effects, targets))
    for index, window in located.items():
        if index in state.location_writes and state.location_writes[index][:2] != window:
            raise InputError("effect location window disagrees with its parent")
    # A complete initializer can replace an occupied position in place.
    explicit = {index for index, _, _ in nested}
    for index, widths in initializers.items():
        if index >= len(state.casts) or widths != INITIAL_WIDTHS:
            continue
        # Rebuild the entire branch from this window's children. A target
        # capacity on its own supplies neither a player nor a value.
        state.casts[index]["effects"] = state.effect_writes[index] if index in explicit else []
        cast = state.casts[index]
        cast.pop("location_writers", None)
        if index not in located or index not in state.location_writes:
            cast["locations"].clear()
        else:
            changed = state.location_writes[index][2]
            cast["locations"] = [point if j in changed else None for j, point in enumerate(cast["locations"])]
    if at is not None:
        for index, (_, _, changed) in state.location_writes.items():
            if index < len(state.casts):
                cast = state.casts[index]
                prior = cast.get("location_writers", [])
                size = len(cast["locations"])
                sources = prior[:size] + [None] * (size - len(prior))
                for j, point in enumerate(cast["locations"]):
                    if point is None:
                        sources[j] = None
                    elif j in changed:
                        sources[j] = at["physical_row_ordinal"], index
                cast["location_writers"] = sources
    state.location_writes.clear()
    state.effect_writes.clear()
    del state.casts[capacity:]
    for index, effects, targets in nested:
        if index < len(state.casts):
            cast = state.casts[index]
            del cast["effects"][effects:]
            for effect_index, count in targets:
                if effect_index < len(cast["effects"]):
                    del cast["effects"][effect_index]["targets"][count:]
    return trailers


def nested_window(raw, width, allowed=None):
    """Only an empty nested delta with a one-byte capacity can carry a spare zero."""
    parsed, extra = array_window(raw, width, allowed, canonical=True)
    if extra and (width != 24 or parsed[1]):
        raise InputError("invalid ability array trailer")
    return parsed, extra


def _apply_location_row(state: ActorState, index: int, row: dict, handles: dict, counts: Counter) -> None:
    counts["EffectLocations windows"] += 1
    changed_indices = set()
    state.location_writes[index] = row["raw_bits"], row["bit_count"], changed_indices
    try:
        (capacity, changed, leaves), extra = nested_window(row["raw_bits"], row["bit_count"], {handles["location"]})
        if changed != len(leaves):
            raise InputError("missing EffectLocations element")
    except InputError:
        # Without the shape we cannot tell which prior coordinates still hold.
        if index < len(state.casts):
            state.casts[index]["locations"].clear()
        counts["EffectLocations windows that did not decode"] += 1
        return
    counts["EffectLocations windows with a spared empty trailer"] += extra
    locations = state.cast(index)["locations"]
    del locations[capacity:]
    locations.extend([None] * (capacity - len(locations)))
    # If one changed element is malformed, do not publish a partial update.
    decoded = []
    for element, _, width, payload in leaves:
        point = struct.unpack("<ddd", payload) if width == VECTOR_WIDTH else None
        if point is None or not all(map(math.isfinite, point)):
            for changed_index, _, _, _ in leaves:
                locations[changed_index] = None
            counts["EffectLocations windows that did not decode"] += 1
            return
        decoded.append((element, point))
    for element, point in decoded:
        locations[element] = point
        changed_indices.add(element)


def _element_agrees(state: ActorState, cast: int, element: int, row: dict) -> bool:
    """Whether a typed `EffectLocations[element]` row is the window's element: the
    same 192 bits, and a `value_str` that reads as those three doubles."""
    locations = state.casts[cast]["locations"] if cast < len(state.casts) else []
    if element >= len(locations) or locations[element] is None or row["value_str"] is None:
        return False
    raw = row["raw_bits"]
    if raw != struct.pack("<3d", *locations[element]):
        return False
    _, status = vector_double(row["value_str"], raw, row["bit_count"])
    return status == "typed"


def _write(state: ActorState, match, row: dict, counts: Counter) -> None:
    cast_i, effect_i, target_i, member, _element = match.groups()
    cast = state.cast(int(cast_i))
    if effect_i is None:
        key = CAST_MEMBERS.get(member)
        if key is None:
            counts["unrecognised member rows"] += 1
            return
        if key == "cast_location":
            # Keep the typed-only identity rule. A contradictory window
            # cannot corroborate the reported cast position.
            text = row["value_str"]
            cast[key] = None if text is None else vector_double(text, row["raw_bits"], row["bit_count"])[0]
        elif key == "player":
            cast[key] = row["value_str"]
        else:
            cast[key] = _finite(row["value_f64"]) if key == "cast_time" else row["value_i64"]
        return
    effect = ActorState.element(cast["effects"], int(effect_i), lambda: {"targets": []})
    fresh = ActorState.element(state.effect_writes[int(cast_i)], int(effect_i), lambda: {"targets": []})
    if target_i is None:
        key = EFFECT_MEMBERS.get(member)
        if key is None:
            counts["unrecognised member rows"] += 1
            return
        if key in ("value", "time"):
            effect[key] = _finite(row["value_f64"])
        else:
            effect[key] = row["value_i64"] if key == "statistic" else row["value_str"]
        fresh[key] = effect[key]
        return
    key = TARGET_MEMBERS.get(member)
    if key is None:
        counts["unrecognised member rows"] += 1
        return
    target = ActorState.element(effect["targets"], int(target_i), dict)
    target[key] = row["value_i64"] if key == "affected_player" else _finite(row["value_f64"])
    ActorState.element(fresh["targets"], int(target_i), dict)[key] = target[key]


def _observe_locations(entry, cast, at):
    # A cast can move into a position whose coordinates were written for
    # another cast. Its association with that write begins at the move.
    history = entry.setdefault("location_history", {})
    sources = entry["location_sources"] = []
    writers = cast.get("location_writers", ())
    for j, point in enumerate(cast["locations"]):
        if point is None:
            sources.append(None)
            continue
        if j >= len(writers) or writers[j] is None:
            raise InputError("cast position without an observed location write")
        observation = history.setdefault((j, point), {"first_source": at})
        if observation.get("writer") != writers[j]:
            observation.update(writer=writers[j], last_source=at)
        sources.append(observation["last_source"])


def _snapshot(actor: int, state: ActorState, seen: dict, counts: Counter, at=None) -> None:
    """Record every identified cast of the array as it stands now."""
    by_base = defaultdict(list)
    for index, cast in enumerate(state.casts):
        if any(cast.get(key) is None for key in IDENTITY):
            counts["elements without an identity"] += 1
            continue
        base = (actor, cast["player"], cast["round"], cast["slot"], cast["cast_time"],
                cast.get("cast_location"))
        by_base[base].append(cast)
    for base, casts in by_base.items():
        for rank, cast in enumerate(reversed(casts)):  # position from the array end
            key = (*base, rank)
            entry = seen.get(key)
            if entry is None:
                entry = seen[key] = {"first_ms": state.last_ms}
                counts["casts that share an identity with an older cast"] += rank > 0
            if at is not None:
                entry.setdefault("first_source", at)
                _observe_locations(entry, cast, at)
            entry["last_ms"] = state.last_ms
            entry["cast"] = {"player": cast["player"], "slot": cast["slot"], "round": cast["round"],
                             "round_phase": cast.get("round_phase"), "cast_time": cast["cast_time"],
                             "cast_location": cast.get("cast_location"),
                             "destroyed_count": cast.get("destroyed_count"),
                             "locations": list(cast["locations"]),
                             "effects": [{**effect, "targets": [dict(t) for t in effect["targets"]]}
                                         for effect in cast["effects"]]}


def _mask(batch):
    return pc.and_(text_mask(batch, "group_path", pc.equal, GROUP),
                   text_mask(batch, "field_name", pc.starts_with, ARRAY))


def _apply_window(state: ActorState, row: dict, handles: dict, counts: Counter, at=None) -> bool:
    """Apply a raw array window's lengths; False when it does not parse."""
    counts["array windows"] += 1
    try:
        trailers = _apply_counts(state, row["raw_bits"], row["bit_count"], handles, at)
    except InputError:
        if handles["targets"] is None:
            raise ValueError("cannot verify the short 13.01 layout against its raw window") from None
        counts["array windows that did not parse"] += 1
        return False
    counts["AffectedTargetsArray windows with a zero trailer"] += trailers
    return True


@lru_cache(maxsize=512)
def _member_path(name):
    """Only the declaration path repeats. A match never retains a cast value."""
    match = _PATH.fullmatch(name)
    if match and any(not valid_array_index(i) for i in match.group(1, 2, 3, 5) if i is not None):
        raise InputError("invalid AbilityCastsThisRound member index")
    return match


def _apply_member(state: ActorState, row: dict, handles: dict, counts: Counter) -> bool:
    """Replay one named member row; True when it is a changed member (a child row)."""
    match = _member_path(row["field_name"])
    if match is None:
        counts["unrecognised member rows"] += 1
        return False
    if match.group(5) is not None:
        # A typed element of an EffectLocations window (never a scalar member).
        if match.group(4) != "EffectLocations" or match.group(2) is not None:
            counts["unrecognised member rows"] += 1
            return False
        check_typed_column(row, "value_str", "cast member projection")
        counts["EffectLocations element rows"] += 1
        counts["EffectLocations element rows that disagree with their window"] += not \
            _element_agrees(state, int(match.group(1)), int(match.group(5)), row)
        return False
    if match.group(4) in PROJECTIONS:
        check_typed_column(row, PROJECTIONS[match.group(4)], "cast member projection")
    counts["child rows"] += 1
    if match.group(4) == "EffectLocations" and match.group(2) is None:
        _apply_location_row(state, int(match.group(1)), row, handles, counts)
    else:
        _write(state, match, row, counts)
    return True


def _replay(export: Path, handles: dict, counts: Counter, collect, *, observations=False) -> dict:
    """{cast key: {first_ms, last_ms, cast}} of every cast the component ever held."""
    states, seen, current, children = defaultdict(ActorState), {}, None, 0

    def close(key):
        if key is not None:
            state = states[key[0]]
            if not observations:
                _snapshot(key[0], state, seen, counts)
            elif children:
                raise InputError("cast updates without a closing parent")
            state.effect_writes.clear()
            state.location_writes.clear()

    last = {}
    for ordinal, row in iter_selected(export / "fields.parquet", [*_COLUMNS, "group_path"], _mask, collect=collect):
        if handles is None:
            raise ValueError("the export has AbilityCastsThisRound rows but declares no "
                             "Comp_AbilityStatisticsReplicator_C group")
        obj = row.setdefault("object_net_guid", None)
        require_field_keys(ordinal, row)
        actor = row["actor_net_guid"]
        time, packet = row["time_ms"], row["packet_id"]
        key = actor, packet
        if not actor or obj == 0:
            raise InputError("invalid ability statistics component")
        if actor in last:
            previous, ms, p = last[actor]
            if obj != previous:
                raise InputError("ambiguous ability statistics component")
            if time < ms or packet < p:
                raise InputError("ability statistics updates out of order")
        last[actor] = obj, time, packet
        row.setdefault("value_bool", None)  # Optional on reduced field projections.
        if key != current:
            close(current)
            current, children = key, 0
        state = states[actor]
        state.last_ms = time
        name = row["field_name"]
        if handles["targets"] is None and (".AffectedTargetsArray" in name or
                                           (handles["effects"] is None and ".Effects" in name)):
            raise ValueError("undeclared child in short 13.01 layout")
        if name != ARRAY:
            children += _apply_member(state, row, handles, counts)
            continue
        check_typed_column(row, None, "cast array projection")
        if not children and is_u32(row["bit_count"]) and row["bit_count"] > 16:
            counts["array windows with no child rows"] += 1
        children = 0
        at = {"time_ms": time, "packet_id": packet, "physical_row_ordinal": ordinal} if observations else None
        if not _apply_window(state, row, handles, counts, at):
            del states[actor]
        elif observations:
            _snapshot(actor, state, seen, counts, at)
    close(current)
    return seen


def _effect_record(effect: dict, subjects: dict, counts: Counter) -> dict:
    targets = []
    for target in effect["targets"]:
        guid = target.get("affected_player")
        subject = subjects.get(guid)
        counts["affected players without a subject"] += subject is None
        targets.append({"player_state_net_guid": guid, "subject": subject, "value": target.get("value")})
    return {**{key: effect.get(key) for key in ("statistic", "localized_stat", "value", "time")},
            "affected_targets": targets}


def _cast_record(actor: int, entry: dict, subjects: dict, counts: Counter) -> dict:
    cast = entry["cast"]
    if cast["player"] not in set(subjects.values()):
        counts["player ids not in the manifest"] += 1
    where = cast["cast_location"]
    effects = [_effect_record(effect, subjects, counts) for effect in cast["effects"]]
    return {
        "component_actor_net_guid": actor, "player_uuid": cast["player"],
        **{key: cast[key] for key in ("slot", "round", "round_phase", "cast_time")},
        **{f"cast_{axis}": where[i] if where else None for i, axis in enumerate("xyz")},
        "destroyed_count": cast["destroyed_count"], "effects": effects,
        "effect_locations": [None if v is None else {"x": v[0], "y": v[1], "z": v[2]}
                             for v in cast["locations"]],
        "first_seen_ms": entry["first_ms"], "last_seen_ms": entry["last_ms"]}


def _summary(casts: list) -> dict:
    stats = Counter(e["localized_stat"] for c in casts for e in c["effects"])
    return {"casts": len(casts), "effects": sum(len(c["effects"]) for c in casts),
            "affected_targets": sum(len(e["affected_targets"]) for c in casts for e in c["effects"]),
            "effect_locations": sum(len(c["effect_locations"]) for c in casts),
            "players": len({c["player_uuid"] for c in casts}),
            "effects_by_localized_stat": dict(sorted(stats.items(), key=lambda kv: str(kv[0])))}


def build(export: Path) -> dict:
    return _build(export)


def _build(export: Path, *, collect=(), observations=False) -> dict:
    manifest = load_manifest(export)
    handles = _handles(export, manifest)  # None when the build has no component
    subjects = manifest_subjects(manifest)
    counts = Counter(dict.fromkeys(COUNT_KEYS, 0))
    counts["exports whose build declares no ability statistics component"] = int(handles is None)
    seen = _replay(export, handles, counts, collect, observations=observations)
    casts = []
    for key in sorted(seen, key=lambda k: (str(k[1]), k[2], k[4], k[3], k[0], k[6])):
        entry = seen[key]
        item = _cast_record(key[0], entry, subjects, counts)
        if observations:
            item.update(first_source=entry["first_source"], location_sources=entry["location_sources"],
                        location_history=[{"location_index": j, "position": dict(zip("xyz", point)),
                                           "first_source": obs["first_source"]}
                                          for (j, point), obs in entry["location_history"].items()])
        casts.append(item)
    result = {"schema_version": SCHEMA_VERSION, "build": manifest.get("replay_build"),
              "casts": casts, "summary": _summary(casts), "counts": {k: counts[k] for k in COUNT_KEYS}}
    if handles is not None and handles["targets"] is None:
        result["undeclared_arrays"] = (["Effects"] if handles["effects"] is None else []) + ["AffectedTargetsArray"]
    return result


def summarize(document: dict, out: Path):
    s = document["summary"]
    if "undeclared_arrays" in document:
        yield "  not declared in this export: " + ", ".join(document["undeclared_arrays"])
    yield (f"{s['casts']} cast(s) by {s['players']} player(s): {s['effects']} effect(s), "
           f"{s['affected_targets']} affected target(s), {s['effect_locations']} effect location(s)")
    yield from count_lines(document["counts"])
    yield f"  effects by localized stat: {s['effects_by_localized_stat']}"
    yield non_null_line(document["casts"], ("player_uuid", "slot", "round", "round_phase", "cast_time",
                                             "cast_x", "destroyed_count"))
    yield f"wrote {out}"


def main(argv=None) -> int:
    return run_json_cli(__doc__, build, summarize, argv, sources=[Path(__file__)])


if __name__ == "__main__":
    raise SystemExit(main())
