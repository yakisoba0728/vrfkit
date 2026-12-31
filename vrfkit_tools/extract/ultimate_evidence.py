"""Corroborate ultimate point changes with native events and replication evidence."""
from __future__ import annotations

from bisect import bisect_left, bisect_right
from collections import defaultdict
from dataclasses import dataclass
from itertools import pairwise
from operator import attrgetter
from pathlib import Path
from typing import NamedTuple

from ..parquet import Export, phase_clocks, spike_calls, ultimate_orbs, ultimate_points
from ..parquet.ability_classes import CHARACTER_CLASSES
from ..parquet.events import event_candidate, event_issue, event_rows, round_starts
from ..parquet.export_scan import RELEASE_PREFIX
from ..parquet.hold_interactions import SPAWN
from ..parquet.inventory_slots import BUILDS
from ..parquet.movement_evidence import Position
from ..parquet.player_identity import GAME
from ..parquet.reader import FieldScan, group_slots
from ..parquet.roster import Roster
from ..wire import WireError, field_scope, require_field_keys
from . import ultimate_balance

COST = {agent: total for total, names in (
    (9, "Cashew Killjoy Pandemic"),
    (8, "AggroBot BountyHunter Breach Clay Deadeye Grenadier Guide Hunter Iris Nox Paprika Sarge Smonk Sprinter "
        "Stealth Terra Wushu"),
    (7, "Cable Gumshoe Mage Phoenix Pine Rift Sequoia Thorne Vampire Wraith")) for agent in names.split()}
OBJECTIVES = {spike_calls.PLANT: ("spikePlanted", "P"), spike_calls.DONE: ("spikeDefused", "F")}


def modeled_cost(build, mode, stem):
    if build not in BUILDS or mode not in GAME:
        return None
    version = build.removeprefix(RELEASE_PREFIX).removeprefix("china-")
    if stem == "Breach" and version < "11.08":
        return 9
    if stem == "Phoenix" and version < "13.02" or stem == "Vampire" and version < "12.02":
        return 6
    return COST.get(stem)


class Change(NamedTuple):
    delta: int
    acquired: int
    removed: int

    @property
    def mixed(self):
        return min(self.acquired, self.removed) > 0

    @classmethod
    def read(cls, item):
        if item["status"] == "decoded" and item["grant"] is not None:
            return cls(item["held_delta"], item["grant"], item["removed"])
        return None


class Observation(NamedTuple):
    player: int
    time_ms: int
    first_row: int
    last_row: int
    packet_id: int
    held: int | None
    acquired: int | None
    held_present: bool
    acquired_present: bool
    measured: Change | None
    conditional: Change | None
    status: str
    conditional_status: str

    @classmethod
    def read(cls, measured, conditional):
        coordinates = ("actor_net_guid", "time_ms", "first_row_ordinal", "last_row_ordinal", "first_packet_id",
                       "held", "acquired", "held_present", "acquired_present")
        return cls(*(measured[k] for k in coordinates), Change.read(measured), Change.read(conditional),
                   measured["status"], conditional["status"])


class Match(NamedTuple):
    prior: Observation | None
    cost: int | None
    candidates: tuple[Observation, ...]
    first: Observation | None
    delay_ms: int | None

    @property
    def at_cap(self):
        if self.prior and self.cost is not None:
            return self.prior.held == self.cost
        return None


class Pickup(NamedTuple):
    receipt: ultimate_orbs.Collection
    comparison: Match


class Action(NamedTuple):
    player: int
    role: str
    time_ms: int
    event: int | None
    witness_ms: int
    first_row: int
    last_row: int
    indirect: bool = False


@dataclass(frozen=True, slots=True)
class Step:
    observation: Observation
    phase: int | None
    round_number: int | None
    cost: int | None
    actions: tuple[Action, ...]
    near_use_events: tuple[int, ...]
    span_starts: tuple[int, ...]

    @property
    def measured(self):
        return self.observation.measured

    @property
    def conditional(self):
        return self.observation.conditional


class Totals(NamedTuple):
    conditional_zero: bool
    observations: int
    baselines: int
    invalid: int
    changes: int
    granted: int
    removed: int
    mixed: int
    flat_mixed: int

    @property
    def net(self):
        return self.granted - self.removed

    @classmethod
    def from_entries(cls, entries, *, conditional_zero=False):
        n = baselines = rejected = count = gained = removed = mixed = flat = 0
        for entry in entries:
            n += 1
            item = entry.observation
            status = item.conditional_status if conditional_zero else item.status
            delta = item.conditional if conditional_zero else item.measured
            if status != "decoded":
                rejected += 1
            elif delta is None:
                baselines += 1
            else:
                count += 1
                gained += delta.acquired
                removed += delta.removed
                mixed += delta.mixed
                flat += delta.mixed and delta.delta == 0
        return cls(conditional_zero, n, baselines, rejected, count, gained, removed, mixed, flat)


def compare(series, time_ms, amount, cost, *, after=None, after_packet=None):
    """Only the first eligible gain can corroborate a delivery. Keep competing rises."""
    # Deltas depend on physical order. Reordering a broken series would change their meaning.
    if any(a.time_ms >= b.time_ms or a.last_row >= b.first_row or a.packet_id > b.packet_id
           for a, b in pairwise(series)):
        return Match(None, cost, (), None, None)
    lo = bisect_left(series, time_ms, key=attrgetter("time_ms"))
    hi = bisect_right(series, time_ms + 500, key=attrgetter("time_ms"))
    previous = series[lo - 1] if lo and series[lo - 1].status == "decoded" else None
    candidates = tuple(item for item in series[lo:hi] if 0 <= item.time_ms - time_ms <= 500
                       and (after is None or after < item.first_row)
                       and (after_packet is None or after_packet <= item.packet_id)
                       and item.conditional and item.conditional.delta > 0 and item.conditional.removed == 0)
    match = candidates[0] if candidates and candidates[0].conditional.delta == amount else None
    return Match(previous, cost, candidates, match, match.time_ms - time_ms if match else None)


def _near_span(span, ms):
    if span["start_ms"] > ms + span["association_lead_ms"]:
        return False
    through = span["association_through_ms"]
    if span["interrupted"]:
        return ms <= through
    return through is None or ms <= through + ultimate_points.WINDOW_MS


@dataclass(frozen=True, slots=True)
class History:
    orbs: ultimate_orbs.Evidence
    pickups: tuple[Pickup, ...]
    steps: tuple[Step, ...]
    uses: tuple[dict, ...]
    spans: tuple[dict, ...]
    actions: tuple[Action, ...]
    combat_checked: bool
    refused: tuple[int, ...]

    def matching_pickups(self, index):
        if type(index) is int and 0 <= index < len(self.steps):
            value = self.steps[index].observation
            yield from (entry for entry in self.pickups if entry.comparison.first == value)

    def for_player(self, player):
        return (entry for entry in self.steps if entry.observation.player == player)

    def for_round(self, number):
        return (entry for entry in self.steps if entry.round_number == number)

    def changes(self, *, conditional_zero=False):
        for entry in self.steps:
            delta = entry.conditional if conditional_zero else entry.measured
            if delta is not None:
                yield entry, delta

    def totals(self, *, conditional_zero=False):
        return Totals.from_entries(self.steps, conditional_zero=conditional_zero)

    def use_markers(self):
        return (event for event in self.uses if event.get("payload_index") == 0)


def _cost(roster, mode, player, ms, packet, ordinal):
    at = dict(time_ms=ms, packet_id=packet)
    body = roster.current_body(player, at, ordinal)
    if body:
        role = roster.actors.at(body["character_net_guid"], at)["class_path"]
        if role in CHARACTER_CLASSES:
            return modeled_cost(roster.build, mode, CHARACTER_CLASSES[role])
    # A disconnected player must have one unique, earlier, reciprocally witnessed agent.
    agents = set()
    for i, t, p, pawn in roster.history.get((player, SPAWN), ()):
        if i >= ordinal or t > ms or p > packet or not pawn:
            continue
        for j, other_t, other_p, state in roster.history.get((pawn, "PlayerState"), ()):
            if j >= ordinal or other_t > ms or other_p > packet or player != state:
                continue
            time = dict(time_ms=max(t, other_t), packet_id=max(p, other_p))
            link = roster.link(pawn, time, max(i, j) + 1)
            if link and link.state == player:
                agents.add(CHARACTER_CLASSES.get(roster.actors.at(pawn, time)["class_path"]))
    return modeled_cost(roster.build, mode, next(iter(agents))) if len(agents) == 1 else None


def _objective_rows(roster, selected, refused):
    for i, row in selected:
        if row["group_path"] == spike_calls.BOT:
            if row["field_name"] == "Instigator" and roster.observe(i, row)["status"] != "decoded":
                refused.append(i)
        else:
            require_field_keys(i, row)
            yield i, row


def _objectives(roster, selected, events, refused):
    decoder = spike_calls.Decoder(roster)
    calls = defaultdict(list)
    for run in spike_calls.grouped(_objective_rows(roster, selected, refused)):
        i, first = run[0]
        try:
            call = decoder.decode(run)
            if call.get("function") not in OBJECTIVES or any(not field_scope(r, None) for _, r in run):
                raise WireError("objective_call")
        except WireError:
            refused.append(i)
            continue
        indirect = call["character_class"] == spike_calls.BOT
        calls[call["function"]].append((Position.read(i, first), run[-1][0], call["character_net_guid"], indirect))

    # Resolve identity only after both windows are unique. An unlinked pawn is still a rival.
    for fn, (group, role) in OBJECTIVES.items():
        native = sorted((row["time1"], i) for i, row in enumerate(events)
                        if event_candidate(row, group) and not event_issue(row, group))
        candidates = sorted(calls[fn], key=lambda x: x[0].time_ms)
        times = [at.time_ms for at, *_ in candidates]
        clocks = [ms for ms, _ in native]
        for ms, event in native:
            index = bisect_left(times, ms)
            if bisect_right(times, ms + 50) != index + 1:
                continue
            at, last, pawn, indirect = candidates[index]
            if bisect_right(clocks, at.time_ms) - bisect_left(clocks, at.time_ms - 50) != 1:
                continue
            if indirect:
                pawn, _ = roster.prior(pawn, "Instigator", at.clock(), at.row)
            body = roster.link(pawn, at.clock(), at.row) if pawn else None
            if body:
                yield Action(body.state, role, ms, event, at.time_ms, at.row, last, indirect)


def _combat(directory):
    from .combat_evidence import build as read_combat

    for death in read_combat(directory).deaths:
        if (death.event_ms is None or death.event_row is None or "native" in death.checks
                or not 0 <= death.time_ms - death.event_ms <= 50 or death.last_hit_row is None
                or death.character_row is None or not death.hit_row <= death.character_row <= death.last_hit_row):
            continue
        yield Action(death.victim, "D", death.event_ms, death.event_row, death.time_ms, death.hit_row, death.last_hit_row)
        if death.verified_owner is not None and death.kill_parent is not None and death.kill_ms is not None:
            yield Action(death.verified_owner, "K", death.event_ms, death.event_row, death.kill_ms,
                         death.kill_parent, death.kill_parent)


def build(root: Path, *, with_combat=True) -> History:
    export = Export.open(root)
    roster = Roster.read(export)
    scan = FieldScan(export)
    selected = ultimate_orbs.candidates(scan.defer)
    handles = [h for h, (fn, _) in spike_calls.ROUTES.items() if fn in OBJECTIVES]
    objectives = scan.defer(prefixes=tuple(OBJECTIVES), groups=(spike_calls.BOT,),
                            mask=group_slots([spike_calls.CACHE], handles))
    phases, writes = ultimate_balance.read_main(export, roster, scan=scan)
    events = event_rows(export)
    starts = round_starts(events)
    orbs = ultimate_orbs.read(export, roster, selected=selected)
    if not starts and (phases or writes or orbs.calls):
        raise WireError("ability_no_round")
    timeline = phase_clocks.Timeline(phases, starts)
    modes = [item["class_path"] for item in roster.actors.opens.values() if item["class_path"] in GAME]
    mode = modes[0] if len(modes) == 1 else None
    measured = ultimate_points.steps(writes, basis="first_write")
    conditional = list(ultimate_points.steps(writes))
    observations = [Observation.read(m, c) for m, c in zip(measured, conditional, strict=True)]
    index = defaultdict(list)
    for item in observations:
        index[item.player].append(item)
    history = ultimate_points.History(writes, conditional)
    markers = tuple(ultimate_balance.uses(roster, events, history, timeline))
    ultimate_points.group_payloads(events, markers)
    spans = tuple(history.spans(markers))
    refused = list(orbs.refused)
    actions = list(_objectives(roster, objectives, events, refused))
    if with_combat:
        actions.extend(_combat(export.root))
    pickups = []
    for receipt in orbs.receipts:
        a, b = receipt.first, receipt.second
        amount = _cost(roster, mode, a.player, a.time_ms, a.packet_id, a.first_row)
        comparison = compare(index[a.player], a.time_ms, 1, amount, after=b.last_row, after_packet=b.packet_id)
        pickups.append(Pickup(receipt, comparison))
        actions.append(Action(a.player, "O", a.time_ms, None, a.time_ms, a.first_row, b.last_row))
    actions.sort(key=attrgetter("time_ms"))
    result = []
    for item in observations:
        ms, state = item.time_ms, item.player
        step = timeline.through(ms)
        number = bisect_right(starts, ms, key=ultimate_points.TIME) - 1
        boundary = [s["round"] for s in starts if abs(s["time_ms"] - ms) <= 1]
        if len(boundary) == 1:
            number = boundary[0]
        recent = tuple(a for a in actions if a.player == state and 0 <= ms - a.time_ms <= 500)
        near = tuple(e["event_row_ordinal"] for e in markers if e.get("payload_index") == 0
                     and e["player_state_net_guid"] == state and 0 <= ms - e["time_ms"] <= 50)
        active = tuple(s["start_row_ordinal"] for s in spans if s["actor_net_guid"] == state and _near_span(s, ms))
        cost = _cost(roster, mode, state, ms, item.packet_id, item.first_row)
        result.append(Step(item, step and step["phase"], number if number >= 0 else None, cost, recent, near, active))
    return History(orbs, tuple(pickups), tuple(result), markers, spans, tuple(actions), with_combat,
                   tuple(sorted(refused)))
