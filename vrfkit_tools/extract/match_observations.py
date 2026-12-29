"""Match observations with separate authority for events, balances and purchases."""
from __future__ import annotations

import json
from itertools import groupby

from ..parquet import balance_evidence, equipment, gun_requests, match_results, observations, player_info
from ..parquet.packet_changes import changes, switch_windows
from ..parquet.reader import Export

RULES = {
    "ammo_shot_join": "a decrease carries a global EffectID observation and a count of its weapon's gun-scoped RPCs "
                      "within +/-300ms; neither is a shot count",
    "defuse_completion": "events.spikeDefused is authoritative; progress is never completion",
    "equip_end": "an equip interval ends at the next inventory write or the inventory actor's close, whichever comes first",
    "gun_requests": "Keep the make, cancel and fulfillment in order. A same-time debit is independent of the matched "
                    "gun, payer and recipient.",
    "money_team_switch": "a Money decrease at or after switchTeams and before the next roundStarted (or the end of the "
                         "stream) is published in money_decreases_in_team_switch_window, not money_decreases, and is "
                         "never a snapshot's nearest decrease",
    "purchase": "PurchasedItemComponent rows are snapshots; Money decreases are separate events",
    "round_start_money": "RoundInfos.StartOfRoundMoney is published only if at least one unambiguous start in this "
                         "export was nonzero",
    "same_packet_conflict": "conflicting values become unknown boundaries, never value-sorted transitions",
    "scalar_dedup": "consecutive equal values collapse by time_ms, packet_id",
    "untyped": "an unreadable scalar write breaks the observation history for that value",
}


def _ordered(rows):
    def time(row):
        return row.get("time_ms", row.get("from_ms"))

    output = []
    for _, group in groupby(sorted(rows, key=time), time):
        entries = list(group)
        if len(entries) > 1:
            entries.sort(key=lambda r: json.dumps(r, sort_keys=True, separators=(",", ":")))
        output.extend(entries)
    return output


def _progress(streams):
    for bomb, history in streams.defuse.items():
        for before, after, delta in changes(history, streams.ambiguous, "defuse"):
            yield dict(time_ms=after[0], bomb_guid=bomb, before_seconds=before[2], after_seconds=after[2],
                       delta_seconds=delta, kind="increase" if delta > 0 else "decrease", authoritative_completion=False)


def _coverage(gear, balances):
    joined = [r["player_join_source"] for r in balances if r["player_state_guid"] is not None]
    return dict(equip_owner_outer=dict(joined=sum(r["owner_guid"] is not None for r in gear), total=len(gear),
                                       source="net_guids.outer_net_guid(InventoryComponent)"),
                round_balance_player=dict(joined=len(joined), total=len(balances),
                                          source="; ".join(sorted(set(joined))) or "unavailable"))


def build(source: Export, *, with_checkpoints=False) -> dict:
    registry = source.registry()
    paths = {guid: name for guid, (name, _) in registry.items() if name}
    owners = {guid: obj for guid, (_, obj) in registry.items() if obj is not None}
    stamps = observations.event_times(source)
    starts, completions = stamps["roundStarted"], stamps["spikeDefused"]
    windows = list(switch_windows(stamps["switchTeams"], starts))
    closed = sum(end is not None for _, end in windows)
    streams = observations.Streams(source, registry)
    ammo, calls, increases = equipment.ammo(streams, owners, starts)
    gear = list(equipment.equipped(streams, owners, observations.actor_closes(source)))
    reloads, joined = equipment.reloads(streams, paths, owners, starts, increases)
    links = player_info.Bindings.read(source, streams.links)
    balances, suppressed = balance_evidence.balances(streams, links)
    loadouts = list(balance_evidence.loadouts(streams))
    debits, resets = balance_evidence.decreases(streams, owners, windows)
    gaps = [(balances, "RoundInfos money is unavailable in this export"),
            (loadouts, "Team loadout values are unavailable in this export"),
            (streams.shots, "No firing EffectID observations were present"),
            (completions, "No authoritative spikeDefused events were present")]
    series = dict(ammo_changes=ammo, equip_intervals=gear, reload_intervals=reloads, reload_magazine_increases=joined,
                  defuse_progress_transitions=_progress(streams), round_balances=balances, team_loadouts=loadouts,
                  money_decreases=debits, money_decreases_in_team_switch_window=resets,
                  transaction_snapshots=balance_evidence.transactions(streams, debits, starts))
    document = {key: _ordered(rows) for key, rows in series.items()}
    document.update(schema_version=1, evidence_rules=RULES.copy(), suppressed_zero_round_starts=suppressed,
                    defuse_completions=[dict(time_ms=t, source="events.spikeDefused", authoritative=True) for t in completions],
                    team_switch_windows=dict(switches=len(windows), closed_by_round_start=closed,
                                             closed_by_end_of_stream=len(windows) - closed),
                    attribution_coverage=_coverage(gear, balances),
                    equip_end_boundary_counts={key: sum(r["end_boundary"] == key for r in gear) for key in equipment.BOUNDARIES},
                    ammo_decrease_weapon_rpc_within_300ms=calls, untyped_value_counts=streams.untyped,
                    missing_component_guid=streams.missing, nonfinite_value_counts=dict(defuse_progress=streams.nonfinite),
                    ambiguous_same_packet_counts=dict(streams.ambiguous), quality_gaps=[msg for rows, msg in gaps if not rows],
                    gun_requests=gun_requests.build(source, streams.requests, registry, links.actors))
    document.update(match_results.report(source, streams.results, registry, links.actors,
                                         vote_rows=streams.votes, with_checkpoints=with_checkpoints))
    return document
