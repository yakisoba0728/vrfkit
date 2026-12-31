"""Synthetic matches for analytics, deliberately containing untrusted free text."""

from __future__ import annotations

import csv
import gzip
import hashlib
import io
import json
import os
import sqlite3
import subprocess
import sys
import unittest
import xml.etree.ElementTree as ET
from contextlib import closing, redirect_stderr, redirect_stdout
from copy import deepcopy
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

from vrfkit_tools import analytics as api
from vrfkit_tools import cli
from vrfkit_tools.analytics import tables
from vrfkit_tools.core.errors import (
    InputOutputError,
    InvalidInput,
    InvalidOutputError,
    LimitError,
)
from vrfkit_tools.core.json_io import read_object

CANARY = "UNTRUSTED_TEXT_456"


def team(slot):
    return "Red" if slot > 5 else "Blue"


def round_data(**options):
    base = {
        "round_number": 0,
        "start_ms": 100,
        "native_start_ms": 99,
        "open_ms": 90,
        "buy_end_ms": 120,
        "post_round_ms": 20000,
        "winning_team": "Blue",
        "attacker_team": "Blue",
        "winning_role": "attacker",
        "result": "elimination",
        "plant_ms": None,
        "plant_site": None,
    }
    return {**base, **options}


def game(*kills, **options):
    def actor(p):
        return {"player_state_ref": p, "status": "resolved", "pawn_ref": p + 200}

    doc = {
        "schema_version": 1,
        "players": [{"actor_net_guid": i, "team": team(i), "name": CANARY} for i in range(1, 11)],
        "rounds": [round_data(**options)],
        "deaths": [],
        "kill_data": [],
        "awarded": [],
        "path": CANARY,
        "coverage": {
            "block_verdict": "passed",
            "kill_data_supported": True,
            "team_reports_supported": True,
            "partial_rows": 0,
            "decode_errors": 0,
            "unknown_events": 0,
        },
    }
    for i, (killer, victim, clock) in enumerate(kills):
        doc["deaths"].append(
            {
                "round_number": 0,
                "observation_index": i,
                "event_row_ordinal": i,
                "time_ms": clock,
                "killer": actor(killer),
                "victim": actor(victim),
                "round_status": "resolved",
                "kill_data_status": "matched",
                "kill_data_candidates": 1,
                "replication_lag_ms": 10,
            }
        )
        doc["kill_data"].append(
            {
                "round_number": 0,
                "matched_death": i,
                "actor_net_guid": killer,
                "victim_ref": victim,
                "damage_region": 1,
                "assisting_players": [],
                "time_ms": clock + 10,
                "candidate_deaths": 1,
            }
        )
    return doc


def contact(k=1, v=6, i=0, time=500, *, fatal=True, damage=80, region=1):
    return {
        "killer": k,
        "victim": v,
        "damager": k,
        "damage_row_ordinal": i,
        "round_number": 0,
        "death_ms": time,
        "time_ms": time,
        "live_damage": True,
        "live_kill": fatal,
        "fatal": fatal,
        "enemy_damage": True,
        "enemy_kill": True,
        "damage_taken": damage,
        "regional_damage": region,
        "victim_character": v + 200,
        "killer_character": k + 200,
        "assists": [],
    }


def report(*hits, **options):
    roster = [{"player_state_net_guid": i, "team": team(i)} for i in range(1, 11)]
    lineup = [
        {"player_state_net_guid": i, "team": {"name": team(i)}, "body": {"character_net_guid": i + 200}}
        for i in range(1, 11)
    ]
    deaths = [hit for hit in hits if hit["fatal"]]
    first = deaths[0] if deaths else {}
    r = round_data(
        has_played_result=True,
        players_at_buy_end=lineup,
        live_deaths=len(deaths),
        live_enemy_kills=len(deaths),
        unlinked_live_death=False,
        opening_killer=first.get("killer"),
        opening_victim=first.get("victim"),
        last_player_gap=None,
        life_changes=[],
        last_player_windows=[],
        trades=0,
    )
    return {
        "schema_version": 1,
        "players": roster,
        "rounds": [dict(r, **options)],
        "awarded_unplayed": 0,
        "contacts": list(hits),
        "trades": [],
    }


def viewer():
    return {
        "format": "vrfview",
        "version": 1,
        "map": {"name": "Ascent", "url": "/Game/Maps/Ascent/Ascent"},
        "players": [{"id": 1, "team": "Blue", "label": CANARY}, {"id": 2, "team": "Red"}],
        "provenance": {"sampleHz": 12},
        "rounds": [{"start": 0, "end": 1000, "live": 10, "post": 900, "attack": "Blue"}],
        "tracks": [
            {"p": 1, "samples": [10, -1, 200, 0, 1, 0, 55, -1, 200, 0, 2, 0]},
            {"p": 2, "samples": [10, -1, 200, 0, 1, 0]},
        ],
        "events": [
            {"kind": "kill", "t": 305, "p": 1, "target": 2, "at": [201, -1, 0]},
            {"kind": "plant", "site": "A", "t": 305, "p": 1, "at": [0, 300, 0]},
        ],
    }


def put(path, doc):
    path.write_bytes(json.dumps(doc).encode())
    return path


def save_report(root, doc):
    doc = deepcopy(doc)
    root.mkdir()
    counts = {}
    for key in ("contacts", "trades", "rounds"):
        entries = doc[key] if key == "rounds" else doc.pop(key)
        counts[key] = len(entries)
        (root / f"{key}.ndjson").write_bytes(b"".join(json.dumps(row).encode() + b"\n" for row in entries))
    put(root / "match.json", doc)
    hashes = {entry.name: hashlib.sha256(entry.read_bytes()).hexdigest() for entry in root.iterdir()}
    put(
        root / "receipt.json",
        {"schema_version": 1, "counts": counts, "output_sha256": hashes, "trade_window_ms": 5000},
    )
    return root


def run(*args):
    with redirect_stdout(io.StringIO()) as out, redirect_stderr(io.StringIO()) as err:
        status = cli.main(list(map(str, args)))
    return status, out.getvalue(), err.getvalue()


class TacticalTests(unittest.TestCase):
    def test_denominators_and_linked_union(self):
        doc = game((1, 6, 200), (2, 7, 300))
        doc["kill_data"][0]["assisting_players"] = [2]
        result = api.tactical_metrics(doc)
        blue = result["teams"][0]
        self.assertEqual((blue["kast"]["observed"], blue["kast"]["unknown"]), (2, 3))
        player = result["players"][1]
        self.assertEqual(player["kast"]["observed"], 1)
        self.assertEqual([s["observed"] for s in player["kast"]["breakdown"].values()], [1, 1, 1, 0])
        self.assertEqual(player["fatal_hs"]["pct"], 100)
        self.assertIsNone(player["adr"]["value"])
        self.assertIsNone(player["hs"]["pct"])
        self.assertEqual(blue["clutches"]["unknown"], 1)
        self.assertIsNone(blue["economy"]["eco"]["pct"])
        self.assertEqual(result["players"][2]["kast"]["eligible"], 0)
        self.assertNotIn(CANARY, json.dumps(result))

    def test_trade_window_body_and_latest_loss(self):
        for delay, credited in ((0, 0), (1, 1), (5000, 1), (5001, 0)):
            doc = game((1, 6, 500), (1, 7, 700), (8, 1, 700 + delay))
            if delay == 0:
                doc = game((1, 7, 700), (8, 1, 700))
            players = api.tactical_metrics(doc)["players"]
            self.assertEqual(players[6]["kast"]["breakdown"]["T"]["observed"], credited)
            self.assertEqual(players[5]["kast"]["breakdown"]["T"]["observed"], 0)
        for doc in (game((1, 6, 300), (1, 7, 300), (8, 1, 400)), game((1, 6, 300), (8, 1, 400))):
            if len(doc["deaths"]) == 2:
                doc["deaths"][1]["victim"]["pawn_ref"] += 1
            self.assertEqual(api.tactical_metrics(doc)["players"][5]["kast"]["breakdown"]["T"]["unknown"], 1)

    def test_unknown_award_loss_and_tie(self):
        doc = game((1, 6, 500), (7, 2, 500))
        doc["rounds"].extend(
            [round_data(round_number=1, result=None), round_data(round_number=2, result="surrendered")]
        )
        doc["awarded"].append({"round_number": 3})
        result = api.tactical_metrics(doc)
        self.assertEqual(result["rounds"], {"observed": 1, "eligible": 1, "excluded": 2, "unknown": 1})
        self.assertIsNone(result["teams"][0]["opening"]["all"]["fk_pct"])
        doc["coverage"]["decode_errors"] = 1
        self.assertEqual(api.tactical_metrics(doc)["players"][0]["kast"]["eligible"], 0)
        doc["deaths"][1]["event_row_ordinal"] = 0
        with self.assertRaises(InvalidInput):
            api.tactical_metrics(doc)

    def test_incomplete_and_stale_links_do_not_establish_first_blood(self):
        for key, value in (("matched_death", 2), ("candidate_deaths", 2), ("revises", 0), ("time_ms", 560)):
            doc = game((1, 6, 500), (2, 7, 700))
            doc["kill_data"][0][key] = value
            match = api.tactical_metrics(doc)
            self.assertEqual(match["teams"][0]["opening"]["all"]["unknown"], 1)
            self.assertEqual(match["players"][1]["kast"]["observed"], 1)
            self.assertEqual(match["players"][1]["multi_kills"]["unknown"], 1)

    def test_booleans_never_witness_numeric_links_or_counts(self):
        for name, value in (
            ("candidate_deaths", True),
            ("actor_net_guid", True),
            ("round_number", False),
            ("matched_death", False),
        ):
            doc = game((1, 6, 500))
            doc["kill_data"][0][name] = value
            self.assertEqual(api.tactical_metrics(doc)["players"][0]["kast"]["eligible"], 0)
        doc = game((1, 6, 500))
        doc["counts"] = {"played": True}
        with self.assertRaises(InvalidInput):
            api.tactical_metrics(doc)
        broken = report(contact())
        broken["rounds"][0]["live_deaths"] = True
        self.assertEqual(api.tactical_metrics(broken)["players"][0]["opening"]["all"]["unknown"], 1)
        broken["contacts"][0]["damage_row_ordinal"] = False
        with self.assertRaises(InvalidInput):
            api.tactical_metrics(broken)

    def test_report_adr_all_hits_and_fatal_hits(self):
        doc = report(contact(), contact(i=1, fatal=False, region=0, damage=20))
        result = api.tactical_metrics(doc)
        stats = result["players"][0]
        self.assertEqual(
            (stats["adr"]["value"], stats["hs"]["pct"], stats["fatal_hs"]["pct"]), (100, 50, 100)
        )
        self.assertEqual(result["teams"][0]["adr"]["eligible"], 1)
        self.assertEqual(result["teams"][0]["kast"]["eligible"], 5)
        del doc["contacts"]
        self.assertIsNone(api.tactical_metrics(doc)["players"][0]["adr"]["value"])

    def test_clutch_needs_continuous_lineup_and_verified_opponents(self):
        doc = report(
            *(contact(v=i + 6, i=i, time=400 + i) for i in range(4)),
            last_player_windows=[
                {
                    "team": "Red",
                    "player_state_net_guid": 10,
                    "start_ms": 403,
                    "opponents_at_start": [1, 2, 3, 4, 5],
                }
            ],
        )
        clutch = api.tactical_metrics(doc)["players"][9]["clutches"]
        self.assertEqual((clutch["1v5"]["attempts"], clutch["1v5"]["wins"]), (1, 0))
        for change in ({"last_player_windows": []}, {"last_player_gap": True}, {"life_changes": [{}]}):
            altered = deepcopy(doc)
            altered["rounds"][0].update(change)
            self.assertEqual(api.tactical_metrics(altered)["teams"][1]["clutches"]["unknown"], 1)

    def test_buys_and_objective_tiers(self):
        for amount, expected in (
            (1499, "eco"),
            (1500, "half_force"),
            (3899, "half_force"),
            (3900, "full_buy"),
        ):
            buys = [
                {"player_state_net_guid": p, "start_loadout_value": amount, "start_money": 800}
                for p in range(1, 6)
            ]
            doc = game(pistol_round=False, starting_economy=buys)
            self.assertEqual(api.tactical_metrics(doc)["teams"][0]["economy"][expected]["eligible"], 1)
            buys.pop()
            self.assertIsNone(api.tactical_metrics(doc)["teams"][0]["economy"][expected]["pct"])
        doc = game(
            plant_site=0,
            plant_ms=120,
            defuse_ms=20001,
            result="defuse",
            winning_role="defender",
            winning_team="Red",
            plant_site_source="both",
        )
        self.assertEqual(api.tactical_metrics(doc)["teams"][1]["sites"]["A"]["retake"]["pct"], 100)
        doc["rounds"][0]["explode_ms"] = 150
        self.assertIsNone(api.tactical_metrics(doc)["teams"][1]["sites"]["A"]["retake"]["pct"])


class SpatialTests(unittest.TestCase):
    def test_centroid_legend_matches_both_opening_markers(self):
        report = api.map_analytics(viewer())
        root = ET.fromstring(api.render_svg(report))
        paths = root.findall(".//{http://www.w3.org/2000/svg}path")
        self.assertEqual(len(paths), 3)
        self.assertEqual({(p.get("stroke"), p.get("stroke-width")) for p in paths}, {("#ffac96", "2")})
        swatches = [r for r in root.findall("{http://www.w3.org/2000/svg}rect") if r.get("y") == "25"]
        self.assertEqual(len(swatches), 8)
        self.assertLess(list(root).index(paths[0]), list(root).index(swatches[0]))

    def test_bin_edges_pose_age_phase_and_round_presence(self):
        result = api.map_analytics(viewer(), round_phase="post-plant")
        self.assertEqual(result["layers"]["kills"]["cells"][0]["x"], -1)
        self.assertEqual(result["layers"]["deaths"]["cells"][0]["x"], 1)
        self.assertEqual(result["sites"]["A"]["located"], 1)
        data = api.map_analytics([viewer(), viewer()])["layers"]["movement"]
        self.assertEqual(data["located"], 6)
        self.assertEqual(
            data["cells"], [{"x": -1, "y": 1, "count": 2, "attack": 2, "defense": 2, "unknown": 0}]
        )
        changed = viewer()
        changed["events"][0]["t"] += 1
        self.assertEqual(api.map_analytics(changed)["layers"]["kills"]["unlocated"], 1)

    def test_movement_validates_height_and_counts_each_role_once_per_round(self):
        doc = viewer()
        doc["events"] = []
        doc["rounds"].append({"start": 1000, "end": 2000, "attack": "Red"})
        for track in doc["tracks"]:
            track["samples"] += [100, -1, 200, True, 0, 0, 200, -1, 200, 2**53, 0, 0,
                                 1000, -1, 200, 2**53 - 1, 0, 0, 1200, -2, 200, 0, 0, 0]
        movement = api.map_analytics(doc)["layers"]["movement"]
        self.assertEqual((movement["located"], movement["unlocated"]), (7, 4))
        self.assertEqual(movement["cells"], [{"x": -1, "y": 1, "count": 2,
                                              "attack": 2, "defense": 2, "unknown": 0}])

    def test_cut_gap_and_life_reset(self):
        for field in ("cuts", "gaps"):
            data = viewer()
            data["tracks"][0][field] = [300]
            data["tracks"][1]["samples"] += [310, 0, 0, 0, 0, 0, 400, 400, 0, 0, 0, 0]
            data["events"].append({"kind": "revive", "p": 2, "t": 400})
            layers = api.map_analytics(data)["layers"]
            self.assertEqual(layers["kills"]["unlocated"], 1)
            self.assertEqual(layers["movement"]["excluded"], 1)
            self.assertEqual(layers["movement"]["located"], 4)

    def test_side_filter_never_promotes_second_kill_and_svg_uses_closed_labels(self):
        doc = viewer()
        doc["map"] = CANARY
        doc["events"].append({"kind": "kill", "t": 350, "p": 2, "target": 1, "at": [99, 77]})
        result = api.map_analytics(doc, side="defense")
        self.assertEqual(result["layers"]["first_blood"]["excluded"], 1)
        self.assertEqual(result["layers"]["first_death"]["located"], 1)
        text = api.render_svg(result)
        self.assertNotIn(CANARY, text)
        self.assertEqual(len(ET.fromstring(text).findall("{http://www.w3.org/2000/svg}g")), 6)
        self.assertNotIn("href", text)
        with self.assertRaises(InvalidInput):
            api.map_analytics([viewer(), doc])

    def test_limits_and_bad_timestamps(self):
        with patch("vrfkit_tools.analytics.spatial.MAX_CELLS", 0), self.assertRaises(LimitError):
            api.map_analytics(viewer())
        doc = viewer()
        doc["tracks"][0]["samples"][6] = 0
        with self.assertRaises(InvalidInput):
            api.map_analytics(doc)


class ArtifactTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.input = put(
            self.root / "sample",
            game((1, 6, 500), plant_ms=300, plant_site=0, plant_x=0, plant_y=-200, plant_site_source="both"),
        )

    def test_english_korean_escape_and_zero_values(self):
        doc = game((1, 6, 500), plant_ms=300, plant_site=0, credits={"Blue": 0, "Red": 5})
        doc["kill_data"][0].update(weapon="Vandal", headshot=True)
        doc["players"][0].update(last_kills=0, last_deaths=0, agent=CANARY)
        for lang, title in (("en", "Match summary"), ("ko", "\uacbd\uae30 \uc694\uc57d")):
            card = api.summary_card(doc, lang=lang)
            self.assertEqual(card["players"][0]["kills"], 0)
            self.assertIsNone(card["players"][0]["kd"])
            self.assertEqual(card["trends"]["credits"]["sparklines"]["Blue"], ".")
            for fmt in ("markdown", "html", "ansi", "json"):
                text = api.render_card(card, format=fmt)
                self.assertIn(title, text)
                self.assertNotIn(CANARY, text)
                self.assertEqual("\033" in text, fmt == "ansi")
            card["players"][0]["agent"] = "<script>"
            self.assertIn("&lt;script&gt;", api.render_card(card, format="html"))

    def test_card_ambiguous_opening_unplaced_and_trade(self):
        doc = game((1, 6, 500), (2, 7, 500))
        doc["deaths"][1]["trade"] = True
        self.assertIsNone(api.summary_card(doc)["players"][0]["first_bloods"])
        doc["rounds"].append(round_data())
        result = api.summary_card(doc)
        self.assertEqual(len(result["unplaced"]), 2)
        self.assertTrue(result["unplaced"][1]["trade"])

    def test_all_table_rows_views_and_crlf(self):
        (db_file,) = api.export_tables(self.input, output=self.root / "database", format="sqlite").paths
        csv_dir, json_dir = self.root / "csv", self.root / "streams"
        self.assertEqual(
            len(api.export_tables(self.input, output=csv_dir, format="csv").paths), len(tables.TABLES)
        )
        self.assertEqual(
            len(api.export_tables(self.input, output=json_dir, format="ndjson").paths), len(tables.TABLES)
        )
        with closing(sqlite3.connect(db_file)) as db:
            db.row_factory = sqlite3.Row
            self.assertFalse(db.execute("PRAGMA foreign_key_check").fetchall())
            for table in tables.TABLES:
                expected = [dict(r) for r in db.execute(f"SELECT * FROM {table} ORDER BY rowid")]
                encoded = (json_dir / f"{table}.ndjson").read_bytes().splitlines()
                self.assertEqual([json.loads(line) for line in encoded], expected)
                file = csv_dir / f"{table}.csv"
                self.assertTrue(file.read_bytes().endswith(b"\r\n"))
                with file.open(encoding="utf-8", newline="") as handle:
                    self.assertEqual(
                        list(csv.DictReader(handle)),
                        [{k: "" if v is None else str(v) for k, v in row.items()} for row in expected],
                    )
            self.assertEqual(
                db.execute("SELECT kills FROM v_player_kda WHERE player_slot=1").fetchone()[0], 1
            )
            self.assertEqual(db.execute("SELECT plant_site FROM v_site_outcomes").fetchone()[0], 0)
            self.assertEqual(db.execute("SELECT kills FROM v_round_summary").fetchone()[0], 1)
        self.assertNotIn(CANARY.encode(), db_file.read_bytes())

    def test_db_sidecar_and_late_failure_preserve_old_file(self):
        out = self.root / "database"
        out.write_bytes(b"old")
        for mode in ("-wal", "-shm", "-journal"):
            sidecar = self.root / ("database" + mode)
            sidecar.touch()
            with self.assertRaises(InvalidInput):
                api.export_tables(self.input, output=out, format="sqlite")
            sidecar.unlink()
        with self.assertRaises(InvalidInput):
            api.export_tables([self.input, {}], output=out, format="sqlite")
        self.assertEqual(out.read_bytes(), b"old")
        self.assertEqual(set(self.root.iterdir()), {out, self.input})

    def test_report_hash_and_private_model(self):
        directory = save_report(self.root / "report", report(contact()))
        match = api.load_match(directory)
        self.assertNotIn(str(directory), repr(match))
        self.assertEqual(api.tactical_metrics(match)["players"][0]["adr"]["value"], 80)
        (directory / "contacts.ndjson").write_bytes(b"")
        with self.assertRaises(InvalidInput):
            api.load_match(directory)

    def test_tactical_reads_only_verified_core_streams(self):
        directory = save_report(self.root / "report", report(contact()))
        expected = api.tactical_metrics(directory)

        def render(name):
            output = self.root / name
            self.assertEqual(run("tactical", "--match-report", directory, "--output", output)[0], 0)
            return output.read_bytes()

        control = render("control")
        put(directory / "economy.json", [])
        (directory / "economy.ndjson").touch()
        self.assertEqual(api.tactical_metrics(directory), expected)
        self.assertEqual(render("competing"), control)
        with self.assertRaises(InvalidInput):
            api.publish_session(directory, output=self.root / "pack")
        with self.assertRaises(InvalidInput):
            api.publish_session(self.input, baseline=[directory], output=self.root / "next")
        with self.assertRaises(InvalidInput):
            api.export_tables(directory, format="ndjson", output=self.root / "tables")
        (directory / "economy.json").unlink()
        (directory / "plants.ndjson").write_bytes(b"invalid\n")
        self.assertEqual(api.tactical_metrics(directory), expected)
        self.assertEqual(render("plants"), control)
        with self.assertRaises(InvalidInput):
            api.publish_session(directory, output=self.root / "pack")
        (directory / "plants.ndjson").unlink()
        (directory / "trades.ndjson").write_bytes(b"\n")
        with self.assertRaises(InvalidInput):
            api.tactical_metrics(directory)
        self.assertEqual(run("tactical", "--match-report", directory, "--output", self.root / "bad")[0], 2)

    def test_prior_pack_adr_uses_interpreter_sum_in_input_order(self):
        prior, output = self.root / "prior", self.root / "next"
        api.publish_session(report(contact()), output=prior)
        path = prior / "tactical_metrics.json"
        metrics = read_object(path)
        values = [10.51, 72.0, 104.03, 0.0]
        players = metrics["matches"][0]["players"]
        for i, player in enumerate(players):
            player["adr"].update(observed=values[i] if i < len(values) else 0, eligible=int(i < len(values)))
        put(path, metrics)
        api.publish_session(report(contact()), output=output, baseline=[prior])
        pair, = read_object(output / "diff.json")["comparisons"]
        expected = round(sum(values) / 4, 2)
        self.assertEqual(pair["baseline"]["adr_eligible"], 4)
        self.assertEqual(pair["baseline"]["adr"], expected)
        change, = (d for d in pair["differences"] if d["field"] == "adr")
        self.assertEqual(change["delta"], round(pair["candidate"]["adr"] - expected, 2))

    def test_session_and_previous_pack_without_cross_match_links(self):
        directory = save_report(self.root / "report", report(contact()))
        prior = self.root / "prior"
        result = api.publish_session(
            [self.input, directory], output=prior, lang="ko", csv=True, ndjson=True
        ).value
        self.assertEqual(result["profiles"], ["gameplay", "match_report"])
        self.assertEqual(result["heatmaps"], 1)
        html = (prior / "summary_card.html").read_text(encoding="utf-8")
        self.assertEqual(html.count("<!doctype html>"), 1)
        self.assertIn("\uacbd\uae30 \uc694\uc57d (2/2)", html)
        for file in prior.rglob("*"):
            if file.is_file():
                self.assertNotIn(CANARY.encode(), file.read_bytes())
                self.assertNotIn(str(self.root).encode(), file.read_bytes())
        out = self.root / "next"
        api.publish_session(self.input, output=out, baseline=[prior])
        result = read_object(out / "diff.json")["comparisons"][0]
        self.assertEqual(result["baseline"]["matches"], 2)
        self.assertEqual(result["candidate"]["matches"], 1)
        with self.assertRaises(InvalidOutputError):
            api.publish_session(self.input, output=out)

    def test_session_rollback_and_empty_directory(self):
        out = self.root / "pack"
        out.mkdir()
        with patch("os.replace", side_effect=OSError), self.assertRaises(InputOutputError):
            api.publish_session(self.input, output=out)
        self.assertEqual(list(out.iterdir()), [])
        self.assertEqual(set(self.root.iterdir()), {self.input, out})

    def test_diff_tolerance_yaw_order_and_unknown_private_fields(self):
        a, b = viewer(), viewer()
        a["tracks"][0]["samples"][1] = 1.0
        b["tracks"][0]["samples"][1] = 1.1
        b["tracks"][0]["samples"][4] = 361
        b["tracks"].reverse()
        self.assertTrue(api.replay_diff(a, b, pos_tol_cm=0.1)["equivalent"])
        self.assertEqual(api.replay_diff(a, b)["max_deltas"]["coordinate_cm"], 0.1)
        b["provenance"][CANARY] = CANARY
        self.assertNotIn(CANARY, json.dumps(api.replay_diff(a, b)))
        b["tracks"].append(deepcopy(b["tracks"][0]))
        with self.assertRaises(InvalidInput):
            api.replay_diff(a, b)

    def test_cli_diff_compares_viewer_event_scalars_and_presence(self):
        def compare(kind, left, right, fields):
            paths = [
                put(self.root / name, dict(viewer(), events=[dict(event, kind=kind, t=500)]))
                for name, event in (("before", left), ("after", right))
            ]
            status, out, err = run("diff", *paths, "--format", "json")
            self.assertEqual((status, err), (int(bool(fields)), ""))
            result = json.loads(out)
            self.assertEqual(result["equivalent"], not fields)
            self.assertEqual([d["field"] for d in result["differences"]], ["events[0]." + k for k in fields])
            return result["differences"]

        for kind, key in (("shot", "ammo"), ("shot", "burst"), ("fuse", "seconds"),
                          ("progress", "section"), ("ability", "slot")):
            with self.subTest(key=key):
                compare(kind, {key: 1}, {key: 2}, [key])
                compare(kind, {key: 0}, {key: 0}, [])
        compare("progress", {"seconds": 1}, {"section": 1}, ["seconds", "section"])
        for left, right in (({}, {"section": None}), ({}, {"section": 0}), ({"section": None}, {"section": 0})):
            change, = compare("progress", left, right, ["section"])
            self.assertEqual(change["baseline"], left.get("section", "missing"))
            self.assertEqual(change["candidate"], right["section"])

    def test_diff_report_canonical_order_and_stale_receipt(self):
        dirs = [self.root / name for name in ("a", "b")]
        for directory in dirs:
            directory.mkdir()
            put(directory / "receipt.json", {"counts": {"analysis_withheld": 1}})
            for key in ("rounds", "contacts", "trades", "signals", "scoreboard", "ultimate_events"):
                put(directory / (key + ".ndjson"), {"a": 1, "b": 2})
        stream = dirs[1] / "signals.ndjson"
        stream.write_bytes(b'{"b":2,"a":1}\n')
        self.assertTrue(api.replay_diff(*dirs)["equivalent"])
        put(stream, {"a": CANARY})
        result = api.replay_diff(*dirs)
        self.assertEqual(result["differences"], [{"field": "streams.signals.digest"}])

    def test_cli_actual_diff_process_status(self):
        other = self.root / CANARY
        doc = read_object(self.input)
        for expected, candidate in enumerate((doc, dict(doc, schema_version=2), {})):
            put(other, candidate)
            process = subprocess.run(
                [sys.executable, "-B", "-S", "-W", "error", "-m", "vrfkit_tools", "diff", self.input, other],
                capture_output=True,
                check=False,
            )
            self.assertEqual(process.returncode, expected, process.stderr)
            self.assertNotIn(CANARY.encode(), process.stdout + process.stderr)

    def test_cli_subcommands_and_private_error_codes(self):
        compressed = self.root / "compressed"
        compressed.write_bytes(gzip.compress(json.dumps(viewer()).encode()))
        for command in (
            ("map", compressed, "--output", self.root / "heat", "--format", "both"),
            ("card", self.input, "--lang", "ko"),
            ("tactical", "--gameplay-json", self.input, "--output", self.root / "t", "--format", "both"),
            (
                "export-formats",
                "--gameplay-json",
                self.input,
                "--output",
                self.root / "db",
                "--format",
                "sqlite",
            ),
            ("session", self.input, "-o", self.root / "pack"),
        ):
            code, out, error = run(*command)
            self.assertEqual((code, error), (0, ""))
            self.assertNotIn(CANARY, out)
        self.assertTrue((self.root / "heat.svg").is_file())
        self.assertTrue((self.root / "t.md").is_file())
        self.assertEqual(run("card", self.input, "--output", self.input)[0], 2)
        with patch.object(os, "replace", side_effect=OSError(CANARY)):
            code, out, error = run("card", self.input, "--output", self.root / "card.md")
        self.assertEqual(code, 4)
        self.assertNotIn(CANARY, out + error)
        compressed.write_bytes(b'{"events":[NaN]}')
        self.assertEqual(run("map", compressed)[0], 2)
