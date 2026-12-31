"""Compare replicated points with both an observed origin and a conditional zero origin."""
from __future__ import annotations

from bisect import bisect_right
from collections import Counter

from ..parquet import Export, phase_clocks, tactical_signals
from ..parquet.events import event_candidate, event_issue, event_rows, round_starts
from ..parquet.hold_interactions import ACTIVE, POINTS, SPAWN, state_routes, state_value
from ..parquet.movement_evidence import snapshot_evidence
from ..parquet.player_identity import PLAYER_STATE_GROUPS
from ..parquet.reader import group_slots, union
from ..parquet.roster import PLAYER_STATE, STATE_SLOT, Roster
from ..parquet.tactical_signals import OBSERVED, SCORE
from ..parquet.ultimate_points import SERIES, TIME, History, claims, group_payloads, steps
from ..wire import OBJECT_COORDINATES, WireError, field_scope, is_u32, require_u32_keys, same_coordinates
from ._ledger import Ledger
from ._model import Report

USE = "characterUltimateUsed"
PROPERTIES = (*POINTS, ACTIVE)
MEASURES = (*PROPERTIES, "Score")
COUNTERS = (
    "players first_pairs held_only acquired_only first_write_baselines first_write_grants first_write_removed "
    "first_write_rejected held_gain held_loss grants removed last_held both_directions half_grant half_near_switch "
    "repeated_debit distinct_payloads repeated_payloads distinct_payload_repeated_debit prior_true true_within_50 "
    "flag_within_500 minus_2s_flag plus_2s_flag unmatched_event decrease_within_50 plus_2s_decrease open_flag "
    "closed_without_event timestamp_collision unordered_series cp_exact cp_next_one cp_gap cp_overshoot"
).split()


def _candidates(source, decoder=None, *, scan=None):
    routes = state_routes(source.build)
    keys = list(PROPERTIES)
    slots = [routes[key][0] for key in keys]
    probes = []
    if decoder:
        keys.extend((SPAWN, PLAYER_STATE, *phase_clocks.NAMES))
        slots.append(routes[SPAWN][0])
        probes.extend([group_slots((), [STATE_SLOT[0]], suffixes=("_PC_C",)),
                       group_slots({g for g, _ in decoder.routes}, {h for _, h in decoder.routes})])
    probes.append(group_slots(PLAYER_STATE_GROUPS, slots))
    if decoder is None:
        return source.fields(keys, groups=[SCORE], checkpoint=True, mask=union(*probes))
    return (scan or source).fields(keys, groups=[SCORE], mask=union(*probes))


def _value(roster, ordinal, row, checkpoint):
    group, key = row["group_path"], row["field_name"]
    if not field_scope(row, checkpoint) or not same_coordinates(row, row):
        raise WireError("ultimate_coordinates")
    if group == SCORE and key != "Score":
        raise WireError("score_declaration")
    if group == SCORE or key == ACTIVE:
        return tactical_signals.decode(roster, [(ordinal, row)])["value"]
    actor = row["actor_net_guid"]
    opened = roster.actors.on_channel(row)
    if (actor & 1 or actor not in roster.states or group not in PLAYER_STATE_GROUPS or not opened
            or opened["class_path"] != group or roster.build not in OBSERVED or key not in POINTS):
        raise WireError("ultimate_owner")
    return state_value(row, roster.declared, roster.build)


def _record(roster, ordinal, row, checkpoint=None):
    require_u32_keys(ordinal, row, "fields", "time_ms", "packet_id")
    group, name = row["group_path"], row["field_name"]
    if group == SCORE:
        name = "Score"
    if group in PLAYER_STATE_GROUPS:
        routes = state_routes(roster.build)
        name = next((k for k in PROPERTIES if routes[k][0] == row["handle"]), name)
    result = {k: row[k] for k in (*OBJECT_COORDINATES, "handle")}
    result.update(physical_row_ordinal=ordinal, field_name=name, value=None, status="decoded")
    try:
        value = _value(roster, ordinal, row, checkpoint)
        result["value"] = value
        if name == POINTS[0] and not 0 <= value <= 9 or name == POINTS[1] and value <= 0:
            result["status"] = "ultimate_range"
    except WireError as exc:
        result["status"] = str(exc)
    return result


def read_main(source, roster, *, scan=None):
    phases = phase_clocks.Decoder(roster)
    samples, writes, scores = [], [], {}
    slots = {state_routes(roster.build)[k][0] for k in PROPERTIES}
    for i, row in _candidates(source, phases, scan=scan):
        group, h, actor = row["group_path"], row["handle"], row["actor_net_guid"]
        if group == SCORE or row["field_name"] in PROPERTIES or group in PLAYER_STATE_GROUPS and h in slots:
            item = _record(roster, i, row)
            if item["field_name"] == "Score" and item["status"] == "decoded":
                if actor in scores and scores[actor] >= item["value"]:
                    item["status"] = "score_not_increasing"
                scores[actor] = item["value"]
            writes.append(item)
        elif phases.relevant(row):
            samples.append(phases.read(i, row))
        elif key := roster.role(row):
            require_u32_keys(i, row, "fields", "time_ms", "packet_id")
            seq = roster.history[actor, key]
            if seq and (seq[-1][1] > TIME(row) or seq[-1][2] > row["packet_id"]):
                raise WireError("ultimate_body_order")
            roster.observe(i, row, role=key)
    return samples, writes


def _saved(source):
    selected = list(_candidates(source))
    scopes, registries, actors = snapshot_evidence(source.root, source.info, {SCORE, *PLAYER_STATE_GROUPS}, selected)
    populations = {k: Roster(source.build, scopes[k].members if k in scopes else {}, registries[k], population)
                   for k, population in actors.items()}
    for ordinal, row in selected:
        k = row["checkpoint_index"]
        yield dict(_record(populations[k], ordinal, row, k), checkpoint_index=k)


def _phase(timeline, ms):
    step = timeline.through(ms)
    return step and step["phase"]


def uses(roster, events, history, timeline):
    for index, event in enumerate(events):
        if not event_candidate(event, USE):
            continue
        ms, pawn = event["time1"], event["word0"]
        issue = event_issue(event, USE)
        link = roster.at_event(pawn, ms) if issue is None else None
        item = dict(event_row_ordinal=index, time_ms=ms if is_u32(ms) else None,
                    character_net_guid=pawn if is_u32(pawn) else None, status=issue or "ultimate_body")
        if link:
            item.update(status="decoded", player_state_net_guid=link.state, player_state_row_ordinal=link.state_row,
                        spawn_row_ordinal=link.spawn_row, phase=_phase(timeline, ms))
            for key, offset, window in (("evidence", 0, 50), ("within_500", 0, 500),
                                        ("minus_2s", -2000, 500), ("plus_2s", 2000, 500)):
                item[key] = history.corroborate(link.state, ms + offset, delay=window)
        yield item


def _points(ledger, changes, observed, timeline, switches):
    counts, final = ledger.counts, {}
    for step, alt in zip(changes, observed, strict=True):
        state, time = step["actor_net_guid"], TIME(step)
        final.pop(state, None)
        comparison = ("status", "previous_row_ordinal", "held_delta", "grant", "removed")
        step.update(first_write={key: alt[key] for key in comparison},
                    phase=_phase(timeline, time), rounds_started=bisect_right(timeline.starts, time, key=TIME),
                    near_switch=any(abs(t - time) <= 5000 for t in switches))
        if alt["status"] != "decoded":
            counts["first_write_rejected"] += 1
        elif alt["grant"] is None:
            counts["first_write_baselines"] += 1
        else:
            counts.update(first_write_grants=alt["grant"], first_write_removed=alt["removed"])
        ledger.emit("balances", step)
        if step["status"] == "decoded":
            final[state] = step["held"]
            counts.update(held_only=not step["acquired_present"], acquired_only=not step["held_present"],
                          first_pairs=step["zero_origin"])
            if step["grant"] is not None:
                counts.update(grants=step["grant"], removed=step["removed"], held_gain=step["held_delta"] > 0,
                              held_loss=step["held_delta"] < 0, both_directions=min(step["grant"], step["removed"]) > 0,
                              half_grant=step["half_grant"], half_near_switch=step["half_grant"] and step["near_switch"])
    counts.update(players=len(final), last_held=sum(final.values()))


def _markers(ledger, history, decoded):
    for event in decoded:
        ledger.emit("uses", event)
        if event["status"] != "decoded":
            continue
        nearby = event["evidence"]
        later = event["plus_2s"]
        matched = event["within_500"]["corroborated"]
        ledger.counts.update(distinct_payloads=event["payload_index"] == 0, repeated_payloads=event["payload_index"] > 0,
                             flag_within_500=matched, unmatched_event=not matched, prior_true=nearby["prior_flag"] is True,
                             true_within_50=bool(nearby["true_row_ordinals"]), plus_2s_flag=later["corroborated"],
                             minus_2s_flag=event["minus_2s"]["corroborated"],
                             decrease_within_50=bool(nearby["held_decrease_row_ordinals"]),
                             plus_2s_decrease=bool(later["held_decrease_row_ordinals"]))
    ledger.counts.update(repeated_debit=claims(decoded),
                         distinct_payload_repeated_debit=claims(e for e in decoded if e.get("payload_index") == 0))
    for window in history.spans(decoded):
        closed = window["end_ms"] is not None
        ledger.counts.update(open_flag=not closed and not window["interrupted"],
                             closed_without_event=closed and not window["event_row_ordinals"])
        ledger.emit("spans", window)


def _snapshots(ledger, history, records, saved):
    freq = Counter((item["checkpoint_index"], SERIES(item)) for item in records)
    for item in records:
        if item["status"] == "decoded":
            if freq[item["checkpoint_index"], SERIES(item)] > 1:
                item["status"] = "cp_duplicate"
            else:
                item.update(history.compare(item))
                saved[item["field_name"]] += 1
                ledger.counts[item["result"]] += 1
                ledger.counts["cp_overshoot"] += item["overshoot"]
                if item["result"] == "cp_gap":
                    item["status"] = "cp_gap"
        ledger.emit("snapshots", item)


def build(source: Export, *, with_checkpoints=False) -> Report:
    roster = Roster.read(source)
    events = event_rows(source)
    samples, writes = read_main(source, roster)
    starts = round_starts(events)
    if not starts and (samples or writes or any(event_candidate(event, USE) for event in events)):
        raise WireError("ability_no_round")
    timeline = phase_clocks.Timeline(samples, starts)
    switches = [e["time1"] for e in events if e["group"] == "switchTeams" and not event_issue(e, "switchTeams")]
    ledger = Ledger(("writes", "balances", "uses", "spans", "snapshots"), COUNTERS)
    main, saved = (Counter(dict.fromkeys(MEASURES, 0)) for _ in (0, 1))
    for write in writes:
        ledger.emit("writes", write)
        if write["status"] == "decoded":
            main[write["field_name"]] += 1
    balances = list(steps(writes))
    history = History(writes, balances)
    for key, values in (("unordered_series", history.unordered), ("timestamp_collision", history.collisions)):
        ledger.counts[key] = len(values)
        ledger.reject(key, len(values))
    _points(ledger, balances, steps(writes, basis="first_write"), timeline, switches)
    markers = list(uses(roster, events, history, timeline))
    group_payloads(events, markers)
    _markers(ledger, history, markers)
    if with_checkpoints:
        _snapshots(ledger, history, list(_saved(source)), saved)
    return ledger.report(main_fields=main, saved_fields=saved, with_checkpoints=with_checkpoints)
