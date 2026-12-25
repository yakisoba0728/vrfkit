"""Build the main-stream section timeline of one export: each section state's
observed predecessor, with a strict (time-ordered) and a packet-ordered
continuity decision. Adjacency is observation order, not effective HP, game
life or component life."""
from __future__ import annotations

import bisect
import collections
import math
import struct
from contextlib import closing
from pathlib import Path

import pyarrow as pa
import pyarrow.compute as pc

import extract_section_observations
from atomic_io import run_json_cli, sha256_file as sha
from wire_bits import iter_selected, text_mask

RESET = "MulticastSectionLifeChange"
SIGNS = {"MulticastNotifyDamage_Base": 1, "MulticastNotifyDamage_Point": 1,
         "MulticastNotifyHeal": 1, "MulticastNotifyOverhealDecay": -1}
#: Strict reasons that packet order can resolve; every other strict reason stays.
REMOVED_STRICT_REASONS = {"same_time_tie", "prior_tie_censor", "lifecycle_unresolved",
                          "prior_lifecycle_unresolved", "actor_channel_instance_changed"}
INPUT_NAMES = ("manifest.json", "fields.parquet", "checkpoint_fields.parquet",
               "net_guids.parquet", "actors.parquet")
SOURCES = [Path(__file__).resolve(), *(Path(__file__).with_name(n) for n in (
    "extract_section_observations.py", "wire_bits.py", "atomic_io.py"))]


class _History(list):
    """One actor's or channel's open/close rows with their validation and
    replay computed once; active_at / active_at_packet bisect over the
    precomputed states."""

    __slots__ = ("_states_cache", "_clock_cache", "_packet_cache")

    def __init__(self, *args):
        super().__init__(*args)
        self._states_cache = self._clock_cache = self._packet_cache = None


def _opened(row, ordinal):
    return {**row, "physical_row_ordinal": ordinal}


def _replay(history):
    """(states, error_at, error): states[i] is the open record after i rows;
    error is the first lifetime defect and error_at its row index (or None).

    A dormant close releases the channel without ending the actor. A wake-up
    open after dormancy continues the same lifetime: on the same channel the
    original open record stays, and on another channel the new open becomes
    the active record. A different actor after dormancy starts a new channel
    occupancy. A second open without a dormant in between is still a defect."""
    states, active, dormant = [None], None, False
    for i, (ordinal, row) in enumerate(history):
        if row["event"] == "open":
            if active is not None:
                if not dormant:
                    return states, i, "reopen_without_close"
                if (row["actor_net_guid"] != active["actor_net_guid"]
                        or row["channel_index"] != active["channel_index"]):
                    active = _opened(row, ordinal)
                dormant = False
            else:
                active = _opened(row, ordinal)
                dormant = False
        elif row["event"] == "close":
            if active is None:
                return states, i, "close_without_open"
            if (active["actor_net_guid"] != row["actor_net_guid"]
                    or active["channel_index"] != row["channel_index"]):
                return states, i, "close_identity_mismatch"
            active = None
            dormant = False
        elif row["event"] == "dormant":
            if active is not None:
                dormant = True
        states.append(active)
    return states, None, None


def _states(history):
    cached = history._states_cache
    if cached is None or cached[0] != len(history):
        cached = history._states_cache = (len(history), _replay(history))
    return cached[1]


def _clock_times(history):
    times, last, regressed = [], None, False
    for _, row in history:
        t, p = row.get("time_ms"), row.get("packet_id")
        if t is None or p is None:
            return "missing_lifecycle_clock", None
        if last is not None and (t, p) <= last:
            regressed = True
        last = (t, p)
        times.append(t)
    if regressed:
        return "lifecycle_clock_duplicate_or_regression", None
    return None, times


def _packet_list(history):
    packets, last = [], None
    for i, (_, row) in enumerate(history):
        packet = row.get("packet_id")
        if packet is None:
            return "missing_packet_clock", i, None
        if last is not None and packet <= last:
            return "packet_clock_duplicate_or_regression", i, None
        last = packet
        packets.append(packet)
    return None, None, packets


def _traces(rows):
    actors, channels = collections.defaultdict(_History), collections.defaultdict(_History)
    for ordinal, row in rows:
        if row.get("event") in ("open", "close", "dormant"):
            pair = (ordinal, row)
            actors[row["actor_net_guid"]].append(pair)
            channels[row["channel_index"]].append(pair)
    return actors, channels


def _checked(active, coordinate):
    if active is None:
        return None, "no_active_actor"
    if (active["actor_net_guid"] != coordinate["actor_net_guid"]
            or active["channel_index"] != coordinate["channel_index"]):
        return None, "active_identity_mismatch"
    return dict(active), "active"


def active_at(history, coordinate):
    """The open record active at a coordinate's time. The whole trace must be
    ordered first: sorting would hide damaged lifetime evidence, and the order
    of two tables' rows within one ms is unknown."""
    if not isinstance(history, _History):
        if not history:
            return None, "no_active_actor"
        history = _History(history)
    cached = history._clock_cache
    if cached is None or cached[0] != len(history):
        cached = history._clock_cache = (len(history), _clock_times(history))
    error, times = cached[1]
    if error:
        return None, error
    time_ms = coordinate["time_ms"]
    count = bisect.bisect_left(times, time_ms)
    if count < len(times) and times[count] == time_ms:
        return None, "lifecycle_boundary_same_time"
    states, error_at, reason = _states(history)
    if error_at is not None and error_at < count:
        return None, reason
    return _checked(states[count], coordinate)


def active_at_packet(history, coordinate):
    """As active_at, by main packet id; events in the coordinate's own packet
    are unordered. The whole trace is validated, then only its prefix read."""
    if not isinstance(history, _History):
        if not history:
            return None, "no_active_actor"
        history = _History(history)
    cached = history._packet_cache
    if cached is None or cached[0] != len(history):
        cached = history._packet_cache = (len(history), _packet_list(history))
    packet_error, packet_error_at, packets = cached[1]
    states, replay_at, replay_error = _states(history)
    if replay_at is not None and (packet_error_at is None or replay_at < packet_error_at):
        return None, replay_error
    if packet_error:
        return None, packet_error
    packet_id = coordinate["packet_id"]
    index = bisect.bisect_left(packets, packet_id)
    if index < len(packets) and packets[index] == packet_id:
        return None, "same_packet_boundary"
    return _checked(states[index], coordinate)


def _lifetime(actors, channels, ident, active=active_at):
    actor, a_status = active(actors.get(ident["actor_net_guid"], ()), ident)
    channel, c_status = active(channels.get(ident["channel_index"], ()), ident)
    matched = actor is not None and channel is not None and actor == channel
    return {"status": "active" if matched else "unresolved", "actor_status": a_status,
            "channel_status": c_status, "actor_open": actor, "channel_open": actor if matched else channel}


def _token_comparison(prior, current, previous_route, current_route):
    """Compare identical raw roles only; never assign a shared respawn domain."""
    result = []
    same_domain = previous_route == current_route
    for role in sorted(set(prior) | set(current)):
        left, right = prior.get(role, []), current.get(role, [])
        known = (same_domain and len(left) == len(right) == 1
                 and left[0].get("raw_bits_hex") is not None
                 and left[0].get("bit_count") is not None
                 and right[0].get("raw_bits_hex") is not None
                 and right[0].get("bit_count") is not None)
        equal = ((left[0]["bit_count"], left[0]["raw_bits_hex"]) ==
                 (right[0]["bit_count"], right[0]["raw_bits_hex"])) if known else None
        result.append({"role": role, "previous_route": previous_route, "current_route": current_route,
                       "previous": left, "current": right, "raw_equal": equal,
                       "same_route_domain": same_domain})
    return result


def _arithmetic(prior, section, route):
    result = {"expected_sign": SIGNS.get(route), "predicted_result": None,
              "matches": None, "status": "no_predecessor"}
    if route == RESET:
        result["status"] = "absolute_reset_no_delta_edge"
    elif prior is not None and route in SIGNS:
        value = prior["life_result"] + SIGNS[route] * section["delta_life"]
        try:
            prediction = struct.unpack("<f", struct.pack("<f", value))[0]
        except OverflowError:
            prediction = math.inf
        if math.isfinite(prediction):
            result.update(
                predicted_result=prediction,
                matches=struct.pack("<f", prediction) == struct.pack("<f", section["life_result"]),
                status="observed_arithmetic_only")
        else:
            result["status"] = "f32_prediction_overflow"
    return result


def _view_counts(key):
    return {"eligible": 0, "ineligible": 0,
            **{f"{key}_{scope}arithmetic_{suffix}": 0
               for scope in ("", "eligible_") for suffix in ("true", "false", "unknown")}}


def _count_node(out, node, key):
    value = node["route_arithmetic"]["matches"]
    suffix = "true" if value is True else "false" if value is False else "unknown"
    out[f"{key}_arithmetic_{suffix}"] += 1
    if node[key]["eligible"]:
        out["eligible"] += 1
        out[f"{key}_eligible_arithmetic_{suffix}"] += 1
    else:
        out["ineligible"] += 1


def _packet_view(node, prior, life, packet_count, packets):
    strict = node["continuity"]["reasons"]
    reasons = [x for x in strict if x not in REMOVED_STRICT_REASONS]
    tied = packet_count > 1
    if tied:
        reasons.append("same_packet_tie")
    if prior and prior.get("packet_view", {}).get("same_packet_tie"):
        reasons.append("prior_packet_tie_censor")
    if life["status"] != "active":
        reasons.append("packet_lifecycle_unresolved")
    if prior:
        prior_life = prior["packet_view"]["actor_lifecycle"]
        if prior_life["status"] != "active":
            reasons.append("prior_packet_lifecycle_unresolved")
        elif life["status"] == "active" and prior_life != life:
            reasons.append("packet_actor_channel_instance_changed")
        if node["origin"]["coordinate"]["packet_id"] <= prior["origin"]["coordinate"]["packet_id"]:
            reasons.append("nonincreasing_packet")
    reasons = sorted(set(reasons))
    return {
        "eligible": not reasons, "reasons": reasons,
        "removed_strict_reasons": sorted(x for x in strict if x in REMOVED_STRICT_REASONS),
        "scope": "main_packet_ordered_observation_comparison_only",
        "game_life": "unproved", "component_life": "unproved", "same_packet_tie": tied,
        "actor_lifecycle": life, "actor_channel_lifecycle": life,
        "predecessor_lifecycle": prior["packet_view"]["actor_channel_lifecycle"] if prior else None,
        "same_time_group": {"group_size": len(packets), "same_packet": len(set(packets)) < len(packets),
                            "packets": sorted(packets)},
        "predecessor_same_time_group": prior["packet_view"]["same_time_group"] if prior else None,
        "strict_previous_node_id": node["previous_node_id"],
        "arithmetic_matches": node["route_arithmetic"]["matches"]}


def build(raw, actor_rows, *, array=list):
    """Build each strict node and its packet view together. With the CLI's
    append-only arrays, only the last node of each state key must stay live."""
    return _build(_traces(actor_rows), raw["observations"], array)


def _build(traces, source, array):
    actors, channels = traces
    # Accept both the standalone raw document and the private projection.
    observations = []
    for obs in source:
        if "source_rows" in obs:
            ordinals = [r["physical_row_ordinal"] for r in obs["source_rows"]]
        else:
            ordinals = obs["physical_row_ordinals"]
        observations.append((ordinals, obs))
    del source
    observations.sort(key=lambda item: min(item[0]))
    scope_epochs, actor_epochs = collections.Counter(), collections.Counter()
    last_objects, last_clocks, previous = {}, {}, {}
    barrier_ends = {}
    # Every section admitted below contributes to both tie domains. Know
    # those before emitting a node, so the packet comparison can use its
    # actual predecessor while it is still in previous.
    packet_ties = collections.Counter()
    time_groups = collections.defaultdict(list)
    for _, obs in observations:
        ident = obs["identity"]
        if obs["section_state"]["status"] == "validated_array" and not obs.get("schema_errors"):
            for section in obs["section_state"]["sections"]:
                key = ident["actor_net_guid"], ident["object_net_guid"], section["changed_component_ref"]
                packet_ties[(*key, ident["packet_id"])] += 1
                time_groups[(*key, ident["time_ms"])].append(ident["packet_id"])
    nodes, barriers, warnings = array(), array(), array()
    strict_counts = _view_counts("continuity")
    packet_counts = _view_counts("packet_view")
    packet_counts["resolved_from_strict_ineligible"] = 0
    # Consume the private list in stable order. Release each group once its
    # nodes have been written instead of retaining all the input to the end.
    observations.reverse()
    while observations:
        ordinals, obs = observations.pop()
        ident, state = obs["identity"], obs["section_state"]
        actor_id, object_id = ident["actor_net_guid"], ident["object_net_guid"]
        scope = actor_id, object_id
        clock = ident["time_ms"], ident["packet_id"]
        object_changed = actor_id in last_objects and last_objects[actor_id] != object_id
        clock_regressed = actor_id in last_clocks and any(
            now < before for now, before in zip(clock, last_clocks[actor_id]))
        if object_changed or clock_regressed:
            actor_epochs[actor_id] += 1
        last_objects[actor_id], last_clocks[actor_id] = object_id, clock
        # An invalid group can straddle a valid one. Break adjacency again
        # after its final row, so a node inside it cannot seed the next link.
        if scope in barrier_ends:
            scope_epochs[scope] += 1
            if min(ordinals) > barrier_ends[scope]:
                del barrier_ends[scope]
        origin = {"physical_row_ordinals": ordinals, "route": obs["route"], "coordinate": ident}
        if state["status"] != "validated_array" or obs.get("schema_errors"):
            scope_epochs[scope] += 1
            if len(ordinals) > 1:
                barrier_ends[scope] = max(barrier_ends.get(scope, -1), max(ordinals))
            barriers.append({"kind": "schema_invalid" if obs.get("schema_errors") else state["status"],
                "actor_object": list(scope), "epoch_after": scope_epochs[scope], "origin": origin,
                "schema_errors": obs.get("schema_errors", []),
                "array_error": state.get("error"),
                "raw_lifecycle_tokens": obs.get("raw_lifecycle_tokens", {})})
            continue
        reset = obs["route"] == RESET
        raw_ambiguities = [r for r in obs.get("ambiguity_reasons", [])
                           if r != "scalar_delta_relation_mismatch"]
        if reset or raw_ambiguities:
            scope_epochs[scope] += 1
        relation = state.get("relation")
        if isinstance(relation, dict) and relation.get("matches") is False:
            warnings.append({"kind": "scalar_relation_mismatch", "origin": origin, "relation": relation})
        lifetime = _lifetime(actors, channels, ident)
        if not state["sections"]:
            continue
        packet_life = _lifetime(actors, channels, ident, active_at_packet)
        for section in state["sections"]:
            key = (*scope, section["changed_component_ref"])
            prior = previous.get(key)
            reasons = []
            packets = time_groups[(*key, ident["time_ms"])]
            tied = len(packets) > 1
            if tied:
                reasons.append("same_time_tie")
            if reset:
                reasons.append("reset_state")
            if raw_ambiguities:
                reasons.append("raw_observation_ambiguous")
            if clock_regressed:
                reasons.append("clock_regression")
            if lifetime["status"] != "active":
                reasons.append("lifecycle_unresolved")
            comparisons = []
            if prior is None:
                reasons.append("no_prior_node")
            else:
                if prior["epoch"] != scope_epochs[scope] or prior["actor_epoch"] != actor_epochs[actor_id]:
                    reasons.append("persistent_barrier_epoch")
                if prior["same_time_tie"]:
                    reasons.append("prior_tie_censor")
                if prior["clock_regression"]:
                    reasons.append("prior_clock_regression")
                if prior["raw_observation_ambiguities"]:
                    reasons.append("prior_raw_observation_ambiguous")
                if prior["actor_lifecycle"]["status"] != "active":
                    reasons.append("prior_lifecycle_unresolved")
                elif lifetime["status"] == "active" and prior["actor_lifecycle"] != lifetime:
                    reasons.append("actor_channel_instance_changed")
                p_coord = prior["origin"]["coordinate"]
                if p_coord["channel_index"] != ident["channel_index"]:
                    reasons.append("channel_changed")
                if clock <= (p_coord["time_ms"], p_coord["packet_id"]):
                    reasons.append("nonincreasing_clock")
                if prior["state_key"]["changed_component_path"] != section.get("changed_component_path"):
                    reasons.append("section_path_changed")
                comparisons = _token_comparison(prior["raw_lifecycle_tokens"], obs.get("raw_lifecycle_tokens", {}),
                                                prior["origin"]["route"], obs["route"])
                if any(c["raw_equal"] is False for c in comparisons):
                    reasons.append("opaque_token_changed")
                if any(c["raw_equal"] is None for c in comparisons):
                    reasons.append("opaque_token_gap")
            node = {"node_id": [min(ordinals), section["index"]],
                "state_key": {"actor_net_guid": actor_id, "object_net_guid": object_id,
                    "changed_component_ref": key[2], "changed_component_path": section.get("changed_component_path")},
                "epoch": scope_epochs[scope], "actor_epoch": actor_epochs[actor_id], "origin": origin,
                "life_result": section["life_result"], "delta_life": section["delta_life"],
                "alive_after_change": section["alive_after_change"], "same_time_tie": tied,
                "raw_observation_ambiguities": raw_ambiguities,
                "clock_regression": clock_regressed, "previous_node_id": prior["node_id"] if prior else None,
                "observed_before_after_difference": section["life_result"] - prior["life_result"] if prior else None,
                "continuity": {"eligible": not reasons, "reasons": sorted(set(reasons)),
                    "scope": "ordered_observation_comparison_only", "game_life": "unproved", "component_life": "unproved"},
                "actor_lifecycle": lifetime, "raw_lifecycle_tokens": obs.get("raw_lifecycle_tokens", {}),
                "raw_token_comparisons": comparisons, "scalar_relation": relation,
                "route_arithmetic": _arithmetic(prior, section, obs["route"])}
            node["packet_view"] = _packet_view(
                node, prior, packet_life, packet_ties[(*key, ident["packet_id"])], packets)
            _count_node(strict_counts, node, "continuity")
            _count_node(packet_counts, node, "packet_view")
            if node["packet_view"]["eligible"] and not node["continuity"]["eligible"]:
                packet_counts["resolved_from_strict_ineligible"] += 1
            nodes.append(node)
            previous[key] = node
    counts = {"nodes": len(nodes), "barriers": len(barriers), "scalar_warnings": len(warnings),
              "continuity_eligible": strict_counts["eligible"],
              "continuity_ineligible": strict_counts["ineligible"]}
    return {"nodes": nodes, "barriers": barriers, "scalar_warnings": warnings, "counts": counts,
            "strict_counts_retained": {**counts, **strict_counts}, "packet_counts": packet_counts}


def actor_rows(path):
    """(physical row ordinal, row) for each open/close/dormant row of actors.parquet."""
    columns = ["time_ms", "packet_id", "channel_index", "actor_net_guid", "event", "class_path"]
    events = pa.array(["open", "close", "dormant"])
    with closing(iter_selected(path, columns, lambda b: text_mask(b, "event", pc.is_in, events))) as selected:
        for ordinal, row in selected:
            row["_ordinal"] = ordinal
            yield ordinal, row


def extract(export, *, array=list):
    before = extract_section_observations.input_hashes(export, INPUT_NAMES, sha)
    raw = extract_section_observations.extract(export, hash_inputs=False, timeline_only=True)
    traces = _traces(list(actor_rows(export / "actors.parquet")))
    timeline = _build(traces, raw.pop("observations"), array)
    after = extract_section_observations.input_hashes(export, INPUT_NAMES, sha)
    if before != after:
        raise ValueError("input changed during extraction")
    return {"schema_version": 2, "kind": "vrfkit_section_packet_timeline",
            "export_id": export.name, "source": str(export.resolve()),
            "provenance": {"input_sha256_before": before, "input_sha256_after": after,
                           "implementation_sha256": {p.name: sha(p) for p in SOURCES},
                           "raw_observation_counts": raw["counts"],
                           "replay_build": raw["provenance"]["replay_build"],
                           "population": "main_only"},
            **timeline}


def main(argv=None):
    return run_json_cli(__doc__, extract, lambda d, out: [
        f"wrote {out} ({d['packet_counts']['eligible']} packet-eligible, "
        f"{d['packet_counts']['resolved_from_strict_ineligible']} resolved)",
        *extract_section_observations.diagnostics(d["provenance"]["raw_observation_counts"])],
        argv, sources=SOURCES, spool_arrays=True, indent=2, sort_keys=True, allow_nan=False)


if __name__ == "__main__":
    raise SystemExit(main())
