"""Synthetic gameplay and report fixtures only. No Arrow or archive required."""
import io
import json
import unittest
from unittest import mock

from support import TempDirTestCase, run_cli
import match_summary_card as card

SECRET = "PrivateName#1234"
UUID = "d68cbe92-0fdc-4eb6-82a6-7a9667507ae2"
PUUID = "O92fSecretAccountOpaqueToken"
PATH = "/home/replay-user/private-match.vrf"
XSS = """</td><script>alert("leak")</script>&'"""
VANDAL = "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C"


def gameplay():
    return {
        "schema_version": 1, "replay_build": PATH, "filename": PATH,
        "players": [
            dict(actor_net_guid=30101, team="Blue", agent="Jett", character_net_guids=[40202, 40204],
                 subject=PUUID, riot_id=SECRET, name=XSS),
            dict(actor_net_guid=30102, team="Red", character_net_guid=40206, id=UUID),
            dict(actor_net_guid=30103, team="Blue"),
        ],
        "rounds": [
            dict(round_number=0, attacker_team="Blue", winning_team="Red", result="defuse",
                 plant_site=0, plant_ms=20000, planter_guid=40202, defuse_ms=61000, defuser_guid=40206),
            dict(round_number=1, winning_team="Blue", result="elimination"),
        ],
        "deaths": [
            dict(round_number=0, time_ms=27000, killer={"player_state_ref": 30102},
                 victim={"player_state_ref": 30101}, trade=True),
            dict(round_number=0, time_ms=13000, killer={"player_state_ref": 30101},
                 victim={"player_state_ref": 30102}, kill_data_status="matched", observation_index=0),
        ],
        "kill_data": [dict(weapon="Vandal", headshot=True, assisting_players=[30103]),
                      dict(weapon="Phantom", assisting_players=[30102])],
        "awarded": [dict(round_number=2, winning_team="Red", result="surrendered")],
    }


class ProjectionTests(TempDirTestCase):
    def setUp(self):
        self.doc = gameplay()

    def build(self):
        return card.build_card(self.doc)

    def test_native_deaths_use_roster_slots_and_matched_assists(self):
        one, two, three = self.build()["players"]
        self.assert_fields(one, player="Player 1", team="Blue", side="attacker", agent="Jett",
                           kills=1, deaths=1, kd=1, plants=1, first_bloods=1)
        self.assert_fields(two, side="defender", defuses=1)
        self.assertEqual(three["assists"], 1)
        self.assertNotEqual(two["assists"], 1)

    def test_interleaved_events_and_markers(self):
        events = self.build()["rounds"][0]["events"]
        self.assertEqual([e["kind"] for e in events], ["kill", "plant", "kill", "defuse"])
        self.assert_fields(events[0], killer=1, victim=2, headshot=True, weapon="Vandal")
        self.assert_fields(events[1], player=1, site="A")
        self.assertTrue(events[2]["trade"])

    def test_ambiguous_observation_never_used(self):
        self.doc["deaths"][1].update(kill_data_status="ambiguous")
        event = self.build()["rounds"][0]["events"][0]
        self.assert_fields(event, weapon=None, headshot=False)

    def test_damage_region_alone_is_unverified(self):
        self.doc["kill_data"][0] = {"damage_region": 1}
        self.assertFalse(self.build()["rounds"][0]["events"][0]["headshot"])

    def test_self_or_friendly_death_does_not_consume_first_blood(self):
        for victim in (30101, 30103):
            self.doc["deaths"][1]["victim"]["player_state_ref"] = victim
            players = self.build()["players"]
            self.assertEqual(players[1]["first_bloods"], 1)
            self.assertIsNone(players[2]["assists"])

    def test_zero_assists_only_when_every_death_is_linked(self):
        self.doc["deaths"].pop(0)
        self.doc["kill_data"][0]["matched_death"] = 0
        self.assertEqual(self.build()["players"][0]["assists"], 0)
        self.doc["kill_data"][0]["matched_death"] = None
        self.assertTrue(all(p["assists"] is None for p in self.build()["players"]))

    def test_unresolved_status_suppresses_stale_reference(self):
        self.doc["deaths"][1]["killer"]["status"] = "ambiguous_player_state"
        self.assertIsNone(self.build()["rounds"][0]["events"][0]["killer"])

    def test_tied_kills_do_not_choose_an_opener(self):
        self.doc["deaths"][0]["time_ms"] = 13000
        self.assertFalse(any(p["first_bloods"] for p in self.build()["players"]))

    def test_first_blood_respects_round_window(self):
        self.doc["rounds"][0].update(buy_end_ms=14000, post_round_ms=30000)
        self.assertEqual(self.build()["players"][1]["first_bloods"], 1)

    def test_observed_counts_can_be_zero(self):
        self.doc["deaths"].pop(0)
        self.assert_fields(self.build()["players"][1], kills=0, deaths=1, kd=0)

    def test_never_fall_back_from_unresolved_identity_to_pawn(self):
        self.doc["deaths"][1]["killer"] = {"pawn_ref": 40202, "player_state_ref": None}
        self.assertIsNone(self.build()["rounds"][0]["events"][0]["killer"])

    def test_conflicting_body_does_not_get_plant(self):
        self.doc["players"][2]["character_net_guid"] = 40202
        self.assertIsNone(self.build()["rounds"][0]["events"][1]["player"])

    def test_unplaced_deaths_not_joined_on_missing_round(self):
        self.doc["rounds"][0]["round_number"] = None
        self.doc["deaths"][0]["round_number"] = None
        self.assertEqual(len(self.build()["unplaced"]), 2)

    def test_no_guess_for_duplicate_round_numbers(self):
        self.doc["rounds"][1]["round_number"] = 0
        self.assertEqual(len(self.build()["unplaced"]), 2)

    def test_started_awards_unknown_and_unstarted_awards(self):
        self.doc["rounds"].extend([dict(winning_team="Blue", result="surrendered"),
                                   dict(winning_team="Red", result="elimination", has_played_result=False),
                                   dict(winning_team="Blue", score_award=True)])
        result = self.build()
        self.assertEqual(result["confirmed"], {"Blue": 1, "Red": 1})
        self.assertEqual(result["awarded"], {"Blue": 2, "Red": 1, "unknown": 0})
        self.assertEqual(result["unknown"], 1)

    def test_awards_without_team_are_separate(self):
        self.doc.pop("awarded")
        self.doc.update(awarded_unplayed=5, score_awards=6, started_awards=1)
        self.doc["rounds"][0].update(result="surrendered", score_award=True)
        self.assertEqual(self.build()["awarded"], {"Blue": 0, "Red": 1, "unknown": 5})

    def test_overtime_and_time_expiry(self):
        self.doc["rounds"] = [dict(round_number=i, result="time_expired", winning_team="Blue")
                              for i in range(26)]
        result = self.build()
        self.assertEqual([r["phase"] for r in result["rounds"]], [0]*12 + [1]*12 + [2]*2)
        self.assertIn("Overtime \u00b7 W(T) W(T)", card.render(result))

    def test_short_halves_from_switch(self):
        self.doc["rounds"] = [dict(round_number=i, switch_events=int(i == 3)) for i in range(9)]
        self.assertEqual([r["phase"] for r in self.build()["rounds"]], [0]*4 + [1]*4 + [2])

    def test_zero_deaths_and_sparse_fields(self):
        result = card.build_card({"players": [dict(kills=4, deaths=0), {}]})
        first, second = result["players"]
        self.assertIsNone(first["kd"])
        self.assertIsNone(second["kills"])
        self.assertIsNone(second["damage"])
        self.assertIn("unavailable", card.render(result))

    def test_last_score_wins_even_if_zero(self):
        self.doc["players"][0].update(last_kills=0, live_enemy_kills=8, last_deaths=3,
                                      confirmed_assists=2, enemy_damage_taken_by_targets=133.5)
        self.assert_fields(self.build()["players"][0], kills=0, deaths=3, assists=2, kd=0, damage=133.5)

    def test_site_without_time_and_detonation(self):
        self.doc["rounds"][1].update(plant_site=2, result="detonate", explode_ms=180000)
        self.assertIn("Plant C\n- 03:00 Detonation C", card.render(self.build()))

    def test_missing_site_is_not_default_a(self):
        self.doc["rounds"][0].pop("plant_site")
        self.assertIsNone(self.build()["rounds"][0]["events"][1]["site"])

    def test_standalone_report_opening_pair(self):
        self.doc.pop("deaths")
        self.doc["rounds"][0].update(opening_killer=30101, opening_victim=30102, opening_death_ms=1000)
        self.assert_fields(self.build()["rounds"][0]["events"][0], killer=1, victim=2, time_ms=1000)


class RendererTests(unittest.TestCase):
    def test_markdown(self):
        text = card.render(card.build_card(gameplay()))
        for fragment in ("# Match summary", "| Player | Team |", "L(D) W(E)", "Player 1 \u2192 Player 2",
                         "Vandal \u00b7 Headshot", "Trade", "Credits \u00b7 unavailable"):
            self.assertIn(fragment, text)

    def test_korean(self):
        for fmt in ("markdown", "html", "ansi", "json"):
            with self.subTest(fmt=fmt):
                text = card.render(card.build_card(gameplay(), "ko"), fmt)
                self.assertIn("\uacbd\uae30 \uc694\uc57d", text)
                self.assertIn("\ud50c\ub808\uc774\uc5b4 1", text)
                if fmt != "json":
                    for label in ("\uc810\uc218\ud310", "\uc804\ubc18", "\ud574\uccb4", "\uc124\uce58", "\uacbd\uc81c", "\uc815\ubcf4 \uc5c6\uc74c", "\ud5e4\ub4dc\uc0f7"):
                        self.assertIn(label, text)

    def test_html_escapes_even_post_projection(self):
        result = card.build_card(gameplay())
        result["players"][0]["agent"] = XSS
        result["rounds"][0]["events"][0]["weapon"] = XSS
        text = card.render(result, "html")
        self.assertEqual(text.count("&lt;script&gt;alert(&quot;leak&quot;)&lt;/script&gt;&amp;&#x27;"), 2)
        self.assertNotIn("<script", text)
        self.assertIn("Killfeed &amp; key events", text)

    def test_html_no_external_assets(self):
        text = card.render(card.build_card(gameplay()), "html")
        self.assertIn("<style>", text)
        self.assertIn("<table>", text)
        self.assertNotRegex(text, r"https?://|src=|href=|<script|<svg")

    def test_ansi_only_for_terminal(self):
        result = card.build_card(gameplay())
        for fmt in ("ansi", "markdown", "html", "json"):
            self.assertEqual("\033[0m" in card.render(result, fmt), fmt == "ansi")

    def test_json_round_trip(self):
        result = card.build_card(gameplay())
        self.assertEqual(json.loads(card.render(result, "json")), result)
        self.assertEqual(result["strips"], {"Half 1": ["L(D)", "W(E)"]})
        self.assertEqual(result["trends"]["credits"], "unavailable")

    def test_privacy_all_formats(self):
        doc = gameplay()
        doc["players"][0].update(agent=SECRET, team=UUID, side=PUUID, damage=PATH, kills=SECRET)
        doc["rounds"][0].update(plant_site=PATH, winning_team=SECRET, result=XSS, credits={"Blue": UUID})
        doc["deaths"][1].update(weapon=XSS, equippable_class=PATH)
        doc["kill_data"][0].update(weapon=SECRET)
        doc["players"][2]["agent"] = "\033[31mINJECT"
        for fmt in ("ansi", "markdown", "html", "json"):
            text = card.render(card.build_card(doc), fmt)
            for canary in (SECRET, UUID, PUUID, PATH, "private-match", "alert", "30101", "40202", "INJECT"):
                self.assertNotIn(canary, text)

    def test_economy_gaps_common_scale_and_zero(self):
        doc = gameplay()
        doc["rounds"][0].update(credits={"Blue": 0, "Red": 1000}, equipment={"Blue": 0, "Red": 0})
        doc["rounds"][1].update(economy={"Blue": {"credits": 500}})
        result = card.build_card(doc)
        self.assertEqual(result["trends"]["credits"]["sparklines"], {"Blue": ".+", "Red": "@?"})
        text = card.render(result)
        self.assertIn("Blue `.+` \u00b7 0 500", text)
        self.assertIn("Red `@?` \u00b7 1000 ?", text)
        self.assertIn("Blue `.?` \u00b7 0 ?", text)
        web = card.render(result, "html")
        self.assertEqual(web.count("<svg"), 4)
        self.assertEqual(web.count("<rect"), 5)

    def test_economy_rows_join_by_team_and_round(self):
        doc = gameplay()
        doc["economy"] = [dict(round_number=1, team="Red", loadout_value=100),
                          dict(round_number=0, team="Blue", credits=800)]
        first, second = card.build_card(doc)["rounds"]
        self.assertEqual(first["economy"]["credits"], {"Blue": 800, "Red": None})
        self.assertEqual(second["economy"]["equipment"], {"Blue": None, "Red": 100})


class CliTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()
        self.source = self.root / (SECRET + ".json")
        self.source.write_text(json.dumps(gameplay()), encoding="utf-8")

    def report(self):
        directory = self.root / "report"
        directory.mkdir()
        players = [dict(player_state_net_guid=43, team="Blue", last_kills=7, last_deaths=4,
                        last_assists=2, opening_kills=1, enemy_damage_taken_by_targets=500.0),
                   dict(player_state_net_guid=63, team="Red")]
        row = dict(round_number=0, has_played_result=True, result="defuse", winning_team="Red",
                   plant_site=1, plant_ms=5000, defuse_ms=30000)
        match = dict(players=players, rounds=[row], awarded_unplayed=2)
        (directory / "match.json").write_text(json.dumps(match), encoding="utf-8")
        row.update(planter_guid=77, players_at_buy_end=[dict(player_state_net_guid=43,
                                                            body=dict(character_net_guid=77))])
        hit = dict(round_number=0, killer=43, victim=63, damage_row_ordinal=0, death_ms=10000,
                   fatal=True, live_kill=True, regional_damage=1, equippable_class=VANDAL)
        streams = dict(rounds=[row], trades=[dict(reply_damage_row_ordinal=0)],
                       contacts=[dict(hit, fatal=False), hit, dict(hit, live_kill=False)])
        for name, rows in streams.items():
            (directory / (name + ".ndjson")).write_text("\n".join(map(json.dumps, rows)), encoding="utf-8")
        return directory

    def test_directory_reads_companion_streams(self):
        code, out, err = run_cli(card.main, self.report(), "--format", "json")
        self.assertEqual((code, err), (0, ""))
        result = json.loads(out)
        self.assert_fields(result["players"][0], kd=1.75, kills=7, assists=2, damage=500, plants=1)
        plant, kill, defuse = result["rounds"][0]["events"]
        self.assert_fields(plant, player=1, kind="plant", site="B")
        self.assert_fields(kill, weapon="Vandal", killer=1, victim=2, headshot=True, trade=True)
        self.assertEqual(defuse["kind"], "defuse")
        self.assertNotIn("/Game/", out)

    def test_mismatched_stream_refused(self):
        directory = self.report()
        (directory / "rounds.ndjson").write_text('{"round_number":3}', encoding="utf-8")
        self.assertEqual(run_cli(card.main, directory)[0], 1)

    def test_directory_without_streams(self):
        (self.root / "match.json").write_bytes(self.source.read_bytes())
        self.assertEqual(run_cli(card.main, self.root), run_cli(card.main, self.source))

    def test_stdin_and_stdout(self):
        with mock.patch("sys.stdin", io.StringIO(self.source.read_text(encoding="utf-8"))):
            code, out, err = run_cli(card.main, "--input", "-", "--lang", "ko")
        self.assertEqual((code, err), (0, ""))
        self.assertIn("# \uacbd\uae30 \uc694\uc57d", out)

    def test_output_only_atomic_utf8(self):
        out = self.root / "sub" / "summary.html"
        with mock.patch.object(card.atomic_io, "atomic_write_text", wraps=card.atomic_io.atomic_write_text) as write:
            self.assertEqual(run_cli(card.main, self.source, "--format", "html", "--lang", "ko",
                                     "--output", out), (0, "", ""))
        write.assert_called_once()
        self.assertIn("\uacbd\uae30 \uc694\uc57d", out.read_text(encoding="utf-8"))

    def test_failed_replace_preserves_existing_output(self):
        out = self.root / "result"
        out.write_bytes(b"old")
        with mock.patch.object(card.atomic_io.os, "replace", side_effect=OSError(PATH)):
            code, stdout, stderr = run_cli(card.main, self.source, "--output", out)
        self.assertEqual((code, stdout), (1, ""))
        self.assertNotIn(PATH, stderr)
        self.assertEqual(out.read_bytes(), b"old")
        self.assertEqual(set(self.root.iterdir()), {self.source, out})

    def test_replay_and_input_protected(self):
        original = self.source.read_bytes()
        for path in (self.source, self.root / "secret.vrf", self.root / "secret.replay"):
            code, stdout, stderr = run_cli(card.main, self.source, "--output", path)
            self.assertEqual((code, stdout), (1, ""))
            self.assertNotIn(str(path), stderr)
        self.assertEqual(self.source.read_bytes(), original)

    def test_protect_directory_inputs(self):
        directory = self.report()
        for name in ("match.json", "contacts.ndjson", "rounds.ndjson", "players.parquet", "receipt.json"):
            self.assertEqual(run_cli(card.main, directory, "--output", directory / name)[0], 1)

    def test_refresh_inside_directory(self):
        directory = self.report()
        output = directory / "card.md"
        for lang in ("ko", "en"):
            self.assertEqual(run_cli(card.main, directory, "--output", output, "--lang", lang), (0, "", ""))
        self.assertIn("Match summary", output.read_text(encoding="utf-8"))

    def test_cli_errors_do_not_echo_args(self):
        for args in (("--lang", SECRET), ("--format", PATH), ("--" + PUUID,), (UUID,)):
            with self.assert_cli_rejected() as errors:
                card.main([str(self.source), *args])
            self.assertIn("Invalid arguments", errors.getvalue())
            self.assertNotIn(SECRET, errors.getvalue())
            self.assertNotIn(args[-1], errors.getvalue())

    def test_invalid_or_missing_file_does_not_leak(self):
        for value in (None, b"\xff", SECRET.encode(), b'{"players":[],"players":[]}',
                      b'{"players":[],"n":NaN}', b'{"rounds":[5]}', b"null", b"{}"):
            if value is None:
                self.source.unlink()
            else:
                self.source.write_bytes(value)
            code, stdout, stderr = run_cli(card.main, self.source)
            self.assertEqual((code, stdout), (1, ""))
            self.assertNotIn(SECRET, stderr)
            self.assertNotIn(str(self.root), stderr)
            self.assertNotIn("Traceback", stderr)


if __name__ == "__main__":
    unittest.main()
