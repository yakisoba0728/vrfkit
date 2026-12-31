"""Compare independent victim-only and two-player joins to declared character deaths."""
from __future__ import annotations

from collections import Counter

from ..parquet import Export, death_events, kill_data
from ..parquet._io import CHECKPOINTS, MAIN, hashes, source_hashes

CONTRACT = {
    "identity": "active character PlayerState at prior time",
    "word0": "instigator pawn", "word1": "victim pawn",
    "victim_time_join": "independent of instigator identity and KillData owner",
    "round": "matching KillData round_number and strictly prior validated roundStarted word0",
    "lag_ms_min": 0, "lag_ms_max": death_events.LAG, "mutual_unique_required": True,
}


def _join(deaths, updates, indices, entities, paired):
    pairs, options, reverse = death_events.match_deaths(deaths, updates, require_instigator=paired)
    inverse = {j: i for i, j in pairs}
    key = "killdata_join" if paired else "victim_time_join"
    for j, row in enumerate(deaths):
        possible = [indices[i] for i in reverse.get(j, ())]
        result = dict(candidate_observation_indices=possible, status="ambiguous" if possible else "no_candidate")
        row[key] = result
        if j in inverse:
            i = inverse[j]
            update = updates[i]
            result.update(status="matched", observation_source_index=indices[i], entity_index=entities[i],
                          replication_lag_ms=update["time_ms"] - row["time1"])
            if not paired:
                state = row["killer_identity"]["player_state_ref"]
                result["instigator_matches_owner"] = state == update["actor_net_guid"] if state is not None else None
    return dict(pairs), options


def _unmatched(deaths, update, options, nearby, source, entity):
    contexts = []
    for j in nearby:
        event = deaths[j]
        killer = event["killer_identity"]["player_state_ref"]
        if death_events.joinable(event) and killer != update["actor_net_guid"]:
            contexts.append(dict(event_row_ordinal=event["event_row_ordinal"], event_killer_player_state_ref=killer,
                                 replication_lag_ms=update["time_ms"] - event["time1"]))
    return dict(observation_source_index=source, entity_index=entity, status="ambiguous" if options else "no_candidate",
                candidate_event_row_ordinals=[deaths[j]["event_row_ordinal"] for j in options],
                different_killer_same_victim_context=contexts)


def build(source: Export, *, inputs=None, sources=None):
    if inputs is None:
        inputs = hashes(source.root, (*MAIN, *CHECKPOINTS[:5]))
    if sources is None:
        sources = source_hashes()
    evidence = {key: sha for key, sha in inputs.items() if key.endswith(".parquet")}
    provenance = dict(export_id=source.root.name, replay_build=source.build, manifest_sha256=inputs["manifest.json"],
                      source_sha256=sources, input_sha256=evidence)
    records, summary = kill_data.observations(source)
    origin = dict(provenance, input_sha256={k: v for k, v in evidence.items() if k != "events.parquet"},
                  extractor_sha256=sources["parquet/kill_data.py"], wire_bits_sha256=sources["wire/bits.py"])
    document = dict(kind="vrfkit_killdata_observation_export", schema_version=1, provenance=origin,
                    observations=records, counts=summary)
    states = kill_data.project(records, origin)
    by_base = {entity["base"]["source"]["source_index"]: i for i, entity in enumerate(states["entities"])}
    indices = sorted(by_base)
    complete, entities = [records[i] for i in indices], [by_base[i] for i in indices]
    identities = death_events.ActorIdentityIndex.read(source)
    starts, deaths, statuses = death_events.death_events(source, identities)
    args = deaths, complete, indices, entities
    matches, options = _join(*args, True)
    victim_matches, nearby = _join(*args, False)
    agreement = Counter(deaths[j]["victim_time_join"]["instigator_matches_owner"] for j in victim_matches.values())
    remaining = [_unmatched(deaths, record, options[i], nearby[i], indices[i], entities[i])
                 for i, record in enumerate(complete) if i not in matches]
    counts = dict(
        character_death_events=len(deaths), validated_payloads=sum(not row["payload_issue"] for row in deaths),
        matched_pairs=len(matches), unmatched_events=len(deaths) - len(matches), victim_time_pairs=len(victim_matches),
        victim_time_instigator_disagreements=agreement[False], victim_time_unknown_instigators=agreement[None],
        complete_main_observations=len(complete), unmatched_main_observations=len(remaining),
        ambiguous_events=sum(d["killdata_join"]["status"] == "ambiguous" for d in deaths),
        ambiguous_main_observations=sum(item["status"] == "ambiguous" for item in remaining),
        unmatched_with_different_killer_context=sum(bool(item["different_killer_same_victim_context"]) for item in remaining),
        actor_wakes=identities.wakes, round_start_events=len(starts),
        validated_round_payloads=sum(not row["payload_issue"] for row in starts),
        unresolved_death_rounds=sum(d["round_identity"]["status"] != "resolved" for d in deaths),
        identity_status=statuses, state=states["counts"])
    return dict(kind="vrfkit_character_death_ledger", schema_version=1, provenance=provenance,
                join_contract=CONTRACT.copy(), counts=counts, death_events=deaths, round_start_events=starts,
                unmatched_main_observations=remaining, state_projection=states, source_observations=document)
