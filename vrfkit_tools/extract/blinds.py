"""Blind intervals on original recipients, independent effect calls and duration controls."""
from __future__ import annotations

from dataclasses import dataclass

from ..parquet import Export, blind_casts, blind_cues, blind_effects, blind_manager, blind_motion, blind_sources
from ..parquet.ability_history import Casts
from ..parquet.ability_stream import Stream
from ..parquet.blind_assets import CONFIGS
from ..parquet.blind_effects import Effects
from ..parquet.events import event_rows, round_starts
from ..parquet.inventory_slots import BUILDS
from ..parquet.movement_evidence import Position
from ..parquet.parameters import call_streams
from ..parquet.reader import FieldScan
from ..parquet.respawns import BodySignals
from ..parquet.roster import Roster
from ..wire import InputError, Vector
from ._ledger import Ledger

STREAMS = ("rounds phases clocks inventory teams references updates statistics amounts respawns ultimates "
           "source_references tracks cues bursts effects holds writes entries snapshot_writes snapshots").split()
METRICS = ("manager_rows snapshot_rows cue_rows effect_rows cast_rows played stopped moved open_ended sourced "
           "enemy ally self other compared_views shifted_views matched_statistics same_causer earlier_control "
           "later_control team_agreements cue_agreements cue_disagreements matching_snapshots cleared_causers").split()


@dataclass(frozen=True, slots=True)
class Command:
    first: Position
    last_row: int
    movement_time: float | None
    difference_ticks: int | None


@dataclass(frozen=True, slots=True)
class Interval:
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
    final_location: Vector | None

    def causer_at_row(self, row: int) -> int | None:
        if row < self.first.row or self.end and row >= self.end.row:
            return None
        if self.invalidated_at is not None and row >= self.invalidated_at:
            return None
        return 0 if self.causer_clear and row >= self.causer_clear.row else self.causer


@dataclass(frozen=True, slots=True)
class Evidence:
    windows: int
    intervals: tuple[Interval, ...]
    refused: tuple[tuple[int, str], ...]

    def departures(self):
        return ((i, row.end) for i, row in enumerate(self.intervals) if row.end)

    def for_recipient(self, actor):
        return ((i, row) for i, row in enumerate(self.intervals) if row.first.actor == actor)


def select(scan):
    manager = scan.defer([blind_manager.LONGEST], prefixes=[blind_manager.ARRAY], groups=[blind_manager.GROUP])
    return manager, blind_effects.select(scan)


def evidence(source, *, roster=None, selected=None) -> Evidence:
    if not isinstance(source, Export):
        source = Export.open(source)
    roster = roster or Roster.read(source)
    if selected is None:
        scan = FieldScan(source)
        marks = blind_effects.select(scan)
        manager = scan.fields([blind_manager.LONGEST], prefixes=[blind_manager.ARRAY], groups=[blind_manager.GROUP])
    else:
        manager, marks = selected
    population = blind_manager.population(source, roster, rows=manager)
    effects = Effects.read(source, roster, population.entries, selected=marks)
    lookup = {call["first_row_ordinal"]: call for call in effects.calls}
    positions, failures, intervals = {}, [], []
    for row in population.writes:
        n = row["last_row_ordinal"]
        if row["status"] != "decoded":
            failures.append((n, row["status"]))
        elif row["kind"] == "array":
            positions[n] = Position.read(n, row)

    def boundary(value):
        return positions[value["parent_row_ordinal"]] if value else None

    def call(i, delta):
        if i is not None:
            row = lookup[i]
            return Command(Position.read(i, row), row["last_row_ordinal"], row["event"]["movement_time"], delta)
        return None

    for row in population.entries:
        v, rule = row["values"], CONFIGS.get(row["config_path"])
        cause = roster.actors.at(v["CausingActor"], row)
        path = cause["class_path"] if cause and rule and cause["class_path"] in rule.causers else None
        proof = effects.connect(row, rule if path else None)
        intervals.append(Interval(positions[row["first_parent_ordinal"]], positions[row["last_parent_ordinal"]],
                                  boundary(row["end"]), row["invalidated_at"], row["moves"], boundary(row["causer_clear"]),
                                  v["BlindId"], v["EffectID"], v["SourceID"], v["bLocalEffect"], v["bTransient"],
                                  v["BlindConfig"], v["CausingActor"], path, v["InitialDuration"], v["StartNetMovementTime"],
                                  call(proof["play_row"], proof["start_difference"]),
                                  call(proof["stop_row"], proof["stop_difference"]), proof["location"]))
    return Evidence(len(positions), tuple(intervals), tuple(failures))


def _context(source, stream, ledger, scan):
    events = event_rows(source)
    starts = round_starts(events)
    for start in starts:
        ledger.emit("rounds", start)
    signals = BodySignals(stream.roster)
    counters = signals.select(scan)
    timeline = stream.publish(scan, starts, ledger)
    for name, item in signals.records(counters, events):
        ledger.emit(name, item)
    casts = Casts(stream)
    for run in stream.updates():
        ledger.counts["cast_rows"] += len(run)
        ledger.emit("updates", casts.read(run)[0])
    stats = blind_casts.Statistics(casts.changes)
    for change in stats.changes:
        ledger.emit("statistics", change)
    for row in stats.writes:
        ledger.emit("amounts", row)
    return timeline, signals, stats


def _emit(ledger, name, rows, counter=None):
    for row in rows:
        if counter:
            ledger.counts[counter] += len(row["windows"])
        ledger.emit(name, row)


def _recipients(stream, entries, sources, timeline, effects, signals):
    for entry in entries:
        rule = CONFIGS.get(entry["config_path"])
        source = sources.connect(entry, rule)
        phase = timeline and timeline.at(entry["first_parent_ordinal"], entry["time_ms"], entry["packet_id"])
        entry.update(phase=phase, source=source, effects=effects.connect(entry, rule),
                     participants=blind_sources.participants(stream.people, entry, source),
                     departure=blind_sources.departure(entry, signals))


def _summary(ledger, entry):
    fx, stat = entry["effects"], entry["statistic"]
    counts = ledger.counts
    counts["played"] += fx["play_row"] is not None
    counts["stopped"] += fx["stop_row"] is not None
    counts["moved"] += entry["moves"] > 0
    counts["open_ended"] += entry["end"] is None and entry["invalidated_at"] is None
    counts["sourced"] += entry["source"] is not None
    counts[(entry["participants"] or {}).get("relation") or "other"] += 1
    counts["matched_statistics"] += stat["write_index"] is not None
    counts["same_causer"] += stat["basis"] == "same_causer"
    counts["team_agreements"] += stat.get("team_agrees") is True
    for key in ("earlier_control", "later_control"):
        counts[key] += stat.get(key) is not None
    if motion := entry["motion"]:
        counts["compared_views"] += motion["aligned"]["view"] is not None
        counts["shifted_views"] += motion["shifted"]["view"] is not None
    ledger.emit("entries", entry)


def build(source: Export, *, with_checkpoints=False, _sinks=None):
    roster = Roster.read(source)
    if roster.build not in BUILDS:
        raise InputError("unvalidated build")
    ledger, stream = Ledger(STREAMS, METRICS, sinks=_sinks), Stream(roster, teams=True)
    scan = FieldScan(source)
    manager, effect_marks = select(scan)
    references = blind_sources.select(scan, roster)
    cue_marks = blind_cues.select(scan)
    holds = scan.defer(mask=blind_motion.hold_probe())
    timeline, signals, stats = _context(source, stream, ledger, scan)
    population = blind_manager.population(source, roster, rows=manager)
    entries = population.entries
    _emit(ledger, "writes", population.writes, "manager_rows")
    sources = blind_sources.Sources(references, stream)
    _emit(ledger, "source_references", sources.references)
    _emit(ledger, "tracks", sources.tracks.values())
    index, effect_plan = blind_effects.prepare(source, roster, entries, effect_marks)
    cue_plan = blind_cues.prepare(source, roster, cue_marks)
    plays, flashes = call_streams(source, effect_plan, cue_plan)
    effects = Effects(roster, index, plays)
    cues = blind_cues.Cues(roster, flashes)
    _emit(ledger, "effects", effects.calls, "effect_rows")
    _emit(ledger, "cues", cues.calls, "cue_rows")
    _recipients(stream, entries, sources, timeline, effects, signals)
    motion = blind_motion.Motion(source, roster, entries, holds)
    _emit(ledger, "holds", motion.holds)
    valid = not ledger.reasons and all(row["status"] == "decoded" for row in entries)
    for entry, stat in zip(entries, blind_casts.associate(entries, stats, valid), strict=True):
        actor = entry["values"]["CausingActor"]
        comparison = motion.compare(entry, sources.tracks.get(actor), cues.one(actor)) if valid else None
        entry.update(statistic=stat, motion=comparison)
        _summary(ledger, entry)
    for row in blind_cues.bursts(sources.tracks, cues, entries, valid):
        ledger.counts["cue_agreements"] += row["enemy_agrees"] is True
        ledger.counts["cue_disagreements"] += row["enemy_agrees"] is False
        ledger.emit("bursts", row)
    if with_checkpoints:
        saved = blind_manager.population(source, roster, checkpoint=True)
        _emit(ledger, "snapshot_writes", saved.writes, "snapshot_rows")
        for entry in saved.entries:
            eligible = valid and entry["status"] == "decoded" and entry["invalidated_at"] is None
            link = blind_manager.comparison(entry, entries) if eligible else None
            if link:
                ledger.counts["matching_snapshots"] += 1
                ledger.counts["cleared_causers"] += link["causer_cleared"]
            ledger.emit("snapshots", dict(entry, main=link))
    return ledger.report(with_checkpoints=with_checkpoints, movement_shift_ticks=blind_motion.SHIFT,
                         movement_window_ms=blind_motion.WINDOW, phase_tolerance_ms=blind_casts.LAG,
                         statistic_window_ms=blind_casts.WINDOW)
