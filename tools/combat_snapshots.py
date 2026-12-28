"""Compare checkpoint K/D/A with the same main-stream player and component.

Use build(directory) on an export with checkpoints. The two clocks share
milliseconds, never ordinals or packet numbers. Every comparison keeps the
last actual write at or before the saved frame. Missing writes stay unknown.

Use review(directory, selection) for independent saved properties. Neither
API transfers actor or array state between checkpoints.
"""
from __future__ import annotations

from bisect import bisect_right
from collections import defaultdict
from dataclasses import dataclass
from operator import attrgetter
from pathlib import Path
from typing import NamedTuple

import pyarrow as pa
import pyarrow.compute as pc

from ability_lineage import Position
from atomic_io import load_manifest
import blind_manager
import blind_populations
from combat_actors import COUNTERS, SCORES, Roster
import combat_evidence
import combat_reports
import combat_stream
import continuous_values
import extract_effect_phases as phases
import extract_item_custody as items
import extract_rounds as spike
from movement_evidence import snapshot_evidence
from player_identity import PLAYER_STATE_GROUPS
from replication_schema import Declarations, population_table, snapshot_index
import spike_calls
import spike_clock
import ultimate_rewards as rewards
from wire_bits import (CP_FIELDS, FIELDS, WireError, field_scope, group_slots, iter_selected,
                       require_field_clock, text_mask)


@dataclass(frozen=True)
class Write:
    row: int
    time_ms: int
    packet: int
    channel: int
    player: int
    component: int
    counter: str
    value: int
    checkpoint: int | None = None

    @property
    def series(self):
        return self.player, self.component, self.counter


@dataclass(frozen=True)
class Snapshot:
    saved: Write
    prior: Write | None
    following: Write | None

    @property
    def agrees(self):
        """Whether this value matches through the saved frame, if comparable."""
        return self.prior.value == self.saved.value if self.prior else None

    @property
    def next_millisecond(self):
        """Independent timing diagnostic. A later value never replaces prior."""
        return bool(self.following and self.following.time_ms == self.saved.time_ms + 1
                    and self.following.value == self.saved.value)


class History:
    """Local K/D/A evidence ordered by physical row within each stream."""

    def __init__(self, main, saved):
        self.main = tuple(main)
        series = defaultdict(list)
        for write in self.main:
            rows = series[write.series]
            if (write.checkpoint is not None or (rows and (
                    rows[-1].row >= write.row or rows[-1].packet > write.packet
                    or rows[-1].time_ms > write.time_ms))):
                raise WireError("counter_order")
            rows.append(write)
        snapshots = []
        seen = set()
        for write in saved:
            key = (write.checkpoint, write.series)
            if write.checkpoint is None or key in seen:
                raise WireError("counter_snapshot")
            seen.add(key)
            rows = series.get(write.series, ())
            split = bisect_right(rows, write.time_ms, key=attrgetter("time_ms"))
            snapshots.append(Snapshot(write, rows[split - 1] if split else None,
                                      rows[split] if split < len(rows) else None))
        self.snapshots = tuple(snapshots)

    def for_counter(self, player, counter):
        """Select saved rows without collapsing distinct components."""
        return (x for x in self.snapshots if x.saved.player == player and x.saved.counter == counter)

    def echoes_after(self, write, time_ms):
        """Exact repeats strictly after a hit while write is still the latest."""
        return (x for x in self.for_counter(write.player, write.counter)
                if x.saved.time_ms > time_ms and x.prior == write and x.agrees)


def _rows(export, saved):
    path, columns = (("checkpoint_fields.parquet", CP_FIELDS) if saved else ("fields.parquet", FIELDS))
    slots = pa.array([h for h, _ in COUNTERS.values()], pa.uint32())
    names = pa.array(list(COUNTERS))

    def mask(batch):
        group = text_mask(batch, "group_path", pc.equal, SCORES)
        selected = pc.or_kleene(text_mask(batch, "field_name", pc.is_in, names),
                                pc.is_in(batch.column("handle"), slots))
        return pc.and_(group, selected)

    return iter_selected(export / path, columns, mask, probe_columns=["group_path", "field_name", "handle"])


def _write(roster, i, row, checkpoint=None):
    require_field_clock(i, row)
    if (not field_scope(row, checkpoint) or row["field_name"] not in COUNTERS
            or row["group_path"] != SCORES or not row["actor_net_guid"]):
        raise WireError("counter_source")
    sample = roster.observe(i, row)
    if sample["status"] != "decoded":
        raise WireError(sample["status"])
    return Write(i, row["time_ms"], row["packet_id"], row["channel_index"], row["actor_net_guid"],
                 row["object_net_guid"], row["field_name"], sample["value"], checkpoint)


def build(directory):
    """Read checked K/D/A writes and snapshots. Refuse ambiguous sources."""
    export = Path(directory)
    manifest = load_manifest(export)
    main = combat_stream.roster(export, manifest)
    writes = [_write(main, i, row) for i, row in _rows(export, False)]
    rows = list(_rows(export, True))
    groups, registries, actors = snapshot_evidence(export, manifest, {*PLAYER_STATE_GROUPS, SCORES}, rows)
    rosters = {k: Roster(manifest["replay_build"], groups.get(k, Declarations()).members,
                         registries[k], population) for k, population in actors.items()}
    return History(writes, (_write(rosters[row["checkpoint_index"]], i, row, row["checkpoint_index"])
                            for i, row in rows))


@dataclass(frozen=True, slots=True)
class Selection:
    """Select saved populations independently of the main-stream review."""
    reports: bool = False
    spike: bool = False
    rewards: bool = False
    streaks: bool = False
    items: bool = False
    phases: bool = False
    blinds: bool = False

    @classmethod
    def all(cls):
        return cls(reports=True, spike=True, rewards=True, streaks=True, items=True, phases=True, blinds=True)


class Identity(NamedTuple):
    player: int
    identity_row: int


class Ownership(NamedTuple):
    player: int
    controller: int
    owner_row: int
    state_owner_row: int


class Pair(NamedTuple):
    round_index: int
    report_index: int
    interaction_index: int
    round_number: int | None
    participant_row: int | None
    participant: int | None
    dealt_regions: int
    received_regions: int
    assist_type: tuple[int, int] | None
    killer: tuple[int, int] | None
    same_time_participant: Identity | None = None


class Report(NamedTuple):
    fields: range
    position: Position
    reporter: int | None
    pairs: tuple[Pair, ...]
    same_time_reporter: Ownership | None = None


class Reports(NamedTuple):
    windows: tuple[Report, ...]
    refused: tuple[int, ...]


class Spike(NamedTuple):
    writes: tuple[spike.SpikeWrite, ...]
    clocks: tuple[spike.SpikeClock, ...]
    refused: tuple[int, ...]


class Slot(NamedTuple):
    """One saved value. It cannot establish a reward delta."""
    position: Position
    binding: rewards.Binding
    slot: int
    first_row: int
    presence: int
    words: tuple[int | None, ...]
    label: str | None
    instances: int | None
    strategy: int | None
    source: int | None

    def transmitted_word(self, word):
        """Wire word if present in this update, including an explicit zero."""
        return self.words[word] if 0 <= word < 9 and self.presence & (1 << word) else None


class Rewards(NamedTuple):
    slots: tuple[Slot, ...]
    windows: int
    transmitted_words: int
    zero_words: int
    refused: tuple[int, ...]

    def for_player(self, state):
        return (s for s in self.slots if s.binding.player == state)


class Streaks(NamedTuple):
    observations: tuple[rewards.Streak, ...]
    refused: tuple[int, ...]

    def counts(self):
        return (s for s in self.observations if s.streak_present)

    def recipients(self):
        return (s for s in self.observations if s.team_present)


class Target(NamedTuple):
    position: Position
    value: int


class Origin(NamedTuple):
    position: Position
    location: tuple[float, float, float]


class Targets(NamedTuple):
    usable_targets: tuple[Target, ...]
    origins: tuple[Origin, ...]
    pulled_writes: tuple[Target, ...]
    refused: tuple[int, ...]


class Properties(NamedTuple):
    readings: tuple[phases.Reading, ...]
    references: tuple[phases.Reference, ...]
    trail_windows: tuple[phases.TrailWindow, ...]
    levitations: tuple[phases.Levitation, ...]
    refused: tuple[phases.Refusal, ...]


class Blind(NamedTuple):
    blind_id: int
    effect_id: int
    source_id: str
    local: bool
    transient: bool
    initial_duration: float
    start_net_movement_time: float
    blind_config: int
    causing_actor: int


class BlindUpdate(NamedTuple):
    position: Position
    slots: tuple[Blind, ...]
    reported_longest: float | None


class Blinds(NamedTuple):
    updates: tuple[BlindUpdate, ...]
    refused: tuple[int, ...]


class Checkpoint(NamedTuple):
    """Global row ranges in the checkpoint tables. All actor links are local."""
    index: int
    fields: range
    actors: range
    reports: Reports | None
    spike: Spike | None
    rewards: Rewards | None
    streaks: Streaks | None
    items: Targets | None
    phases: Properties | None
    blinds: Blinds | None


class Saved(NamedTuple):
    selected: Selection
    checkpoints: tuple[Checkpoint, ...]

    def checkpoint(self, index):
        return self.checkpoints[index] if 0 <= index < len(self.checkpoints) else None

    def for_field(self, row):
        """Locate the checkpoint containing a physical checkpoint field row."""
        index = bisect_right(self.checkpoints, row, key=lambda c: c.fields.stop)
        cp = self.checkpoint(index)
        return cp if cp is not None and row in cp.fields else None

    def pairs_for(self, interaction: combat_evidence.Interaction):
        """Find unique saved component and slot observations, including changed values.

        The same-time bindings may be recorded later in a checkpoint. They
        never establish a player for a main event or date an earlier assist.
        """
        actor, obj, ri, rj, rk, _ = interaction.slot
        for cp in self.checkpoints:
            if cp.reports is None:
                continue
            rows = [w for w in cp.reports.windows if (w.position.actor, w.position.component) == (actor, obj)]
            if len(rows) != 1:
                continue
            w, = rows
            if (not w.same_time_reporter or w.same_time_reporter.player != interaction.reporter
                    or w.reporter not in (None, interaction.reporter)):
                continue
            pairs = [p for p in w.pairs if (p.round_index, p.report_index, p.interaction_index) == (ri, rj, rk)]
            if len(pairs) != 1:
                continue
            p, = pairs
            if (p.round_number is not None and p.round_number == interaction.round_number
                    and p.same_time_participant and p.same_time_participant.player == interaction.participant
                    and p.participant in (None, interaction.participant)):
                yield cp.index, w, p


def _ranges(indices, count, expected):
    """Check coverage and order, allowing empty snapshots between runs."""
    if type(expected) is not int or len(indices) != expected or indices.null_count:
        raise WireError("snapshot_coverage")
    runs = pc.run_end_encode(indices)
    bounds = []
    start = 0
    for index, end in zip(runs.values.to_pylist(), runs.run_ends.to_pylist()):
        if not len(bounds) <= index < count:
            raise WireError("snapshot_order")
        bounds.extend([range(start, start)] * (index - len(bounds)))
        bounds.append(range(start, end))
        start = end
    bounds.extend([range(start, start)] * (count - len(bounds)))
    return bounds


class _Links:
    """Same-millisecond role evidence. Never shared with a prior binding."""

    def __init__(self, roster):
        self.accounts, self.identities, self.owners, self.players = {}, {}, {}, {}

        def unique(table, key, value):
            table[key] = value if key not in table else None

        for (actor, key), writes in roster.history.items():
            for i, time, packet, value in writes:
                live = roster.actors.at(actor, dict(time_ms=time, packet_id=packet))
                if key == "UniqueId":
                    unique(self.accounts, (time, actor), i)
                    if live and value:
                        unique(self.identities, (time, value), Identity(actor, i))
                if key == "Owner":
                    owner = (value, i) if live and value and value != actor and not value & 1 else None
                    unique(self.owners, (time, actor), owner)
                    if owner and actor in roster.states:
                        unique(self.players, (time, value), actor)

    def identity(self, time, subject):
        found = self.identities.get((time, subject))
        if found and self.accounts.get((time, found.player)) == found.identity_row:
            return found
        return None

    def owner(self, time, actor):
        owner = self.owners.get((time, actor))
        if not owner:
            return None
        player = self.players.get((time, owner[0]))
        other = self.owners.get((time, player))
        if player and player != actor and other and other[0] == owner[0]:
            return Ownership(player, owner[0], owner[1], other[1])
        return None


def _pair(view, change, links, subjects, time):
    number = view["round_num"]
    if number != view["round_number"] or number is not None and number < 0:
        number = None
    assist = change["assist"] or {}

    def member(label, key):
        i = assist.get(label + "_row_ordinal")
        return None if i is None else (i, assist[key])

    dealt = sum(r["side"] == "dealt" for r in change["regions"])
    return Pair(view["round_index"], view["report_index"], change["interaction_index"], number,
                change["participant_row_ordinal"], combat_evidence._state(change["participant"]),
                dealt, len(change["regions"]) - dealt, member("type", "type"),
                member("killer", "killer_player_state_net_guid"),
                links.identity(time, subjects.get(change["participant_row_ordinal"])))


def _reports(index, roster, rows):
    decoder = combat_reports.Decoder(roster.build, roster.declared, roster.actors, roster.resolve)
    history = combat_evidence._RoundHistory()
    links = _Links(roster)
    group, windows, refused = [], [], []
    for i, row in rows:
        name = row["field_name"] or ""
        if row["group_path"] != combat_reports.GROUP:
            continue
        if name.startswith("Rounds["):
            group.append((i, row))
            continue
        if row["handle"] != 2 and name != "Rounds":
            continue
        group.append((i, row))
        try:
            tree = decoder.decode(group, scope=index)
            views = history.apply(row, tree)
            reporter = roster.reporter(row["actor_net_guid"], row, group[0][0])
            # Only look up account values validated by this array decoder.
            subjects = {j: r["value_str"] for j, r in group if r["value_str"] is not None}
            pairs = tuple(_pair(v, c, links, subjects, row["time_ms"]) for v in views for c in v["interactions"])
            current = links.owner(row["time_ms"], row["actor_net_guid"])
            windows.append(Report(range(group[0][0], i + 1), Position.read(i, row),
                                  combat_evidence._state(reporter), pairs, current))
        except WireError:
            history.reject(row)
            refused.append(i)
        group.clear()
    return Reports(tuple(windows), tuple(refused + [i for i, _ in group]))


_BOMB = (15, 17, 18, 19, 20, 22)
_PHASES = frozenset(phases._NAMES.to_pylist())
_OWNERS = frozenset(phases._OWNERS.to_pylist())


def _spike(roster, rows):
    decoder = spike_calls.Decoder(roster.build, roster.declared, roster.registry, roster.actors)
    beeps = spike_clock.Beeps(roster.declared, roster.actors)
    writes, clocks, refused = [], [], []
    for i, row in rows:
        if row["group_path"] != spike_calls.BOMB or row["handle"] not in _BOMB:
            continue
        try:
            actor = roster.actors.on_channel(row)
            if not actor:
                raise WireError("snapshot_bomb")
            at = i, row["time_ms"], row["packet_id"], row["actor_net_guid"], actor["physical_row_ordinal"]
            if row["handle"] == 15:
                value = continuous_values.scalar(row, "<d", "value_f64")
                beeps.clock(i, dict(row, value=value))
                clocks.append(spike.SpikeClock(*at, value))
            else:
                info = decoder.decode([(i, row)])
                writes.append(spike.SpikeWrite(*at, info["property"], info["value"]))
        except WireError:
            refused.append(i)
    return Spike(tuple(writes), tuple(clocks), tuple(refused))


def _economy(selected, roster, rows):
    reader = rewards.Reader(roster)
    game, parents = set(), {}
    for i, row in rows:
        path = row["group_path"]
        if selected.streaks and path in rewards.GAME:
            game.add(i)
            reader.observe(i, row)
        elif selected.rewards and (path == rewards.OEPI or path in PLAYER_STATE_GROUPS):
            if path == rewards.OEPI and row["field_name"] == rewards.ARRAY:
                parents[i] = Position.read(i, row)
            reader.observe(i, row)
    data = reader.finish()
    reward = streak = None
    if selected.rewards:
        slots = tuple(Slot(parents[e.at.row], e.binding, e.slot, e.first_row, e.mask, e.words, e.label,
                           e.instances, e.strategy, e.source) for e in data.edits)
        reward = Rewards(slots, data.windows, data.transmitted_words, data.zero_words,
                         tuple(i for i in data.refused if i not in game))
    if selected.streaks:
        streak = Streaks(data.streaks, tuple(i for i in data.refused if i in game))
    return reward, streak


def _targets(roster, rows):
    version = roster.build.removeprefix("++Ares-Core+release-").removeprefix("china-")
    fields = {59: [], 60: [], 61: []}
    refused = []
    for i, row in rows:
        handle = row["handle"]
        if row["group_path"] != items.PASSIVE or handle not in fields:
            continue
        try:
            actor = roster.actors.on_channel(row)
            if not actor or actor["class_path"] != items.PASSIVE:
                raise WireError("snapshot_passive")
            value = items._actor_value(roster, row, items.PASSIVE, version)
            fields[handle].append((Origin if handle == 60 else Target)(Position.read(i, row), value))
        except WireError:
            refused.append(i)
    return Targets(tuple(fields[59]), tuple(fields[60]), tuple(fields[61]), tuple(refused))


def _phases(index, roster, rows):
    reader = phases._Reader(roster, scope=index)
    for i, row in rows:
        name = row["field_name"]
        if name == "CurrentState":
            actor = roster.actors.opens.get(row["actor_net_guid"])
            if not actor or actor["class_path"] not in (phases.SCREEN_ITEM, phases.CLOUD_ITEM):
                continue
        elif name not in _PHASES and not (name == "Owner" and row["group_path"] in _OWNERS):
            continue
        reader.observe(i, row)
    refs = tuple(phases._bind_trails(v, reader.trails, roster.actors) for v in reader.references)
    return Properties(tuple(reader.readings), refs, tuple(reader.trail_windows),
                      tuple(reader.levitations), tuple(reader.refused))


def _blinds(index, roster, decl, rows):
    def manager(row):
        name = row["field_name"] or ""
        return (row["group_path"] == blind_manager.GROUP or name.startswith(blind_manager.ARRAY)
                or name == blind_manager.LONGEST)

    selected = ((i, r) for i, r in rows if manager(r))
    data = blind_populations.read(selected, roster.build, {index: decl}, {index: roster.registry},
                                  {index: roster.actors})
    updates, refused = [], []
    for write in data.writes:
        i = write["last_row_ordinal"]
        if write["status"] != "decoded":
            refused.append(i)
        elif write["kind"] == "array":
            values = tuple(Blind(v["BlindId"], v["EffectID"], v["SourceID"], v["bLocalEffect"], v["bTransient"],
                                 v["InitialDuration"], v["StartNetMovementTime"], v["BlindConfig"], v["CausingActor"])
                           for v in (item["values"] for item in write["state"]["items"]))
            updates.append(BlindUpdate(Position.read(i, write), values, write["duration"]["value"]))
    return Blinds(tuple(updates), tuple(refused))


def _selection(build, selected):
    tests = []
    if selected.reports:
        tests.extend((lambda b: text_mask(b, "group_path", pc.equal, combat_reports.GROUP),
                      group_slots(PLAYER_STATE_GROUPS, (11, 20)), group_slots((rewards.OEPI,), (11,))))
    if selected.rewards or selected.streaks:
        tests.append(rewards._selection(build))
    if selected.items:
        tests.append(group_slots((items.PASSIVE,), (59, 60, 61)))
    if selected.spike:
        tests.append(group_slots((spike_calls.BOMB,), _BOMB))
    if selected.phases:
        names = pa.array([*_PHASES, "CurrentState"])
        tests.extend((lambda b: text_mask(b, "field_name", pc.is_in, names),
                      lambda b: pc.and_kleene(text_mask(b, "field_name", pc.equal, "Owner"),
                                              text_mask(b, "group_path", pc.is_in, phases._OWNERS))))
    if selected.blinds:
        tests.append(blind_populations.manager_mask)

    def mask(batch):
        result = tests[0](batch)
        for test in tests[1:]:
            result = pc.or_kleene(result, test(batch))
        return result

    return mask if tests else None


def _checkpoint(selected, index, fields, actors, decl, roster, rows):
    reports = None
    if selected.reports:
        for i, row in rows:
            group, handle = row["group_path"], row["handle"]
            if ((group in PLAYER_STATE_GROUPS and handle in (11, 20))
                    or group == rewards.OEPI and handle == 11):
                if handle == 11 and row["field_name"] != "Owner":
                    roster.history[row["actor_net_guid"], "Owner"].append((i, row["time_ms"], row["packet_id"], None))
                else:
                    roster.observe(i, row)
        reports = _reports(index, roster, rows)
    reward, streak = _economy(selected, roster, rows) if selected.rewards or selected.streaks else (None, None)
    return Checkpoint(index, fields, actors, reports, _spike(roster, rows) if selected.spike else None,
                      reward, streak, _targets(roster, rows) if selected.items else None,
                      _phases(index, roster, rows) if selected.phases else None,
                      _blinds(index, roster, decl, rows) if selected.blinds else None)


def review(directory, selection: Selection | None = None) -> Saved:
    """Read checkpoint properties only. Omitting selection requests all families.

    Field and actor ordinals index the complete checkpoint tables. Each
    checkpoint has independent declarations, actor links and array lifetimes.
    No award, receipt, departure or active interval is derived from a snapshot.
    """
    export = Path(directory)
    manifest = load_manifest(export)
    build = manifest["replay_build"]
    selected = Selection.all() if selection is None else selection
    counts = manifest["quality"]["checkpoints"]
    count = counts["checkpoint_chunks"]
    if type(count) is not int or count < 0 or counts["checkpoint_frame_non_finite_times"]:
        raise WireError("snapshot_header")
    labels = {}

    def bounds(name, key):
        table = population_table(export, name, (), True, labels)
        return _ranges(table["checkpoint_index"].combine_chunks(), count, counts[key])

    fields = bounds("fields", "checkpoint_field_rows")
    openings = bounds("actors", "checkpoint_actor_rows_written")
    mask = _selection(build, selected)
    if not mask:
        return Saved(selected, tuple(Checkpoint(i, fields[i], openings[i], None, None, None, None,
                                                None, None, None) for i in range(count)))
    rows = list(iter_selected(export / "checkpoint_fields.parquet", CP_FIELDS, mask,
                              probe_columns=["group_path", "field_name", "handle"]))
    paths = {row["group_path"] for _, row in rows}
    groups, registries, actors = snapshot_evidence(export, manifest, paths, rows,
                                                  labels=labels, extra_indices=range(count))
    if any(i >= count for i in labels):
        raise WireError("snapshot_index")
    grouped = defaultdict(list)
    for i, row in rows:
        require_field_clock(i, row)
        index = snapshot_index(row, labels)
        if i not in fields[index]:
            raise WireError("snapshot_offset")
        grouped[index].append((i, row))
    result = []
    for index in range(count):
        decl = groups.get(index, Declarations())
        roster = Roster(build, decl.members, registries[index], actors[index])
        result.append(_checkpoint(selected, index, fields[index], openings[index],
                                  decl, roster, grouped[index]))
    return Saved(selected, tuple(result))
