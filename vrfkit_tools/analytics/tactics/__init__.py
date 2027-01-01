"""Opt-in tactical associations over one normalized match, with no I/O.

Input is a mapping with players (id, team), rounds (round_number, live_start_ms,
live_end_ms, attacker_team) and events (kind, time_ms, round, actor, target).
Round-local events and typed arrays such as shots, kills and movement also work.
Rounds retain physical order. A missing round number stays null. Unnumbered
events need a unique round window, including its opening and excluding its end.
Clocks are absolute replay milliseconds. Coordinates and distances are cm.
IDs are opaque local integers or strings. Only one-based roster aliases, numeric
measurements and closed categories leave this module. Never serialize input rows.

An event can also have header.key (time_ms, packet_id, sequence) and payload.
Supply explicit shot_key / fatal_damage_key links to id or complete key, and
actor_life / target_life when available. A Shot target means independently
directed fire. A LOS row asserts a calibrated visible interval [time_ms,end_ms)
with optional hidden_ms before onset. MovementTick can supply a validated cell,
lane, site, gate, distance_cm to site and optional interval end_ms. Missing
geometry never implies visibility. See each analyzer for additional contracts.

The v1 gameplay, report and vrfview adapters expose only available evidence.
A report describes observed events, never completeness, perception or intent.
Absent denominators are null. All thresholds are exploratory replay-clock
thresholds, not calibrated predictions. No private fields are copied through.
"""

from __future__ import annotations

from .contacts import analyze_contact_latency
from .control import analyze_map_control
from .crossfires import analyze_crossfires
from .economy import analyze_economy_impact
from .model import _match
from .spike import analyze_spike_baits
from .strategy import classify_round_strategies
from .utility import analyze_utility_assists

__all__ = [
    "analyze_contact_latency",
    "analyze_crossfires",
    "analyze_economy_impact",
    "analyze_map_control",
    "analyze_match_tactics",
    "analyze_spike_baits",
    "analyze_utility_assists",
    "classify_round_strategies",
]


def analyze_match_tactics(match_data) -> dict:
    """Normalize once and return a closed, JSON-safe report for the seven families."""
    match = _match(match_data)
    return {
        "schema_version": 1,
        "contact_latency": analyze_contact_latency(match),
        "crossfires": analyze_crossfires(match),
        "spike_baits": analyze_spike_baits(match),
        "utility_assists": analyze_utility_assists(match),
        "round_strategies": classify_round_strategies(match),
        "economy_impact": analyze_economy_impact(match),
        "map_control": analyze_map_control(match),
    }
