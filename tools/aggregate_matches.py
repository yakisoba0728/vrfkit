"""Pool five role-specific rates from explicit gameplay JSON files or match reports.

The v1 aggregate and compare formats carry exact counts only. A consumer can
use percentage() for display (None means JSON null). No recorded identity,
local team colour, source path, digest or event row is part of either format.
Distinct documents need not represent distinct games.

The report profile requires the confirmed-result extension of schema 1.
Receipts check consistency, not authenticity. Parquet is integrity-checked
as opaque bytes. Neither profile declares a game mode, so the only ruleset
accepted here is the common two-team objective definition (definitions 1).
"""
from __future__ import annotations

import argparse
import hashlib
import hmac
import json
import math
import os
import re
import stat
import sys
import tempfile
from collections import Counter
from contextlib import contextmanager
from dataclasses import dataclass, field
from fractions import Fraction
from pathlib import Path

MAX_INPUTS = 4096
MAX_DEPTH = 64
MAX_RECORD = 16 << 20
MAX_DOCUMENT = 64 << 20
MAX_INPUT = 8 << 30
MAX_ROWS = 10_000_000
MAX_COUNT = (1 << 53) - 1
MAX_CLOCK = (1 << 32) - 1

# Exact branch names reviewed against the gameplay and participant routes.
BUILDS = {"++Ares-Core+release-" + version: version for version in (
    "11.06", "11.07", "11.08", "11.09", "11.10", "11.11", "12.00", "12.01", "12.02", "12.03", "12.04", "12.05",
    "12.06", "12.07", "12.08", "12.09", "12.10", "12.11", "13.00", "13.01", "13.02", "13.04", "13.05", "13.06",
    "13.08", "13.09", "13.10", "13.11", "china-13.11",
)}
OPPONENT = {"Blue": "Red", "Red": "Blue"}
PLAYED = ("elimination", "defuse", "detonate", "time_expired")
OBJECTIVES = ("plant_ms", "defuse_ms", "explode_ms")
ROLES = {"attack": ("win", "plant", "post_plant"), "defense": ("win", "retake", "half")}
REASONS = {"unsupported", "source_loss", "missing_window", "ambiguous", "missing_team",
           "missing_objective", "missing_terminal", "missing_section"}
TOTALS = ("supplied", "distinct", "duplicates", "starts", "confirmed", "started_awards",
          "unstarted_awards", "unknown_results", "other_exclusions")


class Invalid(ValueError):
    """Malformed evidence. Never display an exception supplied by a parser or OS."""


class LimitError(Exception):
    """Input exceeds a configured resource bound."""


def require(condition):
    if not condition:
        raise Invalid()


def limit(condition):
    if not condition:
        raise LimitError()


def integer(value, maximum=MAX_COUNT):
    require(type(value) is int and 0 <= value <= maximum)
    return value


def optional_ints(row, keys, maximum=MAX_COUNT):
    for key in keys:
        if row[key] is not None:
            integer(row[key], maximum)


def exact(obj, keys):
    require(isinstance(obj, dict) and obj.keys() == set(keys))


def counts(obj, keys):
    exact(obj, keys)
    for value in obj.values():
        integer(value)


def array(rows):
    require(isinstance(rows, list))
    limit(len(rows) <= MAX_ROWS)
    return rows


def unique(seen, value):
    require(value not in seen)
    seen.add(value)


def canonical(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), allow_nan=False).encode("ascii")


def _object(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs))
    return result


def _float(token):
    value = float(token)
    if value == 0:
        # Nonzero underflow must not make different evidence look identical.
        require(not re.search("[1-9]", token.lower().partition("e")[0]))
    return value


def _check_json(value, depth=0):
    if isinstance(value, (list, dict)):
        limit(depth < MAX_DEPTH)
        if isinstance(value, dict):
            for key in value:
                key.encode("utf-8")
            value = value.values()
        for child in value:
            _check_json(child, depth + 1)
    elif type(value) is float:
        require(math.isfinite(value))
    elif type(value) is int:
        require(abs(value) <= MAX_COUNT)
    elif isinstance(value, str):
        value.encode("utf-8")


def parse(data):
    obj = json.loads(data.decode("utf-8"), object_pairs_hook=_object, parse_float=_float)
    require(isinstance(obj, dict))
    _check_json(obj)
    return obj


def fingerprint(secret, domain, *parts):
    mac = hmac.new(secret, digestmod="sha256")
    for part in (b"aggregate-v1", domain, *parts):
        mac.update(len(part).to_bytes(8, "big"))
        mac.update(part)
    return mac.digest()


def signature(info):
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns


@contextmanager
def regular(path):
    before = path.lstat()
    require(stat.S_ISREG(before.st_mode))
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_BINARY", 0)
    with os.fdopen(os.open(path, flags), "rb") as stream:
        opened = os.fstat(stream.fileno())
        require(stat.S_ISREG(opened.st_mode) and before.st_size == opened.st_size)
        # Windows descriptor and path stat calls need not expose the same IDs.
        if os.name == "posix":
            require(signature(before) == signature(opened))
        yield stream, before
        require(signature(before) == signature(path.lstat()))


class Snapshot:
    """Read one bounded input and retain only integrity checks for publication."""

    def __init__(self, checks):
        self.checks = checks
        self.size = self.rows = 0

    @contextmanager
    def member(self, path, expected=None):
        with regular(path) as (stream, info):
            self.size += info.st_size
            limit(self.size <= MAX_INPUT)
            digest = hashlib.sha256()
            yield stream, digest
            require(stream.tell() == info.st_size)
            if expected is not None:
                require(digest.hexdigest() == expected)
            self.checks.append((path, signature(info), digest.digest()))

    def document(self, path, expected=None):
        with self.member(path, expected) as (stream, digest):
            limit(os.fstat(stream.fileno()).st_size <= MAX_DOCUMENT)
            data = stream.read(MAX_DOCUMENT + 1)
            limit(len(data) <= MAX_DOCUMENT)
            digest.update(data)
            return parse(data)

    def records(self, path, expected):
        with self.member(path, expected) as (stream, digest):
            while line := stream.readline(MAX_RECORD + 1):
                self.rows += 1
                limit(len(line) <= MAX_RECORD and self.rows <= MAX_ROWS)
                digest.update(line)
                yield parse(line)

    def opaque(self, path, expected):
        with self.member(path, expected) as (stream, digest):
            while chunk := stream.read(1 << 20):
                digest.update(chunk)
                limit(stream.tell() <= MAX_INPUT)
            require(stream.tell() > 0)


def unchanged(checks):
    for path, original, digest in checks:
        with regular(path) as (stream, info):
            require(signature(info) == original)
            check = hashlib.sha256()
            remaining = info.st_size
            while remaining:
                chunk = stream.read(min(remaining, 1 << 20))
                require(chunk)
                check.update(chunk)
                remaining -= len(chunk)
            require(check.digest() == digest)
    # A later large member can take time to rehash. Check the earlier paths
    # once more before committing the file.
    for path, original, _ in checks:
        require(signature(path.lstat()) == original)


@dataclass(frozen=True)
class Round:
    attacker: str
    attack_won: bool
    result: str
    buy: int | None
    post: int | None
    plant: int | None
    defuse: int | None
    explode: int | None
    half: bool | None
    plant_hint: bool


@dataclass
class Match:
    build: str
    totals: Counter = field(default_factory=Counter)
    rounds: list[Round] = field(default_factory=list)
    witness: bool = False
    objective_loss: bool = False

    def add(self, row, declared):
        self.totals["starts"] += 1
        self.witness |= any(row[k] is not None for k in OBJECTIVES)
        result = row["result"]
        winner, role, attacker = row["winning_team"], row["winning_role"], row["attacker_team"]
        require(result in (*PLAYED, "surrendered", None))
        require(winner in (*OPPONENT, None) and role in ("attacker", "defender", None))
        expected = {"attacker": winner, "defender": OPPONENT.get(winner)}.get(role)
        require(attacker == expected)
        if result == "surrendered":
            self.totals["started_awards"] += 1
        elif result is None:
            self.totals["unknown_results"] += 1
        elif not declared or attacker is None:
            self.totals["other_exclusions"] += 1
        else:
            self.totals["confirmed"] += 1
            hints = ("plant_site", "planter_guid", "plant_x", "plant_y", "plant_z", "defuser_guid",
                     "defuse_ms", "explode_ms", "defuse_reached_half", "defuse_taps")
            hint = result in ("detonate", "defuse") or any(row[k] is not None for k in hints)
            self.rounds.append(Round(attacker, winner == attacker, result, row["buy_end_ms"],
                                     row["post_round_ms"], row["plant_ms"], row["defuse_ms"],
                                     row["explode_ms"], row["defuse_reached_half"],
                                     hint or row.get("site_source") is not None))


def header(doc):
    require(integer(doc["schema_version"]) == 1)
    return BUILDS[doc["replay_build"]]


def phase(row, opening, end):
    """Check placement separately from the closed live interval used for plants."""
    times = ("reset_ms", "start_ms", "buy_end_ms", "post_round_ms", "side_switch_ms")
    optional_ints(row, (*times, *OBJECTIVES), MAX_CLOCK)
    phases = [row[key] for key in times if row[key] is not None]
    require(phases and phases[0] == opening and phases == sorted(phases))
    if end is not None:
        require(opening < end and all(row[k] is None or row[k] < end for k in times[:-1]))
        # Side switch and the next reset can be simultaneous.
        require(phases[-1] <= end)
    for key in OBJECTIVES:
        if row[key] is not None:
            require(opening <= row[key] and (end is None or row[key] < end))
    optional_ints(row, ("plant_site",), 2)
    optional_ints(row, ("planter_guid", "defuser_guid", "plant_attempts", "defuse_taps", "ultimates_used"))
    require(row["defuse_reached_half"] is None or type(row["defuse_reached_half"]) is bool)
    require(row["ceremony"] is None or isinstance(row["ceremony"], str))
    for key in ("plant_x", "plant_y", "plant_z"):
        require(row[key] is None or type(row[key]) in (int, float))


# Rust gameplay_cli::report, schema 1. Indices below refer to received order.
G_ARRAYS = ("players", "conflicting_bodies", "rounds", "custody", "awarded", "deaths", "kill_data", "rewards")
G_COUNTS = (
    "players", "team_pairs", "unmatched_team_pairs", "unpaired_team_fields", "played", "awarded", "deaths",
    "matched", "unmatched_observations", "actor_wakes", "spike_owner_writes", "spike_inventory_writes",
    "custody_intervals", "unknown_holders", "reward_windows", "reward_lives", "reward_actors",
    "linked_reward_actors", "unobserved_reward_slots_truncated", "unknown_phases", "repeated_phases",
    "repeated_named_rpcs", "unstarted_final_rounds", "unplaced_starts", "repeated_starts", "repeated_ceremonies",
    "unresolved_ceremonies", "unplaced_spike_events", "repeated_spike_values", "recovered_defuse_taps",
    "truncated_plant_calls",
)
G_ROUND = (
    "round_ordinal", "round_number", "open_ms", "next_open_ms", "reset_ms", "start_ms", "native_start_ms",
    "buy_end_ms", "post_round_ms", "side_switch_ms", "winning_team", "winning_role", "result", "attacker_team",
    "plant_ms", "plant_custody_index", "plant_site", "plant_site_source", "defuse_ms", "explode_ms", "plant_x",
    "plant_y", "plant_z", "planter_guid", "defuser_guid", "defuse_reached_half", "plant_attempts", "defuse_taps",
    "ceremony", "ultimates_used", "switch_events",
)
IDENTITY_STATUS = (
    "resolved", "null_reference", "lifecycle_time_regression", "event_time_lifecycle_boundary",
    "no_prior_actor_open", "ambiguous_actor_lifecycle", "actor_closed", "non_character_actor",
    "event_time_mapping_boundary", "no_prior_player_state", "ambiguous_player_state", "untyped_player_state",
    "null_player_state",
)


def fields(row, required, optional, other):
    exact(row, (required + " " + optional + " " + other).split())
    for name in required.split():
        integer(row[name])
    optional_ints(row, optional.split())


def ids(values):
    for value in array(values):
        integer(value, MAX_CLOCK)


def gameplay_tables(doc):
    c = doc["counts"]
    require(c["unmatched_team_pairs"] <= c["team_pairs"])
    require(doc["coverage"]["team_reports_supported"] or not c["team_pairs"])
    players = set()
    for row in doc["players"]:
        fields(row, "actor_net_guid blue_reports red_reports", "character_net_guid", "team character_net_guids")
        unique(players, row["actor_net_guid"])
        blue, red = row["blue_reports"], row["red_reports"]
        require(blue + red <= c["team_pairs"] - c["unmatched_team_pairs"])
        expected = "Blue" if blue and not red else "Red" if red and not blue else None
        require(row["team"] == expected)
        bodies = row["character_net_guids"]
        ids(bodies)
        require(len(set(bodies)) == len(bodies))
        require(row["character_net_guid"] == (bodies[-1] if bodies else None))
    ids(doc["conflicting_bodies"])
    require(len(set(doc["conflicting_bodies"])) == len(doc["conflicting_bodies"]))
    for row in doc["custody"]:
        fields(row, "bomb_net_guid from_ms packet_id owner_net_guid owner_field_row source_row",
               "round_number to_ms instigator_field_row carrier_pawn_guid carrier_player_state_guid",
               "source holder_kind earlier_body in_hand")
        require(row["to_ms"] is None or row["to_ms"] >= row["from_ms"])
        require(row["source"] in ("owner", "instigator", "proxy_open", "proxy_close"))
        require(row["holder_kind"] in ("player", "proxy", "loose", "unknown"))
        carrier = row["holder_kind"] in ("player", "proxy")
        for key in ("carrier_pawn_guid", "carrier_player_state_guid", "earlier_body"):
            require((row[key] is not None) == carrier)
        require(type(row["in_hand"]) is bool and (row["earlier_body"] is None or type(row["earlier_body"]) is bool))
        require((row["holder_kind"] == "proxy") == (row["instigator_field_row"] is not None))
    require(c["unknown_holders"] == sum(r["holder_kind"] == "unknown" for r in doc["custody"]))
    require(c["linked_reward_actors"] <= c["reward_actors"])
    for row in doc["rewards"]:
        fields(row, "info_net_guid slot first_ms first_parent_row last_ms last_parent_row",
               "player_state_net_guid end_parent_row grant_strategy source", "end reward_name instances word_bits")
        require(row["end"] in ("open", "renamed", "truncated"))
        require(row["first_parent_row"] <= row["last_parent_row"])
        require((row["end"] == "open") == (row["end_parent_row"] is None))
        require(row["reward_name"] is None or isinstance(row["reward_name"], str))
        require(row["instances"] is None or type(row["instances"]) is int)
        require(len(array(row["word_bits"])) == 9)
        for word in row["word_bits"]:
            if word is not None:
                integer(word, MAX_CLOCK)


def gameplay_ledger(doc):
    deaths, observations = doc["deaths"], doc["kill_data"]
    events, elements = set(), set()
    matched = unmatched = 0
    for i, row in enumerate(deaths):
        fields(row, "event_row_ordinal time_ms kill_data_candidates",
               "round_number round_event_row_ordinal observation_index replication_lag_ms",
               "round_status killer victim kill_data_status")
        unique(events, row["event_row_ordinal"])
        require(row["round_status"] in ("resolved", "no_prior_round", "event_time_round_boundary", "ambiguous_round"))
        for key in ("round_number", "round_event_row_ordinal"):
            require((row[key] is not None) == (row["round_status"] == "resolved"))
        for who in (row["killer"], row["victim"]):
            fields(who, "pawn_ref", "player_state_ref actor_open_row mapping_time_ms mapping_packet_id", "status")
            require(who["status"] in IDENTITY_STATUS)
            require((who["player_state_ref"] is not None) == (who["status"] == "resolved"))
        index = row["observation_index"]
        if index is None:
            require(row["replication_lag_ms"] is None)
            require(row["kill_data_status"] == ("ambiguous" if row["kill_data_candidates"] else "no_candidate"))
        else:
            require(row["kill_data_status"] == "matched" and row["kill_data_candidates"] == 1)
            target = observations[index]
            require(target["matched_death"] == i)
            require(row["round_number"] == target["round_number"])
            require(row["killer"]["player_state_ref"] == target["actor_net_guid"])
            require(row["victim"]["player_state_ref"] == target["victim_ref"])
            require(integer(row["replication_lag_ms"], 50) == target["time_ms"] - row["time_ms"])
            matched += 1
    for i, row in enumerate(observations):
        fields(
            row,
            "parent_row_ordinal element_index packet_id time_ms channel_index actor_net_guid candidate_deaths",
            "object_net_guid victim_ref round_number damage_region damage_type_ref killing_equippable_class_ref "
            "revises matched_death",
            "damage_taken game_time_elapsed round_timestamp triggered_finisher assisting_players",
        )
        unique(elements, (row["parent_row_ordinal"], row["element_index"]))
        ids(row["assisting_players"])
        for key in ("damage_taken", "game_time_elapsed", "round_timestamp"):
            require(row[key] is None or type(row[key]) in (float, int))
        require(type(row["triggered_finisher"]) is bool)
        revision, death = row["revises"], row["matched_death"]
        for key in ("victim_ref", "damage_region", "damage_taken", "damage_type_ref", "killing_equippable_class_ref",
                    "round_number", "round_timestamp", "game_time_elapsed"):
            require((row[key] is None) == (revision is not None))
        if revision is not None:
            require(revision < i and death is None and not row["assisting_players"] and not row["candidate_deaths"])
            base = observations[revision]
            require(base["revises"] is None and base["element_index"] == row["element_index"])
            require(base["object_net_guid"] == row["object_net_guid"])
        elif death is not None:
            require(deaths[death]["observation_index"] == i and row["candidate_deaths"] == 1)
        else:
            unmatched += 1
    require(doc["counts"]["matched"] == matched and doc["counts"]["unmatched_observations"] == unmatched)


def gameplay_rounds(doc, match):
    numbers = set()
    rows = doc["rounds"]
    for i, row in enumerate(rows):
        exact(row, G_ROUND)
        require(integer(row["round_ordinal"]) == i)
        number = row["round_number"]
        optional_ints(row, ("round_number", "next_open_ms", "native_start_ms"), MAX_CLOCK)
        integer(row["switch_events"])
        opening, end = integer(row["open_ms"], MAX_CLOCK), row["next_open_ms"]
        if i + 1 < len(rows):
            require(end == rows[i + 1]["open_ms"])
        else:
            require((end is not None) == bool(doc["counts"]["unstarted_final_rounds"]))
        phase(row, opening, end)
        native = row["native_start_ms"]
        require((number is None) == (native is None))
        if number is not None:
            unique(numbers, number)
        if row["result"] is None:
            require(row["winning_team"] is None and row["winning_role"] is None)
        else:
            require(number is not None)
        source = row["plant_site_source"]
        require(source in (None, "timed_bomb", "plant_rpc", "both", "omitted_default"))
        require((source is None) == (row["plant_site"] is None))
        require(source != "omitted_default" or row["plant_site"] == 0)
        index = row["plant_custody_index"]
        if index is not None:
            custody = doc["custody"][integer(index)]
            plant = row["plant_ms"]
            require(plant is not None and custody["from_ms"] <= plant)
            require(custody["to_ms"] is None or plant < custody["to_ms"])
            require(custody["holder_kind"] in ("player", "proxy"))
        declared = native is not None and row["start_ms"] is not None and 0 <= row["start_ms"] - native <= 1
        match.add(row, declared)
    for award in doc["awarded"]:
        exact(award, ("round_number", "winning_team", "winning_role", "result"))
        unique(numbers, integer(award["round_number"], MAX_CLOCK))
        require(award["result"] == "surrendered" and award["winning_team"] in OPPONENT)
        require(award["winning_role"] in ("attacker", "defender"))
    match.totals["unstarted_awards"] = len(doc["awarded"])


def gameplay(path, snapshot, secret):
    doc = snapshot.document(path)
    exact(doc, ("schema_version", "replay_build", "counts", "coverage", *G_ARRAYS))
    match = Match(header(doc))
    for name in G_ARRAYS:
        array(doc[name])
    coverage, c = doc["coverage"], doc["counts"]
    fields(coverage, "skipped_checkpoints partial_rows decode_errors unknown_events kill_data_parents", "",
           "block_verdict team_reports_supported kill_data_supported")
    require(coverage["block_verdict"] == "passed")
    require(type(coverage["team_reports_supported"]) is bool and type(coverage["kill_data_supported"]) is bool)
    require(not any(coverage[k] for k in ("partial_rows", "decode_errors", "unknown_events")))
    require(coverage["kill_data_supported"] or not coverage["kill_data_parents"])
    require(coverage["kill_data_parents"] == len({r["parent_row_ordinal"] for r in doc["kill_data"]}))
    counts(c, G_COUNTS)
    require(c["unstarted_final_rounds"] <= 1)
    require(not any(c[k] for k in ("unknown_phases", "unplaced_starts", "repeated_starts")))
    match.objective_loss = bool(c["unplaced_spike_events"] or c["repeated_spike_values"])
    for key, name in (("players", "players"), ("played", "rounds"), ("awarded", "awarded"),
                      ("deaths", "deaths"), ("custody_intervals", "custody"), ("reward_lives", "rewards")):
        require(c[key] == len(doc[name]))
    gameplay_tables(doc)
    gameplay_ledger(doc)
    gameplay_rounds(doc, match)
    # Rust prints a whole-valued float as an integer. Normalize only float fields.
    for rows, keys in ((doc["rounds"], ("plant_x", "plant_y", "plant_z")),
                       (doc["kill_data"], ("damage_taken", "game_time_elapsed", "round_timestamp"))):
        for row in rows:
            for key in keys:
                if isinstance(row[key], float) and row[key].is_integer():
                    row[key] = int(row[key])
    identity = fingerprint(secret, b"gameplay", canonical(doc))
    return match, identity, identity


# match_report.py, confirmed-result schema 1. SHA-256 of the canonical,
# closed source_sha256 map from domain_report.source_files("match_report.py").
# Review the producer and its projections before registering any new digest.
REPORT_SOURCE = "849b2eefcd1d3cadf0737ea7a84e004a61abe772e593f74dbfe63d91a07dd355"
REPORT_SOURCES = frozenset((
    REPORT_SOURCE,
    # Identical 70-module closure under Windows Git CRLF checkout.
    "01fd839d18a4e2f1c223a70a71fb87be76e1c9c6e07581cb73bb0f0985c1b5ff",
))
INPUTS = ("manifest.json", "fields.parquet", "net_guids.parquet", "actors.parquet", "events.parquet")
STREAMS = ("rounds", "contacts", "trades", "signals", "scoreboard", "ultimate_events", "rejections")
TABLES = ("rounds.parquet", "players.parquet", "player_rounds.parquet")
OUTPUTS = ("match.json", *TABLES, *(name + ".ndjson" for name in STREAMS))
REPORT_COUNTS = (
    "contacts", "rounds", "trades", "signals", "scoreboard", "ultimate_events", "rejections", "damage_calls",
    "non_body_damage", "body_damage", "unplaced_damage", "positive_enemy_damage", "unknown_damage_team",
    "unresolved_equippable", "fatal_body", "unique_death_event", "missing_death_event", "ambiguous_death_event",
    "unlinked_death_events", "unlinked_notifications", "unlinked_alarms", "controlled_notifications",
    "missing_notification", "missing_alarm", "ambiguous_notification", "ambiguous_alarm",
    "notification_credit_disagreements", "notification_unknown_credit", "killer_in_sightings",
    "killer_absent_from_sightings", "unknown_sighting_list", "unknown_killer_team", "self_kills", "team_kills",
    "enemy_kills", "outside_live", "live_enemy_kills", "wall_penetration_kills", "unknown_wall_parameter",
    "unresolved_killer_body", "death_at_plant", "post_plant_kills", "assist_entries", "report_confirmed_assists",
    "ambiguous_assist_reports", "missing_assist_report", "assist_type_disagreements", "untagged_assists",
    "confirmed_blind_assists", "confirmed_smoke_assists", "confirmed_other_tagged_assists",
    "live_ultimate_true_runs", "live_ultimate_rises", "live_ultimate_matches", "live_ultimate_events",
    "live_distinct_ultimate_payloads", "ultimate_true_runs", "ultimate_initial_true", "ultimate_repeats",
    "distinct_ultimate_payloads", "repeated_ultimate_payloads", "ultimate_outside_live", "ultimate_unknown_body",
    "ultimate_missing_event", "ambiguous_ultimate_starts", "unpaired_ultimate_events", "rejected",
    "analysis_withheld", "incomplete_live_window", "missing_buy_lineup", "unresolved_starting_team",
    "unresolved_starting_body", "started_awards", "played_surrenders", "first_contacts", "tied_first_contacts",
    "unresolved_first_contacts", "opening_kills", "tied_opening_kills", "comparable_openings",
    "first_pair_openings", "first_damager_openings", "opening_trades", "known_plant_lineups",
    "unknown_plant_lineups", "unresolved_openings", "opening_team_wins", "same_tick_replies", "ambiguous_replies",
    "reply_team_or_self", "reply_unknown_team", "reply_life_break", "late_damage_for_live_death",
    "last_player_windows", "last_player_unknown", "last_player_unbounded", "last_player_lineup",
    "last_player_body_change", "last_player_team_change", "last_player_simultaneous_life",
    "last_player_unknown_player", "last_player_temporary_death", "last_player_life_sequence",
    "last_player_unlinked_death", "last_player_no_live_damage", "clutch_ceremonies", "unresolved_clutch_player",
    "observed_plants", "observed_retakes", "plants_without_known_winner", "unlinked_transitions",
    "rounds_without_combat", "scoreboard_disagreements", "scoreboard_tails", "side_score_disagreements",
    "side_score_unknown", "side_score_tails",
)
SOURCE_COUNTS = (
    "started_rounds", "played_rounds", "awarded_unplayed", "started_awards", "unknown_results", "objective_events",
    "switch_events", "ultimate_events", "team_writes", "life_calls", "ultimate_writes", "participant_updates",
    "phases", "end_round_calls", "match_point_lists", "notification_calls", "controlled_notifications",
    "alarm_calls", "sighting_lists", "sightings", "score_bindings", "score_writes", "ceremony_writes",
    "clutch_player_writes", "clutch_flags", "rejected",
)
PARTICIPANTS = (
    "updates", "round_events", "round_numbers", "missing_round_numbers", "penalty_lists", "penalty_references",
    "snapshots", "snapshot_round_numbers", "snapshot_references", "snapshot_before_main", "rejected",
)
COVERAGE = (
    "players", "player_rounds", "unknown_player_team", "players_without_score", "unknown_kill_counter",
    "unknown_death_counter", "unknown_assist_counter", "score_without_prior_binding", "unassigned_assists",
    "unassigned_penalties", "unknown_round_winner", "unknown_attacking_team",
)
SHARED = (
    "round_number", "start_ms", "buy_end_ms", "post_round_ms", "winning_team", "winning_role", "attacker_team",
    "result", "plant_ms", "plant_site", "defuse_ms", "explode_ms", "post_plant_outcome", "plant_lineup_gap",
    "attackers_at_plant", "defenders_at_plant", "first_contact_ms", "first_contact_damager",
    "first_contact_victim", "first_contact_pair_opened", "first_contact_damager_opened", "opening_death_ms",
    "opening_trade_player", "opening_trade_delay_ms", "opening_killer", "opening_victim", "opening_team",
    "opening_team_won", "live_enemy_kills", "live_deaths", "trades", "last_player_gap", "ceremony",
    "unlinked_live_death", "live_ultimate_true_runs", "live_ultimate_rises", "live_ultimate_matches",
    "live_ultimate_events", "live_distinct_ultimate_payloads", "observed_site_index", "site_source",
    "destination_site", "site_agrees_with_destination", "result_index", "has_played_result", "score_award",
)
COMPACT_ONLY = (
    "clutch_player", "transition_type", "teams_on_match_point", "penalized_players", "confirmed_opening_team_won",
    "confirmed_post_plant_outcome",
)
DETAIL_ONLY = (
    "round_ordinal", "reset_ms", "side_switch_ms", "plant_x", "plant_y", "plant_z", "planter_guid", "defuser_guid",
    "defuse_reached_half", "plant_attempts", "defuse_taps", "ultimates_used", "first_enemy_damage_rows",
    "opening_enemy_kill_rows", "last_player_windows", "start_event_ordinal", "objective_event_ordinals",
    "transition_to_round", "penalty_updates", "buy_end_row_ordinal", "players_at_buy_end", "life_changes",
    "clutch_award",
)
PLAYER_COLUMNS = (
    "player_state_net_guid", "team", "rounds_with_body", "attacking_rounds", "defending_rounds",
    "live_enemy_kills", "live_deaths", "opening_kills", "opening_deaths", "opening_team_wins", "first_contacts",
    "first_contacts_received", "first_damager_openings", "opening_trades", "traded_opening_deaths", "trades",
    "traded_deaths", "confirmed_assists", "blind_assists", "smoke_assists", "post_plant_kills",
    "wall_penetration_kills", "last_player_windows", "clutch_awards", "penalized_rounds",
    "live_ultimate_true_runs", "live_ultimate_rises", "live_ultimate_matches", "enemy_damage_taken_by_targets",
    "last_kills", "row_of_last_kills", "last_deaths", "row_of_last_deaths", "last_assists", "row_of_last_assists",
    "last_score", "row_of_last_score", "score_per_played_round", "score_per_confirmed_round",
    "confirmed_attacking_rounds", "confirmed_defending_rounds",
)
SIGNALS = {
    "bUltimateActive": "ultimate_writes", "MulticastSetPhase": "phases",
    "MulticastEndRound": "end_round_calls", "MulticastNotifyKilledEnemy": "notification_calls",
    "SoundTheAlarm": "alarm_calls", "Score": "score_writes", "PlayerScoreComponent": "score_bindings",
    "ChosenCeremonyForRound": "ceremony_writes", "ClutchPlayer": "clutch_player_writes",
    "bShouldDisplayCeremony": "clutch_flags",
}


def digests(mapping, keys):
    exact(mapping, keys)
    for value in mapping.values():
        require(re.fullmatch("[0-9a-f]{64}", value))
    return mapping


def receipt_info(receipt):
    exact(receipt, ("schema_version", "replay_build", "trade_window_ms", "ultimate_window_ms", "counts",
                    "coverage", "rejection_reasons", "source_counts", "participant_counts", "source_sha256",
                    "input_sha256_before", "input_sha256_after", "output_sha256"))
    build = header(receipt)
    require(integer(receipt["trade_window_ms"]) == 5000 and integer(receipt["ultimate_window_ms"]) == 100)
    require(receipt["rejection_reasons"] == {})
    before = digests(receipt["input_sha256_before"], INPUTS)
    require(before == receipt["input_sha256_after"])
    digests(receipt["output_sha256"], OUTPUTS)
    allowed = REPORT_SOURCES if REPORT_SOURCE in REPORT_SOURCES else (REPORT_SOURCE,)
    require(hashlib.sha256(canonical(receipt["source_sha256"])).hexdigest() in allowed)
    c, source, participants = receipt["counts"], receipt["source_counts"], receipt["participant_counts"]
    counts(c, REPORT_COUNTS)
    counts(receipt["coverage"], COVERAGE)
    counts(source, SOURCE_COUNTS)
    counts(participants, PARTICIPANTS)
    require(not (c["rejected"] or c["analysis_withheld"] or c["rejections"] or source["rejected"]))
    require(
        not any(
            participants[k]
            for k in (
                "rejected",
                "missing_round_numbers",
                "snapshots",
                "snapshot_round_numbers",
                "snapshot_references",
                "snapshot_before_main",
            )
        )
    )
    require(participants["updates"] == source["participant_updates"])
    require(participants["round_events"] == participants["round_numbers"] == source["started_rounds"] == c["rounds"])
    require(c["rounds"] > 0 and participants["updates"] > 0)
    require(c["contacts"] == c["body_damage"] == c["damage_calls"] - c["non_body_damage"])
    require(c["ultimate_events"] == source["ultimate_events"])
    require(c["ultimate_events"] == c["distinct_ultimate_payloads"] + c["repeated_ultimate_payloads"])
    require(c["ultimate_events"] == c["live_ultimate_matches"] + c["unpaired_ultimate_events"])
    require(c["controlled_notifications"] == source["controlled_notifications"])
    require(c["signals"] == sum(source[k] for k in SIGNALS.values()))
    return build


def report_header(doc, receipt):
    counters = ("played_rounds", "awarded_unplayed", "confirmed_played_rounds", "score_awards",
                "started_rounds", "started_awards", "unknown_results")
    exact(doc, ("schema_version", "replay_build", "teams", "confirmed_teams", "players", "rounds",
                "counts", "coverage", *counters))
    require(header(doc) == header(receipt))
    for name in ("coverage", "counts"):
        require(canonical(doc[name]) == canonical(receipt[name]))
    for name in counters:
        integer(doc[name])
    c, source, coverage = doc["counts"], receipt["source_counts"], doc["coverage"]
    starts = len(array(doc["rounds"]))
    require(doc["played_rounds"] == doc["started_rounds"] == starts == c["rounds"])
    require(doc["confirmed_played_rounds"] == source["played_rounds"])
    require(doc["started_awards"] == source["started_awards"] == c["started_awards"] == c["played_surrenders"])
    require(doc["score_awards"] == source["awarded_unplayed"] == doc["started_awards"] + doc["awarded_unplayed"])
    require(doc["unknown_results"] == source["unknown_results"])
    require(starts == doc["confirmed_played_rounds"] + doc["started_awards"] + doc["unknown_results"])
    require(coverage["players"] == len(array(doc["players"])))
    require(coverage["player_rounds"] == coverage["players"] * starts)
    players = set()
    for player in doc["players"]:
        exact(player, PLAYER_COLUMNS)
        unique(players, integer(player["player_state_net_guid"], MAX_CLOCK))
        require(player["team"] in (*OPPONENT, None))
        for key in PLAYER_COLUMNS:
            if key.startswith(("last_", "row_of_last_")) and key != "last_player_windows":
                require(player[key] is None or type(player[key]) is int)
            elif key in ("score_per_played_round", "score_per_confirmed_round", "enemy_damage_taken_by_targets"):
                require(player[key] is None or type(player[key]) in (int, float))
            elif key != "team":
                integer(player[key])
    for key, column in (("unknown_player_team", "team"), ("players_without_score", "last_score"),
                        ("unknown_kill_counter", "last_kills"), ("unknown_death_counter", "last_deaths"),
                        ("unknown_assist_counter", "last_assists")):
        require(coverage[key] == sum(r[column] is None for r in doc["players"]))
    compact = {}
    for row in doc["rounds"]:
        exact(row, (*SHARED, *COMPACT_ONLY))
        n = integer(row["round_number"])
        require(n < starts and n not in compact)
        compact[n] = row
    return compact


def plant_outcome(row):
    if row["plant_ms"] is None:
        return None
    if row["winning_role"] == "defender" and row["defuse_ms"] is not None and row["defuse_ms"] > row["plant_ms"]:
        return "defender_defuse"
    return {"attacker": "attacker_win", "defender": "defender_win"}.get(row["winning_role"])


def projection(row, compact):
    """Rebuild both legacy (all starts) and confirmed projections."""
    played = row["result"] in PLAYED
    award = row["result"] == "surrendered"
    require(row["has_played_result"] is (played if played or award else None))
    require(row["score_award"] is (award if played or award else None))
    if row["result_index"] is None:
        require(row["result"] is None and row["winning_team"] is None and row["winning_role"] is None)
    else:
        require(integer(row["result_index"]) == row["round_number"])
    team, winner = row["opening_team"], row["winning_team"]
    opened = team == winner if team in OPPONENT and winner in OPPONENT else None
    outcome = plant_outcome(row)
    require(row["opening_team_won"] is (opened if played else None))
    require(row["post_plant_outcome"] == (outcome if played else None))
    for key in ("first_contact_pair_opened", "first_contact_damager_opened", "site_agrees_with_destination"):
        require(row[key] is None or type(row[key]) is bool)
    require(type(row["unlinked_live_death"]) is bool)
    optional_ints(row, ("first_contact_ms", "opening_death_ms", "opening_trade_player", "first_contact_damager",
                        "first_contact_victim", "opening_killer", "opening_victim"), MAX_CLOCK)
    if row["opening_trade_delay_ms"] is not None:
        require(integer(row["opening_trade_delay_ms"], 5000) > 0)
    transition = row["transition_to_round"] or {}
    penalties = array(row["penalty_updates"])
    expected = {key: row[key] for key in SHARED}
    expected.update(
        opening_team_won=opened,
        post_plant_outcome=outcome,
        confirmed_opening_team_won=row["opening_team_won"],
        confirmed_post_plant_outcome=row["post_plant_outcome"],
        clutch_player=(row["clutch_award"] or {}).get("player_state_net_guid"),
        transition_type=transition.get("type_code"),
        teams_on_match_point=transition.get("teams_on_match_point"),
        penalized_players=sorted({p for patch in penalties for p in patch["players"]}) if penalties else None,
    )
    require(canonical(expected) == canonical(compact))


def report_rounds(rows, compact, match, receipt, events):
    observed = Counter()
    previous = previous_open = None
    buy_phases = {}
    for index, row in enumerate(rows):
        exact(row, (*SHARED, *DETAIL_ONLY))
        n = integer(row["round_number"])
        require(n == index == integer(row["round_ordinal"]))
        projection(row, compact[n])
        start = integer(row["start_ms"], MAX_CLOCK)
        opening = start if row["reset_ms"] is None else row["reset_ms"]
        if previous is not None:
            phase(previous, previous_open, opening)
            require(previous["start_event_ordinal"] < row["start_event_ordinal"])
        previous, previous_open = row, opening
        unique(events, integer(row["start_event_ordinal"]))
        ordinals = row["objective_event_ordinals"]
        exact(ordinals, OBJECTIVES)
        for key in OBJECTIVES:
            require((ordinals[key] is None) == (row[key] is None))
            if ordinals[key] is not None:
                unique(events, integer(ordinals[key]))
                observed["objective_events"] += 1
        site = row["site_source"]
        require(site in (None, "property", "rpc", "both", "omitted", "ambiguous", "incomplete", "unreadable"))
        optional_ints(row, ("observed_site_index",), 2)
        if site in ("property", "rpc", "both"):
            require(row["observed_site_index"] is not None and row["observed_site_index"] == row["plant_site"])
        else:
            require(row["observed_site_index"] is None and row["plant_site"] == (0 if site == "omitted" else None))
        optional_ints(row, ("buy_end_row_ordinal",))
        missing = row["buy_end_row_ordinal"] is None
        require(missing or row["buy_end_ms"] is not None)
        if not missing:
            require(row["buy_end_row_ordinal"] not in buy_phases)
            buy_phases[row["buy_end_row_ordinal"]] = row["buy_end_ms"]
        players = set()
        for p in array(row["players_at_buy_end"]):
            unique(players, integer(p["player_state_net_guid"], MAX_CLOCK))
            observed["unresolved_starting_team"] += p["team"] is None
            observed["unresolved_starting_body"] += p["body"] is None
        require(len(players) == (0 if missing else receipt["coverage"]["players"]))
        for patch in row["penalty_updates"]:
            ids(patch["players"])
            observed["penalty_lists"] += 1
            observed["penalty_references"] += len(patch["players"])
        observed["missing_buy_lineup"] += missing
        observed["incomplete_live_window"] += missing or row["post_round_ms"] is None
        observed["observed_plants"] += row["plant_ms"] is not None
        observed["observed_retakes"] += row["post_plant_outcome"] == "defender_defuse"
        observed["plants_without_known_winner"] += row["plant_ms"] is not None and row["post_plant_outcome"] is None
        observed["unknown_round_winner"] += row["winning_team"] is None
        observed["unknown_attacking_team"] += row["attacker_team"] is None
        for key in ("trades", "live_enemy_kills", "live_ultimate_true_runs", "live_ultimate_rises",
                    "live_ultimate_events", "live_ultimate_matches", "live_distinct_ultimate_payloads"):
            observed[key] += integer(row[key])
        require(row["live_enemy_kills"] <= integer(row["live_deaths"]))
        match.add(row, True)
    require(previous is not None)
    phase(previous, previous_open, None)
    source, t = receipt["source_counts"], match.totals
    require(observed["objective_events"] == source["objective_events"])
    require(t["starts"] == source["started_rounds"] and t["started_awards"] == source["started_awards"])
    require(t["unknown_results"] == source["unknown_results"])
    for key in ("observed_plants", "observed_retakes", "plants_without_known_winner", "incomplete_live_window",
                "missing_buy_lineup", "unresolved_starting_team", "unresolved_starting_body", "trades",
                "live_enemy_kills", "live_ultimate_true_runs", "live_ultimate_rises", "live_ultimate_events",
                "live_ultimate_matches", "live_distinct_ultimate_payloads"):
        require(observed[key] == receipt["counts"][key])
    for key in ("unknown_round_winner", "unknown_attacking_team"):
        require(observed[key] == receipt["coverage"][key])
    for key in ("penalty_lists", "penalty_references"):
        require(observed[key] == receipt["participant_counts"][key])
    return buy_phases


def team_totals(doc):
    for key in ("teams", "confirmed_teams"):
        rows = [r for r in doc["rounds"] if key == "teams" or r["has_played_result"]]
        seen = set()
        for team in array(doc[key]):
            name = team["team"]
            unique(seen, name)
            opponent = OPPONENT[name]
            won = [r for r in rows if r["winning_team"] == name]
            attack = [r for r in rows if r["attacker_team"] == name]
            defense = [r for r in rows if r["attacker_team"] == opponent]
            plants = [r for r in attack if r["plant_ms"] is not None]
            faced = [r for r in defense if r["plant_ms"] is not None]
            opened = [r for r in rows if r["opening_team"] == name]
            expected = {
                "played_round_wins": len(won),
                "attack_rounds": len(attack),
                "defense_rounds": len(defense),
                "attack_wins": sum(r["winning_role"] == "attacker" for r in won),
                "defense_wins": sum(r["winning_role"] == "defender" for r in won),
                "opening_kills": len(opened),
                "opening_wins": sum(r["opening_team_won"] is True for r in opened),
                "openers_traded": sum(r["opening_trade_player"] is not None for r in opened),
                "plants": len(plants),
                "plant_wins": sum(r["winning_team"] == name for r in plants),
                "plants_faced": len(faced),
                "retakes": sum(r["post_plant_outcome"] == "defender_defuse" for r in faced),
            }
            for group, ours, theirs, length, wins in (
                (plants, "attackers_at_plant", "defenders_at_plant", "plants_outnumbered", "plant_wins_outnumbered"),
                (faced, "defenders_at_plant", "attackers_at_plant", "plants_faced_outnumbered", "retakes_outnumbered"),
            ):
                fewer = [r for r in group if r[ours] is not None and r[theirs] is not None
                         and len(array(r[ours])) < len(array(r[theirs]))]
                expected[length] = len(fewer)
                expected[wins] = sum(r["winning_team"] == name if group is plants
                                     else r["post_plant_outcome"] == "defender_defuse" for r in fewer)
            require(canonical(team) == canonical({"team": name, **expected}))
        require(seen == OPPONENT.keys())


def check_stream(name, rows, receipt, events, buy_phases):
    signals = Counter()
    seen = set()
    for row in rows:
        if name in ("ultimate_events", "contacts", "trades") and row["round_number"] is not None:
            require(integer(row["round_number"]) < receipt["counts"]["rounds"])
        if name == "ultimate_events":
            unique(events, integer(row["event_row_ordinal"]))
            if row["event_minus_write_ms"] is not None:
                delay = row["event_minus_write_ms"]
                require(type(delay) is int and abs(delay) <= 100)
        elif name == "contacts":
            unique(seen, integer(row["damage_row_ordinal"]))
            integer(row["time_ms"], MAX_CLOCK)
        elif name == "trades":
            unique(seen, integer(row["reply_damage_row_ordinal"]))
            require(row["round_number"] is not None and 0 < integer(row["delay_ms"]) <= 5000)
        elif name == "signals":
            ordinal = integer(row["first_row_ordinal"])
            unique(seen, ordinal)
            signals[SIGNALS[row["name"]]] += 1
            if ordinal in buy_phases:
                require(row["name"] == "MulticastSetPhase" and integer(row["value"]) == 4)
                require(integer(row["time_ms"]) == buy_phases.pop(ordinal))
        elif name == "scoreboard":
            integer(row["player_state_net_guid"])
            if row["score_row_ordinal"] is not None:
                unique(seen, integer(row["score_row_ordinal"]))
        else:
            raise Invalid()  # rejections must be completely empty
    if name == "signals":
        require(not buy_phases)
        require(all(signals[k] == receipt["source_counts"][k] for k in SIGNALS.values()))


def report(path, snapshot, secret):
    require(stat.S_ISDIR(path.lstat().st_mode))
    receipt = snapshot.document(path / "receipt.json")
    match = Match(receipt_info(receipt))
    hashes = receipt["output_sha256"]
    doc = snapshot.document(path / "match.json", hashes["match.json"])
    compact = report_header(doc, receipt)
    match.totals["unstarted_awards"] = doc["awarded_unplayed"]
    identity = fingerprint(secret, b"report", canonical(receipt["input_sha256_before"]))
    evidence = hashlib.sha256()
    evidence.update(canonical({k: v for k, v in receipt.items() if k != "output_sha256"}))
    evidence.update(canonical(doc))
    events = set()

    def records(name):
        filename = name + ".ndjson"
        evidence.update(name.encode("ascii") + b"\n")
        length = 0
        for row in snapshot.records(path / filename, hashes[filename]):
            length += 1
            evidence.update(canonical(row) + b"\n")
            yield row
        require(length == receipt["counts"][name])

    buy_phases = report_rounds(records("rounds"), compact, match, receipt, events)
    team_totals(doc)
    for name in STREAMS[1:]:
        check_stream(name, records(name), receipt, events, buy_phases)
    for filename in TABLES:
        snapshot.opaque(path / filename, hashes[filename])
        evidence.update(bytes.fromhex(hashes[filename]))
    return match, identity, fingerprint(secret, b"evidence", evidence.digest())


# A boolean is a supported outcome, None is structurally excluded, and a
# reason code represents an unknown. All prerequisites apply per recording.
def plant_state(match, row):
    if not match.witness:
        return "unsupported"
    if match.objective_loss:
        return "source_loss"
    if row.buy is None or row.post is None:
        return "missing_window"
    if row.plant is None:
        return "missing_objective" if row.plant_hint else False
    return True if row.buy <= row.plant <= row.post else "ambiguous"


def retake(row):
    # Terminal replication may trail post, but must still be in this round.
    if ((row.defuse is not None and row.explode is not None)
            or any(t is not None and t <= row.plant for t in (row.defuse, row.explode))):
        return "ambiguous"
    if row.attack_won:
        return False if row.defuse is None and row.result in ("elimination", "detonate") else "ambiguous"
    if row.explode is not None or row.result == "detonate":
        return "ambiguous"
    if row.defuse is None:
        return "missing_terminal"
    return True if row.result == "defuse" else "ambiguous"


def outcome(row, role, key, planted):
    if key == "win":
        return row.attack_won == (role == "attack")
    if key == "plant":
        return planted
    if planted is not True:
        return None if planted is False else planted
    if key == "post_plant":
        return row.attack_won
    if key == "retake":
        return retake(row)
    require(key == "half")
    return "missing_section" if row.half is None else row.half


def percentage(metric):
    """An exact percentage for presentation, undefined without support."""
    numerator, denominator = integer(metric["observed"]), integer(metric["eligible"])
    require(numerator <= denominator)
    return Fraction(100 * numerator, denominator) if denominator else None


def delta(a, b, key):
    """B minus A in exact percentage points for two compatible v1 baselines."""
    for doc in (a, b):
        verify_output(doc)
        require(doc["schema"] == "vrfkit.compare" and key in doc["metrics"])
    require(all(a[k] == b[k] for k in ("profile", "scope", "build")))
    left, right = percentage(a["metrics"][key]), percentage(b["metrics"][key])
    return None if left is None or right is None else right - left


def reduce_match(cells, match, team, selection):
    for role, key in selection:
        cell = cells.setdefault(
            (match.build, role, key),
            {
                "build": match.build,
                "role": role,
                "key": key,
                "measure": "rate",
                "unit": "team_round",
                "candidates": 0,
                "eligible": 0,
                "observed": 0,
                "unknown": 0,
                "excluded": 0,
                "reasons": Counter(),
            },
        )
        for row in match.rounds:
            if team is not None and (team == row.attacker) != (role == "attack"):
                continue
            cell["candidates"] += 1
            state = outcome(row, role, key, plant_state(match, row))
            if type(state) is bool:
                cell["eligible"] += 1
                cell["observed"] += state
            elif state is None:
                cell["excluded"] += 1
            else:
                cell["unknown"] += 1
                cell["reasons"][state] += 1


def verify_output(doc):
    """Validate the portable allowlist independently before publication."""
    common = ("schema", "version", "definitions", "profile")
    require(integer(doc["version"]) == integer(doc["definitions"]) == 1)
    require(doc["profile"] in ("gameplay_v1", "match_report_v1"))
    perspectives = ("role_population", "selected_team")
    rates = ("observed", "eligible", "unknown")
    if doc["schema"] == "vrfkit.compare":
        exact(doc, (*common, "build", "scope", "metrics"))
        exact(doc["scope"], ("perspective", "role"))
        require(doc["build"] in BUILDS.values() and doc["scope"]["perspective"] in perspectives)
        require(doc["scope"]["role"] in ROLES)
        allowed = ROLES[doc["scope"]["role"]]
        require(isinstance(doc["metrics"], dict) and doc["metrics"] and doc["metrics"].keys() <= set(allowed))
        for metric in doc["metrics"].values():
            counts(metric, rates)
            percentage(metric)
        return
    require(doc["schema"] == "vrfkit.aggregate" and doc["perspective"] in perspectives)
    exact(doc, (*common, "perspective", "totals", "cells"))
    t = doc["totals"]
    counts(t, TOTALS)
    require(t["supplied"] == t["distinct"] + t["duplicates"])
    require(t["starts"] == t["confirmed"] + t["started_awards"] + t["unknown_results"] + t["other_exclusions"])
    previous = None
    require(array(doc["cells"]))
    for cell in doc["cells"]:
        exact(cell, ("build", "role", "key", "measure", "unit", "reasons", "candidates", "excluded", *rates))
        code = cell["build"], cell["role"], cell["key"]
        require(previous is None or previous < code)
        previous = code
        require(cell["build"] in BUILDS.values() and cell["key"] in ROLES[cell["role"]])
        require(cell["measure"] == "rate" and cell["unit"] == "team_round")
        for name in (*rates, "excluded", "candidates"):
            integer(cell[name])
        require(cell["candidates"] == cell["eligible"] + cell["unknown"] + cell["excluded"] <= t["confirmed"])
        percentage(cell)
        reasons = cell["reasons"]
        require(isinstance(reasons, dict) and reasons.keys() <= REASONS)
        require(all(integer(n) > 0 for n in reasons.values()) and sum(reasons.values()) == cell["unknown"])


def compare(summary):
    cells, t = summary["cells"], summary["totals"]
    build, role = cells[0]["build"], cells[0]["role"]
    metrics = {}
    for cell in cells:
        if (cell["build"], cell["role"]) != (build, role):
            raise Usage()
        metrics[cell["key"]] = {
            "observed": cell["observed"],
            "eligible": cell["eligible"],
            "unknown": cell["unknown"] + t["unknown_results"] + t["other_exclusions"],
        }
    return {
        "schema": "vrfkit.compare",
        "version": 1,
        "definitions": 1,
        "profile": summary["profile"],
        "build": build,
        "scope": {"perspective": summary["perspective"], "role": role},
        "metrics": metrics,
    }


def publish(destination, result, checks):
    verify_output(result)
    data = canonical(result) + b"\n"
    if result["schema"] == "vrfkit.compare":
        limit(len(data) <= 16 << 10)
    fd, temp = tempfile.mkstemp(dir=destination.parent, prefix=".aggregate-")
    try:
        with os.fdopen(fd, "w+b") as stream:
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
            staged_info = os.lstat(temp)
            if os.name == "posix":
                require(os.path.samestat(os.fstat(stream.fileno()), staged_info))
            unchanged(checks)
            stream.seek(0)
            staged = stream.read(len(data) + 1)
            require(staged == data)
            verify_output(parse(staged))
            require(signature(staged_info) == signature(os.lstat(temp)))
        # Same filesystem, exclusive creation even if a competing writer won.
        os.link(temp, destination)
    finally:
        os.unlink(temp)


class Usage(Exception):
    pass


class Parser(argparse.ArgumentParser):
    def error(self, message):
        raise Usage()


class Once(argparse.Action):
    def __call__(self, parser, namespace, values, option_string=None):
        if getattr(namespace, self.dest) is not None:
            raise Usage()
        setattr(namespace, self.dest, values)


def arguments(argv):
    parser = Parser(prog="aggregate_matches.py", description=__doc__, allow_abbrev=False)
    sources = parser.add_mutually_exclusive_group(required=True)
    sources.add_argument("--gameplay-json", type=Path, action="append", metavar="FILE")
    sources.add_argument("--match-report", type=Path, action="append", metavar="DIR")
    parser.add_argument("--team", action="append", default=[], metavar="N=Blue|N=Red",
                        help="Select one local team per input (slots start at 1), or omit for role populations.")
    parser.add_argument("--role", action=Once, choices=(*ROLES, "both"), help="Default both, reported separately.")
    parser.add_argument(
        "--metrics", action=Once, help="Comma-separated win,plant,post_plant,retake,half (default by role)."
    )
    parser.add_argument("--format", action=Once, choices=("aggregate", "compare"),
                        help="compare requires one explicit role and a single build.")
    parser.add_argument("--duplicates", action=Once, choices=("collapse", "error"), help="Default collapse.")
    parser.add_argument("--output", action=Once, type=Path, required=True, metavar="FILE", help="New local file.")
    args = parser.parse_args(argv)
    args.role = args.role or "both"
    args.format = args.format or "aggregate"
    args.duplicates = args.duplicates or "collapse"
    paths = args.gameplay_json or args.match_report
    limit(len(paths) <= MAX_INPUTS)
    teams = {}
    for token in args.team:
        parsed = re.fullmatch("([1-9][0-9]{0,3})=(Blue|Red)", token)
        if not parsed or int(parsed[1]) in teams or int(parsed[1]) > len(paths):
            raise Usage()
        teams[int(parsed[1])] = parsed[2]
    if teams and len(teams) != len(paths):
        raise Usage()
    if args.format == "compare" and args.role == "both":
        raise Usage()
    metrics = args.metrics.split(",") if args.metrics is not None else None
    selection = [(role, key) for role, keys in ROLES.items() if args.role in (role, "both")
                 for key in keys if metrics is None or key in metrics]
    if metrics is not None and (len(set(metrics)) != len(metrics) or set(metrics) != {k for _, k in selection}):
        raise Usage()
    if args.output == Path("-") or not args.output.name:
        raise Usage()
    for path in (*paths, args.output):
        if re.match(r"^[a-zA-Z][a-zA-Z0-9+.-]+:", str(path)) or path.as_posix().startswith("//"):
            raise Usage()
        if path.suffix.lower() in (".vrf", ".replay"):
            raise Usage()
        if os.name == "nt" and (os.path.isreserved(path) if hasattr(os.path, "isreserved") else path.is_reserved()):
            raise Usage()
    destination = args.output.parent.resolve(strict=True) / args.output.name
    for path in paths:
        source = path.resolve()
        if destination == source or (args.match_report and source in destination.parents):
            raise Usage()
    if os.path.lexists(destination):
        raise FileExistsError()
    return args, paths, teams, selection, destination


def run(argv):
    args, paths, teams, selection, destination = arguments(argv)
    secret = os.urandom(32)
    reader, profile = (gameplay, "gameplay_v1") if args.gameplay_json else (report, "match_report_v1")
    checks, seen, cells = [], {}, {}
    totals = Counter(dict.fromkeys(TOTALS, 0))
    totals["supplied"] = len(paths)
    for slot, path in enumerate(paths, 1):
        match, identity, evidence = reader(path, Snapshot(checks), secret)
        team = teams.get(slot)
        if identity in seen:
            require(args.duplicates == "collapse" and seen[identity] == (team, evidence))
            totals["duplicates"] += 1
        else:
            seen[identity] = team, evidence
            totals["distinct"] += 1
            totals.update(match.totals)
            reduce_match(cells, match, team, selection)
        del match
    summary = {
        "schema": "vrfkit.aggregate",
        "version": 1,
        "definitions": 1,
        "profile": profile,
        "perspective": "selected_team" if teams else "role_population",
        "totals": totals,
        "cells": [cells[k] for k in sorted(cells)],
    }
    verify_output(summary)
    publish(destination, compare(summary) if args.format == "compare" else summary, checks)


def main(argv=None):
    try:
        run(argv)
        return 0
    except Usage:
        code, message = 2, "invalid arguments or incompatible scope"
    except (OSError, LimitError, MemoryError, RecursionError, RuntimeError):
        code, message = 4, "local I/O failure or resource limit"
    except (ValueError, KeyError, TypeError, IndexError, AttributeError, OverflowError):
        code, message = 3, "invalid, changed or conflicting evidence"
    print("aggregate_matches:", message, file=sys.stderr)
    return code


if __name__ == "__main__":
    raise SystemExit(main())
