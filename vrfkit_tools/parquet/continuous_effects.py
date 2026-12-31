"""Continuous-effect RPCs and initial state share tags, identity and manager validation."""
from __future__ import annotations

import math
import struct
from collections import Counter, defaultdict
from typing import NamedTuple

from ..wire import (ExactBits, InputError, WireError, check_effect_pairs, check_typed_column, field_scope, parse_array,
                    require_vector_double, same_array_source, same_coordinates, valid_window)
from ._io import loads
from .effect_signals import BOT, CLOUD, SLOW, before
from .export_scan import character_asset, release_builds
from .field_projection import check_array
from .inventory_slots import BUILDS, LEGACY, reference
from .movement_evidence import Position
from .parameters import CACHE, TAGS, class_package, fname, parameters, ref, scalar, small, transform
from .reader import match_labels

BASE = "/Script/ShooterGame.EffectManagerComponent"
CNC = BASE + CACHE
ROOT = "ServerActiveEffects"
PLAY = "MulticastPlayContinuousEffect"
CLIENT, STOP = PLAY + "FromClient", "MulticastStopContinuousEffect"
CLIENT_ARGS = "/Script/ShooterGame.AresEquippable:" + CLIENT
SOURCE_FIRST = LEGACY | release_builds("12.04")
INDEXED = SOURCE_FIRST | release_builds("12.05 12.06 12.07 12.08 12.09 12.10 12.11 13.00")
ROUTES = {PLAY: ((0,), 2600637629), CLIENT: ((1, 2), 77334205), STOP: ((2,), 3464519559)}
ID = (("EffectID", 2340855891), ("SourceID", 3091751246), ("bLocalEffect", 3706366729), ("bTransient", 2114604817))
VECTOR = ("249", "Translation", "Scale3D")
TAGS_BY_SLOT = {2: ("FloatValues", "floats"), 6: ("VectorValues", "vectors"), 10: ("ObjectValues", "objects")}
ARGS = {
    0: ("EffectContainer", 2464220081), 1: ("WaitOnReplicationActor", 320507500),
    2: ("FloatValues", 1776347100), 6: ("VectorValues", 303434240), 10: ("ObjectValues", 2603685570),
    22: ("249", 747197698), 23: ("Translation", 2235276067), 24: ("Scale3D", 2983776962),
    25: ("AttachSocket", 3052996473), 30: ("ClientControllerThatTriggered", 176186666),
    31: ("StartMovementTime", 2613419017), 32: ("AllianceFilter", 2270825073),
}
INNER = {"FloatValues": (("58", 2145146086), ("Float", 3654548506)),
         "ObjectValues": (("58", 1012937640), ("100", 2873024973)), "VectorValues": (("58", 359220249), ("59", 364538706))}
SNAPSHOT = {
    2: (ROOT, 3301618856), 5: ("bLocalEffect", 188844999), 6: ("bTransient", 1050480628),
    7: ("EffectType", 3979845188), 8: ("WaitOnReplicationActor", 379828422), 9: ("FloatValues", 3597032544),
    13: ("VectorValues", 3133045507), 17: ("ObjectValues", 865691585), 29: ("249", 4117640325),
    30: ("Translation", 2319708401), 31: ("Scale3D", 1718874636), 32: ("Socket", 1606293411),
    33: ("StartTimeStamp", 3801979459), 34: ("AllianceFilter", 4140995033),
}
NESTED = {"FloatValues": (("58", 68903861), ("Float", 400309560)),
          "VectorValues": (("58", 3075005098), ("59", 1853709313)),
          "ObjectValues": (("58", 2655104283), ("100", 2185215010))}
PROJECTIONS = {**dict.fromkeys(("EffectID", "EffectType", "EffectContainer", "EffectManagerComponent", "StopEffectType",
                                "WaitOnReplicationActor", "AllianceFilter", "ClientControllerThatTriggered"), "value_i64"),
               **dict.fromkeys(("StartTimeStamp", "StartMovementTime", "StopMovementTime"), "value_f64"),
               **dict.fromkeys(("bLocalEffect", "bTransient"), "value_bool"),
               **dict.fromkeys(("SourceID", "Socket", "AttachSocket", "248", *VECTOR, *INNER), "value_str")}
REQUIRED = {name for name, _ in ID}
CORE = {"EffectID", "EffectType", "StartTimeStamp"}
FULL = CORE | REQUIRED | {"WaitOnReplicationActor", *VECTOR, "Socket", "AllianceFilter"}


def source_identifier(row, indexed):
    if indexed:
        if not valid_window(row["raw_bits"], row["bit_count"], 9) or row["raw_bits"] != b"\1\0":
            raise WireError("effect_source_index")
        if row["value_str"] not in (None, "0"):
            raise WireError("effect_name_disagreement")
        return "0"
    if row["bit_count"] != 297 or fname(row) != "DedicatedServerWorldSourceID":
        raise WireError("effect_source_name")
    return "DedicatedServerWorldSourceID"


def _leaf(reader, h):
    if reader.packed() != h + 1:
        raise WireError("effect_values_handle")
    width = reader.packed()
    if width > 192:
        raise WireError("effect_values_leaf")
    return reader.take_bytes(width), width


def pairs(row, name, first, *, empty=False, limit=8):
    bits = ExactBits(row["raw_bits"], row["bit_count"])
    length = bits.packed()
    if length > limit or not length and not empty:
        raise WireError("effect_values_size")
    result = []
    for _ in bits.array_indices(length, index_error="effect_values_index", end_error="effect_values_extra_item"):
        key = reference(*_leaf(bits, first))
        raw, width = _leaf(bits, first + 1)
        if name == "VectorValues":
            payload = require_vector_double(raw, width, "effect_vector_width", "effect_vector_value")
        elif name == "ObjectValues":
            payload = reference(raw, width)
        else:
            if width != 32:
                raise WireError("effect_values_float_width")
            payload, = struct.unpack("<f", raw)
            if not math.isfinite(payload):
                raise WireError("effect_values_float")
        if bits.packed():
            raise WireError("effect_values_extra_member")
        result.append((key, payload))
    bits.finish()
    if row["value_str"] is not None:
        try:
            signed = name == "VectorValues" and first == 14
            check_effect_pairs(loads(row["value_str"], preserve_negative_zero=signed), result)
        except (ValueError, OverflowError, RecursionError, struct.error) as exc:
            raise WireError("effect_values_text") from exc
    return result


def _tagged(tags, row, name, head, *, snapshot=False, saved=False):
    out = {}
    for k, v in pairs(row, name, head, empty=saved):
        key, crc = tags.get(k, ("", None))
        if (crc != 0 or key in out or not (key == "FXC" or key.startswith("FXC.")
                                           or name == "FloatValues" and key == "FiringState.AmmoRemaining")):
            raise WireError("effect_state_tag" if snapshot else "effect_values_tag")
        out[key] = v
    return out


def container(registry, row):
    guid = ref(row)
    label, package = class_package(registry, guid)
    return dict(container_net_guid=guid, container_path=label, container_package=package)


def _slots(build, fn):
    identity = [ID[1], ID[0], *ID[2:]] if build in SOURCE_FIRST else ID
    if fn == STOP:
        return dict(enumerate(identity)) | {5: ("StopEffectType", 2591136279), 6: ("StopMovementTime", 244888268)}
    slots = ARGS | dict(enumerate(identity, 26))
    if fn == CLIENT:
        return {0: ("EffectManagerComponent", 1051633025), **{h + 1: entry for h, entry in slots.items() if h not in (6, 25)}}
    return slots


def _declared(declarations, h, child_specs):
    return all(declarations.get(j) == spec for j, spec in enumerate(child_specs, h + 1))


def command_parameters(run, fn, layout, slots, required, *, reason="effect_projection"):
    """Match every argument and tagged array leaf against the declared command."""
    expected = {n: key for n, key in layout.items() if _declared(slots, n, INNER.get(key[0], ()))}
    fields = parameters(run, fn, expected, slots, required)
    for name, row in fields.items():
        check_typed_column(row, PROJECTIONS[name], reason)
        if name in INNER and not valid_window(row["raw_bits"], row["bit_count"]):
            raise WireError("invalid_window")
    return fields


class Decoder:
    def __init__(self, roster):
        self.roster = roster
        self.build, self.declared = roster.build, roster.declared
        self.tags, self.registry = self.declared.get(TAGS, {}), roster.registry

    def _target(self, row, client, obj, snapshot=False):
        actor = row["actor_net_guid"]
        opened = self.roster.actors.on_channel(row)
        if not opened:
            raise WireError("effect_state_manager" if snapshot else "effect_actor")
        if client and (row["object_net_guid"] is not None or actor & 1 or row["group_path"] != opened["class_path"] + CACHE):
            raise WireError("effect_gun")
        label, target = self.registry.get(obj, (None, None))
        if (not obj or not target or obj in (actor, target) or label != "EffectManager" or obj % 2 != target % 2
                or not client and actor != target):
            raise WireError("effect_state_manager" if snapshot else "effect_manager")
        owner = self.roster.actors.at(target, row)
        if not owner or client and (actor == target or target & 1):
            raise WireError("effect_target")
        result = dict(manager_net_guid=obj, target_net_guid=target, target_class=owner["class_path"],
                      target_open_ordinal=owner["physical_row_ordinal"])
        if not snapshot:
            result["rpc_open_ordinal"] = opened["physical_row_ordinal"]
        return result

    def _values(self, data, *, snapshot=False, client=False, saved=False):
        arrays = {}
        for position, (name, label) in TAGS_BY_SLOT.items():
            if name in data:
                head = position + (8 if snapshot else 1) + int(client)
                arrays[label] = _tagged(self.tags, data[name], name, head, snapshot=snapshot, saved=saved)
            else:
                arrays[label] = None if snapshot else {}
        return arrays

    def command(self, run):
        if self.build not in BUILDS or not run:
            raise WireError("effect_build_or_call")
        row = run[0][1]
        fn = (row["field_name"] or "").partition(".")[0]
        if fn not in ROUTES:
            raise WireError("effect_route")
        handles, crc = ROUTES[fn]
        path, h, client = row["group_path"], row["handle"], fn == CLIENT
        if h not in handles or not client and path != CNC or self.declared.get(path, {}).get(h) != (fn, crc):
            raise WireError("effect_function")
        slots = self.declared.get(CLIENT_ARGS if client else BASE + ":" + fn, {})
        needed = set(REQUIRED)
        if fn != STOP:
            needed.update((*VECTOR, "EffectContainer", "WaitOnReplicationActor"))
        if client:
            needed.update(("EffectManagerComponent", "ObjectValues", "AllianceFilter"))
        data = command_parameters(run, fn, _slots(self.build, fn), slots, needed)
        obj = ref(data["EffectManagerComponent"]) if client else row["object_net_guid"]
        result = self._target(row, client, obj)
        number = scalar(data["EffectID"], "q")
        if number <= 0:
            raise WireError("effect_id")
        code = small(data["StopEffectType"], 2) if "StopEffectType" in data else None
        if code not in (None, 1):
            raise WireError("effect_stop_type")
        stamp = data.get("StopMovementTime" if fn == STOP else "StartMovementTime")
        result.update(function=fn, effect_id=number, source_id=source_identifier(data["SourceID"], self.build in INDEXED),
                      local=small(data["bLocalEffect"], 1, boolean=True),
                      transient=small(data["bTransient"], 1, boolean=True), stop_effect_type=code,
                      movement_time=scalar(stamp, "f") if stamp else None)
        if fn != STOP:
            arrays = self._values(data, client=client)
            context = arrays["objects"].get("FXC.EffectContext")
            name, outer = self.registry.get(context, (None, None))
            if client and (not context or name != "ReadyingState" or outer != row["actor_net_guid"]):
                raise WireError("effect_gun_context")
            controller = data.get("ClientControllerThatTriggered")
            result.update(container(self.registry, data["EffectContainer"]), **arrays, context_net_guid=context,
                          context_path=name, context_outer_net_guid=outer,
                          wait_on_actor_net_guid=ref(data["WaitOnReplicationActor"]),
                          controller_net_guid=ref(controller) if controller else None,
                          alliance_filter=small(data["AllianceFilter"], 3) if "AllianceFilter" in data else None,
                          attach_socket=fname(data["AttachSocket"]) if "AttachSocket" in data else None,
                          transform={key: transform(data[key]) for key in VECTOR})
        return result

    def _item(self, index, args, saved):
        needed = CORE if index and saved else FULL
        sparse = (saved and not index and self.build.endswith("-13.04")
                  and args.keys() == CORE | {"SourceID", "FloatValues", "ObjectValues", "AllianceFilter"})
        if not sparse and not needed <= args.keys():
            raise WireError("effect_state_missing")
        number, stamp = scalar(args["EffectID"], "q"), scalar(args["StartTimeStamp"], "f")
        if number <= 0 or stamp <= 0:
            raise WireError("effect_state_id_or_time")
        indexed = self.build in INDEXED or saved and number == 1
        wait = ref(args["WaitOnReplicationActor"]) if "WaitOnReplicationActor" in args else None
        local, transient = (small(args[k], 1, boolean=True) if k in args else None for k in ("bLocalEffect", "bTransient"))
        alliance = small(args["AllianceFilter"], 3) if "AllianceFilter" in args else None
        if wait or transient or alliance not in (None, 0, 3):
            raise WireError("effect_state_flags")
        return dict(container(self.registry, args["EffectType"]), index=index, effect_id=number,
                    source_id=source_identifier(args["SourceID"], indexed) if "SourceID" in args else None, start_time_stamp=stamp,
                    local=local, transient=transient, wait_on_actor_net_guid=wait, alliance_filter=alliance,
                    transform={k: transform(args[k]) for k in VECTOR if k in args},
                    socket=fname(args["Socket"]) if "Socket" in args else None, **self._values(args, snapshot=True, saved=saved))

    def snapshot(self, run, *, scope=None, declared_slots=None):
        if not run or self.build not in BUILDS:
            raise WireError("effect_state_build_or_rows")
        last, row = run[-1]
        members = self.declared.get(BASE, {})
        saved = scope is not None
        if (not field_scope(row, scope) or not same_coordinates(row, row) or saved and declared_slots != 37
                or row["group_path"] != BASE or row["handle"] != 2 or members.get(2) != SNAPSHOT[2]
                or (row["field_name"], row["compatible_checksum"]) != SNAPSHOT[2]):
            raise WireError("effect_state_parent")
        check_array(row, members, "effect_state_projection")
        origin = self._target(row, False, row["object_net_guid"], True)
        ids = (("EffectID", 1129645208), ("SourceID", 1889256837))
        slots = SNAPSHOT | dict(enumerate(reversed(ids) if self.build in SOURCE_FIRST else ids, 3))
        try:
            delta = parse_array(row["raw_bits"], row["bit_count"], slots.keys() - {2}, canonical=True)
        except InputError as exc:
            raise WireError("effect_state_array") from exc
        if delta.capacity != delta.elements or not delta.capacity and not saved or len(delta.leaves) + 1 != len(run):
            raise WireError("effect_state_size")
        items = [{} for _ in range(delta.capacity)]
        start = last - len(delta.leaves)
        previous = (-1, -1)
        for offset, leaf in enumerate(delta.leaves):
            i, child = run[offset]
            index, h = leaf.index, leaf.handle
            if (index, h) <= previous or index > previous[0] + 1:
                raise WireError("effect_state_order")
            previous = index, h
            name, checksum = slots[h]
            omitted = saved and h == 13 and leaf.width == 16 and leaf.payload == b"\0\0" and not members.keys() & {14, 15}
            if members.get(h) != (name, checksum) or not omitted and not _declared(members, h, NESTED.get(name, ())):
                raise WireError("effect_state_declaration")
            if (i != start + offset or not same_array_source(child, row) or child["handle"] != h
                    or child["field_name"] != f"{ROOT}[{index}].{name}" or child["compatible_checksum"] is not None
                    or child["raw_bits"] != leaf.payload or not valid_window(child["raw_bits"], child["bit_count"], leaf.width)):
                raise WireError("effect_state_child")
            check_typed_column(child, PROJECTIONS[name], "effect_state_projection")
            items[index][name] = child
        decoded = []
        for index, data in enumerate(items):
            decoded.append(dict(self._item(index, data, saved), first_row_ordinal=start, last_row_ordinal=start + len(data) - 1))
            start += len(data)
        return dict(origin, parent_row_ordinal=last, items=decoded)


STEALTH = "/Game/Characters/Killjoy/S0/Ability_Q/FXC_Killjoy_Q_StealthArmed"
VENOM = "/Game/Characters/Pandemic/S0/Ability_4/FXC_Pandemic_GRN_Activate_and_Loop"
LOOPS = {
    BOT: (STEALTH, False), CLOUD: (VENOM, True),
    SLOW: ("/Game/Characters/Thorne/S0/Ability_4/FXC_Thorne_4_PlayerMovingInSlowField_Production", False),
}
for _base, _actor, _asset, _initial in (
    ("Deadeye/S0/Ability_4/", "Patch_Deadeye_E_Slow_Large", "FXC_Deadeye_SlowField_Audio_3P", True),
    ("Phoenix/S0/Ability_4/Production/NewMolotov/", "Patch_Phoenix_MolotovFire", "FXC_Phoenix_4_Molotov_Active", True),
    ("Sarge/S0/Ability_Molotov/", "Patch_Sarge_Q_Molotov_Production", "FXC_Sarge_Q_Active_Production", True),
    ("AggroBot/S0/Ability_4/", "Patch_Aggrobot_C_ExplodeyPatch", "FXC_Aggrobot_C_PatchActive", False),
):
    LOOPS[character_asset(_base + _actor)] = ("/Game/Characters/" + _base + _asset, _initial)
IDENTITY = ("effect_id", "source_id", "local", "transient", "manager_net_guid", "target_net_guid")


class Stop(NamedTuple):
    at: Position
    movement_time: float | None
    code: int | None


class Loop(NamedTuple):
    anchor: Position
    effect_id: int
    asset: str
    initial: bool
    stop: Position | None
    start_time_stamp: float | None
    play_movement_time: float | None
    stop_movement_time: float | None
    context_actor: int | None
    duration_setting: float | None
    repeated_stops: tuple[Stop, ...]


def groups(records, build):
    heads = {PLAY + ".EffectContainer", CLIENT + ".EffectManagerComponent",
             STOP + (".SourceID" if build in SOURCE_FIRST else ".EffectID")}
    previous, run = None, []
    for i, row in records:
        name = row["field_name"] or ""
        kind = ROOT if row["group_path"] == BASE or name.startswith(ROOT) else name.partition(".")[0]
        current = row.get("checkpoint_index"), kind
        if run and (current != previous or name in heads or run[-1][0] + 1 != i):
            yield run
            run = []
        run.append((i, row))
        previous = current
        if name == ROOT:
            yield run
            run = []
    if run:
        yield run


def _eligible(path, record, initial):
    asset, snapshot = LOOPS[path]
    if (initial != snapshot or record["container_package"] != asset
            or record["container_path"] != asset.rsplit("/", 1)[-1] + "_C"
            or any(record[key] is None for key in IDENTITY)):
        return False
    if snapshot:
        return True
    spatial = record["transform"]
    return (not record["local"] and not record["transient"] and not record["wait_on_actor_net_guid"]
            and record["alliance_filter"] == 3 and record["controller_net_guid"] is None
            and spatial["249"] == spatial["Translation"] == (0, 0, 0) and spatial["Scale3D"] == (1, 1, 1)
            and not record["vectors"] and record["objects"].keys() == {"FXC.EffectContext"}
            and record["floats"].keys() == ({"FXC.Duration"} if "AggroBot/" in asset else set())
            and record["attach_socket"] is None)


def _mask(targets):
    import pyarrow as pa
    import pyarrow.compute as pc

    receivers = pa.array(sorted(targets), pa.uint32())
    manager = match_labels("group_path", (BASE, CNC))
    prop = match_labels("field_name", prefixes=[ROOT])
    ids = match_labels("field_name", suffixes=[".EffectID"])

    def selected(batch):
        receiver = pc.and_kleene(pc.is_in(batch["actor_net_guid"], value_set=receivers), manager(batch))
        parameter = pc.or_kleene(pc.equal(batch["handle"], 0), pc.equal(batch["handle"], 2))
        local = pc.and_kleene(receiver, pc.or_kleene(parameter, prop(batch)))
        any_id = pc.or_kleene(ids(batch), pc.equal(batch["compatible_checksum"], ID[0][1]))
        return pc.or_kleene(local, any_id)
    return selected


def _count(row, starts, stops):
    name = row["field_name"] or ""
    if not (name.endswith(".EffectID") or row["compatible_checksum"] == ID[0][1]):
        return
    raw = row["raw_bits"]
    numbers = {row["value_i64"]}
    if raw and len(raw) == 8:
        numbers.add(int.from_bytes(raw, "little", signed=True))
    numbers.discard(None)
    fn, manager, h = name.partition(".")[0], row["group_path"] == CNC, row["handle"]
    if fn in (PLAY, CLIENT) or name.startswith(ROOT + "[") or manager and h == 0:
        starts.update(numbers)
    if fn == STOP or manager and h == 2:
        stops.update(numbers)


def select(scan, roster):
    targets = {actor: op["class_path"] for actor, op in roster.actors.opens.items() if op["class_path"] in LOOPS}
    return targets, scan.defer(mask=_mask(targets)) if targets else ()


def loops(roster, targets, rows):
    if not targets:
        return ()
    reader = Decoder(roster)
    starts, stops = Counter(), Counter()
    anchors, ends = [], defaultdict(list)
    for run in groups(rows, roster.build):
        for _, row in run:
            _count(row, starts, stops)
        _, row = run[0]
        path = targets.get(row["actor_net_guid"])
        if not path:
            continue
        try:
            if row["group_path"] == BASE and run[-1][1]["field_name"] == ROOT:
                opening = reader.snapshot(run)
                for item in opening["items"]:
                    complete = opening | item
                    if _eligible(path, complete, True):
                        anchors.append((Position.read(*run[-1]), complete, True))
            elif row["group_path"] == CNC:
                cmd = reader.command(run)
                point = Position.read(*run[0])
                if cmd["function"] == STOP:
                    ends[cmd["effect_id"]].append((point, cmd))
                elif cmd["function"] == PLAY and _eligible(path, cmd, False):
                    anchors.append((point, cmd, False))
        except InputError:
            # Even malformed raw or projected IDs still compete for a match.
            continue
    records = []
    for anchor, record, initial in anchors:
        serial = record["effect_id"]
        if starts[serial] != 1:
            continue
        candidates = ends.get(serial, ())
        accepted = []
        if len(candidates) == stops[serial]:
            for edge, stop in candidates:
                if before(anchor, edge) and all(stop[k] == record[k] for k in IDENTITY):
                    accepted.append(Stop(edge, stop["movement_time"], stop["stop_effect_type"]))
        first = accepted[0] if accepted else None
        records.append(Loop(anchor, serial, record["container_package"], initial, first and first.at,
                            record.get("start_time_stamp"), record.get("movement_time"), first and first.movement_time,
                            (record.get("objects") or {}).get("FXC.EffectContext"),
                            (record.get("floats") or {}).get("FXC.Duration"), tuple(accepted[1:])))
    return tuple(records)
