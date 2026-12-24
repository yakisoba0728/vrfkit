"""Distinguish a mixed round-boundary checkpoint from a bad counter.

The saved amount and purchases still match the main stream through the
checkpoint. The two limits already match the first paired write after
the form closes. Keep the failed comparison and both source ordinals.
Never use a checkpoint to change the main history.
"""
from __future__ import annotations

from collections import defaultdict

from ability_resources import CHARGE
from resource_forms import ALLOWANCE, MAX
from resource_history import ORDER, TIME
from resource_respawns import ITEM

MISMATCH = "resource_snapshot_bits"


def _pair(change, maximum, allowance):
    slot = change["inventory"]
    if not slot or slot["slot"] != 5 or slot["item_net_guid"] != change["item_net_guid"]:
        return None
    pair = {}
    for h, key, value in ((3, MAX, maximum), (7, ALLOWANCE, allowance)):
        field = change["limits"][key]
        if not field or not field["same_packet"] or field["value"] != value:
            return None
        pair[h] = field["row_ordinal"]
    return pair if pair[3] == change["row_ordinal"] else None


def _candidate(form, context, limits):
    if (form["restore_row"] is None or form["close_ms"] is None or form["restore_minus_close_ms"] <= 0
            or len(form["owner_changes"]) != 2 or len(form["death_events"]) != 1 or len(form["round_starts"]) != 1
            or not form["restore_signals"]["advanced"]):
        return None
    low, high = limits.by_index[form["limit_row"]], limits.by_index[form["restore_row"]]
    first, second = _pair(low, 1, 0), _pair(high, 2, 1)
    purchased = high["limits"]["ChargesBoughtThisRound"]
    if not first or not second or not purchased or not purchased["same_packet"] or purchased["value"] != 0:
        return None
    item, body = low["item_net_guid"], low["owner_net_guid"]
    drop, take = (r for r in context.owners[item] if ORDER(r) in form["owner_changes"])
    if (drop["status"] != "decoded" or drop["value"] != 0 or TIME(drop) != form["close_ms"]
            or take["status"] != "decoded" or take["value"] != body or ORDER(take) != high["owner_row_ordinal"]
            or TIME(take) != TIME(high) or take["packet_id"] != high["packet_id"]):
        return None
    start, = (r for r in context.rounds.starts if r["event_row_ordinal"] in form["round_starts"])
    if TIME(start) <= TIME(drop):
        return None
    proof = dict(form_net_guid=form["form_net_guid"], close_ordinal=form["close_ordinal"],
                 clear_owner_row=ORDER(drop), return_owner_row=ORDER(take),
                 respawn_row=form["restore_signals"]["respawn_rows"][0], round_event_row=start["event_row_ordinal"],
                 death_event_row=form["death_events"][0]["event_row_ordinal"], limit_row=first[3],
                 restore_row=second[3], restore_delay_ms=form["restore_minus_close_ms"])
    return (item, low["object_net_guid"], TIME(drop)), (first, second, proof)


def _compare(rows, candidate, main):
    if ([r["handle"] for r in rows] not in ([2, 3, 5, 7], [2, 3, 5, 6, 7])
            or len({(r["checkpoint_index"], r["checkpoint_id"], r["packet_id"]) for r in rows}) != 1):
        return {}
    saved = {r["handle"]: r for r in rows}
    if (saved[2]["value"] not in (0, 1) or saved[5]["value"] != 1
            or 6 in saved and saved[6]["value"] != 0
            or any(r["status"] != "decoded" for h, r in saved.items() if h not in (3, 7))):
        return {}

    first, second, proof = candidate
    result = {}
    for h in (3, 7):
        row = saved[h]
        new = main[second[h]]
        compare = row["main"]
        if (row["status"] != MISMATCH or compare["rows_at_time"] or compare["through_row_ordinal"] != first[h]
                or new["previous_row_ordinal"] != first[h] or row["bit_count"] != new["bit_count"]
                or row["raw_bits_hex"] != new["raw_bits_hex"]):
            return {}
        result[ORDER(row)] = dict(row, status="decoded", comparison_status=MISMATCH,
                                  boundary=dict(proof, restored_field_row=ORDER(new)))
    return result


def annotate(snapshots, context, history, limits):
    """Require a unique form, owner transition and both matching raw limits."""
    if not any(r["status"] == MISMATCH and r["class_path"] == ITEM for r in snapshots):
        return snapshots
    candidates, groups = defaultdict(list), defaultdict(list)
    for form in limits.forms:
        if pair := _candidate(form, context, limits):
            key, proof = pair
            candidates[key].append(proof)
    for row in snapshots:
        if row["class_path"] == ITEM and row["group_path"] == CHARGE:
            groups[row["actor_net_guid"], row["object_net_guid"], TIME(row)].append(row)
    main = {ORDER(r): r for r in history.rows}
    result = {}
    for key, rows in groups.items():
        if len(candidates[key]) == 1:
            result.update(_compare(rows, candidates[key][0], main))
    return [result.get(ORDER(r), r) for r in snapshots]
