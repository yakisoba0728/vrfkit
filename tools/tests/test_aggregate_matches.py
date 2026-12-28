"""Invented producer fixtures. No replay, Parquet reader or network required."""
from __future__ import annotations

import copy
import hashlib
import json
import os
import shutil
from fractions import Fraction
from unittest import mock

from support import TempDirTestCase, run_cli  # Adds tools to sys.path.

# isort: split
import aggregate_matches as agg
import atomic_io
import domain_report

PINNED_REPORT_SOURCE = agg.REPORT_SOURCE
PINNED_REPORT_SOURCES = agg.REPORT_SOURCES

BUILD = "++Ares-Core+release-13.11"
CANARY = "PRIVATE_INPUT_CANARY"
SOURCES = {"match_report.py": "a" * 64, "match_context.py": "b" * 64}
FOUR = (
    {"result": "elimination", "plant": True, "half": True},
    {"result": "detonate", "plant": True, "explosion": 70, "half": False},
    {"result": "defuse", "plant": True, "defuse": 85, "half": None},
    {"result": "defuse", "plant": True, "half": True},
)


def encode(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":")).encode() + b"\n"


def digest(data):
    return hashlib.sha256(data).hexdigest()


def played(n, *, result="elimination", attacker="Blue", won=None, plant=False,
           defuse=None, explosion=None, half=None):
    t = n * 100
    if won is None:
        won = result in ("elimination", "detonate")
    winner = attacker if won else {"Blue": "Red", "Red": "Blue"}[attacker]
    row = dict.fromkeys(agg.G_ROUND)
    row.update(
        round_ordinal=n,
        round_number=n,
        open_ms=t,
        reset_ms=t,
        start_ms=t + 2,
        native_start_ms=t + 1,
        buy_end_ms=t + 10,
        post_round_ms=t + 80,
        switch_events=0,
        winning_team=winner if result else None,
        winning_role=("attacker" if won else "defender") if result else None,
        attacker_team=attacker if result else None,
        result=result,
        plant_ms=t + 30 if plant else None,
        defuse_ms=t + defuse if defuse is not None else None,
        explode_ms=t + explosion if explosion is not None else None,
        defuse_reached_half=half,
    )
    return row


def gameplay(*rounds, awards=0, build=BUILD):
    doc = {k: [] for k in agg.G_ARRAYS}
    doc.update(
        schema_version=1,
        replay_build=build,
        counts=dict.fromkeys(agg.G_COUNTS, 0),
        coverage={
            "block_verdict": "passed",
            "skipped_checkpoints": 1,
            "partial_rows": 0,
            "decode_errors": 0,
            "unknown_events": 0,
            "team_reports_supported": True,
            "kill_data_supported": True,
            "kill_data_parents": 0,
        },
    )
    doc["rounds"] = [played(i, **options) for i, options in enumerate(rounds)]
    for row, following in zip(doc["rounds"], doc["rounds"][1:]):
        row["next_open_ms"] = following["open_ms"]
    doc["awarded"] = [{"round_number": len(rounds) + i, "result": "surrendered",
                           "winning_team": "Red", "winning_role": "defender"} for i in range(awards)]
    doc["counts"].update(played=len(rounds), awarded=awards)
    return doc


def details(row):
    n = row["round_number"]
    known = row["result"] is not None
    award = row["result"] == "surrendered"
    played_result = known and not award
    outcome = None
    if row["plant_ms"] is not None:
        outcome = "attacker_win" if row["winning_role"] == "attacker" else "defender_win"
        if row["defuse_ms"] is not None and row["defuse_ms"] > row["plant_ms"] and outcome == "defender_win":
            outcome = "defender_defuse"
    ordinals = {k: 4*n + j if row[k] is not None else None for j, k in enumerate(agg.OBJECTIVES, 1)}
    detail = {key: row.get(key) for key in (*agg.SHARED, *agg.DETAIL_ONLY)}
    detail.update(start_event_ordinal=4*n, objective_event_ordinals=ordinals, result_index=n if known else None,
                  has_played_result=played_result if known else None, score_award=award if known else None,
                  post_plant_outcome=outcome if played_result else None, penalty_updates=[], players_at_buy_end=[],
                  life_changes=[], first_enemy_damage_rows=[], opening_enemy_kill_rows=[], trades=0, live_deaths=0,
                  live_enemy_kills=0, unlinked_live_death=False, live_ultimate_events=0, live_ultimate_true_runs=0,
                  live_ultimate_rises=0, live_ultimate_matches=0, live_distinct_ultimate_payloads=0,
                  site_source="incomplete" if row["plant_ms"] is not None else None, buy_end_row_ordinal=n)
    compact = {key: detail.get(key) for key in (*agg.SHARED, *agg.COMPACT_ONLY)}
    compact.update(post_plant_outcome=outcome, confirmed_post_plant_outcome=detail["post_plant_outcome"])
    return compact, detail


def teams(rows):
    # All synthetic M rounds have Blue attacking, with no lineup or opener.
    result = []
    for side in ("Blue", "Red"):
        attack = side == "Blue"
        wins = sum(r["winning_team"] == side for r in rows)
        plants = [r for r in rows if r["plant_ms"] is not None]
        known = sum(r["attacker_team"] is not None for r in rows)
        result.append(
            {
                "team": side,
                "played_round_wins": wins,
                "attack_rounds": known if attack else 0,
                "defense_rounds": 0 if attack else known,
                "attack_wins": wins if attack else 0,
                "defense_wins": 0 if attack else wins,
                "opening_kills": 0,
                "opening_wins": 0,
                "openers_traded": 0,
                "plants": len(plants) if attack else 0,
                "plants_faced": 0 if attack else len(plants),
                "plant_wins": sum(r["winning_team"] == side for r in plants) if attack else 0,
                "retakes": 0 if attack else sum(r["post_plant_outcome"] == "defender_defuse" for r in plants),
                "plants_outnumbered": 0,
                "plant_wins_outnumbered": 0,
                "plants_faced_outnumbered": 0,
                "retakes_outnumbered": 0,
            }
        )
    return result


def report(path, *options, awards=0):
    path.mkdir()
    rows = [details(played(i, **o)) for i, o in enumerate(options)]
    compact = [r for r, _ in rows]
    detail = [r for _, r in rows]
    n = len(rows)
    confirmed = [r for r in compact if r["has_played_result"]]
    started = sum(r["score_award"] is True for r in compact)
    unknown = n - len(confirmed) - started
    c = dict.fromkeys(agg.REPORT_COUNTS, 0)
    c.update(rounds=n, started_awards=started, played_surrenders=started, signals=n,
             observed_plants=sum(r["plant_ms"] is not None for r in detail),
             observed_retakes=sum(r["post_plant_outcome"] == "defender_defuse" for r in detail),
             plants_without_known_winner=sum(r["plant_ms"] is not None and not r["has_played_result"] for r in detail))
    coverage = dict.fromkeys(agg.COVERAGE, 0)
    coverage.update(unknown_round_winner=unknown, unknown_attacking_team=unknown)
    source = dict.fromkeys(agg.SOURCE_COUNTS, 0)
    source.update(started_rounds=n, played_rounds=len(confirmed), started_awards=started, participant_updates=n,
                  awarded_unplayed=awards + started, unknown_results=unknown, phases=n,
                  objective_events=sum(r[key] is not None for r in detail for key in agg.OBJECTIVES))
    participants = dict.fromkeys(agg.PARTICIPANTS, 0)
    participants.update(updates=n, round_events=n, round_numbers=n)
    doc = {
        "schema_version": 1,
        "replay_build": BUILD,
        "played_rounds": n,
        "started_rounds": n,
        "started_awards": started,
        "confirmed_played_rounds": len(confirmed),
        "unknown_results": unknown,
        "awarded_unplayed": awards,
        "score_awards": awards + started,
        "teams": teams(compact),
        "confirmed_teams": teams(confirmed),
        "players": [],
        "rounds": compact,
        "coverage": coverage,
        "counts": c,
    }
    (path / "match.json").write_bytes(encode(doc))
    for table in agg.TABLES:
        (path / table).write_bytes(b"opaque bytes")
    streams = {
        "rounds": detail,
        "signals": [
            {"first_row_ordinal": i, "time_ms": r["buy_end_ms"], "name": "MulticastSetPhase", "value": 4}
            for i, r in enumerate(detail)
        ],
    }
    for name in agg.STREAMS:
        (path / (name + ".ndjson")).write_bytes(b"".join(map(encode, streams.get(name, []))))
    inputs = {key: digest(key.encode()) for key in agg.INPUTS}
    receipt = {
        "schema_version": 1,
        "replay_build": BUILD,
        "trade_window_ms": 5000,
        "ultimate_window_ms": 100,
        "counts": c,
        "source_counts": source,
        "coverage": coverage,
        "participant_counts": participants,
        "rejection_reasons": {},
        "input_sha256_before": inputs,
        "input_sha256_after": inputs,
        "source_sha256": SOURCES,
    }
    receipt["output_sha256"] = {k: digest((path / k).read_bytes()) for k in agg.OUTPUTS}
    (path / "receipt.json").write_bytes(encode(receipt))
    return path


def rewrite(path, name, data):
    (path / name).write_bytes(data)
    if name != "receipt.json":
        receipt = json.loads((path / "receipt.json").read_bytes())
        receipt["output_sha256"][name] = digest(data)
        (path / "receipt.json").write_bytes(encode(receipt))


def cell(doc, key, role="attack"):
    return next(c for c in doc["cells"] if c["key"] == key and c["role"] == role)


class AggregateTests(TempDirTestCase):
    def setUp(self):
        self.base = self.tmp()
        self.source = self.base / (CANARY + ".json")
        self.output = self.base / "summary"
        self.directory = self.base / CANARY
        # Stand in for the reviewed closure only in these invented reports.
        self.enterContext(mock.patch.object(agg, "REPORT_SOURCE", digest(encode(SOURCES).rstrip())))

    def write(self, doc, name=None):
        path = self.base / name if name else self.source
        path.write_bytes(encode(doc))
        return path

    def invoke(self, *args, status=0, out=None):
        target = out or self.output
        code, stdout, stderr = run_cli(agg.main, *args, "--output", target)
        self.assertEqual(code, status, stderr)
        self.assertEqual(stdout, "")
        self.assertEqual(bool(stderr), bool(status))
        self.assertNotIn(CANARY, stderr)
        self.assertNotIn(str(self.base), stderr)
        self.assertFalse(list(self.base.rglob(".aggregate-*")))
        if not status:
            data = target.read_bytes()
            self.assertNotIn(CANARY.encode(), data)
            self.assertNotIn(str(self.base).encode(), data)
            self.assertEqual(data, encode(json.loads(data)))
            target.unlink()
            return json.loads(data)
        return None

    def g(self, doc, *args, **kwargs):
        return self.invoke("--gameplay-json", self.write(doc), *args, **kwargs)

    def m(self, *args, **kwargs):
        return self.invoke("--match-report", self.directory, *args, **kwargs)

    def test_four_plants_both_profiles(self):
        report(self.directory, *FOUR)
        for doc in (self.g(gameplay(*FOUR)), self.m()):
            self.assertEqual(len(doc["cells"]), 6)
            for role, key, yes, eligible, reasons in (
                ("attack", "win", 2, 4, {}), ("attack", "plant", 4, 4, {}), ("attack", "post_plant", 2, 4, {}),
                ("defense", "win", 2, 4, {}), ("defense", "retake", 1, 3, {"missing_terminal": 1}),
                ("defense", "half", 2, 3, {"missing_section": 1}),
            ):
                expected = {
                    "build": "13.11",
                    "role": role,
                    "key": key,
                    "measure": "rate",
                    "unit": "team_round",
                    "candidates": 4,
                    "eligible": eligible,
                    "observed": yes,
                    "unknown": 4 - eligible,
                    "excluded": 0,
                    "reasons": reasons,
                }
                self.assertEqual(cell(doc, key, role), expected)

    def test_summary_contract_and_witness_per_recording(self):
        other = self.write(gameplay(FOUR[0], {}), "second")
        doc = self.g(gameplay({}), "--gameplay-json", other, "--metrics", "plant")
        self.assertEqual(
            doc,
            {
                "schema": "vrfkit.aggregate",
                "version": 1,
                "definitions": 1,
                "profile": "gameplay_v1",
                "perspective": "role_population",
                "totals": {
                    "supplied": 2,
                    "distinct": 2,
                    "duplicates": 0,
                    "starts": 3,
                    "confirmed": 3,
                    "started_awards": 0,
                    "unstarted_awards": 0,
                    "unknown_results": 0,
                    "other_exclusions": 0,
                },
                "cells": [
                    {
                        "key": "plant",
                        "role": "attack",
                        "build": "13.11",
                        "measure": "rate",
                        "unit": "team_round",
                        "candidates": 3,
                        "observed": 1,
                        "eligible": 2,
                        "unknown": 1,
                        "excluded": 0,
                        "reasons": {"unsupported": 1},
                    }
                ],
            },
        )

    def test_awards_unknowns_and_compare(self):
        rows = (*FOUR, {"result": "surrendered", "plant": True, "defuse": 50}, {"result": None})
        report(self.directory, *rows, awards=2)
        args = ("--role", "defense", "--metrics", "retake,win", "--format", "compare", "--team", "1=Red")
        for doc in (self.g(gameplay(*rows, awards=2)), self.m()):
            self.assertEqual(
                doc["totals"],
                {
                    "supplied": 1,
                    "distinct": 1,
                    "duplicates": 0,
                    "starts": 6,
                    "confirmed": 4,
                    "started_awards": 1,
                    "unstarted_awards": 2,
                    "unknown_results": 1,
                    "other_exclusions": 0,
                },
            )
        for doc, profile in (
            (self.g(gameplay(*rows, awards=2), *args), "gameplay_v1"),
            (self.m(*args), "match_report_v1"),
        ):
            self.assertEqual(
                doc,
                {
                    "schema": "vrfkit.compare",
                    "version": 1,
                    "definitions": 1,
                    "profile": profile,
                    "build": "13.11",
                    "scope": {"perspective": "selected_team", "role": "defense"},
                    "metrics": {
                        "win": {"observed": 2, "eligible": 4, "unknown": 1},
                        "retake": {"observed": 1, "eligible": 3, "unknown": 2},
                    },
                },
            )

    def test_halftime_and_overtime_follow_each_declared_role(self):
        rows = [{"attacker": "Blue" if n < 12 or n in (25, 26) else "Red", "won": n in (0, 12, 24, 25)}
                for n in range(28)]
        doc = gameplay(*rows)
        for i in (11, 23, 24, 26):
            doc["rounds"][i]["side_switch_ms"] = doc["rounds"][i]["next_open_ms"]
        result = self.g(doc, "--team", "1=Blue", "--metrics", "win")
        self.assertEqual([(r["role"], r["observed"], r["eligible"]) for r in result["cells"]],
                         [("attack", 2, 14), ("defense", 12, 14)])

    def test_pooled_rates_and_remapped_permutation(self):
        a = self.write(gameplay(*({"won": i < 8} for i in range(10))))
        b = self.write(gameplay({"attacker": "Red", "won": False}, {"attacker": "Red", "won": False}), "b")

        def ordered(x, y, first, second):
            return self.invoke("--gameplay-json", x, "--gameplay-json", y, "--team", "1=" + first, "--team",
                               "2=" + second, "--role", "attack", "--metrics", "win")["cells"]

        rows = ordered(a, b, "Blue", "Red")
        self.assertEqual(rows, ordered(b, a, "Red", "Blue"))
        self.assertEqual((rows[0]["observed"], rows[0]["eligible"]), (8, 12))
        self.assertEqual(agg.percentage(rows[0]), Fraction(200, 3))

    def test_exact_delta_zero_and_tiny_nonzero(self):
        empty = self.g(gameplay({"result": None}), "--role", "attack", "--format", "compare")
        self.assertEqual(json.dumps(agg.percentage(empty["metrics"]["plant"])), "null")

        def baseline(num, den):
            return dict(empty, metrics={"plant": {"observed": num, "eligible": den, "unknown": 0}})

        a, b = baseline(3, 6), baseline(4, 5)
        self.assertIsNone(agg.delta(a, empty, "plant"))
        self.assertEqual(agg.delta(a, b, "plant"), 30)
        big = agg.MAX_COUNT
        self.assertEqual(agg.delta(baseline(big-2, big-1), baseline(big-1, big), "plant"),
                         Fraction(100, big*(big-1)))

    def test_compare_scope_and_schema_are_closed(self):
        doc = self.g(gameplay({}), "--role", "attack", "--format", "compare", "--metrics", "win")
        for replacement in (
            {"profile": "match_report_v1"},
            {"build": "13.10"},
            {"version": 2},
            {"definitions": 2},
            {"scope": {"perspective": "selected_team", "role": "attack"}},
            {"scope": {"perspective": "role_population", "role": "defense"}},
            {"metrics": {"half": doc["metrics"]["win"]}},
            {"filename": CANARY},
            {"metrics": {"win": {"observed": 1, "eligible": 0, "unknown": 1}}},
        ):
            with self.assertRaises(agg.Invalid):
                agg.delta(doc, dict(doc, **replacement), "win")

    def test_structural_exclusion_site_only_and_missing_window(self):
        g = gameplay(FOUR[0], {}, {}, {}, {}, {}, {}, {"result": "defuse"})
        rows = g["rounds"]
        rows[1].update(plant_site=0, plant_site_source="timed_bomb")
        rows[2]["planter_guid"] = 42
        rows[3]["post_round_ms"] = None
        rows[4]["buy_end_ms"] = None
        rows[5]["plant_ms"] = rows[5]["post_round_ms"] + 1
        rows[6]["plant_attempts"] = 3
        doc = self.g(g)
        self.assertEqual(cell(doc, "win")["eligible"], 8)
        plant = cell(doc, "plant")
        self.assertEqual((plant["observed"], plant["eligible"]), (1, 2))
        self.assertEqual(plant["reasons"], {"missing_objective": 3, "missing_window": 2, "ambiguous": 1})
        for role, key in (("attack", "post_plant"), ("defense", "retake"), ("defense", "half")):
            metric = cell(doc, key, role)
            self.assertEqual((metric["eligible"], metric["excluded"], metric["unknown"]), (1, 1, 6))

    def test_closed_plant_window_and_retakes_with_conflicts(self):
        g = gameplay(*[{"result": "defuse", "plant": True, "defuse": t} for t in (30, 25, 65, 88)],
                     {"plant": True, "defuse": 50}, {"plant": True, "won": False, "defuse": 50},
                     {"plant": True, "explosion": 15}, {"plant": True})
        g["rounds"][2]["explode_ms"] = 270
        g["rounds"][3]["plant_ms"] = 380
        g["rounds"][-1]["plant_ms"] = 710
        doc = self.g(g)
        self.assertEqual(cell(doc, "plant")["observed"], 8)
        retake = cell(doc, "retake", "defense")
        self.assertEqual((retake["observed"], retake["eligible"], retake["reasons"]), (1, 2, {"ambiguous": 6}))
        self.assertEqual(cell(doc, "half", "defense")["eligible"], 0)

    def test_loss_is_scoped_to_objectives(self):
        for name in ("unplaced_spike_events", "repeated_spike_values"):
            g = gameplay(*FOUR)
            g["counts"][name] = 1
            result = self.g(g)
            for metric in result["cells"]:
                if metric["key"] == "win":
                    self.assertEqual(metric["eligible"], 4)
                else:
                    self.assertEqual(metric["reasons"], {"source_loss": 4})

    def test_no_declaration_trailing_reset_and_clock_disagreement(self):
        g = gameplay({"result": None}, {}, {})
        g["rounds"][0].update(native_start_ms=None, round_number=None)
        g["rounds"][1]["native_start_ms"] = 110
        g["rounds"][2]["next_open_ms"] = 300
        g["counts"]["unstarted_final_rounds"] = 1
        doc = self.g(g, "--role", "attack", "--format", "compare")
        self.assertEqual(doc["metrics"]["win"], {"observed": 1, "eligible": 1, "unknown": 2})
        self.assertEqual(set(doc["metrics"]), {"win", "plant", "post_plant"})

    def test_build_separation_and_compare_refusal(self):
        g = gameplay({})
        other = self.write(gameplay({}, build="++Ares-Core+release-china-13.11"), "regional")
        args = ("--gameplay-json", other, "--role", "defense", "--metrics", "win")
        doc = self.g(g, *args)
        self.assertEqual([r["build"] for r in doc["cells"]], ["13.11", "china-13.11"])
        self.g(g, *args, "--format", "compare", status=2)
        g["ruleset"] = CANARY
        self.g(g, status=3)
        self.assertFalse(self.output.exists())

    def test_equivalent_gameplay_and_selection_conflicts(self):
        g = gameplay(FOUR[0])
        g["rounds"][0].update(plant_x=1, plant_y=0, plant_z=2)
        copy_path = self.base / "copy"
        equivalent = copy.deepcopy(g)
        equivalent["rounds"][0].update(plant_x=1.0, plant_y=-0.0)
        copy_path.write_text(json.dumps(equivalent, indent=2), encoding="utf-8")
        args = ("--gameplay-json", copy_path)
        doc = self.g(g, *args)
        self.assertEqual(doc["totals"]["duplicates"], 1)
        self.assertEqual(doc["totals"]["confirmed"], 1)
        self.g(g, *args, "--duplicates", "error", status=3)
        self.g(g, *args, "--team", "1=Red", "--team", "2=Blue", status=3)
        g["rounds"][0]["ceremony"] = CANARY
        self.assertEqual(self.g(g, *args)["totals"]["distinct"], 2)

    def test_ambiguous_arguments_and_sources(self):
        self.write(gameplay({}))
        base = ("--gameplay-json", self.source)
        for args in (
            (), ("--gameplay-j", self.source), (*base, "--match-report", self.directory),
            (*base, "--team", "2=Blue"), (*base, "--team", "1=red"), (*base, "--team", "01=Blue"),
            (*base, *base, "--team", "1=Blue"), (*base, "--team", "1=Red", "--team", "1=Red"),
            (*base, "--role", "attack", "--metrics", "half"), (*base, "--role", "defense", "--metrics", "plant"),
            (*base, "--metrics", "win,win"), (*base, "--metrics", "win,"), (*base, "--metrics", CANARY),
            (*base, "--role", "attacker"), (*base, "--format", "compare"), (*base, "--" + CANARY),
            (*base, "--role", "attack", "--role", "defense"), (*base, "--output", self.base / "other"),
            (*base, "--metrics", "win", "--metrics", "plant"), (*base, "--format", "compare", "--format", "aggregate"),
            ("--gameplay-json", self.base / "raw.VRF"), ("--gameplay-json", "https://invalid/" + CANARY),
        ):
            with self.subTest(args=args):
                self.invoke(*args, status=2)
                self.assertFalse(self.output.exists())
        self.invoke("--gameplay-json", self.base, status=3)
        self.invoke("--match-report", self.source, status=3)
        self.invoke("--gameplay-json", self.base / "missing", status=4)
        self.invoke(*base, status=2, out=self.source)
        self.assertTrue(self.source.exists())

    def test_gameplay_profile_and_count_rejections(self):
        for section, name, value in (
            (None, "schema_version", True), (None, "schema_version", 2), (None, "replay_build", CANARY),
            (None, "players", {}), ("counts", "played", False), ("counts", "awarded", "0"),
            ("counts", "reward_lives", 1), ("counts", "deaths", 1), ("counts", "unknown_holders", 1),
            ("counts", "matched", 1), ("counts", "unmatched_observations", 1), ("counts", "custody_intervals", 1),
            ("counts", "unknown_phases", 1), ("counts", "unplaced_starts", 1), ("counts", "repeated_starts", 1),
            ("coverage", "block_verdict", "failed"), ("coverage", "block_verdict", "no_content_blocks"),
            ("coverage", "partial_rows", 1), ("coverage", "decode_errors", 1), ("coverage", "unknown_events", 1),
            ("coverage", "kill_data_supported", 1), ("coverage", "kill_data_parents", 1),
        ):
            with self.subTest(name=name):
                g = gameplay({})
                (g if section is None else g[section])[name] = value
                self.g(g, status=3)
                self.assertFalse(self.output.exists())

    def test_invalid_round_references(self):
        for key, value in (("round_ordinal", 0), ("round_number", 0), ("winning_team", "Green"),
                           ("winning_role", "attack"), ("attacker_team", "Red"), ("plant_custody_index", 0),
                           ("result", CANARY), ("plant_ms", True), ("defuse_reached_half", 1), ("start_ms", "102"),
                           ("next_open_ms", 150), ("post_round_ms", 109), ("defuse_ms", 200)):
            with self.subTest(key=key):
                g = gameplay({}, FOUR[0], {})
                g["rounds"][1][key] = value
                self.g(g, status=3)
        g = gameplay({}, awards=1)
        g["awarded"][0]["round_number"] = 0
        self.g(g, status=3)

    def test_json_and_privacy(self):
        g = gameplay({})
        g["rounds"][0]["ceremony"] = CANARY
        self.g(g)
        g[CANARY] = CANARY
        self.g(g, status=3)
        raw = encode(gameplay({}))[1:]
        for prefix in (b'{"schema_version":1,', b'{"extra":NaN,', b'{"extra":1e999,',
                       b'{"extra":9007199254740992,', b'{"bad":"\xff",', b'{"extra":"\\ud800",'):
            self.source.write_bytes(prefix + raw)
            self.invoke("--gameplay-json", self.source, status=3)
        self.source.write_bytes(b'{"a":' + b"["*65 + b"]"*65 + b"}")
        self.invoke("--gameplay-json", self.source, status=4)
        self.assertFalse(self.output.exists())

    def test_size_limits(self):
        for name in ("MAX_INPUTS", "MAX_DOCUMENT", "MAX_INPUT", "MAX_ROWS"):
            with mock.patch.object(agg, name, 0):
                self.g(gameplay({}), status=4)
        report(self.directory, *FOUR)
        with mock.patch.object(agg, "MAX_RECORD", 32):
            self.m(status=4)
        self.assertFalse(self.output.exists())

    def test_no_replace_or_staging_residue(self):
        self.output.write_bytes(b"prior")
        self.g(gameplay({}), status=4)
        self.assertEqual(self.output.read_bytes(), b"prior")
        self.output.unlink()
        with mock.patch.object(agg.os, "fsync", side_effect=OSError(CANARY)):
            self.g(gameplay({}), status=4)
        self.assertFalse(self.output.exists())
        link = os.link

        def racing_writer(src, dst):
            self.output.write_bytes(b"concurrent")
            link(src, dst)

        with mock.patch.object(agg.os, "link", racing_writer):
            self.g(gameplay({}), status=4)
        self.assertEqual(self.output.read_bytes(), b"concurrent")

    def test_changed_after_validation(self):
        original = agg.unchanged

        def change(checks):
            self.source.write_bytes(encode(gameplay(FOUR[2])))
            original(checks)

        with mock.patch.object(agg, "unchanged", change):
            self.g(gameplay(FOUR[0]), status=3)
        self.assertFalse(self.output.exists())

    def test_report_duplicate_conflicts_and_hash_revalidation(self):
        original = report(self.directory, *FOUR)
        other = shutil.copytree(original, self.base / "other")
        args = ("--match-report", other)
        self.assertEqual(self.m(*args)["totals"]["duplicates"], 1)
        self.m(*args, "--duplicates", "error", status=3)
        self.m(*args, "--team", "1=Red", "--team", "2=Blue", status=3)
        doc = json.loads((other / "match.json").read_bytes())
        rewrite(other, "match.json", json.dumps(doc, indent=2).encode())
        self.assertEqual(self.m(*args)["totals"]["duplicates"], 1)
        lines = (other / "rounds.ndjson").read_bytes().splitlines(keepends=True)
        lines[0] = encode(dict(json.loads(lines[0]), defuse_reached_half=False))
        rewrite(other, "rounds.ndjson", b"".join(lines))
        self.invoke(*args)
        self.m(*args, status=3)
        receipt = json.loads((other / "receipt.json").read_bytes())
        for key in ("input_sha256_before", "input_sha256_after"):
            receipt[key]["events.parquet"] = "3" * 64
        rewrite(other, "receipt.json", encode(receipt))
        self.assertEqual(self.m(*args)["totals"]["distinct"], 2)
        (other / "players.parquet").write_bytes(b"changed")
        self.m(*args, status=3)
        self.assertFalse(self.output.exists())

    def test_report_receipt_validation(self):
        path = report(self.directory, *FOUR)
        base = json.loads((path / "receipt.json").read_bytes())
        for section, name, value in (
            (None, "schema_version", True), (None, "trade_window_ms", 4999), (None, "ultimate_window_ms", 101),
            (None, "rejection_reasons", {CANARY: 1}), (None, "replay_build", "++Ares-Core+release-13.10"),
            ("source_sha256", "match_report.py", "2" * 64), ("source_sha256", CANARY, "2" * 64),
            ("counts", "analysis_withheld", 1), ("counts", "rejected", 1), ("counts", "rejections", 1),
            ("source_counts", "played_rounds", 3), ("source_counts", "awarded_unplayed", 1),
            ("source_counts", "objective_events", 1), ("source_counts", "rejected", 1),
            ("participant_counts", "rejected", 1), ("participant_counts", "round_events", 3),
            ("participant_counts", "missing_round_numbers", 1), ("participant_counts", "round_numbers", True),
            ("coverage", "players", 1), ("coverage", "unknown_round_winner", 1),
            ("input_sha256_before", "manifest.json", "3" * 64), ("input_sha256_after", "actors.parquet", CANARY),
            ("output_sha256", "rounds.ndjson", "4" * 64), ("output_sha256", "../" + CANARY, "5" * 64),
        ):
            with self.subTest(section=section, name=name):
                receipt = copy.deepcopy(base)
                (receipt if section is None else receipt[section])[name] = value
                rewrite(path, "receipt.json", encode(receipt))
                self.m(status=3)
        for section in ("input_sha256_before", "source_sha256", "output_sha256", "source_counts", "counts"):
            receipt = copy.deepcopy(base)
            receipt[section].popitem()
            rewrite(path, "receipt.json", encode(receipt))
            self.m(status=3)
        real_sources = atomic_io.source_hashes(domain_report.source_files("match_report.py"))
        self.assertIn(digest(agg.canonical(real_sources)), PINNED_REPORT_SOURCES)
        real_receipt = copy.deepcopy(base)
        real_receipt["source_sha256"] = real_sources
        with mock.patch.object(agg, "REPORT_SOURCE", PINNED_REPORT_SOURCE):
            agg.receipt_info(real_receipt)
        self.assertFalse(self.output.exists())

    def test_rehashed_report_must_agree(self):
        path = report(self.directory, *FOUR)
        base = json.loads((path / "match.json").read_bytes())
        for key, value in (("schema_version", 2), ("confirmed_played_rounds", 3), ("unknown_results", 1),
                           ("awarded_unplayed", 1), ("score_awards", 1), ("played_rounds", 5),
                           ("started_rounds", 3), ("teams", []), ("players", [{}])):
            rewrite(path, "match.json", encode(dict(base, **{key: value})))
            self.m(status=3)
        for key, value in (("plant_ms", 31), ("result_index", 1), ("score_award", True),
                           ("confirmed_post_plant_outcome", None), ("opening_team_won", False),
                           ("attacker_team", "Red"), ("round_number", 1), ("transition_type", 1)):
            doc = copy.deepcopy(base)
            doc["rounds"][0][key] = value
            rewrite(path, "match.json", encode(doc))
            self.m(status=3)
        doc = copy.deepcopy(base)
        doc["confirmed_teams"][0]["attack_wins"] += 1
        rewrite(path, "match.json", encode(doc))
        self.m(status=3)
        # Compact order is immaterial. Native round numbers drive the join.
        base["rounds"].reverse()
        rewrite(path, "match.json", encode(base))
        self.m()

    def test_detailed_event_contract(self):
        path = report(self.directory, *FOUR)
        lines = (path / "rounds.ndjson").read_bytes().splitlines(keepends=True)
        original = json.loads(lines[1])
        for key, value in (("start_event_ordinal", 0), ("round_ordinal", 0), ("round_number", 0),
                           ("reset_ms", 75), ("defuse_reached_half", 2), ("objective_event_ordinals", {}),
                           ("post_plant_outcome", None), ("has_played_result", 1), ("buy_end_row_ordinal", False)):
            lines[1] = encode(dict(original, **{key: value}))
            rewrite(path, "rounds.ndjson", b"".join(lines))
            self.m(status=3)
        for value in (None, True, 0, 1, 4, 7):
            row = copy.deepcopy(original)
            row["objective_event_ordinals"]["plant_ms"] = value
            lines[1] = encode(row)
            rewrite(path, "rounds.ndjson", b"".join(lines))
            self.m(status=3)

    def test_matching_compact_and_detail_cannot_invent_confirmation(self):
        for i, (key, value) in enumerate((("has_played_result", False), ("score_award", True),
                                          ("result_index", 2), ("attacker_team", "Red"),
                                          ("buy_end_ms", 81), ("post_round_ms", 102),
                                          ("result_index", False), ("post_plant_outcome", "defender_win"))):
            path = report(self.base / str(i), *FOUR)
            doc = json.loads((path / "match.json").read_bytes())
            doc["rounds"][0][key] = value
            rewrite(path, "match.json", encode(doc))
            rows = list(map(json.loads, (path / "rounds.ndjson").read_bytes().splitlines()))
            rows[0][key] = value
            rewrite(path, "rounds.ndjson", b"".join(map(encode, rows)))
            self.invoke("--match-report", path, status=3)

    def test_each_stream_length_and_member_is_checked(self):
        for i, name in enumerate(agg.STREAMS):
            path = report(self.base / str(i), *FOUR)
            member = name + ".ndjson"
            rewrite(path, member, b"" if name in ("signals", "rounds") else b"{}\n")
            self.invoke("--match-report", path, status=3)
        path = report(self.directory, *FOUR)
        for name in agg.OUTPUTS:
            before = (path / name).read_bytes()
            (path / name).unlink()
            self.m(status=4)
            (path / name).write_bytes(before)

    def test_report_destination_tree_and_links(self):
        path = report(self.directory, *FOUR)
        subfolder = path / "subfolder"
        subfolder.mkdir()
        self.m(status=2, out=subfolder / "nested")
        self.assertFalse((subfolder / "nested").exists())
        if os.name == "posix":
            alias = self.base / "alias"
            alias.symlink_to(subfolder, target_is_directory=True)
            self.m(status=2, out=alias / "nested")
            original = path / "match.json"
            original.rename(self.source)
            original.symlink_to(self.source)
            self.m(status=3)
        self.assertFalse(self.output.exists())

    def test_staged_allowlist_and_invariants(self):
        doc = self.g(gameplay(*FOUR))
        for key, value in (("build", CANARY), ("observed", 5), ("eligible", True), ("unknown", 1),
                           ("excluded", -1), ("candidates", 3), ("reasons", {CANARY: 1}), ("unit", CANARY),
                           ("observed", 1 << 53), ("role", "defense"), ("filename", CANARY)):
            changed = copy.deepcopy(doc)
            changed["cells"][0][key] = value
            with self.assertRaises(agg.Invalid):
                agg.publish(self.output, changed, [])
            self.assertFalse(self.output.exists())
        doc["cells"].append(doc["cells"][0])
        with self.assertRaises(agg.Invalid):
            agg.verify_output(doc)

    def test_owner_only_publication(self):
        path = self.write(gameplay({}))
        self.assertEqual(run_cli(agg.main, "--gameplay-json", path, "--output", self.output), (0, "", ""))
        if os.name == "posix":
            self.assertEqual(self.output.stat().st_mode & 0o777, 0o600)

    def test_index_zero_custody_and_reciprocal_ledger_with_revision(self):
        g = gameplay(FOUR[0])
        g["players"] = [
            {
                "actor_net_guid": 10,
                "team": "Blue",
                "blue_reports": 1,
                "red_reports": 0,
                "character_net_guid": 20,
                "character_net_guids": [20],
            }
        ]
        g["custody"] = [
            {
                "round_number": 0,
                "bomb_net_guid": 30,
                "from_ms": 10,
                "to_ms": 31,
                "packet_id": 0,
                "owner_net_guid": 20,
                "owner_field_row": 0,
                "source": "owner",
                "source_row": 0,
                "holder_kind": "player",
                "instigator_field_row": None,
                "carrier_pawn_guid": 20,
                "carrier_player_state_guid": 10,
                "earlier_body": False,
                "in_hand": True,
            }
        ]
        g["rounds"][0]["plant_custody_index"] = 0
        actor = {
            "pawn_ref": 20,
            "player_state_ref": 10,
            "status": "resolved",
            "actor_open_row": 0,
            "mapping_time_ms": 10,
            "mapping_packet_id": 1,
        }
        g["deaths"] = [
            {
                "event_row_ordinal": 1,
                "time_ms": 55,
                "round_number": 0,
                "round_event_row_ordinal": 0,
                "round_status": "resolved",
                "killer": actor,
                "victim": dict(actor, player_state_ref=12, pawn_ref=22),
                "kill_data_status": "matched",
                "kill_data_candidates": 1,
                "observation_index": 0,
                "replication_lag_ms": 3,
            }
        ]
        base = {
            "parent_row_ordinal": 0,
            "element_index": 0,
            "packet_id": 2,
            "time_ms": 58,
            "channel_index": 1,
            "actor_net_guid": 10,
            "object_net_guid": 2,
            "victim_ref": 12,
            "round_number": 0,
            "damage_region": 1,
            "damage_taken": 100,
            "damage_type_ref": 3,
            "killing_equippable_class_ref": 4,
            "game_time_elapsed": 1,
            "round_timestamp": 1,
            "triggered_finisher": False,
            "assisting_players": [],
            "revises": None,
            "candidate_deaths": 1,
            "matched_death": 0,
        }
        revision = dict(
            base,
            parent_row_ordinal=1,
            triggered_finisher=True,
            revises=0,
            matched_death=None,
            candidate_deaths=0,
            victim_ref=None,
            round_number=None,
            damage_region=None,
            damage_taken=None,
            damage_type_ref=None,
            killing_equippable_class_ref=None,
            game_time_elapsed=None,
            round_timestamp=None,
        )
        g["kill_data"] = [base, revision]
        g["coverage"]["kill_data_parents"] = 2
        g["counts"].update(team_pairs=1, players=1, deaths=1, matched=1, custody_intervals=1, spike_owner_writes=1)
        self.assertEqual(cell(self.g(g, "--format", "aggregate"), "plant")["observed"], 1)
        for table, index, key, value in (("custody", 0, "to_ms", 30), ("deaths", 0, "observation_index", True),
                                         ("kill_data", 0, "matched_death", None), ("kill_data", 1, "revises", 1),
                                         ("kill_data", 0, "victim_ref", 14), ("players", 0, "team", "Red"),
                                         ("deaths", 0, "replication_lag_ms", 5), ("kill_data", 0, "matched_death", 1)):
            changed = copy.deepcopy(g)
            changed[table][index][key] = value
            self.g(changed, status=3)

    def test_receipted_signal_window_and_participant_disagreements(self):
        path = report(self.directory, *FOUR)
        signal = path / "signals.ndjson"
        prior = signal.read_bytes()
        for key, value in (("first_row_ordinal", 1), ("time_ms", 9), ("name", "Score"), ("value", 3)):
            rows = list(map(json.loads, prior.splitlines()))
            rows[0][key] = value
            rewrite(path, signal.name, b"".join(map(encode, rows)))
            self.m(status=3)
        rewrite(path, signal.name, prior)
        receipt = json.loads((path / "receipt.json").read_bytes())
        receipt["participant_counts"]["penalty_references"] = 1
        rewrite(path, "receipt.json", encode(receipt))
        self.m(status=3)

    def test_untrusted_report_text_is_never_copied(self):
        path = report(self.directory, *FOUR)
        doc = json.loads((path / "match.json").read_bytes())
        rows = list(map(json.loads, (path / "rounds.ndjson").read_bytes().splitlines()))
        doc["rounds"][0]["ceremony"] = rows[0]["ceremony"] = CANARY
        rewrite(path, "match.json", encode(doc))
        rewrite(path, "rounds.ndjson", b"".join(map(encode, rows)))
        self.m()
        self.m("--role", "attack", "--format", "compare")
        rewrite(path, "contacts.ndjson", b'{"field":1,"field":2}\n')
        self.m(status=3)

    def test_phase_ordinal_does_not_supply_native_number(self):
        g = gameplay({}, FOUR[0])
        g["rounds"][0]["round_number"] = 7
        g["rounds"][1]["round_number"] = 9
        self.assertEqual(self.g(g)["totals"]["confirmed"], 2)
        g["rounds"][1]["round_number"] = 7
        self.g(g, status=3)

    def test_staged_bytes_are_rechecked_after_source_reads(self):
        def tamper(_checks):
            staged, = self.base.glob(".aggregate-*")
            staged.write_bytes(encode({"untrusted": CANARY}))

        with mock.patch.object(agg, "unchanged", tamper):
            self.g(gameplay({}), status=3)
        self.assertFalse(self.output.exists())

    def test_numeric_underflow_cannot_collapse_changed_evidence(self):
        g = gameplay(FOUR[0])
        g["rounds"][0].update(plant_x=0, plant_y=0, plant_z=0)
        original = self.write(g)
        copy_path = self.base / "copy"
        copy_path.write_bytes(encode(g).replace(b'"plant_x":0', b'"plant_x":1e-999'))
        self.invoke("--gameplay-json", original, "--gameplay-json", copy_path, status=3)

    def test_empty_role_still_has_applicable_cells(self):
        doc = self.g(gameplay(FOUR[0]), "--team", "1=Blue", "--role", "defense")
        self.assertEqual([r["key"] for r in doc["cells"]], ["half", "retake", "win"])
        self.assertTrue(all(r["candidates"] == 0 and agg.percentage(r) is None for r in doc["cells"]))

    def test_report_missing_route_and_missing_post(self):
        path = report(self.directory, {}, {})
        self.assertEqual(cell(self.m(), "plant")["reasons"], {"unsupported": 2})
        path = report(self.base / "bounded", FOUR[0], {})
        rows = list(map(json.loads, (path / "rounds.ndjson").read_bytes().splitlines()))
        doc = json.loads((path / "match.json").read_bytes())
        rows[1]["post_round_ms"] = doc["rounds"][1]["post_round_ms"] = None
        doc["counts"]["incomplete_live_window"] = 1
        rewrite(path, "rounds.ndjson", b"".join(map(encode, rows)))
        rewrite(path, "match.json", encode(doc))
        receipt = json.loads((path / "receipt.json").read_bytes())
        receipt["counts"] = doc["counts"]
        rewrite(path, "receipt.json", encode(receipt))
        result = self.invoke("--match-report", path)
        self.assertEqual(cell(result, "win")["eligible"], 2)
        self.assertEqual(cell(result, "plant")["reasons"], {"missing_window": 1})
