"""Invented producer-shaped inputs. No replays, Arrow or network needed."""
from __future__ import annotations

from contextlib import closing
import csv
import json
import sqlite3
from unittest import mock

from support import TempDirTestCase, run_cli

import export_formats as exporter


PRIVATE = "CanaryName#1234"
UUID = "0cb4cfe7-ec32-45c4-816f-c3f041e37311"
ACTORS = (904321, 811234, 712345)


def gameplay():
    a, b, c = ACTORS
    return {
        "schema_version": 1, "replay": PRIVATE + ".vrf", "replay_build": UUID,
        "players": [{"actor_net_guid": actor, "team": team, "name": PRIVATE, "puuid": UUID}
                    for actor, team in zip(ACTORS, ("Blue", "Red", "Blue"), strict=True)],
        "rounds": [
            {"round_number": 42, "round_ordinal": 0, "start_ms": 10, "buy_end_ms": 20,
             "attacker_team": "Blue", "winning_team": "Red", "winning_role": "defender",
             "result": "defuse", "plant_ms": 70, "plant_site": 0, "defuse_ms": 85},
            {"round_number": 43, "round_ordinal": 1},
        ],
        "deaths": [{"round_number": 42, "time_ms": 30, "observation_index": 0,
                    "killer": {"player_state_ref": a, "status": "resolved"},
                    "victim": {"player_state_ref": b, "status": "resolved"}}],
        "kill_data": [{"matched_death": 0, "assisting_players": [c]}],
    }


def stream(path, rows):
    path.write_text("".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8")


def report(directory):
    directory.mkdir()
    a, b, c = ACTORS
    doc = {"schema_version": 1, "players": [{"player_state_net_guid": key} for key in ACTORS],
           "rounds": gameplay()["rounds"], "counts": {"contacts": 3, "trades": 1}}
    doc["players"][0].update(live_enemy_kills=1, live_deaths=1, confirmed_assists=0, last_kills=9)
    stream(directory / "match.json", [doc])
    stream(directory / "contacts.ndjson", [
        {"fatal": False, "damager": a, "victim": b, "round_number": 42},
        {"fatal": True, "live_kill": True, "enemy_kill": True, "killer": a, "victim": b,
         "round_number": 42, "time_ms": 36, "death_ms": 35, "equippable_class": PRIVATE,
         "assists": [{"confirmed": True, "player_state_net_guid": c},
                     {"confirmed": False, "player_state_net_guid": b}]},
        {"fatal": True, "live_kill": True, "enemy_kill": True, "killer": c, "victim": a,
         "round_number": 42, "death_ms": 40},
    ])
    stream(directory / "trades.ndjson", [{"round_number": 42, "lost_player": b,
                                         "traded_player": a, "reply_player": c, "delay_ms": 5}])
    stream(directory / "economy.ndjson", [{"round_number": 42, "player_state_net_guid": a,
                                          "start_money": 800, "end_money": 0, "subject": UUID}])
    return doc


class ExportTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()
        self.source = self.root / (PRIVATE + ".json")
        self.doc = gameplay()
        self.doc["path"] = str(self.root)
        self.save()
        self.directory = self.root / UUID
        self.report = report(self.directory)
        self.out = self.root / "out"

    def save(self):
        stream(self.source, [self.doc])

    def invoke(self, fmt="sqlite", *, reports=False, sources=None, target=None, success=True):
        option = "--match-report" if reports else "--gameplay-json"
        args = []
        for source in sources or [self.directory if reports else self.source]:
            args.extend((option, source))
        status, stdout, stderr = run_cli(exporter.main, *args, "--format", fmt, "--output", target or self.out)
        self.assertEqual(status, 0 if success else 1, stderr)
        self.assertEqual(stdout, "")
        self.assertEqual(bool(stderr), not success)
        self.check_private(stderr.encode())

    def database(self, **options):
        self.invoke(**options)
        return self.enterContext(closing(sqlite3.connect(self.out)))

    def check_private(self, data):
        for value in (PRIVATE, UUID, str(self.root), "Traceback", ".vrf", "puuid", "guid", "player_state_ref"):
            self.assertNotIn(value.lower().encode(), data.lower())

    def test_schema_and_integrity(self):
        db = self.database(reports=True)
        tables = {r[0] for r in db.execute("SELECT name FROM sqlite_master WHERE type='table'")}
        self.assertEqual(tables, {"matches", "rounds", "players", "kills", "assists", "trades", "plants", "economy"})
        self.assertEqual(db.execute("PRAGMA integrity_check").fetchall(), [("ok",)])
        self.assertEqual(db.execute("PRAGMA foreign_key_check").fetchall(), [])
        self.assertGreaterEqual(len(db.execute("PRAGMA index_list(kills)").fetchall()), 3)

    def test_composite_foreign_keys(self):
        db = self.database()
        db.execute("PRAGMA foreign_keys=ON")
        for column in ("killer_slot", "victim_slot", "round_ordinal", "match_ordinal"):
            with self.subTest(column=column), self.assertRaises(sqlite3.IntegrityError):
                db.execute(f"UPDATE kills SET {column}=999")

    def test_kda_includes_zeroes_and_observed_assists(self):
        db = self.database()
        rows = db.execute("SELECT player_label,kills,deaths,assists FROM v_player_kda ORDER BY player_slot")
        self.assertEqual(rows.fetchall(), [("Player 1", 1, 0, 0), ("Player 2", 0, 1, 0), ("Player 3", 0, 0, 1)])

    def test_kda_excludes_self_and_friendly_kills(self):
        for actor in (ACTORS[0], ACTORS[2]):
            self.doc["deaths"].append({"killer": {"player_state_ref": actor},
                                       "victim": {"player_state_ref": ACTORS[0]}})
        self.save()
        db = self.database()
        self.assertEqual(db.execute("SELECT sum(kills),sum(deaths) FROM v_player_kda").fetchone(), (1, 3))

    def test_report_kda_uses_live_counts_and_confirmed_assists(self):
        db = self.database(reports=True)
        rows = db.execute("SELECT kills,deaths,assists FROM v_player_kda ORDER BY player_slot")
        self.assertEqual(rows.fetchall(), [(1, 1, 0), (0, 1, 0), (1, 0, 1)])

    def test_site_zero_and_win_counts(self):
        self.doc["rounds"][1].update(plant_ms=120, plant_site=0, explode_ms=160,
                                     winning_role="attacker", result="detonate")
        self.save()
        db = self.database()
        self.assertEqual(db.execute("SELECT * FROM v_site_outcomes").fetchall(), [(1, 0, 2, 1, 1, 1, 1)])

    def test_site_observation_and_surrender_are_not_plant_wins(self):
        self.doc["rounds"][0].update(result="surrendered", defuse_ms=None)
        self.doc["rounds"][1].update(plant_site=0, winning_role="attacker", result="elimination")
        self.save()
        db = self.database()
        row = db.execute("SELECT plants,attacker_wins,defender_wins FROM v_site_outcomes").fetchone()
        self.assertEqual(row, (1, 0, 0))

    def test_round_summary_no_join_multiplication(self):
        db = self.database(reports=True)
        rows = db.execute("SELECT round_ordinal,plant_ms,kills,trades FROM v_round_summary ORDER BY round_ordinal")
        self.assertEqual(rows.fetchall(), [(1, 70, 2, 1), (2, None, 0, 0)])

    def test_fatal_contacts_use_death_time(self):
        db = self.database(reports=True)
        rows = db.execute("SELECT kill_ordinal,killer_slot,victim_slot,time_ms FROM kills ORDER BY kill_ordinal")
        self.assertEqual(rows.fetchall(), [(1, 1, 2, 35), (2, 3, 1, 40)])

    def test_trade_roles_and_economy_zero(self):
        db = self.database(reports=True)
        self.assertEqual(db.execute("SELECT * FROM trades").fetchall(), [(1, 1, 1, 2, 1, 3, 5)])
        self.assertEqual(db.execute("SELECT * FROM economy").fetchall(), [(1, 1, 1, 1, 800, 0, None, None, None)])

    def test_extra_plants_and_inline_economy(self):
        (self.directory / "economy.ndjson").unlink()
        self.report["economy"] = [{"round_number": 43, "player_state_net_guid": ACTORS[1], "money_low": 5}]
        stream(self.directory / "match.json", [self.report])
        stream(self.directory / "plants.ndjson", [{"round_number": 43, "plant_site": 1, "plant_ms": 135}])
        db = self.database(reports=True)
        self.assertEqual(db.execute("SELECT round_ordinal,player_slot,money_low FROM economy").fetchone(), (2, 2, 5))
        self.assertEqual(db.execute("SELECT plant_site FROM plants ORDER BY round_ordinal").fetchall(), [(0,), (1,)])

    def test_economy_snapshot_document(self):
        (self.directory / "economy.ndjson").unlink()
        snapshots = [{"round_number": 43, "player_state_net_guid": ACTORS[2], "subject": PRIVATE,
                      "money_low": 100, "start_loadout_value": 300}]
        stream(self.directory / "economy.json", [{"round_snapshots": snapshots, "purchases": [UUID]}])
        db = self.database(reports=True)
        row = db.execute("SELECT round_ordinal,player_slot,money_low,start_loadout_value FROM economy")
        self.assertEqual(row.fetchall(), [(2, 3, 100, 300)])
        self.check_private(self.out.read_bytes())

    def test_conflicting_plant_sources_rejected(self):
        stream(self.directory / "plants.ndjson", [{"round_number": 42, "plant_site": 2}])
        self.invoke(reports=True, success=False)
        self.assertFalse(self.out.exists())

    def test_missing_optional_report_streams(self):
        for path in self.directory.glob("*.ndjson"):
            path.unlink()
        self.report["counts"] = {"contacts": 0, "trades": 0}
        stream(self.directory / "match.json", [self.report])
        db = self.database(reports=True)
        self.assertEqual(db.execute("SELECT sum(kills),sum(trades) FROM v_round_summary").fetchone(), (0, 0))
        self.assertEqual(db.execute("SELECT kills FROM v_player_kda WHERE player_slot=1").fetchone(), (1,))

    def test_multi_game_reset_ids_in_argument_order(self):
        first = self.root / "z.json"
        stream(first, [{"players": [], "rounds": [{}]}])
        db = self.database(sources=[first, self.source, self.source])
        rows = db.execute("SELECT match_ordinal,round_count FROM matches ORDER BY match_ordinal")
        self.assertEqual(rows.fetchall(), [(1, 1), (2, 2), (3, 2)])
        rows = db.execute("SELECT match_ordinal,round_ordinal,killer_slot FROM kills ORDER BY match_ordinal")
        self.assertEqual(rows.fetchall(), [(2, 1, 1), (3, 1, 1)])
        self.assertEqual(db.execute("SELECT sum(kills) FROM v_player_kda").fetchone(), (2,))

    def test_multi_report_isolation(self):
        db = self.database(reports=True, sources=[self.directory] * 2)
        rows = db.execute("SELECT match_ordinal,plants FROM v_site_outcomes ORDER BY match_ordinal")
        self.assertEqual(rows.fetchall(), [(1, 1), (2, 1)])
        self.assertEqual(db.execute("SELECT sum(trades),sum(kills) FROM v_round_summary").fetchone(), (2, 4))

    def test_null_assists_and_absent_economy_preserve_the_fatal_row(self):
        (self.directory / "economy.ndjson").unlink()
        self.report["economy"] = None
        stream(self.directory / "match.json", [self.report])
        file = self.directory / "contacts.ndjson"
        contacts = [json.loads(line) for line in file.read_bytes().splitlines()]
        contacts[1]["assists"] = None
        stream(file, contacts)
        db = self.database(reports=True)
        self.assertEqual(db.execute("SELECT count(*) FROM kills").fetchone(), (2,))
        self.assertEqual(db.execute("SELECT count(*) FROM assists").fetchone(), (0,))
        self.assertEqual(db.execute("SELECT count(*) FROM economy").fetchone(), (0,))

    def test_inline_gameplay_snapshot_uses_session_slots(self):
        self.doc["economy"] = [dict(round_number=42, player_state_net_guid=ACTORS[2],
                                    start_money=None, end_money=0, subject=PRIVATE)]
        self.save()
        db = self.database()
        self.assertEqual(db.execute("SELECT * FROM economy").fetchall(),
                         [(1, 1, 1, 3, None, 0, None, None, None)])

    def test_wrong_economy_build_is_rejected(self):
        (self.directory / "economy.ndjson").unlink()
        self.report["replay_build"] = "one"
        stream(self.directory / "match.json", [self.report])
        stream(self.directory / "economy.json", [dict(build="two", round_snapshots=[])])
        self.invoke(reports=True, success=False)

    def test_self_kill_without_team_cannot_create_assist_credit(self):
        self.doc["players"][0]["team"] = None
        death = self.doc["deaths"][0]
        death["victim"] = death["killer"]
        self.save()
        db = self.database()
        self.assertEqual(db.execute("SELECT sum(kills),sum(deaths),sum(assists) FROM v_player_kda").fetchone(),
                         (0, 1, 0))

    def test_ambiguous_observation_is_not_credit(self):
        self.doc["deaths"][0]["kill_data_status"] = "ambiguous"
        self.save()
        self.assertEqual(self.database().execute("SELECT * FROM assists").fetchall(), [])

    def test_missing_optional_fields(self):
        stream(self.source, [{"players": [{"actor_net_guid": 123}], "rounds": [{}]}])
        db = self.database()
        self.assertEqual(db.execute("SELECT team,kills,deaths FROM v_player_kda").fetchone(), (None, 0, 0))
        self.assertEqual(db.execute("SELECT result,plant_ms FROM v_round_summary").fetchone(), (None, None))

    def test_unresolved_links_stay_null(self):
        self.doc["deaths"] = [{"killer": {"status": "actor_closed", "player_state_ref": ACTORS[0]},
                               "victim": {"player_state_ref": 999}, "round_number": 123}]
        self.save()
        db = self.database()
        row = db.execute("SELECT round_ordinal,killer_slot,victim_slot FROM kills").fetchone()
        self.assertEqual(row, (None, None, None))

    def test_csv_exact_bytes_null_and_crlf(self):
        self.invoke("csv")
        self.assertEqual((self.out / "players.csv").read_bytes(),
                         b"match_ordinal,player_slot,player_label,team,live_enemy_kills,live_deaths,confirmed_assists\r\n"
                         b"1,1,Player 1,Blue,,,\r\n1,2,Player 2,Red,,,\r\n1,3,Player 3,Blue,,,\r\n")
        self.assertEqual(len((self.out / "trades.csv").read_bytes().splitlines()), 1)

    def test_csv_formula_and_delimiter_canaries(self):
        for prefix in ("=", "+", "-", "@", "\t=", "\r+"):
            payload = prefix + 'SUM(1,2)"\r\n' + PRIVATE
            self.doc["rounds"][0].update(winning_team=payload, attacker_team=payload,
                                         winning_role=payload, result=payload)
            self.doc["players"][0]["team"] = payload
            self.save()
            out = self.tmp() / "csv"
            self.invoke("csv", target=out)
            for path in out.iterdir():
                self.check_private(path.read_bytes())
                with path.open(newline="", encoding="utf-8") as f:
                    for row in csv.reader(f, strict=True):
                        self.assertFalse(any(cell.lstrip().startswith(("=", "+", "-", "@")) for cell in row))

    def test_sorted_ndjson_and_nulls(self):
        self.invoke("ndjson")
        data = (self.out / "kills.ndjson").read_bytes()
        self.assertEqual(data, b'{"enemy_kill":1,"kill_ordinal":1,"killer_slot":1,"live_kill":null,'
                               b'"match_ordinal":1,"round_ordinal":1,"time_ms":30,"victim_slot":2}\n')
        self.assertEqual((self.out / "trades.ndjson").read_bytes(), b"")

    def test_cross_format_parity_every_table(self):
        db = self.database(reports=True)
        db.row_factory = sqlite3.Row
        for fmt in ("csv", "ndjson"):
            out = self.root / fmt
            self.invoke(fmt, target=out, reports=True)
            for table in exporter.TABLES:
                with self.subTest(fmt=fmt, table=table):
                    rows = [dict(r) for r in db.execute(f"SELECT * FROM {table} ORDER BY rowid")]
                    with (out / f"{table}.{fmt}").open(encoding="utf-8", newline="") as f:
                        if fmt == "csv":
                            expected = [{k: "" if v is None else str(v) for k, v in row.items()} for row in rows]
                            self.assertEqual(list(csv.DictReader(f)), expected)
                        else:
                            self.assertEqual([json.loads(line) for line in f], rows)

    def test_byte_determinism(self):
        for fmt in ("csv", "ndjson", "sqlite"):
            a, b = self.root / (fmt + "1"), self.root / (fmt + "2")
            for target in (a, b):
                self.invoke(fmt, target=target, reports=True)
            if fmt == "sqlite":
                self.assertEqual(a.read_bytes(), b.read_bytes())
            else:
                self.assertEqual({p.name: p.read_bytes() for p in a.iterdir()},
                                 {p.name: p.read_bytes() for p in b.iterdir()})

    def test_no_identifiers_in_files_schema_or_views(self):
        for fmt in ("csv", "ndjson", "sqlite"):
            for reports in (True, False):
                target = self.tmp() / "tables"
                self.invoke(fmt, reports=reports, target=target)
                for path in ([target] if target.is_file() else target.iterdir()):
                    self.check_private(path.read_bytes())
                if fmt == "sqlite":
                    with closing(sqlite3.connect(target)) as db:
                        text = "\n".join(db.iterdump())
                        self.check_private(text.encode())
                        for key in ACTORS:
                            self.assertNotIn(str(key), text)

    def test_mixed_profiles_are_rejected(self):
        with self.assert_cli_rejected() as err:
            exporter.main(["--gameplay-json", str(self.source), "--match-report", str(self.directory),
                           "--format", "csv", "--output", str(self.out)])
        self.check_private(err.getvalue().encode())
        self.assertFalse(self.out.exists())

    def test_argument_error_never_echoes_private_text(self):
        with self.assert_cli_rejected() as err:
            exporter.main(["--format", PRIVATE])
        self.check_private(err.getvalue().encode())

    def test_missing_input_never_echoes_path(self):
        self.invoke(sources=[self.root / (PRIVATE + ".vrf")], success=False)
        self.assertFalse(self.out.exists())

    def test_invalid_json_duplicate_keys_and_nonfinite_values(self):
        for data in ('{"a":', '{"players":[],"rounds":[],"rounds":[]}',
                     '{"players":[],"rounds":[],"x":NaN}', '[]', '{"schema_version":2,"players":[],"rounds":[]}'):
            self.source.write_text(data, encoding="utf-8")
            self.invoke(success=False)
            self.assertFalse(self.out.exists())

    def test_text_boolean_or_overflow_in_numeric_column(self):
        for value in (PRIVATE, True, 1.5, -1, 2**80, [PRIVATE]):
            self.doc["rounds"][0]["start_ms"] = value
            self.save()
            self.invoke(success=False)
            self.assertFalse(self.out.exists())

    def test_duplicate_roster_and_round_keys(self):
        for key in ("players", "rounds"):
            doc = gameplay()
            doc[key].append(doc[key][0])
            stream(self.source, [doc])
            self.invoke(success=False)

    def test_stale_kill_observation_does_not_attribute_assists(self):
        self.doc["kill_data"][0]["matched_death"] = 1
        self.save()
        self.invoke(success=False)
        self.assertFalse(self.out.exists())

    def test_missing_declared_contacts_rejected(self):
        (self.directory / "contacts.ndjson").unlink()
        self.invoke(reports=True, success=False)
        self.assertFalse(self.out.exists())

    def test_truncated_stream_rejected(self):
        (self.directory / "trades.ndjson").write_text('{"' + PRIVATE, encoding="utf-8")
        self.invoke("csv", reports=True, success=False)
        self.assertFalse(self.out.exists())

    def test_refuse_overwriting_input(self):
        prior = self.source.read_bytes()
        self.invoke(target=self.source, success=False)
        self.assertEqual(self.source.read_bytes(), prior)
        self.invoke(reports=True, target=self.directory / "match.json", success=False)

    def test_existing_directory_contents_preserved(self):
        self.out.mkdir()
        (self.out / "keep").write_bytes(b"old")
        self.invoke("csv", success=False)
        self.assertEqual(list(self.out.iterdir()), [self.out / "keep"])

    def test_late_invalid_match_preserves_db(self):
        self.out.write_bytes(b"old")
        before = set(self.root.iterdir())
        self.invoke(sources=[self.source, self.root / PRIVATE], success=False)
        self.assertEqual(self.out.read_bytes(), b"old")
        self.assertEqual(set(self.root.iterdir()), before)

    def test_database_failure_cleanup(self):
        before = set(self.root.iterdir())
        with mock.patch.object(exporter.sqlite3, "connect", side_effect=sqlite3.OperationalError(PRIVATE)):
            self.invoke(success=False)
        self.assertEqual(set(self.root.iterdir()), before)

    def test_failed_publish_same_parent_preserves_db(self):
        self.out.write_bytes(b"old")
        before = set(self.root.iterdir())
        with mock.patch.object(exporter.os, "replace", side_effect=OSError(PRIVATE)) as publish:
            self.invoke(success=False)
        source, target = publish.call_args.args
        self.assertEqual((source.parent, target), (self.out.parent, self.out))
        self.assertNotEqual(source, target)
        self.assertEqual(self.out.read_bytes(), b"old")
        self.assertEqual(set(self.root.iterdir()), before)

    def test_existing_wal_refuses_db_replacement(self):
        self.out.write_bytes(b"old")
        (self.root / "out-wal").write_bytes(b"active")
        self.invoke(success=False)
        self.assertEqual(self.out.read_bytes(), b"old")

    def test_failed_directory_publish_cleans_stage(self):
        before = set(self.root.iterdir())
        with mock.patch.object(exporter.os, "replace", side_effect=OSError(PRIVATE)):
            self.invoke("ndjson", success=False)
        self.assertEqual(set(self.root.iterdir()), before)
