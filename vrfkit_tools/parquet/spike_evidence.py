"""Opt-in defuse windows with independent state, flag, RPC and countdown witnesses."""
from __future__ import annotations

from collections import Counter, defaultdict
from typing import NamedTuple

from ..wire import WireError
from . import spike_calls as bomb, spike_clock
from .parameters import scalar
from .reader import Export, group_slots, union
from .roster import Roster


class SpikeWrite(NamedTuple):
    row: int
    time_ms: int
    packet_id: int
    bomb: int
    opening: int
    name: str
    value: int | float | bool


class DefuseCall(NamedTuple):
    first_row: int
    last_row: int
    time_ms: int
    packet_id: int
    name: str
    character: int | None
    progress: float | None


class DefuseWindow(NamedTuple):
    bomb: int
    opening: int
    start: SpikeWrite | None
    end: SpikeWrite | None
    outcome: str
    character: int | None
    conflict: bool
    completion_flag: SpikeWrite | None
    completion_call: DefuseCall | None

    def claim(self, actor):
        return self._replace(character=self.character or actor, conflict=self.conflict or self.character not in (None, actor))


class SpikeClock(NamedTuple):
    row: int
    time_ms: int
    packet_id: int
    bomb: int
    opening: int
    remaining_s: float


class SpikeBeep(NamedTuple):
    row: int
    time_ms: int
    packet_id: int
    bomb: int
    opening: int
    state_code: int | None
    previous_gap_ms: int | None
    prior_clock: SpikeClock | None
    next_clock: SpikeClock | None

    def nearest(self):
        available = filter(None, (self.prior_clock, self.next_clock))
        return min(available, key=lambda sample: abs(sample.time_ms - self.time_ms), default=None)

    def band_agrees(self):
        if self.prior_clock is None or self.state_code not in (None, 1, 2, 3, 4):
            return None
        observed = sum(self.prior_clock.remaining_s <= edge for edge in (20, 10, 5, .9))
        return observed == (self.state_code or 0)


class SpikeEvidence(NamedTuple):
    writes: tuple[SpikeWrite, ...]
    calls: tuple[DefuseCall, ...]
    windows: tuple[DefuseWindow, ...]
    beeps: tuple[dict, ...]
    refused: tuple[int, ...]
    clocks: tuple[SpikeClock, ...] = ()
    ticks: tuple[SpikeBeep, ...] = ()

    def for_bomb(self, bomb, opening=None):
        return (entry for entry in self.writes if entry.bomb == bomb and (opening is None or opening == entry.opening))

    def windows_for(self, bomb, opening):
        return (span for span in self.windows if (span.bomb, span.opening) == (bomb, opening))

    def beeps_for(self, bomb, opening):
        return (tick for tick in self.ticks if (tick.bomb, tick.opening) == (bomb, opening))

    def clocks_for(self, bomb, opening):
        return (sample for sample in self.clocks if (sample.bomb, sample.opening) == (bomb, opening))

    def defusing_at(self, bomb, opening, row):
        return next((span for span in self.windows_for(bomb, opening)
                     if span.start and span.end and span.start.row <= row < span.end.row), None)

    def completions(self):
        return (span for span in self.windows if span.outcome == "completed")

    def confirmed_completions(self):
        for span in self.completions():
            if (span.character and not span.conflict and span.completion_flag and span.completion_flag.value is True
                    and span.completion_call and span.character == span.completion_call.character):
                yield span


def _packet(write):
    return write.bomb, write.opening, write.packet_id, write.time_ms


def defuse_windows(writes, calls):
    """Keep unresolved openings and terminal events separate from corroborated completions."""
    pending, owners, complete, spans = {}, {}, {}, []
    flags, done, states = defaultdict(list), defaultdict(list), Counter()
    for call in calls:
        if call.name == bomb.DONE:
            done[call.time_ms, call.character].append(call)
    for write in writes:
        key = write.bomb, write.opening
        packet = _packet(write)
        if write.name == bomb.FLAG:
            flags[packet].append(write)
        elif write.name == bomb.DEFUSER:
            owners.pop(key, None)
            if not write.value:
                continue
            if key in pending:
                pending[key] = pending[key].claim(write.value)
            elif key in complete and _packet(spans[complete[key]].end) == packet:
                index = complete[key]
                spans[index] = spans[index].claim(write.value)
            else:
                owners[key] = write
        elif write.name == bomb.STATE:
            complete.pop(key, None)
            last_owner = owners.pop(key, None)
            actor = last_owner.value if last_owner and _packet(last_owner) == packet else None
            previous = pending.pop(key, None)
            next_span = DefuseWindow(*key, write, None, "censored", actor, False, None, None)
            if write.value == 2:
                complete[key] = len(spans)
                states[packet] += 1
                span = previous or next_span._replace(start=None)
                spans.append(span._replace(end=write, outcome="completed"))
            else:
                if previous:
                    status = "superseded" if write.value == 1 else "cancelled"
                    spans.append(previous._replace(end=write, outcome=status))
                if write.value == 1:
                    pending[key] = next_span
    spans.extend(pending.values())
    claims = Counter((w.end.time_ms, w.character) for w in spans if w.outcome == "completed")
    for span in sorted(spans, key=lambda value: (value.start or value.end).row):
        if span.outcome == "completed":
            key = _packet(span.end)
            if states[key] == len(flags[key]) == 1:
                span = span._replace(completion_flag=flags[key][0])
            request = span.end.time_ms, span.character
            if span.character and not span.conflict and claims[request] == len(done[request]) == 1:
                span = span._replace(completion_call=done[request][0])
        yield span


def spike_evidence(export) -> SpikeEvidence:
    source = export if isinstance(export, Export) else Export.open(export)
    roster = Roster.read(source)
    reader = bomb.Decoder(roster)
    ticker = spike_clock.Beeps(source, roster=roster)
    writes, calls, clocks, refused = [], [], {}, []
    mask = union(group_slots((bomb.BOMB,), (15, 17, 18, 19, 20, 22)),
                 group_slots((spike_clock.CACHE,), (1,)), group_slots((bomb.CACHE,), (1, 2, 4, 5)))

    def position(i, row):
        witness = roster.actors.on_channel(row)
        return i, row["time_ms"], row["packet_id"], row["actor_net_guid"], witness["physical_row_ordinal"]

    def candidates():
        for i, row in source.fields(mask=mask):
            try:
                if row["group_path"] == spike_clock.CACHE:
                    ticker.observe(i, row)
                elif row["group_path"] == bomb.BOMB and row["handle"] == 15:
                    row["value"] = scalar(row, "d", reason="spike_timer_projection")
                    ticker.clock(i, row)
                    clocks[i] = SpikeClock(*position(i, row), row["value"])
                else:
                    yield i, row
            except WireError:
                refused.append(i)

    for run in bomb.grouped(candidates()):
        index, row = run[0]
        try:
            decoded = reader.decode(run)
        except WireError:
            refused.append(index)
            continue
        if "property" in decoded:
            writes.append(SpikeWrite(*position(index, row), decoded["property"], decoded["value"]))
        else:
            calls.append(DefuseCall(index, run[-1][0], row["time_ms"], row["packet_id"], decoded["function"],
                                    decoded.get("character_net_guid"), decoded.get("progress")))

    def tick(item):
        actor = item["bomb_net_guid"]
        opening = roster.actors.opens[actor]["physical_row_ordinal"]
        brackets = (clocks[item[key]["physical_row_ordinal"]] if item[key] else None
                    for key in ("prior_clock", "next_clock"))
        return SpikeBeep(item["physical_row_ordinal"], item["time_ms"], item["packet_id"], actor, opening,
                         item["state_code"], item["previous_gap_ms"], *brackets)

    beeps = tuple(ticker.finish()["beeps"])
    return SpikeEvidence(tuple(writes), tuple(calls), tuple(defuse_windows(writes, calls)), beeps,
                         tuple(sorted(refused)), tuple(clocks.values()), tuple(map(tick, beeps)))
