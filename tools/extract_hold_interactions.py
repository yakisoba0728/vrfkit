"""Read both sides of a hold, its progress, input captures and point writes.

Main stream only. Supply a new directory outside the export. users.ndjson
keeps every complete or rejected user update. Use --with-effects on a
checkpoint export to include same-tick interaction buffs and their explicit
deletions. A change without a target is never counted as a completed hold.
See docs/INPUT_EVENTS.md.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from contextlib import closing
from itertools import groupby
import json
from pathlib import Path
import sys

import pyarrow as pa
import pyarrow.compute as pc

from atomic_io import load_manifest, sha256_file as sha, staged_output, write_line
from domain_report import source_files
from effect_links import witness
import extract_gameplay_effects as effects
import extract_input_actions as actions
import hold_interactions as wire
from replication_schema import main_declarations, registries
from wire_bits import PendingTuples, WireError, iter_selected, require_u32_keys, text_mask

INPUTS = (*actions.INPUTS, "net_guids.parquet")
PENDING_LIMIT = 64 << 20  # Shared across the input, clock and optional effect selections.
COLUMNS = [*actions.COLUMNS, "value_f64", "value_bool", "value_str"]
COUNTS = ("user_packets", "starts", "clears", "change_only", "rewrites", "unlinked_rewrites",
          "orphan_clears", "closed", "interrupted", "clock_replaced", "open_at_end", "rejected",
          "auth_packets", "reciprocal_starts", "clock_offsets", "with_progress", "progress_samples",
          "input_calls", "interaction_inputs", "with_start_input", "with_end_input")


def _packet_key(pair):
    ordinal, row = pair
    require_u32_keys(ordinal, row, "fields", "time_ms", "packet_id", "channel_index", "actor_net_guid")
    return tuple(row[k] for k in wire.ID)


def _fields(export, *, collect=()):
    state_paths = pa.array(sorted(actions.STATES))
    state_fields = pa.array([wire.SPAWN, *wire.POINTS])

    def mask(batch):
        user = text_mask(batch, "group_path", pc.equal, wire.USER)
        target = pc.and_(text_mask(batch, "group_path", pc.equal, wire.USABLE),
                         text_mask(batch, "field_name", lambda n: pc.or_(
                             pc.starts_with(n, wire.AUTH), pc.equal(n, "HighestProgress"))))
        state = pc.and_(text_mask(batch, "group_path", pc.is_in, state_paths),
                        text_mask(batch, "field_name", pc.is_in, state_fields))
        return pc.or_kleene(user, pc.or_kleene(state, target))

    return iter_selected(export / "fields.parquet", COLUMNS, mask, collect=collect)


def _clocks(batch):
    return text_mask(batch, "field_name", pc.equal, wire.TIME)


def _spans(users, counts):
    """A missing change interrupts a hold. The measured two-clock rewrite
    splits it without synthesizing a target, a clear packet or a finish code."""
    active = {}
    spans = []
    for user in users:
        i, kind, values = user["user_index"], user["kind"], user["values"]
        row = user["windows"][0]
        key = row["actor_net_guid"], row["object_net_guid"]
        span = active.pop(key, None)
        step = None
        if span:
            prior = users[span["start_user_index"]]
            origin = prior["windows"][0]
            if (values and row["channel_index"] == origin["channel_index"]
                    and row["time_ms"] >= origin["time_ms"] and row["packet_id"] >= origin["packet_id"]):
                step = values["ChangeId"] - prior["values"]["ChangeId"]
            if kind == "clear" and step == 1:
                span.update(status="closed", end_user_index=i)
            elif kind == "rewrite" and step == 2:
                span.update(status="clock_replaced", end_user_index=i)
            else:
                span["status"] = "interrupted"
        if kind == "clear" and step != 1:
            counts["orphan_clears"] += 1
        if kind == "rewrite" and step != 2:
            counts["unlinked_rewrites"] += 1
        if kind == "start" or (kind == "rewrite" and step == 2):
            original = i if kind == "start" else span["target_user_index"]
            new = {"start_user_index": i, "end_user_index": None, "target_user_index": original,
                   "status": "open_at_end"}
            active[key] = new
            spans.append(new)
    return spans


def _points(spawns, points, actor, start, end):
    """Require one preceding state and a continuous association through the clear."""
    states = {}
    time_ms = end["time_ms"]
    for item in spawns:
        if item["physical_row_ordinal"] >= start["physical_row_ordinal"]:
            break
        states[item["actor_net_guid"]] = item
    matches = [s for s in states.values() if s["value"] == actor]
    if len(matches) != 1:
        return None
    spawn, = matches
    if spawn["time_ms"] > start["time_ms"] or spawn["packet_id"] > start["packet_id"]:
        return None
    state = spawn["actor_net_guid"]
    for item in spawns:
        if (start["physical_row_ordinal"] <= item["physical_row_ordinal"] <= end["physical_row_ordinal"]
                and (item["actor_net_guid"] == state or item["value"] == actor)):
            return None
    result = {"state_net_guid": state, "spawn": spawn}
    for key in wire.POINTS:
        entries = points.get((state, key), [])
        writes = [s for s in entries if s["time_ms"] == time_ms]
        earlier = [s for s in entries if s["time_ms"] < time_ms]
        prior = earlier[-1] if earlier else None
        diff = None
        if (len(writes) == 1 and prior and prior["physical_row_ordinal"] < writes[0]["physical_row_ordinal"]
                and prior["packet_id"] <= writes[0]["packet_id"]
                and writes[0]["value"] is not None and prior["value"] is not None):
            diff = writes[0]["value"] - prior["value"]
        result[key] = {"earlier": prior, "at_end": writes, "difference": diff}
    return result


def _progress(series, start, end, offset):
    # Include positive final samples at the clear timestamp, excluding any
    # zero reset there. A concurrent replacement can begin at that same time.
    samples = [s for s in series if start < s["time_ms"] <= end]
    if not samples or any(s["value"] is None for s in samples):
        return None
    positive = [s for s in samples if s["value"] > 0]
    if not positive:
        return None
    error = None
    if offset is not None:
        error = max(abs(s["value"] - (offset + (s["time_ms"] - start) / 1000)) for s in positive)
    return {"positive_samples": len(positive), "zero_samples": len(samples) - len(positive),
            "first": positive[0], "last": positive[-1], "peak": max(positive, key=lambda s: s["value"]),
            "max_absolute_error_seconds": error}


def _target_confirmation(auth, user, original, start):
    witnesses = [v for v in auth if v["time_ms"] == original]
    if len(witnesses) != 1 or witnesses[0]["user_net_guid"] != user:
        return None
    if any(original < v["time_ms"] <= start for v in auth):
        return None
    return witnesses[0]


def _holds(users, spans, guids, actors, authority, samples, clocks, spawns, points, inputs, counts):
    for span in spans:
        first = users[span["start_user_index"]]
        owner = users[span["target_user_index"]]
        start = first["windows"][0]
        original = owner["windows"][0]["time_ms"]
        actor, user = start["actor_net_guid"], start["object_net_guid"]
        component = owner["values"]["CurrentUsingComponent"]
        target = guids[component][1]
        tick = start["time_ms"]
        auth = authority[target, component]
        proof = _target_confirmation(auth, user, original, tick)
        clock = clocks.get((actor, tick), [])
        transform = clock[0] if len(clock) == 1 and clock[0]["value"] is not None else None
        offset = transform["value"] - first["values"]["CurrentUsingStartTime"] if transform else None
        result = {**span, "character_net_guid": actor, "user_net_guid": user, "start_ms": tick,
                  "target_component_net_guid": component, "target_actor_net_guid": target,
                  "target_path": guids.get(target, (None,))[0], "target_class": actors.get(target),
                  "target_confirmation": proof, "transform_time": transform,
                  "start_clock_offset_seconds": offset, "start_inputs": inputs.get((actor, tick), []),
                  "end_ms": None, "elapsed_ms": None, "finish_type": None, "end_inputs": [],
                  "progress": None, "ultimate_points": None}
        if span["end_user_index"] is not None:
            closing = users[span["end_user_index"]]
            end = closing["windows"][0]
            t = end["time_ms"]
            result.update(end_ms=t, elapsed_ms=t - tick, finish_type=closing["values"].get("UseFinishType"),
                          end_inputs=inputs.get((actor, t), []))
            if proof and not any(tick < e["time_ms"] < t for e in auth):
                result["progress"] = _progress(samples[target, component], tick, t, offset)
            if span["status"] == "closed":
                result["ultimate_points"] = _points(spawns, points, actor, start, end)
        counts[result["status"]] += 1
        counts["reciprocal_starts"] += proof is not None
        counts["clock_offsets"] += offset is not None
        counts["with_progress"] += result["progress"] is not None
        counts["with_start_input"] += bool(result["start_inputs"])
        counts["with_end_input"] += bool(result["end_inputs"])
        yield result


def _packet(rows, declared, guids, build, index, counts, reasons):
    windows = [witness(row, n, None) for n, row in rows]
    packet = {"user_index": index, "windows": windows, "values": None, "kind": "rejected"}
    counts["user_packets"] += 1
    try:
        values = wire.user_values(rows, declared, guids, build)
    except WireError as exc:
        packet["reason"] = str(exc)
        counts["rejected"] += 1
        reasons[str(exc)] += 1
        return packet
    for win in windows:
        win["value"] = values[win["field_name"]]
    if "CurrentUsingComponent" in values:
        kind = "start" if values["CurrentUsingComponent"] else "clear"
    else:
        kind = "rewrite" if "NetTimestamp" in values else "change_only"
    counts[kind + "s" if kind != "change_only" else kind] += 1
    packet.update(kind=kind, values=values)
    return packet


def _interaction_effects(holds, directory, counts):
    """Match only first observations on the same character and tick.
    Preserve all matches and both clocks, even when deletion comes early."""
    definitions = {
        "Default__BombInteractionBuff_C", "Default__Buff_InteractionFreeze_C",
        "Default__Buff_RemoveObject_C", "Default__Buff_Grenadier_AllyRechargingUsable_C",
    }
    starts = defaultdict(list)
    with (directory / "histories.ndjson").open(encoding="utf-8") as histories:
        for line in histories:
            item = json.loads(line)
            if item["definition_path"] in definitions:
                starts[item["actor_net_guid"], item["first_time_ms"]].append(item)
                counts["histories"] += 1
    used = set()
    for hold in holds:
        key = hold["character_net_guid"], hold["start_ms"]
        matches, end = starts.get(key, ()), hold["end_ms"]
        if matches:
            used.add(key)
            counts["holds_with_observations"] += 1
            counts["holds_with_multiple"] += len(matches) > 1
        items = []
        for item in matches:
            deleted = item["delete_time_ms"]
            delta = None if end is None or deleted is None else deleted - end
            counts["same_end"] += delta == 0
            items.append({"history": item, "delete_minus_end_ms": delta})
        yield {**hold, "interaction_effects": items}
    counts["histories_without_start"] = sum(len(starts[k]) for k in starts.keys() - used)


def write(export, stage, *, with_effects=False):
    manifest = load_manifest(export)
    build = manifest["replay_build"]
    declared = main_declarations(manifest)
    registry, classes = registries(export, False)
    guids, actors = registry[None], classes[None]
    counts = Counter(dict.fromkeys(COUNTS, 0))
    reasons, input_counts, association_errors = Counter(), Counter(), Counter()
    users, spawns, rejections = [], [], []
    authority, samples, clocks, points, inputs = (defaultdict(list) for _ in range(5))

    def reject(reason, rows):
        counts["rejected"] += 1
        reasons[reason] += 1
        rejections.append({"reason": reason, "windows": [witness(r, i, None) for i, r in rows]})

    limit = max(1, PENDING_LIMIT // (3 if with_effects else 2))
    pending = actions.pending_rows(limit_bytes=limit)
    times = PendingTuples(_clocks, COLUMNS, limit_bytes=limit)
    gas = {"fields": effects._pending("fields", limit)} if with_effects else {}
    with closing(_fields(export, collect=(pending, times, *gas.values()))) as source:
        for key, fields in groupby(source, _packet_key):
            rows = list(fields)
            _, _, _, a, o, group = key
            if group == wire.USER:
                users.append(_packet(rows, declared, guids, build, len(users), counts, reasons))
            elif group == wire.USABLE:
                target = []
                for ordinal, row in rows:
                    if row["field_name"] != "HighestProgress":
                        target.append((ordinal, row))
                        continue
                    counts["progress_samples"] += 1
                    try:
                        value = wire.progress(row, declared, guids, build)
                    except WireError as error:
                        reject(str(error), [(ordinal, row)])
                        value = None
                    samples[a, o].append(witness(row, ordinal, value))
                if target:
                    counts["auth_packets"] += 1
                    try:
                        ref = wire.target_user(target, declared, guids, build)
                    except WireError as error:
                        reject(str(error), target)
                        ref = None
                    authority[a, o].append({"time_ms": target[0][1]["time_ms"], "user_net_guid": ref,
                                            "windows": [witness(r, i, ref) for i, r in target]})
            else:
                for ordinal, row in rows:
                    try:
                        value = wire.state_value(row, declared, build)
                    except WireError as error:
                        reject(str(error), [(ordinal, row)])
                        value = None
                    name = row["field_name"]
                    dest = spawns if name == wire.SPAWN else points[a, name]
                    dest.append(witness(row, ordinal, value))

    spans = _spans(users, counts)
    queries = {(user["windows"][0]["actor_net_guid"], user["windows"][0]["time_ms"])
               for user in users if user["kind"] in ("start", "rewrite")}
    with closing(times.dict_rows(export / "fields.parquet")) as rows:
        for ordinal, row in rows:
            key = row["actor_net_guid"], row["time_ms"]
            if key not in queries:
                continue
            try:
                value = wire.transform_time(row, declared, actors)
            except WireError as error:
                reject(str(error), [(ordinal, row)])
                value = None
            clocks[key].append(witness(row, ordinal, value))

    captured = actions.observations(export, manifest, input_counts, association_errors,
                                    collected=pending, want=lambda data: data["tag"] == 10)
    with closing(captured):
        for record in captured:
            if record["input"] is None:
                reason = "input_" + record["status"]
                rejections.append({"reason": reason, "input_record": record})
                reasons[reason] += 1
                counts["rejected"] += 1
                continue
            counts["interaction_inputs"] += 1
            link = record["association"]
            if link["status"] == "mapped":
                inputs[link["character_net_guid"], record["identity"]["time_ms"]].append(record)
    counts["input_calls"] = input_counts["calls"]

    holds = _holds(users, spans, guids, actors, authority, samples, clocks, spawns, points, inputs, counts)
    hashes = {}
    effect_counts = None
    if with_effects:
        upstream = effects._extract(export, stage / "effects", gas)
        hashes["effects/receipt.json"] = sha(stage / "effects" / "receipt.json")
        if rejected := upstream["counts"]["rejected"]:
            reasons["effect_window"] += rejected
            counts["rejected"] += rejected
        effect_counts = dict.fromkeys(("histories", "holds_with_observations", "holds_with_multiple",
                                       "same_end", "histories_without_start"), 0)
        holds = _interaction_effects(holds, stage / "effects", effect_counts)
    for name, records in (("users", users), ("holds", holds), ("rejections", rejections)):
        dest = stage / f"{name}.ndjson"
        with dest.open("w", encoding="utf-8", newline="\n") as out:
            for record in records:
                write_line(out, record)
        hashes[dest.name] = sha(dest)
    return {
        "schema_version": 1, "replay_build": build, "counts": dict(counts),
        "effect_counts": effect_counts,
        "rejection_reasons": dict(reasons), "input_association_errors": dict(association_errors),
        "artifacts_sha256": hashes,
        "source_sha256": {f: sha(Path(__file__).with_name(f)) for f in source_files(__file__)},
        "scope": "Main-stream holds. Same-time inputs and point writes do not establish credit.",
    }


def extract(export, out, *, with_effects=False):
    files = sorted(set(INPUTS) | set(effects.INPUTS)) if with_effects else INPUTS
    return staged_output(export, out, files, lambda stage: write(export, stage, with_effects=with_effects),
                         prefix=".interactions-")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--export-dir", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--with-effects", action="store_true", help="also read GAS histories (requires --checkpoints)")
    args = parser.parse_args(argv)
    try:
        receipt = extract(args.export_dir, args.out_dir, with_effects=args.with_effects)
    except (OSError, ValueError, KeyError, TypeError, pa.ArrowException) as error:
        print(f"hold-interactions: {error}", file=sys.stderr)
        return 1
    for key in ("counts", "rejection_reasons", "input_association_errors"):
        print(json.dumps(receipt[key], sort_keys=True))
    if args.with_effects:
        print(json.dumps(receipt["effect_counts"], sort_keys=True))
    return int(bool(receipt["counts"]["rejected"] or receipt["input_association_errors"]))


if __name__ == "__main__":
    raise SystemExit(main())
