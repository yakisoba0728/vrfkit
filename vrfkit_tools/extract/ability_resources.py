"""Corroborate cast identity, spending, charge and cooldown observations."""
from __future__ import annotations

from ..parquet import Export, ability_resources as fields, resource_history as resources
from ..parquet.ability_history import Casts
from ..parquet.ability_stream import Stream
from ..parquet.events import event_candidate, event_rows, round_starts
from ..parquet.inventory_slots import BUILDS
from ..parquet.phase_samples import ELAPSED, WORLD
from ..parquet.reader import FieldScan
from ..parquet.resource_forms import Limits
from ..parquet.resource_links import LAG, WINDOW, Context
from ..parquet.respawns import BodySignals
from ..parquet.roster import Roster
from ..wire import InputError
from ._ledger import Ledger

STREAMS = ("resources snapshots missing owners scores deaths rounds references inventory phases clocks updates casts "
           "placements comparisons spending cooldowns respawns ultimates smoke_limits post_death").split()
METRICS = ("cast_rows matching_snapshots prior_matching_snapshots amounts differences bound_decreases observed_cast "
           "phase_cast buy_end_cast shifted_observed_cast shifted_phase_cast shifted_buy_end_cast signature_rows "
           "signature_with_score signature_with_death shifted_signature_with_score shifted_signature_with_death "
           "cooldown_gains shifted_cooldown_gains rewrites world_samples matching_world_samples boundary_snapshots "
           "forms_with_limit forms_with_death restorations restorations_with_life restorations_with_ultimate").split()


def _casts(ledger, context, timeline, game):
    stream = context.stream
    reader = Casts(stream)
    previous = {}
    for rows in stream.updates():
        update, frames = reader.read(rows)
        ledger.counts["cast_rows"] += len(rows)
        ledger.emit("updates", update)
        for frame in frames:
            index, values = frame["cast_index"], frame["values"]
            points, origin = values["effect_locations"], values["source_rows"]["cast_location"]
            signature = origin, tuple(p["row_ordinal"] for p in points)
            prior, parent = previous.get(index, (None, None))
            if signature != prior:
                previous[index] = signature, frame["parent_row_ordinal"]
                ledger.emit("placements", dict(cast_index=index, parent_row_ordinal=frame["parent_row_ordinal"],
                                               previous_placement_parent=parent, time_ms=update["time_ms"],
                                               packet_id=update["packet_id"], cast_location_row=origin,
                                               cast_location=values["cast_location"], effect_locations=points))
    for cast in reader.summaries(timeline, game):
        context.cast(cast)
        data = {k: v for k, v in cast["values"].items() if k not in ("player", "effects")}
        ledger.emit("casts", dict(cast, values=data))


def _compare(ledger, context, history, game):
    counts = ledger.counts
    samples = context.stream.samples.by_field
    for row, link, spend in context.comparisons(history, samples.get((game, ELAPSED), ())):
        ledger.emit("comparisons", link)
        if row["field_name"] == fields.AMOUNT:
            counts["amounts"] += 1
            counts["differences"] += row["difference"] is not None
        if sig := link["signature"]:
            counts["signature_rows"] += 1
            for prefix in ("", "shifted_"):
                counts[prefix + "signature_with_score"] += bool(sig[prefix + "score_rows"])
                counts[prefix + "signature_with_death"] += any(e["owner_agrees"] for e in sig[prefix + "deaths"])
        if spend:
            ledger.emit("spending", spend)
            counts["bound_decreases"] += spend["eligible"]
            for prefix in ("", "shifted_"):
                counts[prefix + "observed_cast"] += bool(link[prefix + "casts"])
                counts[prefix + "phase_cast"] += bool(spend[prefix + "reported_phase"])
                counts[prefix + "buy_end_cast"] += bool(spend[prefix + "buy_end"])
    for span in resources.cooldowns(history, samples.get((game, WORLD), ())):
        ledger.emit("cooldowns", span)
        counts["rewrites"] += span["reason"] == "rewrite"
        counts["world_samples"] += span["world"]["equal"] is not None
        counts["matching_world_samples"] += span["world"]["equal"] is True
        for prefix, name in (("", "end_amounts"), ("shifted_", "shifted_amounts")):
            entries = span[name]
            counts[prefix + "cooldown_gains"] += bool(entries and len(entries) == 1 and entries[0]["difference"] == 1)


def build(source: Export, *, with_checkpoints=False, _sinks=None):
    roster = Roster.read(source)
    if roster.build not in BUILDS:
        raise InputError("unvalidated build")
    events = event_rows(source)
    starts = round_starts(events)
    ledger = Ledger(STREAMS, METRICS, sinks=_sinks)
    stream = Stream(roster)
    context = Context(stream, starts)
    for start in starts:
        ledger.emit("rounds", start)
    for i, event in enumerate(events):
        if event_candidate(event, "characterDeath"):
            ledger.emit("deaths", context.death(i, event))
    scan = FieldScan(source)
    selected = fields.resources(scan, context, ledger)
    signals = BodySignals(roster, smoke=True)
    counters = signals.select(scan)
    timeline = stream.publish(scan, starts, ledger)
    game = stream.phase_rows[0]["actor_net_guid"] if timeline else None
    _casts(ledger, context, timeline, game)
    history = resources.History(selected, roster.actors)
    for row in history.rows:
        ledger.emit("resources", row)
    for name, entry in signals.records(counters, events):
        ledger.emit(name, entry)
    limits = Limits(context, history, signals)
    for item in limits.changes:
        ledger.emit("smoke_limits", item)
    counts = ledger.counts
    for form in limits.forms:
        ledger.emit("post_death", form)
        counts["forms_with_limit"] += form["limit_row"] is not None
        counts["forms_with_death"] += len(form["death_events"]) == 1
        if restore := form["restore_signals"]:
            counts["restorations"] += 1
            counts["restorations_with_life"] += restore["advanced"] is True
            counts["restorations_with_ultimate"] += bool(restore["ultimate_rows"])
    _compare(ledger, context, history, game)
    if with_checkpoints:
        main = {resources.ORDER(r): r for r in history.rows}
        for saved, missing in fields.snapshots(source, history):
            for row in limits.annotate(saved, main):
                counts["boundary_snapshots"] += "boundary" in row
                if link := row["main"]:
                    counts["matching_snapshots"] += link["through_equal"] is True
                    counts["prior_matching_snapshots"] += link["prior_equal"] is True
                ledger.emit("snapshots", row)
            for item in missing:
                ledger.emit("missing", item)
    return ledger.report(with_checkpoints=with_checkpoints, timing_window_ms=WINDOW, death_window_ms=LAG)
