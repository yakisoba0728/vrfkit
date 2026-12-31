"""Body resets, revivals, temporary deaths and corroborating evidence."""
from __future__ import annotations

from ..parquet import Export, combat_stream, life_history as life, life_links as links
from ..parquet.events import event_rows
from ..parquet.inventory_slots import BUILDS
from ..parquet.life_stream import RAISE, RESET, Stream
from ..parquet.reader import FieldScan
from ..parquet.respawns import BodySignals
from ..parquet.roster import Roster
from ..wire import InputError
from ._ledger import Ledger

STREAMS = "events references inventory reports calls damage episodes snapshots".split()
COUNTS = ("call_rows damage_rows resets reset_writes following_movement yaw_matches revivals self_revivals "
          "revival_reports revival_ultimates revival_kills temporary temporary_ultimates temporary_deaths_nearby "
          "full_damage partial_damage follow_ups inventory_reset_matches damage_reset_matches "
          "damage_inventory_matches damage_round_matches snapshot_reset_matches snapshot_inventory_matches").split()
TOLERANCE = 0.01


def _calls(ledger, calls):
    counts = ledger.counts
    for call in calls:
        counts["call_rows"] += len(call["windows"])
        fn = call["function"]
        if fn == RESET:
            counts["resets"] += 1
            counts["reset_writes"] += bool(call["inventory_rows"])
            following = call["movement"]["following"]
            if following:
                counts["following_movement"] += 1
                counts["yaw_matches"] += following["yaw_error_degrees"] <= TOLERANCE
        elif fn == RAISE:
            events = call["events"]
            counts["revivals"] += 1
            counts["self_revivals"] += call["self_revive"]
            counts["revival_reports"] += bool(call["report_rows"])
            counts["revival_ultimates"] += bool(events["ultimate_rows"])
            counts["revival_kills"] += events["caster_kills_agree"] and events["target_kills_agree"]
        elif fn:
            counts["temporary"] += 1
            counts["temporary_ultimates"] += bool(call["events"]["ultimate_rows"])
            counts["temporary_deaths_nearby"] += bool(call["events"]["death_rows"])
        ledger.emit("calls", call)


def build(source: Export, *, with_checkpoints=False, _sinks=None):
    roster = Roster.read(source)
    if roster.build not in BUILDS:
        raise InputError("unvalidated build")
    ledger = Ledger(STREAMS, COUNTS, sinks=_sinks)
    counts = ledger.counts
    events = life.Events(event_rows(source))
    for item in events.records:
        ledger.emit("events", item)
    stream, signals = Stream(roster), BodySignals(roster)
    scan = FieldScan(source)
    counters = signals.select(scan)
    reports = scan.defer(mask=links.resurrection_probe(roster), columns=("time_ms", "value_i64", "field_name"))
    blocks = scan.defer(mask=links.report_probe())
    damage = scan.defer(mask=combat_stream.damage_mask())
    for entry in stream.references(scan):
        ledger.emit("references", entry)
    calls = list(stream.calls())
    resets = [r for r in calls if r["function"] == RESET]
    writes = [signals.observe(i, r) for i, r in counters]
    index = life.Index(resets, writes, stream.invalid_from)
    # The index and calls own the decoded values needed by the remaining joins.
    del stream, counters, signals
    for row in writes:
        if row["status"] == "decoded":
            prior = index.compare(row["actor_net_guid"], row, row["value"], field=True)
            row.update({k: prior[k] for k in ("reset_count", "preceding_reset", "reset_agrees")})
            counts["inventory_reset_matches"] += row["reset_agrees"] is True
        ledger.emit("inventory", row)
    for item in links.resurrections(source, roster, calls, candidates=reports, blocks=blocks):
        ledger.emit("reports", item)
    temporary = links.associate(calls, writes, ledger.streams["reports"], index, events)
    for hit in links.damage_rows(damage, roster, index, temporary):
        counts["damage_rows"] += len(hit["row_ordinals"])
        if hit["status"] == "decoded":
            context = events.at(hit["time_ms"])
            same = hit["respawn_number"] == hit["victim_respawn_number"]
            hit.update(numbers_agree=same, round_context=context)
            counts["damage_round_matches"] += same and context["round"] == hit["respawn_number"]
            for name in ("reset", "inventory"):
                counts[f"damage_{name}_matches"] += same and hit["life"][name + "_agrees"] is True
            for name in ("full", "partial"):
                counts[name + "_damage"] += len(hit["temporary_" + name + "_rows"])
        ledger.emit("damage", hit)
    life.compare_motion(source, resets)
    _calls(ledger, calls)
    for episode in links.episodes(temporary):
        counts["follow_ups"] += episode["follow_up_ms"] is not None
        ledger.emit("episodes", episode)
    if with_checkpoints:
        for item in links.snapshots(source, roster, index):
            if item["main"]:
                for name in ("reset", "inventory"):
                    counts[f"snapshot_{name}_matches"] += item["main"][name + "_agrees"] is True
            ledger.emit("snapshots", item)
    return ledger.report(with_checkpoints=with_checkpoints, movement_before_ms=life.BEFORE,
                         movement_after_ms=life.AFTER, yaw_tolerance_degrees=TOLERANCE, control_shift_ms=life.SHIFT,
                         revival_ultimate_window_ms=life.LAG, temporary_ultimate_window_ms=life.TEMP,
                         temporary_death_window_ms=life.LAG)
