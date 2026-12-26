"""Build the main-stream section timeline of one export: each section state's
observed predecessor, with a strict (time-ordered) and a packet-ordered
continuity decision. Adjacency is observation order, not effective HP, game
life or component life."""
from __future__ import annotations

import bisect
import collections
import math
import struct
from pathlib import Path

import extract_section_observations
from atomic_io import run_json_cli, sha256_file as sha
from domain_report import source_files
from domain_lifetimes import actor_rows, lifecycle_clocks, replay_openings
from export_scan import is_u32
from wire_bits import valid_window

RESET = "MulticastSectionLifeChange"
SIGNS = {"MulticastNotifyDamage_Base": 1, "MulticastNotifyDamage_Point": 1,
         "MulticastNotifyHeal": 1, "MulticastNotifyOverhealDecay": -1}
#: Strict reasons that packet order can resolve; every other strict reason stays.
REMOVED_STRICT_REASONS = {"same_time_tie", "prior_tie_censor", "lifecycle_unresolved",
                          "prior_lifecycle_unresolved", "actor_channel_instance_changed"}
INPUT_NAMES = ("manifest.json", "fields.parquet", "checkpoint_fields.parquet",
               "net_guids.parquet", "actors.parquet")
SOURCES = [Path(__file__).with_name(name) for name in source_files(__file__)]


class _History(list):
    """One actor's or channel's open/close rows with their validation and
    replay computed once; active_at / active_at_packet bisect over the
    precomputed states."""

    __slots__ = ("_states_cache", "_clock_cache", "_packet_cache")

    def __init__(self, *args):
        super().__init__(*args)
        self._states_cache = self._clock_cache = self._packet_cache = None


def _states(history):
    cached = history._states_cache
    if cached is None or cached[0] != len(history):
        rows = ({**row, "physical_row_ordinal": ordinal} for ordinal, row in history)
        cached = history._states_cache = (len(history), replay_openings(rows))
    return cached[1]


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


def _checked(active, coordinate, history, index, other):
    if active is None:
        return None, "no_active_actor"
    if (active["actor_net_guid"] != coordinate["actor_net_guid"]
            or active["channel_index"] != coordinate["channel_index"]):
        return None, "active_identity_mismatch"
    if other:
        # A strict reversal in the other clock disproves this join. A tie
        # in that clock leaves the two ordering policies independent.
        event = coordinate[other]
        previous = history[index - 1][1].get(other)
        following = history[index][1].get(other) if index < len(history) else None
        if (active.get(other) is not None and active[other] > event
                or previous is not None and previous > event or following is not None and following < event):
            return None, "lifecycle_clock_conflict"
    return dict(active), "active"


def active_at(history, coordinate, *, cross_check=False):
    """The open record active at a coordinate's time. The whole trace must be
    ordered first: sorting would hide damaged lifetime evidence, and the order
    of two tables' rows within one ms is unknown."""
    if not isinstance(history, _History):
        if not history:
            return None, "no_active_actor"
        history = _History(history)
    cached = history._clock_cache
    if cached is None or cached[0] != len(history):
        cached = history._clock_cache = (len(history), lifecycle_clocks(row for _, row in history))
    error, clocks = cached[1]
    if error:
        return None, error if error == "missing_lifecycle_clock" else "lifecycle_clock_duplicate_or_regression"
    time_ms = coordinate["time_ms"]
    count = bisect.bisect_left(clocks, (time_ms,))
    if count < len(clocks) and clocks[count][0] == time_ms:
        return None, "lifecycle_boundary_same_time"
    states, error_at, reason = _states(history)
    if error_at is not None and error_at < count:
        return None, reason
    return _checked(states[count], coordinate, history, count, "packet_id" if cross_check else None)


def active_at_packet(history, coordinate, *, cross_check=False):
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
    return _checked(states[index], coordinate, history, index, "time_ms" if cross_check else None)


def _lifetime(actors, channels, ident, active=active_at):
    actor, a_status = active(actors.get(ident["actor_net_guid"], ()), ident, cross_check=True)
    channel, c_status = active(channels.get(ident["channel_index"], ()), ident, cross_check=True)
    matched = actor is not None and channel is not None and actor == channel
    return {"status": "active" if matched else "unresolved", "actor_status": a_status,
            "channel_status": c_status, "actor_open": actor, "channel_open": actor if matched else channel}


def _token(rows):
    if len(rows) != 1:
        return None
    width, text = rows[0].get("bit_count"), rows[0].get("raw_bits_hex")
    if not is_u32(width) or not width or not isinstance(text, str) or len(text) != 2 * ((width + 7) // 8):
        return None
    try:
        raw = bytes.fromhex(text)
    except ValueError:
        return None
    if valid_window(raw, width) and not (width % 8 and raw[-1] >> (width % 8)):
        return width, raw
    return None


def _token_comparison(prior, current, previous_route, current_route):
    """Compare identical raw roles only; never assign a shared respawn domain."""
    result = []
    same_domain = previous_route == current_route
    for role in sorted(set(prior) | set(current)):
        left, right = prior.get(role, []), current.get(role, [])
        a, b = _token(left), _token(right)
        equal = a == b if same_domain and a is not None and b is not None else None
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


def _ordered(source):
    """Resolve both tie domains before emitting nodes in stable physical order."""
    observations, packet_ties = [], collections.Counter()
    time_groups = collections.defaultdict(list)
    for obs in source:
        ordinals = ([r["physical_row_ordinal"] for r in obs["source_rows"]]
                    if "source_rows" in obs else obs["physical_row_ordinals"])
        observations.append((ordinals, obs))
        ident, state = obs["identity"], obs["section_state"]
        if state["status"] == "validated_array" and not obs.get("schema_errors"):
            for section in state["sections"]:
                key = ident["actor_net_guid"], ident["object_net_guid"], section["changed_component_ref"]
                packet_ties[(*key, ident["packet_id"])] += 1
                time_groups[(*key, ident["time_ms"])].append(ident["packet_id"])
    # Pop from the end to release observations while streaming the result.
    observations.sort(key=lambda item: min(item[0]))
    observations.reverse()
    return observations, packet_ties, time_groups


class _Epochs:
    """Track actor changes and the full physical span of each section barrier."""

    def __init__(self):
        self.last, self.ends = {}, {}
        self.scopes = collections.Counter()

    def advance(self, scope, obs, ordinals, invalid, ambiguities):
        actor, obj = scope
        ident = obs["identity"]
        clock = ident["time_ms"], ident["packet_id"]
        if not all(map(is_u32, clock)):
            if not obs.get("schema_errors"):
                raise ValueError("invalid section clock")
            clock = None
        last_obj, last_clock, epoch = self.last.get(actor, (obj, None, 0))
        regression = clock is not None and last_clock is not None and (
            clock[0] < last_clock[0] or clock[1] < last_clock[1])
        epoch += obj != last_obj or regression
        self.last[actor] = obj, clock, epoch
        # Break again after the final member. A disjoint group can surround
        # an observation of a different object on the same actor.
        if scope in self.ends or actor in self.ends:
            self.scopes[scope] += 1
            for key in (scope, actor):
                if key in self.ends and min(ordinals) > self.ends[key]:
                    del self.ends[key]
        if invalid or obs["route"] == RESET or ambiguities:
            self.scopes[scope] += 1
        if invalid and len(ordinals) > 1 or not invalid and "disjoint_physical_segments" in ambiguities:
            end = max(ordinals)
            key = actor if not invalid or end - min(ordinals) + 1 > len(ordinals) else scope
            self.ends[key] = max(self.ends.get(key, -1), end)
        return self.scopes[scope], epoch, regression


def _continuity(node, prior):
    """Reasons for censoring the incoming time-ordered comparison."""
    origin, life = node["origin"], node["actor_lifecycle"]
    ident = origin["coordinate"]
    reasons, comparisons = [], []
    if node["same_time_tie"]:
        reasons.append("same_time_tie")
    if origin["route"] == RESET:
        reasons.append("reset_state")
    if node["raw_observation_ambiguities"]:
        reasons.append("raw_observation_ambiguous")
    if node["clock_regression"]:
        reasons.append("clock_regression")
    if life["status"] != "active":
        reasons.append("lifecycle_unresolved")
    if prior is None:
        reasons.append("no_prior_node")
    else:
        previous = prior["origin"]["coordinate"]
        if prior["epoch"] != node["epoch"] or prior["actor_epoch"] != node["actor_epoch"]:
            reasons.append("persistent_barrier_epoch")
        if prior["same_time_tie"]:
            reasons.append("prior_tie_censor")
        if prior["clock_regression"]:
            reasons.append("prior_clock_regression")
        if prior["raw_observation_ambiguities"]:
            reasons.append("prior_raw_observation_ambiguous")
        if prior["actor_lifecycle"]["status"] != "active":
            reasons.append("prior_lifecycle_unresolved")
        elif life["status"] == "active" and prior["actor_lifecycle"] != life:
            reasons.append("actor_channel_instance_changed")
        if previous["channel_index"] != ident["channel_index"]:
            reasons.append("channel_changed")
        if (ident["time_ms"], ident["packet_id"]) <= (previous["time_ms"], previous["packet_id"]):
            reasons.append("nonincreasing_clock")
        if prior["state_key"]["changed_component_path"] != node["state_key"]["changed_component_path"]:
            reasons.append("section_path_changed")
        comparisons = _token_comparison(prior["raw_lifecycle_tokens"], node["raw_lifecycle_tokens"],
                                        prior["origin"]["route"], origin["route"])
        if any(c["raw_equal"] is False for c in comparisons):
            reasons.append("opaque_token_changed")
        if any(c["raw_equal"] is None for c in comparisons):
            reasons.append("opaque_token_gap")
    return {"eligible": not reasons, "reasons": sorted(reasons), "scope": "ordered_observation_comparison_only",
            "game_life": "unproved", "component_life": "unproved"}, comparisons


def _build(traces, source, array):
    actors, channels = traces
    observations, packet_ties, time_groups = _ordered(source)
    del source
    epochs, previous = _Epochs(), {}
    nodes, barriers, warnings = array(), array(), array()
    strict_counts = _view_counts("continuity")
    packet_counts = _view_counts("packet_view")
    packet_counts["resolved_from_strict_ineligible"] = 0
    while observations:
        ordinals, obs = observations.pop()
        ident, state = obs["identity"], obs["section_state"]
        scope = ident["actor_net_guid"], ident["object_net_guid"]
        invalid = state["status"] != "validated_array" or bool(obs.get("schema_errors"))
        ambiguities = [r for r in obs.get("ambiguity_reasons", []) if r != "scalar_delta_relation_mismatch"]
        epoch, actor_epoch, regression = epochs.advance(scope, obs, ordinals, invalid, ambiguities)
        origin = {"physical_row_ordinals": ordinals, "route": obs["route"], "coordinate": ident}
        tokens = obs.get("raw_lifecycle_tokens", {})
        if invalid:
            barriers.append({"kind": "schema_invalid" if obs.get("schema_errors") else state["status"],
                             "actor_object": list(scope), "epoch_after": epoch, "origin": origin,
                             "schema_errors": obs.get("schema_errors", []), "array_error": state.get("error"),
                             "raw_lifecycle_tokens": tokens})
            continue
        relation = state.get("relation")
        if isinstance(relation, dict) and relation.get("matches") is False:
            warnings.append({"kind": "scalar_relation_mismatch", "origin": origin, "relation": relation})
        if not state["sections"]:
            continue
        lifetime = _lifetime(actors, channels, ident)
        packet_life = _lifetime(actors, channels, ident, active_at_packet)
        for section in state["sections"]:
            key = (*scope, section["changed_component_ref"])
            prior = previous.get(key) if key[2] else None  # A null GUID identifies no component.
            packets = time_groups[(*key, ident["time_ms"])]
            node = {"node_id": [min(ordinals), section["index"]],
                    "state_key": {"actor_net_guid": scope[0], "object_net_guid": scope[1],
                                  "changed_component_ref": key[2], "changed_component_path": section.get("changed_component_path")},
                    "epoch": epoch, "actor_epoch": actor_epoch, "origin": origin,
                    "life_result": section["life_result"], "delta_life": section["delta_life"],
                    "alive_after_change": section["alive_after_change"], "same_time_tie": len(packets) > 1,
                    "raw_observation_ambiguities": ambiguities, "clock_regression": regression,
                    "previous_node_id": prior["node_id"] if prior else None,
                    "observed_before_after_difference": section["life_result"] - prior["life_result"] if prior else None,
                    "continuity": None, "actor_lifecycle": lifetime, "raw_lifecycle_tokens": tokens,
                    "raw_token_comparisons": None, "scalar_relation": relation,
                    "route_arithmetic": _arithmetic(prior, section, obs["route"])}
            node["continuity"], node["raw_token_comparisons"] = _continuity(node, prior)
            node["packet_view"] = _packet_view(node, prior, packet_life, packet_ties[(*key, ident["packet_id"])], packets)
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


def extract(export, *, array=list):
    before = extract_section_observations.input_hashes(export, INPUT_NAMES, sha)
    raw = extract_section_observations.extract(export, hash_inputs=False, timeline_only=True)
    traces = _traces(actor_rows(export / "actors.parquet"))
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
