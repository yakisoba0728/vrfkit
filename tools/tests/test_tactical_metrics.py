"""Invented death ledgers and engagement streams. No replay corpus needed."""
from __future__ import annotations

import hashlib
import json
import os
from unittest import mock

from support import TempDirTestCase, run_cli
import tactical_metrics as tool

SECRET = "PRIVATE_PLAYER_8349#Riot"
REPLAY = "private_replay_canary.vrf"
PUUID = "66778899-1111-2222-3333-aabbccddeeff"


def team(p):
    return "Blue" if p <= 5 else "Red"


def base(n=0, **changes):
    r = dict(round_number=n, start_ms=101, native_start_ms=100, buy_end_ms=200,
             post_round_ms=30000, result="elimination", winning_team="Blue", winning_role="attacker",
             attacker_team="Blue", plant_ms=None, plant_site=None, defuse_ms=None)
    return {**r, **changes}


def game(*events, rounds=None):
    players = [dict(actor_net_guid=p, team=team(p), name=SECRET, puuid=PUUID) for p in range(1, 11)]
    doc = dict(schema_version=1, players=players, rounds=[base()] if rounds is None else rounds,
               deaths=[], kill_data=[], awarded=[], filename=REPLAY, counts={"deaths": len(events)},
               coverage=dict(block_verdict="passed", kill_data_supported=True, team_reports_supported=True,
                             partial_rows=0, decode_errors=0, unknown_events=0))
    for i, (k, v, t) in enumerate(events):
        def identity(p):
            return dict(player_state_ref=p, status="resolved", pawn_ref=p + 100)
        doc["deaths"].append(dict(event_row_ordinal=i, time_ms=t, round_number=0, round_status="resolved",
                                  observation_index=i, kill_data_status="matched", kill_data_candidates=1,
                                  replication_lag_ms=5, killer=identity(k), victim=identity(v)))
        doc["kill_data"].append(dict(matched_death=i, round_number=0, actor_net_guid=k, victim_ref=v,
                                     time_ms=t + 5, damage_region=1, damage_taken=110, assisting_players=[],
                                     candidate_deaths=1, revises=None))
    return doc


def hit(k=1, v=6, t=500, *, i=0, amount=80, region=1, assists=(), fatal=True):
    return dict(round_number=0, time_ms=t, death_ms=t, damage_row_ordinal=i,
                damager=k, killer=k, victim=v, victim_character=v + 100, killer_character=k + 100,
                damage_taken=amount, damage_dealt=999, regional_damage=region, enemy_damage=team(k) != team(v),
                enemy_kill=team(k) != team(v), live_damage=True, live_kill=fatal, fatal=fatal,
                assists=[dict(player_state_net_guid=p, confirmed=True) for p in assists])


def detail(hits, **changes):
    lineup = [dict(player_state_net_guid=p, team={"name": team(p)}, body={"character_net_guid": p + 100})
              for p in range(1, 11)]
    deaths = [h for h in hits if h["live_kill"]]
    enemies = [h for h in deaths if h["enemy_kill"]]
    first = min(enemies, key=lambda h: h["death_ms"], default={})
    r = base(has_played_result=True, score_award=False, players_at_buy_end=lineup,
             unlinked_live_death=False, live_deaths=len(deaths), live_enemy_kills=len(enemies),
             opening_killer=first.get("killer"), opening_victim=first.get("victim"),
             life_changes=[], last_player_gap=None, last_player_windows=[], trades=0)
    return {**r, **changes}


def publish(path, rounds, contacts, trades=(), size=10):
    path.mkdir()
    roster = [dict(player_state_net_guid=p, team=team(p), name=SECRET) for p in range(1, size + 1)]
    doc = dict(schema_version=1, players=roster, rounds=rounds, awarded_unplayed=0, filename=REPLAY)
    (path / "match.json").write_text(json.dumps(doc), encoding="utf-8")
    counts = {}
    for name, items in (("rounds", rounds), ("trades", trades), ("contacts", contacts)):
        counts[name] = len(items)
        (path / f"{name}.ndjson").write_text("".join(json.dumps(r) + "\n" for r in items), encoding="utf-8")
    hashes = {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in path.iterdir()}
    receipt = dict(schema_version=1, counts=counts, output_sha256=hashes, trade_window_ms=5000)
    (path / "receipt.json").write_text(json.dumps(receipt), encoding="utf-8")
    return path


class LedgerTests(TempDirTestCase):
    def test_empty(self):
        m = tool.gameplay(game(rounds=[]))
        self.assert_fields(m["rounds"], observed=0, eligible=0, unknown=0, excluded=0)
        self.assertIsNone(m["players"][0]["kast"]["pct"])

    def test_player_ids_follow_source_slots_even_if_unsorted(self):
        doc = game((1, 6, 500))
        doc["players"].reverse()
        match = tool.gameplay(doc)
        self.assert_fields(match["players"][0], id="P1", team="T2")
        self.assert_fields(match["players"][-1]["opening"]["all"], fk=1)

    def test_compact_report_does_not_infer_kast_or_adr(self):
        report = dict(players=[dict(player_state_net_guid=1, team="Blue")],
                      rounds=[base(has_played_result=True)], awarded_unplayed=0)
        out = tool.report_metrics(report)
        self.assert_fields(out["teams"][0]["sides"]["attack"], eligible=1, observed=1)
        self.assert_fields(out["players"][0]["kast"], eligible=0, pct=None)
        self.assert_fields(out["players"][0]["adr"], eligible=0, value=None)

    def test_unknown_and_awarded(self):
        d = game(rounds=[base(), base(1, result=None), base(2, result="surrendered")])
        d["awarded"] = [dict(round_number=3, result="surrendered")]
        self.assert_fields(tool.gameplay(d)["rounds"], observed=1, eligible=1, unknown=1, excluded=2)

    def test_missing_start_confirmation(self):
        for value in (None, 50, 102):
            self.assertEqual(tool.gameplay(game(rounds=[base(native_start_ms=value)]))["rounds"]["unknown"], 1)

    def test_no_silent_survival(self):
        m = tool.gameplay(game((1, 6, 500)))
        self.assert_fields(m["players"][1]["kast"], eligible=0, unknown=1, pct=None)
        self.assert_fields(m["teams"][0]["kast"], eligible=1, unknown=4)
        self.assert_fields(m["players"][5]["kast"], observed=0, eligible=1, pct=0)

    def test_kast_union_assist(self):
        d = game((1, 6, 500), (2, 7, 800))
        d["kill_data"][0]["assisting_players"] = [2]
        kast = tool.gameplay(d)["players"][1]["kast"]
        self.assert_fields(kast, observed=1, eligible=1, pct=100)
        self.assertEqual([v["observed"] for v in kast["breakdown"].values()], [1, 1, 1, 0])

    def test_trade_limit(self):
        for delay, expected in ((0, 0), (1, 1), (5000, 1), (5001, 0)):
            m = tool.gameplay(game((1, 6, 500), (7, 1, 500 + delay)))
            kast = m["players"][5]["kast"]
            self.assertEqual(kast["breakdown"]["T"]["observed"], expected)
            self.assertEqual(kast["observed"], expected)

    def test_trade_only_latest(self):
        m = tool.gameplay(game((1, 6, 500), (1, 7, 700), (8, 1, 800)))
        self.assertEqual([m["players"][p]["kast"]["breakdown"]["T"]["observed"] for p in (5, 6)], [0, 1])

    def test_trade_ambiguous(self):
        m = tool.gameplay(game((1, 6, 500), (1, 7, 500), (8, 1, 800)))
        self.assert_fields(m["players"][5]["kast"]["breakdown"]["T"], unknown=1, observed=0)

    def test_trade_body_change(self):
        d = game((1, 6, 500), (7, 1, 1500))
        d["deaths"][1]["victim"]["pawn_ref"] = 500
        self.assert_fields(tool.gameplay(d)["players"][5]["kast"], unknown=1, observed=0)

    def test_unmatched_opening(self):
        d = game((1, 6, 500), (2, 7, 600))
        d["deaths"][0]["observation_index"] = None
        m = tool.gameplay(d)
        self.assert_fields(m["teams"][0]["opening"]["all"], unknown=1, fk=0, fd=0, fk_pct=None)
        self.assert_fields(m["players"][1]["kast"], observed=1)
        self.assert_fields(m["players"][1]["multi_kills"], unknown=1)

    def test_bad_reverse_link(self):
        d = game((1, 6, 500))
        d["kill_data"][0]["matched_death"] = 3
        self.assert_fields(tool.gameplay(d)["players"][0]["kast"], observed=0, unknown=1)

    def test_ambiguous_match_or_lag(self):
        for key, value in (("kill_data_candidates", 2), ("replication_lag_ms", 51)):
            d = game((1, 6, 500))
            d["deaths"][0][key] = value
            self.assert_fields(tool.gameplay(d)["players"][0]["kast"], observed=0, unknown=1)

    def test_source_loss(self):
        d = game((1, 6, 500))
        d["coverage"]["decode_errors"] = 1
        self.assert_fields(tool.gameplay(d)["teams"][0]["opening"]["all"], eligible=0, unknown=1)

    def test_clock_order(self):
        m = tool.gameplay(game((7, 2, 2000), (1, 6, 500)))
        self.assert_fields(m["teams"][0]["opening"]["attack"], fk=1, fd=0, fk_pct=100)
        self.assert_fields(m["players"][5]["opening"]["defense"], fk=0, fd=1, fk_pct=0)
        self.assert_fields(m["players"][0]["opening"]["defense"], eligible=0, excluded=1)

    def test_simultaneous_opening(self):
        m = tool.gameplay(game((7, 2, 500), (1, 6, 500)))
        self.assert_fields(m["teams"][0]["opening"]["all"], unknown=1, fk=0, fd=0)

    def test_duplicate_death_rejected(self):
        d = game((1, 6, 500), (2, 7, 700))
        d["deaths"][1]["event_row_ordinal"] = 0
        with self.assertRaises(ValueError):
            tool.gameplay(d)

    def test_friendly_and_after_round(self):
        m = tool.gameplay(game((1, 2, 500), (6, 1, 700), (6, 3, 30001)))
        self.assert_fields(m["teams"][1]["opening"]["all"], fk=1, fd=0)
        self.assertEqual(m["players"][5]["multi_kills"]["2K"], 0)

    def test_fatal_only(self):
        p = tool.gameplay(game((1, 6, 500)))["players"][0]
        self.assert_fields(p["adr"], value=None, unknown=1)
        self.assertIsNone(p["hs"]["pct"])
        self.assert_fields(p["fatal_hs"], observed=1, eligible=1, pct=100)

    def test_no_clutch_from_deaths_alone(self):
        m = tool.gameplay(game(*[(1, i, i * 1000) for i in range(6, 10)]))
        self.assert_fields(m["teams"][1]["clutches"], eligible=0, unknown=1)

    def test_multikill_distribution(self):
        for n, name in ((2, "2K"), (3, "3K"), (4, "4K"), (5, "5K+"), (6, "5K+")):
            m = tool.gameplay(game(*[(1, 6 + i % 5, 1000 + i) for i in range(n)]))
            for row in (m["teams"][0], m["players"][0]):
                self.assertEqual(row["multi_kills"][name], 1)
                self.assertEqual(row["kast"]["breakdown"]["K"]["observed"], 1)


class ReportTests(TempDirTestCase):
    def analyze(self, contacts, *, size=10, trades=(), **changes):
        r = detail(contacts, **changes)
        return tool.match_report(publish(self.tmp() / "report", [r], contacts, trades, size))

    def test_actual_producer(self):
        import match_report
        import tactical_export
        root = self.tmp()
        out = root / "report"
        match_report.extract(tactical_export.fixture(root), out)
        m = tool.match_report(out)
        self.assertEqual(m["rounds"]["eligible"], 1)
        self.assert_fields(m["players"][0]["adr"], value=80)
        self.assert_fields(m["players"][0]["opening"]["attack"], fk=1)
        self.assert_fields(m["players"][2]["kast"]["breakdown"]["A"], observed=1)
        self.assert_fields(m["players"][3]["kast"]["breakdown"]["A"], observed=0)
        self.assert_fields(m["players"][2]["adr"], value=None, unknown=1)
        self.assert_fields(m["players"][0]["clutches"], unknown=1)

    def test_survival_and_assist(self):
        m = self.analyze([hit(assists=[2]), hit(7, 2, 1000, i=1)])
        self.assert_fields(m["players"][1]["kast"], observed=1, eligible=1)
        self.assert_fields(m["players"][1]["kast"]["breakdown"]["A"], observed=1)
        self.assert_fields(m["players"][2]["kast"]["breakdown"]["S"], observed=1)
        self.assert_fields(m["players"][5]["kast"], observed=0, eligible=1)
        self.assert_fields(m["teams"][1]["kast"], observed=4, eligible=5, pct=80)

    def test_unconfirmed_assist(self):
        h = hit(assists=[2])
        h["assists"][0]["confirmed"] = False
        m = self.analyze([h, hit(7, 2, 1000, i=1)])
        self.assert_fields(m["players"][1]["kast"], unknown=1, observed=0)

    def test_report_trade(self):
        trade = dict(round_number=0, first_damage_row_ordinal=0, reply_damage_row_ordinal=1,
                     lost_player=6, traded_player=1, reply_player=7, delay_ms=5000)
        path = publish(self.tmp() / "report", [detail([hit(), hit(7, 1, 5500, i=1)], trades=1)],
                       [hit(), hit(7, 1, 5500, i=1)], [trade])
        self.assert_fields(tool.match_report(path)["players"][5]["kast"]["breakdown"]["T"], observed=1)

    def test_damage_and_hit_regions(self):
        hits = [hit(fatal=False, amount=30), hit(region=2, i=1), hit(2, 7, 700, i=2, region=5, amount=40)]
        m = self.analyze(hits)
        self.assert_fields(m["players"][0]["adr"], value=110, observed=110, eligible=1)
        self.assert_fields(m["players"][0]["hs"], observed=1, eligible=2, pct=50)
        self.assert_fields(m["teams"][0]["adr"], value=150)
        self.assert_fields(m["teams"][0]["hs"], observed=1, eligible=2, unknown=1)
        self.assert_fields(m["players"][2]["adr"], value=0, eligible=1)

    def test_adr_measured_rounds(self):
        hits = [hit(), dict(hit(i=1, amount=40), round_number=1)]
        rounds = [detail(hits[:1]), detail(hits[1:], round_number=1), detail([], round_number=2)]
        m = tool.match_report(publish(self.tmp() / "report", rounds, hits))
        self.assert_fields(m["players"][0]["adr"], value=60, eligible=2, unknown=1)

    def test_side_switch_and_duel_denominator(self):
        first = hit()
        second = dict(hit(6, 1, i=1), round_number=1)
        third = dict(hit(2, 7, i=2), round_number=2)
        rounds = [detail([first]), detail([second], round_number=1, attacker_team="Red", winning_role="defender"),
                  detail([third], round_number=2)]
        m = tool.match_report(publish(self.tmp() / "report", rounds, [first, second, third]))
        opening = m["players"][0]["opening"]
        self.assert_fields(opening["all"], eligible=3, fk=1, fd=1, fk_pct=50)
        self.assert_fields(opening["attack"], fk=1, fd=0, fk_pct=100)
        self.assert_fields(opening["defense"], fk=0, fd=1, fk_pct=0)

    def test_unbounded(self):
        m = self.analyze([hit()], buy_end_ms=None)
        self.assert_fields(m["players"][0]["adr"], unknown=1, value=None)
        self.assert_fields(m["players"][0]["kast"], unknown=1, pct=None)

    def test_unlinked_death(self):
        m = self.analyze([hit()], unlinked_live_death=True)
        self.assert_fields(m["players"][0]["opening"]["all"], unknown=1)
        self.assert_fields(m["players"][1]["kast"], unknown=1, pct=None)

    def clutch(self, size=5, **changes):
        events = [(5, i) for i in range(6 + size, 11)] + [(6, i) for i in range(1, 5)]
        hits = [hit(k, v, 500 + i, i=i) for i, (k, v) in enumerate(events)]
        window = dict(player_state_net_guid=5, team="Blue", start_ms=hits[-1]["death_ms"],
                      opponents_at_start=list(range(6, 6 + size)))
        windows = [window]
        if size == 1:
            windows.append(dict(player_state_net_guid=6, team="Red", start_ms=503,
                                opponents_at_start=list(range(1, 6))))
        return self.analyze(hits, last_player_windows=windows, **changes)

    def test_clutch_sizes(self):
        for i in range(1, 6):
            m = self.clutch(i)
            for row in (m["teams"][0], m["players"][4]):
                self.assert_fields(row["clutches"][f"1v{i}"], attempts=1, wins=1, pct=100)
            self.assertEqual(m["players"][0]["clutches"]["observed"], 0)

    def test_clutch_loss(self):
        m = self.clutch(winning_team="Red", winning_role="defender")
        self.assert_fields(m["players"][4]["clutches"]["1v5"], attempts=1, wins=0, pct=0)

    def test_unknown_winner_keeps_attempt(self):
        m = self.clutch(winning_team=None, winning_role=None)
        self.assert_fields(m["players"][4]["clutches"]["1v5"], attempts=1, wins=0, pct=None, unknown=1)

    def test_life_gap(self):
        for key in ("life_sequence", "temporary_death", "body_change", "team_change", "unlinked_death"):
            m = self.clutch(last_player_gap=key)
            self.assert_fields(m["players"][4]["clutches"], eligible=0, unknown=1)

    def test_revival(self):
        m = self.clutch(life_changes=[dict(function="Raise")])
        self.assert_fields(m["players"][4]["clutches"], unknown=1, observed=0)

    def test_spare_slot(self):
        m = self.analyze([hit()], size=11)
        self.assert_fields(m["teams"][0]["clutches"], unknown=1, observed=0)

    def test_bogus_window(self):
        window = dict(player_state_net_guid=5, team="Blue", start_ms=500, opponents_at_start=[7])
        m = self.analyze([hit()], last_player_windows=[window])
        self.assert_fields(m["teams"][0]["clutches"], unknown=1, observed=0)

    def test_missing_window(self):
        hits = [hit(6, i, i * 1000, i=i) for i in range(1, 5)]
        m = self.analyze(hits)
        self.assert_fields(m["teams"][0]["clutches"], eligible=0, unknown=1)

    def test_verified_site(self):
        m = self.analyze([hit()], plant_ms=600, site_source="both", observed_site_index=2, plant_site=2)
        self.assert_fields(m["teams"][0]["sites"]["C"]["post_plant"], eligible=1, pct=100)
        self.assert_fields(m["teams"][1]["sites"]["C"]["defense"], eligible=1, pct=0)

    def test_site_disagreement(self):
        m = self.analyze([hit()], plant_ms=600, site_source="rpc", observed_site_index=1,
                         plant_site=1, site_agrees_with_destination=False)
        self.assert_fields(m["teams"][0]["sites"]["B"]["attack"], eligible=0, unknown=1)


class ObjectiveTests(TempDirTestCase):
    def test_retake(self):
        r = base(result="defuse", plant_ms=700, defuse_ms=2100, plant_site=0, plant_site_source="plant_rpc",
                 winning_team="Red", winning_role="defender")
        attack, defense = tool.gameplay(game(rounds=[r]))["teams"]
        self.assert_fields(attack["sites"]["A"]["attack"], pct=0, eligible=1)
        self.assert_fields(defense["sites"]["A"]["retake"], pct=100, eligible=1)
        self.assert_fields(defense["sites"]["B"]["retake"], excluded=1, eligible=0)

    def test_missing_defuse(self):
        r = base(result="defuse", plant_ms=700, plant_site=1, plant_site_source="timed_bomb",
                 winning_team="Red", winning_role="defender")
        defense = tool.gameplay(game(rounds=[r]))["teams"][1]
        self.assert_fields(defense["sites"]["B"]["retake"], pct=None, unknown=1)

    def test_late_defuse_and_conflict(self):
        r = base(result="defuse", plant_ms=700, defuse_ms=30005, plant_site=1, plant_site_source="timed_bomb",
                 winning_team="Red", winning_role="defender")
        for changes, expected in (({}, 100), (dict(explode_ms=25000), None),
                                  (dict(next_open_ms=30004), None), (dict(defuse_ms=699), None)):
            m = tool.gameplay(game(rounds=[dict(r, **changes)]))
            self.assertEqual(m["teams"][1]["sites"]["B"]["retake"]["pct"], expected)

    def test_omitted_site_and_no_plant(self):
        r = base(plant_site_source="omitted_default", plant_site=0, plant_ms=2000)
        attack = tool.gameplay(game(rounds=[r, base(1)]))["teams"][0]
        self.assert_fields(attack["sites"]["A"]["post_plant"], eligible=0, unknown=1, excluded=1)

    def test_tier_boundaries(self):
        for value, tier in ((800, "pistol"), (1499, "eco"), (1500, "half_force"),
                            (3899, "half_force"), (3900, "full_buy")):
            snapshots = [dict(player_state_net_guid=p, start_money=800 if tier == "pistol" else 5000,
                              start_loadout_value=value) for p in range(1, 6)]
            r = base(starting_economy=snapshots, pistol_round=tier == "pistol")
            m = tool.gameplay(game(rounds=[r]))
            blue, red = m["teams"]
            self.assert_fields(blue["economy"][tier], eligible=1, pct=100)
            self.assert_fields(red["economy"][tier], unknown=1, pct=None)
            self.assert_fields(m["players"][4]["economy"][tier], eligible=1, pct=100)

    def test_partial_and_absent_buys(self):
        snapshots = [dict(player_state_net_guid=p, start_money=800, start_loadout_value=800) for p in range(1, 6)]
        snapshots[2]["start_money"] = None
        r = base(starting_economy=snapshots, pistol_round=True)
        m = tool.gameplay(game(rounds=[r, base(1)]))
        self.assert_fields(m["teams"][0]["economy"]["pistol"], eligible=0, unknown=2)


class CliTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()
        self.path = self.root / (SECRET + ".json")
        self.path.write_text(json.dumps(game((1, 6, 500))), encoding="utf-8")
        self.output = self.root / "result.json"

    def test_both_and_mixed_inputs(self):
        report = publish(self.root / "report", [detail([hit()])], [hit()])
        code, out, err = run_cli(tool.main, "--gameplay-json", self.path, "--match-report", report,
                                 "--gameplay-json", self.path, "--match-report", report,
                                 "--format", "both", "--output", self.output)
        self.assertEqual((code, out, err), (0, "", ""))
        data = self.output.read_text(encoding="utf-8")
        md = self.output.with_suffix(".md").read_text(encoding="utf-8")
        for canary in (SECRET, str(self.root), PUUID, REPLAY, "actor_net_guid", "Blue", "Red"):
            self.assertNotIn(canary, data + md + err)
        doc = json.loads(data)
        self.assert_fields(doc, schema="vrfkit.tactical_metrics", schema_version=1)
        self.assertEqual([m["source"] for m in doc["matches"]], ["gameplay", "match_report"] * 2)
        self.assertIn("KAST", md)

    def test_bad_arguments_private(self):
        with self.assert_cli_rejected() as err:
            run_cli(tool.main, "--gameplay-json", self.path, "--format", SECRET, "--output", self.output)
        self.assertNotIn(SECRET, err.getvalue())

    def test_no_input(self):
        with self.assert_cli_rejected():
            run_cli(tool.main, "--output", self.output)

    def test_read_errors_private(self):
        self.output.write_bytes(b"prior")
        for data in (None, "{", '{"players": [], "players": []}', '{"players": NaN}', "[]", SECRET):
            if data is None:
                self.path.unlink()
            else:
                self.path.write_text(data, encoding="utf-8")
            code, out, err = run_cli(tool.main, "--gameplay-json", self.path, "--output", self.output)
            self.assertEqual((code, out), (1, ""))
            self.assertNotIn(SECRET, err)
            self.assertNotIn(str(self.root), err)
            self.assertEqual(self.output.read_bytes(), b"prior")

    def test_input_protection(self):
        original = self.path.read_bytes()
        self.assertEqual(run_cli(tool.main, "--gameplay-json", self.path, "--output", self.path)[0], 1)
        self.assertEqual(self.path.read_bytes(), original)

    def test_single_markdown(self):
        result = run_cli(tool.main, "--gameplay-json", self.path, "--output", self.output, "--format", "markdown")
        self.assertEqual(result, (0, "", ""))
        self.assertIn("| KAST | ADR | HS |", self.output.read_text(encoding="utf-8"))

    def test_stream_integrity(self):
        report = publish(self.root / "report", [detail([hit()])], [hit()])
        (report / "contacts.ndjson").write_bytes(b"")
        self.assertEqual(run_cli(tool.main, "--match-report", report, "--output", self.output)[0], 1)
        self.assertFalse(self.output.exists())

    def test_replace_failure(self):
        self.output.write_bytes(b"old")
        with mock.patch("os.replace", side_effect=OSError(SECRET)):
            code, _, err = run_cli(tool.main, "--gameplay-json", self.path, "--output", self.output)
        self.assertEqual(code, 1)
        self.assertNotIn(SECRET, err)
        self.assertEqual(self.output.read_bytes(), b"old")
        self.assertEqual(set(self.root.iterdir()), {self.path, self.output})

    def test_second_replace_rollback(self):
        md = self.output.with_suffix(".md")
        self.output.write_bytes(b"old")
        md.write_bytes(b"notes")
        replace = os.replace

        def fail_second(source, target):
            if target == md:
                raise OSError(SECRET)
            replace(source, target)

        with mock.patch("os.replace", side_effect=fail_second):
            code, _, err = run_cli(tool.main, "--gameplay-json", self.path, "--format", "both",
                                   "--output", self.output)
        self.assertEqual(code, 1)
        self.assertNotIn(SECRET, err)
        self.assertEqual((self.output.read_bytes(), md.read_bytes()), (b"old", b"notes"))
        self.assertEqual(set(self.root.iterdir()), {self.path, self.output, md})
