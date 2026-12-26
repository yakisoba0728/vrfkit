"""Read measured replay input variants and their preceding state observations.

Write one actions.ndjson record per controller call with the original
parameter windows, source coordinates and decode status. Only consecutive
PlayerID and InputEventData rows from the same call are paired. A state
association never establishes that an action succeeded or a player earned
credit. See docs/INPUT_EVENTS.md for the measured scope.
"""
from __future__ import annotations

from collections import Counter, defaultdict, namedtuple
from contextlib import closing
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, run_report_cli, staged_output, write_line
from domain_report import stream_hashes
from export_scan import is_u32
from extract_input_events import EVENT_DATA, PLAYER_ID, RPC
from input_event import BUILDS, decode
from input_releases import annotate
from inventory_slots import InventoryState, SLOT_FIELDS, reference
from replication_schema import main_declarations
from wire_bits import (OTHER_TYPED, PendingTuples, WireError, iter_selected, raw_hex, read_selected,
                       text_mask, valid_window)

CONTROLLER = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C_ClassNetCache"
ARGUMENTS = f"/Script/ShooterGame.ReplayPlayerController:{RPC}"
ID_CHECKSUM, DATA_CHECKSUM = 2396673102, 2690731358
DECLARATIONS = {
    (CONTROLLER, 0): (RPC, 1158893449),
    (ARGUMENTS, 0): ("PlayerID", ID_CHECKSUM),
    (ARGUMENTS, 1): ("InputEventData", DATA_CHECKSUM),
}
STATES = {
    "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C",
    "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/"
    "Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C",
}
INPUTS = ("manifest.json", "fields.parquet", "actors.parquet")
COORDINATES = ("time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid", "group_path")
COLUMNS = [*COORDINATES, "field_name", "handle", "compatible_checksum", "raw_bits", "bit_count", "value_i64"]
PENDING_LIMIT = 64 << 20  # Retained Arrow buffers when sharing another reader's scan.
COORDINATE_COUNT = len(COORDINATES)
_ActionRow = namedtuple("_ActionRow", [*COLUMNS, "other_typed"])
PARAMETER_FIELDS = frozenset((PLAYER_ID, EVENT_DATA))
STATE_FIELDS = frozenset(("PlayerId", "SpawnedCharacter"))
MASK_NAMES = pa.array([PLAYER_ID, EVENT_DATA, *sorted(STATE_FIELDS),
                       *sorted(name for _, name in SLOT_FIELDS)])
COUNTERS = ("parameter_rows", "calls", "decoded", "rejected", "state_rows", "invalid_state_rows",
            "inventory_rows", "invalid_inventory_rows", "resolved_characters", "unresolved_characters",
            "item_references", "unresolved_item_classes", "negative_one_times", "slot_lookups")


def _declared(manifest):
    groups = main_declarations(manifest, paths=(CONTROLLER, ARGUMENTS))
    return all(groups.get(group, {}).get(handle) == member
               for (group, handle), member in DECLARATIONS.items())


def _classes(export):
    classes = {}
    rows = read_selected(export / "actors.parquet", ["event", "actor_net_guid", "class_path"],
                         lambda b: text_mask(b, "event", pc.equal, "open"),
                         u32_keys=("actor_net_guid",), text_columns=("event", "class_path"))
    for guid, path in zip(rows["actor_net_guid"], rows["class_path"], strict=True):
        if classes.setdefault(guid, path) != path:
            classes[guid] = None
    return classes


def _id(row):
    if not valid_window(row.raw_bits, row.bit_count):
        raise WireError("invalid_window")
    if row.bit_count != 32 or type(row.compatible_checksum) is not int or row.compatible_checksum != ID_CHECKSUM:
        raise WireError("player_id_identity")
    value = int.from_bytes(row.raw_bits, "little", signed=True)
    typed = row.value_i64
    if row.other_typed or (typed is not None and (type(typed) is not int or value != typed)):
        raise WireError("player_id_disagreement")
    return value


class Characters:
    """PlayerId on the state actor, then its preceding SpawnedCharacter.
    Ambiguous state IDs and missing/cleared references remain unresolved."""

    def __init__(self):
        self.states = defaultdict(dict)
        self.ids = {}
        self.characters = {}

    def observe(self, ordinal, row):
        actor = row.actor_net_guid
        player_id = row.field_name == "PlayerId"
        if player_id:
            if actor in self.ids:
                del self.states[self.ids.pop(actor)][actor]
        else:
            self.characters.pop(actor, None)
        if (not is_u32(actor) or not actor or row.object_net_guid is not None
                or not is_u32(row.time_ms) or not is_u32(row.packet_id) or not is_u32(row.channel_index)):
            raise WireError("state_coordinates")
        if player_id:
            if not is_u32(row.handle) or row.handle != 14:
                raise WireError("state_id_handle")
            pid = _id(row)
            self.ids[actor] = pid
            self.states[pid][actor] = ordinal, row.time_ms, row.packet_id
        else:
            if (not is_u32(row.handle) or row.handle != 198
                    or not is_u32(row.compatible_checksum) or row.compatible_checksum != 1413303948):
                raise WireError("spawn_identity")
            if row.other_typed:
                raise WireError("reference_disagreement")
            pawn = reference(row.raw_bits, row.bit_count, row.value_i64)
            self.characters[actor] = ordinal, pawn, row.time_ms, row.packet_id

    def lookup(self, pid, at):
        states = self.states.get(pid)
        if not states:
            return {"status": "unknown_player_id"}
        if len(states) != 1:
            return {"status": "ambiguous_player_id"}
        (actor, (state_ordinal, time, packet)), = states.items()
        if time > at.time_ms or packet > at.packet_id:
            return {"status": "unknown_player_id"}
        spawn = self.characters.get(actor)
        if spawn is None or spawn[2] > at.time_ms or spawn[3] > at.packet_id:
            return {"state_net_guid": actor, "state_id_row_ordinal": state_ordinal,
                    "status": "no_character_observed"}
        ordinal, pawn, _, _ = spawn
        return {"state_net_guid": actor, "state_id_row_ordinal": state_ordinal,
                "status": "mapped" if pawn else "cleared",
                "character_net_guid": pawn, "spawn_row_ordinal": ordinal}


def _window(pair):
    if pair is None:
        return None
    ordinal, row = pair
    return {"physical_row_ordinal": ordinal, "handle": row.handle,
            "compatible_checksum": row.compatible_checksum, "bit_count": row.bit_count,
            "raw_bits_hex": raw_hex(row.raw_bits)}


def _record(player, data, build, declared, characters, inventory, classes, want):
    first = (player or data)[1]
    slot = None
    try:
        if player is None or data is None:
            raise WireError("missing_player_id" if player is None else "missing_data")
        if build not in BUILDS:
            raise WireError("unvalidated_build")
        if not declared:
            raise WireError("rpc_declaration")
        p, d = player[1], data[1]
        if (p.group_path != CONTROLLER or type(p.handle) is not int or p.handle != 0
                or type(d.handle) is not int or d.handle != 0
                or type(d.compatible_checksum) is not int or d.compatible_checksum != DATA_CHECKSUM):
            raise WireError("route_identity")
        if (not is_u32(p.time_ms) or not is_u32(p.packet_id) or not is_u32(p.channel_index)
                or not is_u32(p.actor_net_guid)
                or p.object_net_guid is not None and not is_u32(p.object_net_guid)
                or p.object_net_guid and p.object_net_guid == p.actor_net_guid):
            raise WireError("capture_coordinates")
        pid = _id(p)
        if d.value_i64 is not None or d.other_typed:
            raise WireError("input_data_overlay")
        value = decode(d.raw_bits, d.bit_count, build)
        # Consumers joining one button still see every rejected call.
        if want is not None and not want(value):
            return None
        association = characters.lookup(pid, p)
        if value["tag"] in (4, 8):
            ref = value["item_net_guid"]
            value["item_class"] = classes.get(ref) if ref else None
        if value["tag"] == 1 and association["status"] == "mapped":
            slot = inventory.lookup(association["character_net_guid"], value["slot"], value["item_index"],
                                    at=(p.time_ms, p.packet_id))
            slot["item_class"] = classes.get(slot.get("item_net_guid")) if slot.get("item_net_guid") else None
        status = "decoded"
    except WireError as error:
        status, pid, association, value = str(error), None, None, None
    return {"identity": dict(zip(COORDINATES, first)),
            "player_parameter": _window(player), "data_parameter": _window(data),
            "player_id": pid, "association": association, "input": value,
            "slot_observation": slot, "status": status}


def _mask(batch):
    return text_mask(batch, "field_name",
                     pc.is_in, MASK_NAMES)


def pending_rows(*, limit_bytes=None):
    """Collect input rows during a wider fields scan without decoding them yet."""
    limit = PENDING_LIMIT if limit_bytes is None else limit_bytes
    return PendingTuples(_mask, COLUMNS, limit_bytes=limit, presence=OTHER_TYPED)


def _rows(path, collect=()):
    return iter_selected(path, COLUMNS, _mask, as_tuple=True, presence=OTHER_TYPED, collect=collect)


def following_fields(export, manifest, columns, mask, want, consume, *, probes=None):
    """Consume matching inputs and all rejections, then read deferred same-frame evidence."""
    path = export / "fields.parquet"
    reasons = Counter()
    if manifest["replay_build"] not in BUILDS:
        return consume(()), reasons, iter_selected(path, columns, mask, probe_columns=probes)
    pending = PendingTuples(mask, columns, limit_bytes=PENDING_LIMIT)
    with closing(_rows(path, (pending,))) as rows:
        stream = _records(export, manifest["replay_build"], _declared(manifest), Counter(), reasons, rows, want)
        result = consume(stream)
    return result, reasons, pending.dict_rows(path)


def _records(export, build, declared, counts, reasons, rows, want=None):
    characters = Characters()
    inventory = InventoryState()
    classes = _classes(export)
    valid_build = build in BUILDS

    def record(player, data):
        counts["calls"] += 1
        return _record(player, data, build, declared, characters, inventory, classes, want)

    pending = None
    for ordinal, values in rows:
        row = _ActionRow._make(values)
        group, name = row.group_path, row.field_name
        if pending is not None:
            number, previous = pending
            if (name == EVENT_DATA and number + 1 == ordinal
                    and previous[:COORDINATE_COUNT] == row[:COORDINATE_COUNT]):
                counts["parameter_rows"] += 1
                if (event := record(pending, (ordinal, row))) is not None:
                    yield event
                pending = None
                continue
            yield record(pending, None)
            pending = None
        if name in PARAMETER_FIELDS:
            counts["parameter_rows"] += 1
            if name == PLAYER_ID:
                pending = (ordinal, row)
            else:
                yield record(None, (ordinal, row))
        elif valid_build:
            if group in STATES and name in STATE_FIELDS:
                target, kind = characters, "state"
            elif (group, name) in SLOT_FIELDS:
                target, kind = inventory, "inventory"
            else:
                continue
            counts[f"{kind}_rows"] += 1
            try:
                if kind == "state":
                    target.observe(ordinal, row)
                else:
                    target.observe(ordinal, row._asdict(), build)
            except WireError as error:
                counts[f"invalid_{kind}_rows"] += 1
                reasons[str(error)] += 1
    if pending is not None:
        yield record(pending, None)


def observations(export, manifest, counts, reasons, *, collected=None, want=None):
    """Count every call. Yield all failures and the decoded inputs selected by want."""
    rows = (_rows(export / "fields.parquet") if collected is None or collected.overflow else iter(collected))
    with closing(rows):
        yield from _records(export, manifest["replay_build"], _declared(manifest), counts, reasons, rows, want)


def write(export, stage):
    manifest = load_manifest(export)
    build, declared = manifest["replay_build"], _declared(manifest)
    counts = Counter(dict.fromkeys(COUNTERS, 0))
    tags = Counter(dict.fromkeys(("0", "1", "3", "4", "8", "10"), 0))
    reasons, state_errors, associations, slots, buttons = (Counter() for _ in range(5))
    out = stage / "actions.ndjson"
    batches = stage / "release_batches.ndjson"
    releases = Counter(dict.fromkeys(("batches", "compact", "extended", "calls", "timed", "slots",
                                      "trailing_slot_zero", "jump", "interaction"), 0))
    stream = observations(export, manifest, counts, state_errors)
    with closing(stream), out.open("w", encoding="utf-8", newline="\n") as handle, \
            batches.open("w", encoding="utf-8", newline="\n") as grouped:
        for batch, record in annotate(stream, build):
            if batch is not None:
                write_line(grouped, batch)
                releases["batches"] += 1
                releases[batch["family"]] += 1
                releases["calls"] += batch["action_count"]
                releases["timed"] += len(batch["timed_codes"])
                releases["slots"] += len(batch["slots"])
                releases["trailing_slot_zero"] += batch["trailing_slot_zero"]
                releases["jump"] += batch["jump_release"]
                releases["interaction"] += batch["interaction_release"]
            write_line(handle, record)
            value = record["input"]
            if value is None:
                counts["rejected"] += 1
                reasons[record["status"]] += 1
                continue
            counts["decoded"] += 1
            tags[str(value["tag"])] += 1
            status = record["association"]["status"]
            associations[status] += 1
            counts["resolved_characters" if status == "mapped" else "unresolved_characters"] += 1
            if value["tag"] == 0:
                buttons[f"{value['code']}:{int(value['pressed'])}"] += 1
                counts["negative_one_times"] += value["movement_time_seconds"] == -1.0
            if value.get("item_net_guid"):
                counts["item_references"] += 1
                counts["unresolved_item_classes"] += value["item_class"] is None
            if record["slot_observation"] is not None:
                slots[record["slot_observation"]["status"]] += 1
                counts["slot_lookups"] += 1
    return {
        "schema_version": 1, "replay_build": build, "rpc_declared": declared,
        "counts": dict(counts), "tags": tags, "timed_button_code_state": buttons,
        "associations": associations, "slot_observations": slots,
        "rejection_reasons": reasons, "association_errors": state_errors,
        "release_counts": dict(releases), **stream_hashes(stage, __file__, "actions", "release_batches"),
        "scope": "Main-stream captures and preceding state observations. No completed-action counts.",
    }


def extract(export: Path, out: Path):
    return staged_output(export, out, INPUTS, lambda stage: write(export, stage), prefix=".input-actions-")


def main():
    return run_report_cli(
        __doc__, extract, "input-actions",
        summaries=("counts", "tags", "release_counts", "rejection_reasons", "association_errors"),
        error_detail=True, failure=lambda r: r["rejection_reasons"] or r["association_errors"])


if __name__ == "__main__":
    raise SystemExit(main())
