"""Independent damage and regional comparisons for lethal falls.

Use combat_evidence.build(directory).fall_evidence(death_index) to inspect one
case. An earlier damaging player or a victim self-report cannot award a kill.
"""

from __future__ import annotations

from bisect import bisect_right
from dataclasses import dataclass
import math
from typing import TYPE_CHECKING, NamedTuple

from ability_lineage import Position

if TYPE_CHECKING:
    from combat_evidence import Interaction


class EarlierHit(NamedTuple):
    first: Position
    last: Position
    player: int
    dealt: float
    taken: float


class RegionalAmounts(NamedTuple):
    dealt: float
    received: float
    dealt_kill: bool
    received_kill: bool

    def both_equal(self, value: float) -> bool:
        """Compare both regional changes with the given RPC amount."""
        return self.dealt == self.received == value


@dataclass(frozen=True)
class FallEvidence:
    death: int
    first: Position
    last: Position
    causer: int
    base: bool
    victim_respawn: int
    dealt: float
    taken: float
    latest: tuple[EarlierHit, ...]
    reports: tuple[Interaction, ...]

    @property
    def latest_player(self) -> int | None:
        """All latest qualifying hits must agree. Multiple players remain ambiguous."""
        players = {h.player for h in self.latest}
        return next(iter(players)) if len(players) == 1 else None

    def regional_amounts(self) -> RegionalAmounts | None:
        """Count reports and directions before comparing flags or amounts."""
        if len(self.reports) != 1:
            return None
        report, = self.reports
        if (report.packet_id <= self.last.packet_id or report.time_ms != self.first.time_ms
                or report.parent_row <= self.last.row):
            return None
        values = []
        for side in ("dealt", "received"):
            matches = [r for r in report.regions if r["side"] == side]
            if len(matches) != 1:
                return None
            region, = matches
            value = region["damage_change"]
            if region["hit_change"] != 1 or value is None or not math.isfinite(value):
                return None
            values.append((value, region["kill_change"]))
        (dealt, a), (received, b) = values
        return RegionalAmounts(dealt, received, a, b)


def _bounds(hit):
    return Position.read(hit["first_row_ordinal"], hit), Position.read(hit["last_row_ordinal"], hit)


def _latest(hits, fatal, start, respawn):
    result, last = [], None
    for h in hits:
        p = h["parameters"]
        player = p["DamagerPlayerState"]
        if (not h["victim"] or h["victim"]["player_state_net_guid"] != fatal.victim
                or h["actor_net_guid"] != fatal.pawn or p["VictimRespawnNumber"] != respawn
                or h["last_row_ordinal"] >= fatal.hit_row or h["packet_id"] >= fatal.packet_id
                or not start < h["time_ms"] < fatal.time_ms
                or not player or player & 1 or player == fatal.victim
                or not (p["DamageDealt"] > 0 and p["DamageTaken"] > 0)
                or last is not None and h["time_ms"] < last):
            continue
        if last != h["time_ms"]:
            result.clear()
            last = h["time_ms"]
        result.append(EarlierHit(*_bounds(h), player, p["DamageDealt"], p["DamageTaken"]))
    return tuple(result)


def collect(deaths, hits, interactions, starts):
    """Index the decoded calls and report views from the same combat pass."""
    for death, fatal in enumerate(deaths):
        if fatal.cause not in ("fall_volume", "fall_null", "fall_other"):
            continue
        hit = hits[fatal.hit_row]
        p = hit["parameters"]
        respawn = p["VictimRespawnNumber"]
        latest = pairs = ()
        n = bisect_right(starts, fatal.time_ms, key=lambda r: r[0])
        if n and fatal.round_number is not None and starts[n - 1][1] == fatal.round_number:
            latest = _latest(hits.values(), fatal, starts[n - 1][0], respawn)
            pairs = tuple(r for r in interactions
                          if r.reporter == fatal.victim == r.participant
                          and r.time_ms == fatal.time_ms and r.round_number == fatal.round_number)
        yield FallEvidence(death, *_bounds(hit), p["DamageCauser"], "DamagedComponent" not in p,
                           respawn, p["DamageDealt"], p["DamageTaken"], latest, pairs)
