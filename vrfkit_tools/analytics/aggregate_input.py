"""Validate a gameplay v1 evidence graph before admitting a recording to a pool."""

from __future__ import annotations

import json
from collections import Counter
from dataclasses import dataclass

from ..core.errors import ConflictError, check_limit
from ..core.privacy import PLAYED, TEAMS, unsigned
from . import schema

MAX_COUNT = 2**53 - 1
MAX_CLOCK = 2**32 - 1
MAX_ROWS = 10_000_000
OBJECTIVES = ("plant_ms", "defuse_ms", "explode_ms")
OPPONENT = {"Blue": "Red", "Red": "Blue"}
CLOCKS = ("reset_ms", "start_ms", "buy_end_ms", "post_round_ms", "side_switch_ms")


def check(test: object) -> None:
    if not test:
        raise ConflictError


def canonical(value: object) -> bytes:
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False).encode("ascii")


def uint(value: int, maximum: int = MAX_COUNT) -> int:
    check(unsigned(value, maximum))
    return value


def optional(row: dict, keys, maximum: int = MAX_COUNT) -> None:
    for k in keys:
        if row[k] is not None:
            uint(row[k], maximum)


def exact(row: dict, keys) -> None:
    check(isinstance(row, dict) and row.keys() == set(keys))


def counts(row: dict, keys) -> None:
    exact(row, keys)
    for value in row.values():
        uint(value)


def array(values: list) -> list:
    check(isinstance(values, list))
    check_limit(len(values) <= MAX_ROWS)
    return values


def unique(used: set, key: object) -> None:
    check(key not in used)
    used.add(key)


def _shape(row: dict, required: str, nullable: str, other: str) -> None:
    exact(row, (required + " " + nullable + " " + other).split())
    for k in required.split():
        uint(row[k])
    optional(row, nullable.split())


def ids(values: list) -> None:
    for value in array(values):
        uint(value, MAX_CLOCK)


def header(doc: dict) -> str:
    check(uint(doc["schema_version"]) == 1 and doc["replay_build"] in schema.BUILDS)
    return schema.BUILDS[doc["replay_build"]]


def phase(row: dict, opening: int, stop: int | None) -> None:
    """Clock placement is checked independently of live-window eligibility."""
    optional(row, (*CLOCKS, *OBJECTIVES), MAX_CLOCK)
    ordered = [row[key] for key in CLOCKS if row[key] is not None]
    check(ordered and ordered[0] == opening and ordered == sorted(ordered))
    if stop is not None:
        check(opening < stop and ordered[-1] <= stop)
        check(all(row[key] is None or row[key] < stop for key in CLOCKS[:-1]))
    for field in OBJECTIVES:
        clock = row[field]
        check(clock is None or opening <= clock and (stop is None or clock < stop))
    optional(row, ("plant_site",), 2)
    optional(row, ("planter_guid", "defuser_guid", "plant_attempts", "defuse_taps", "ultimates_used"))
    check(row["defuse_reached_half"] is None or type(row["defuse_reached_half"]) is bool)
    check(row["ceremony"] is None or isinstance(row["ceremony"], str))
    check(all(row[k] is None or type(row[k]) in (float, int) for k in ("plant_x", "plant_y", "plant_z")))


@dataclass(frozen=True, slots=True)
class Round:
    attacker: str
    attack_won: bool
    result: str
    buy_ms: int | None
    post_ms: int | None
    plant_ms: int | None
    defuse_ms: int | None
    explode_ms: int | None
    half: bool | None
    plant_hint: bool


class Recording:
    def __init__(self, build: str, *, objective_loss: bool = False) -> None:
        self.build = build
        self.totals: Counter[str] = Counter()
        self.rounds: list[Round] = []
        self.witness = False
        self.objective_loss = objective_loss

    def add(self, row: dict, *, declared: bool = True) -> None:
        self.totals["starts"] += 1
        self.witness |= any(row[key] is not None for key in OBJECTIVES)
        result, winner, role, attack = (
            row[k] for k in ("result", "winning_team", "winning_role", "attacker_team")
        )
        check(result in (*PLAYED, "surrendered", None))
        check(winner in (*TEAMS, None) and role in ("attacker", "defender", None))
        check(attack == {"attacker": winner, "defender": OPPONENT.get(winner)}.get(role))
        if result == "surrendered":
            self.totals["started_awards"] += 1
        elif result is None:
            self.totals["unknown_results"] += 1
        elif not declared or attack is None:
            self.totals["other_exclusions"] += 1
        else:
            self.totals["confirmed"] += 1
            hints = (
                "plant_site",
                "planter_guid",
                "plant_x",
                "plant_y",
                "plant_z",
                "defuser_guid",
                "defuse_ms",
                "explode_ms",
                "defuse_reached_half",
                "defuse_taps",
                "site_source",
            )
            self.rounds.append(
                Round(
                    attack,
                    winner == attack,
                    result,
                    row["buy_end_ms"],
                    row["post_round_ms"],
                    row["plant_ms"],
                    row["defuse_ms"],
                    row["explode_ms"],
                    row["defuse_reached_half"],
                    result in ("detonate", "defuse") or any(row.get(key) is not None for key in hints),
                )
            )


def _roster(doc: dict) -> None:
    c = doc["counts"]
    check(c["unmatched_team_pairs"] <= c["team_pairs"])
    check(doc["coverage"]["team_reports_supported"] or c["team_pairs"] == 0)
    seen: set[int] = set()
    for row in doc["players"]:
        _shape(
            row, "actor_net_guid blue_reports red_reports", "character_net_guid", "team character_net_guids"
        )
        unique(seen, row["actor_net_guid"])
        blue, red = row["blue_reports"], row["red_reports"]
        check(blue + red <= c["team_pairs"] - c["unmatched_team_pairs"])
        check(row["team"] == ("Blue" if blue and not red else "Red" if red and not blue else None))
        bodies = row["character_net_guids"]
        ids(bodies)
        check(
            len(set(bodies)) == len(bodies) and row["character_net_guid"] == (bodies[-1] if bodies else None)
        )
    conflicts = doc["conflicting_bodies"]
    ids(conflicts)
    check(len(set(conflicts)) == len(conflicts))


def _custody_rewards(doc: dict) -> None:
    for row in doc["custody"]:
        _shape(
            row,
            "bomb_net_guid from_ms packet_id owner_net_guid owner_field_row source_row",
            "round_number to_ms instigator_field_row carrier_pawn_guid carrier_player_state_guid",
            "source holder_kind earlier_body in_hand",
        )
        check(row["to_ms"] is None or row["to_ms"] >= row["from_ms"])
        check(row["source"] in ("owner", "instigator", "proxy_open", "proxy_close"))
        holder = row["holder_kind"]
        check(holder in ("player", "proxy", "loose", "unknown"))
        for key in ("carrier_pawn_guid", "carrier_player_state_guid", "earlier_body"):
            check((row[key] is not None) == (holder in ("player", "proxy")))
        check(
            type(row["in_hand"]) is bool
            and (row["earlier_body"] is None or type(row["earlier_body"]) is bool)
        )
        check((holder == "proxy") == (row["instigator_field_row"] is not None))
    check(doc["counts"]["unknown_holders"] == sum(row["holder_kind"] == "unknown" for row in doc["custody"]))
    check(doc["counts"]["linked_reward_actors"] <= doc["counts"]["reward_actors"])
    for row in doc["rewards"]:
        _shape(
            row,
            "info_net_guid slot first_ms first_parent_row last_ms last_parent_row",
            "player_state_net_guid end_parent_row grant_strategy source",
            "end reward_name instances word_bits",
        )
        check(row["end"] in ("open", "renamed", "truncated"))
        check(row["first_parent_row"] <= row["last_parent_row"])
        check((row["end"] == "open") == (row["end_parent_row"] is None))
        check(row["reward_name"] is None or isinstance(row["reward_name"], str))
        check(row["instances"] is None or type(row["instances"]) is int)
        check(len(array(row["word_bits"])) == 9)
        for word in row["word_bits"]:
            if word is not None:
                uint(word, MAX_CLOCK)


def _deaths(doc: dict) -> None:
    seen: set[int] = set()
    matched = 0
    for i, death in enumerate(doc["deaths"]):
        _shape(
            death,
            "event_row_ordinal time_ms kill_data_candidates",
            "round_number round_event_row_ordinal observation_index replication_lag_ms",
            "round_status killer victim kill_data_status",
        )
        unique(seen, death["event_row_ordinal"])
        status = death["round_status"]
        check(status in ("resolved", "no_prior_round", "event_time_round_boundary", "ambiguous_round"))
        check(
            (status == "resolved")
            == (death["round_number"] is not None)
            == (death["round_event_row_ordinal"] is not None)
        )
        for actor in (death["killer"], death["victim"]):
            _shape(
                actor,
                "pawn_ref",
                "player_state_ref actor_open_row mapping_time_ms mapping_packet_id",
                "status",
            )
            check(actor["status"] in schema.IDENTITY_STATUS)
            check((actor["status"] == "resolved") == (actor["player_state_ref"] is not None))
        index = death["observation_index"]
        candidates = death["kill_data_candidates"]
        if index is None:
            check(death["replication_lag_ms"] is None)
            check(death["kill_data_status"] == ("ambiguous" if candidates else "no_candidate"))
            continue
        check(death["kill_data_status"] == "matched" and candidates == 1)
        other = doc["kill_data"][index]
        check(other["matched_death"] == i and other["round_number"] == death["round_number"])
        check(other["actor_net_guid"] == death["killer"]["player_state_ref"])
        check(other["victim_ref"] == death["victim"]["player_state_ref"])
        check(uint(death["replication_lag_ms"], 50) == other["time_ms"] - death["time_ms"])
        matched += 1
    check(doc["counts"]["matched"] == matched)


def _observations(doc: dict) -> None:
    seen: set[tuple[int, int]] = set()
    unlinked = 0
    for i, row in enumerate(doc["kill_data"]):
        _shape(
            row,
            "parent_row_ordinal element_index packet_id time_ms channel_index actor_net_guid candidate_deaths",
            "object_net_guid victim_ref round_number damage_region damage_type_ref killing_equippable_class_ref "
            "revises matched_death",
            "damage_taken game_time_elapsed round_timestamp triggered_finisher assisting_players",
        )
        unique(seen, (row["parent_row_ordinal"], row["element_index"]))
        ids(row["assisting_players"])
        check(type(row["triggered_finisher"]) is bool)
        for key in ("damage_taken", "game_time_elapsed", "round_timestamp"):
            check(row[key] is None or type(row[key]) in (int, float))
        revision, death = row["revises"], row["matched_death"]
        for key in (
            "victim_ref",
            "damage_region",
            "damage_taken",
            "damage_type_ref",
            "killing_equippable_class_ref",
            "round_number",
            "round_timestamp",
            "game_time_elapsed",
        ):
            check((row[key] is None) == (revision is not None))
        if revision is not None:
            check(
                revision < i
                and death is None
                and not row["assisting_players"]
                and row["candidate_deaths"] == 0
            )
            original = doc["kill_data"][revision]
            check(original["revises"] is None and original["element_index"] == row["element_index"])
            check(original["object_net_guid"] == row["object_net_guid"])
        elif death is None:
            unlinked += 1
        else:
            check(doc["deaths"][death]["observation_index"] == i and row["candidate_deaths"] == 1)
    check(doc["counts"]["unmatched_observations"] == unlinked)


def _rounds(doc: dict, recording: Recording) -> None:
    seen: set[int] = set()
    rounds = doc["rounds"]
    for i, row in enumerate(rounds):
        exact(row, schema.G_ROUND)
        check(uint(row["round_ordinal"]) == i)
        optional(row, ("round_number", "next_open_ms", "native_start_ms"), MAX_CLOCK)
        uint(row["switch_events"])
        opening, end = uint(row["open_ms"], MAX_CLOCK), row["next_open_ms"]
        if i + 1 == len(rounds):
            check((end is not None) == bool(doc["counts"]["unstarted_final_rounds"]))
        else:
            check(end == rounds[i + 1]["open_ms"])
        phase(row, opening, end)
        n, native = row["round_number"], row["native_start_ms"]
        check((n is None) == (native is None))
        if n is not None:
            unique(seen, n)
        if row["result"] is None:
            check(row["winning_team"] is None and row["winning_role"] is None)
        else:
            check(n is not None)
        site = row["plant_site_source"]
        check(site in (None, "timed_bomb", "plant_rpc", "both", "omitted_default"))
        check((site is None) == (row["plant_site"] is None))
        check(site != "omitted_default" or row["plant_site"] == 0)
        if row["plant_custody_index"] is not None:
            interval = doc["custody"][uint(row["plant_custody_index"])]
            plant = row["plant_ms"]
            check(plant is not None and interval["from_ms"] <= plant)
            check(interval["to_ms"] is None or plant < interval["to_ms"])
            check(interval["holder_kind"] in ("player", "proxy"))
        declared = native is not None and row["start_ms"] is not None and row["start_ms"] - native in (0, 1)
        recording.add(row, declared=declared)
    for award in doc["awarded"]:
        exact(award, ("round_number", "winning_team", "winning_role", "result"))
        unique(seen, uint(award["round_number"], MAX_CLOCK))
        check(award["winning_team"] in TEAMS and award["result"] == "surrendered")
        check(award["winning_role"] in ("attacker", "defender"))
    recording.totals["unstarted_awards"] = len(doc["awarded"])


def gameplay(doc: dict) -> Recording:
    exact(doc, ("schema_version", "replay_build", "counts", "coverage", *schema.G_ARRAYS))
    build = header(doc)
    for name in schema.G_ARRAYS:
        array(doc[name])
    cov, c = doc["coverage"], doc["counts"]
    _shape(
        cov,
        "skipped_checkpoints partial_rows decode_errors unknown_events kill_data_parents",
        "",
        "block_verdict team_reports_supported kill_data_supported",
    )
    check(cov["block_verdict"] == "passed")
    check(all(type(cov[k]) is bool for k in ("team_reports_supported", "kill_data_supported")))
    check(not any(cov[k] for k in ("partial_rows", "decode_errors", "unknown_events")))
    check(cov["kill_data_supported"] or cov["kill_data_parents"] == 0)
    check(cov["kill_data_parents"] == len({r["parent_row_ordinal"] for r in doc["kill_data"]}))
    counts(c, schema.G_COUNTS)
    check(c["unstarted_final_rounds"] <= 1)
    check(not any(c[k] for k in ("unknown_phases", "unplaced_starts", "repeated_starts")))
    for name, key in (
        ("players", "players"),
        ("rounds", "played"),
        ("awarded", "awarded"),
        ("deaths", "deaths"),
        ("custody", "custody_intervals"),
        ("rewards", "reward_lives"),
    ):
        check(len(doc[name]) == c[key])
    _roster(doc)
    _custody_rewards(doc)
    _deaths(doc)
    _observations(doc)
    recording = Recording(
        build, objective_loss=bool(c["unplaced_spike_events"] or c["repeated_spike_values"])
    )
    _rounds(doc, recording)
    return recording


def gameplay_identity(doc: dict) -> bytes:
    """Collapse integer-valued measurements without changing the caller's evidence."""
    normalized = doc.copy()
    for table, keys in (
        ("rounds", ("plant_x", "plant_y", "plant_z")),
        ("kill_data", ("damage_taken", "game_time_elapsed", "round_timestamp")),
    ):
        for index, item in enumerate(doc[table]):
            updates = {k: int(item[k]) for k in keys if type(item[k]) is float and item[k].is_integer()}
            if updates:
                if normalized[table] is doc[table]:
                    normalized[table] = doc[table].copy()
                normalized[table][index] = item | updates
    return canonical(normalized)
