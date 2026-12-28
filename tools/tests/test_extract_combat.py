"""Main-stream evidence. The input joins several independent synthetic layouts."""
from __future__ import annotations

import hashlib
import json
import unittest

import pyarrow.parquet as pq

from support import TempDirTestCase, expected_source_hashes, rewrite_parquet, run_cli, write_rows
import test_combat_actors as a
from test_combat_kills import DECL, GROUP, REGISTRY, killdata
import test_combat_reports as r
from test_combat_scores import death
import test_damage_calls as d
from wire_fixtures import FIELD_SCHEMA, field_row
import domain_report
import extract_combat as tool


def source():
    # Use two more reporting actors. Their owners are the victim's and one
    # assistant's controllers. Leave a second assistant uncorroborated.
    owner = a.row(40, "Owner", 152)
    return [field_row(), *a.records(), a.row(200, "Owner", 154),
            dict(owner, actor_net_guid=50, channel_index=12),
            dict(a.row(40, "Owner", 154), actor_net_guid=52, channel_index=13)]


def call(**options):
    return [dict(row, channel_index=7) for row in d.rows(**options)]


def records():
    return [*source(), *call(), *r.fixture(subject=a.TWO, pts=150., killed=True, tm=100),
            *r.fixture(subject=a.ONE, pts=150., taken=True, killed=True, tm=100, parent_actor=50, obj=54, channel=12),
            *r.fixture(subject=a.TWO, pts=0., hits=0, assist=1, tm=100, parent_actor=52, obj=56, channel=13),
            *killdata(), *killdata(partial=True),
            a.row(200, "AggregateAssists", 1, 100, 17), a.row(30, "AggregateKills", 1, 100, 17),
            a.row(90, "AggregateDeaths", 1, 120, 18)]


def fixture(root, fields=None, event=None, *, extra=(), declarations=None, registry=None, actors=a.ACTORS):
    src = root / "export"
    src.mkdir()

    def table(key, rows, schema=None):
        write_rows(src / (key + ".parquet"), rows, schema, row_group_size=5)

    profiles = declarations or (a.declarations() | d.decl() | r.declaration(False) | {GROUP: DECL})
    groups = [{"path": group, "fields": [dict(handle=h, name=n, compatible_checksum=c)
                                        for h, (n, c) in slots.items()]} for group, slots in profiles.items()]
    doc = {"replay_build": a.BUILD, "net_field_export_groups": groups}
    (src / "manifest.json").write_text(json.dumps(doc), encoding="utf-8")
    references = a.REGISTRY | REGISTRY | d.REG | (registry or {})
    table("net_guids", [dict(net_guid=i, path=n, outer_net_guid=o) for i, (n, o) in references.items()])
    table("actors", [*actors, r.actor(50, 12), r.actor(52, 13), *extra])
    table("fields", records() if fields is None else fields, FIELD_SCHEMA)
    other = dict.fromkeys(death()) | {"group": "other"}
    table("events", [other, event if event is not None else death(seconds=.09375)])
    return src


def load(out, name):
    return [json.loads(line) for line in (out / (name + ".ndjson")).read_text(encoding="utf-8").splitlines()]


class ExportTests(TempDirTestCase):
    def export(self, *args, code=0, **kwargs):
        root = self.tmp()
        src, out = fixture(root, *args, **kwargs), root / "evidence"
        result, stdout, stderr = run_cli(tool.main, "--export-dir", src, "--out-dir", out)
        self.assertEqual((code, ""), (result, stderr))
        doc = json.loads((out / "receipt.json").read_text(encoding="utf-8"))
        self.assertEqual([doc["counts"], doc["rejection_reasons"]], list(map(json.loads, stdout.splitlines())))
        self.assertEqual(doc["input_sha256_before"], doc["input_sha256_after"])
        self.assertEqual(set(doc["input_sha256_after"]), set(tool.INPUTS))
        self.assertEqual(doc["source_sha256"], expected_source_hashes(tool.__file__))
        self.assertEqual(set(doc["output_sha256"]), {k + ".ndjson" for k in tool.OUTPUTS})
        for path in out.iterdir():
            raw = path.read_bytes()
            for hidden in (a.ONE, a.TWO):
                self.assertNotIn(hidden.encode(), raw)
                self.assertNotIn(hidden.encode().hex().encode(), raw)
            if path.suffix == ".ndjson":
                self.assertEqual(hashlib.sha256(raw).hexdigest(), doc["output_sha256"][path.name])
                self.assertEqual(len(raw.splitlines()), doc["counts"][path.stem])
        return out, doc["counts"]

    def test_dictionary_columns_match_plain_strings(self):
        fields = records() + [field_row()]
        plain_root, encoded_root = self.tmp(), self.tmp()
        plain, encoded = fixture(plain_root, fields), fixture(encoded_root, fields)
        for table, names in (("fields", ("group_path", "field_name", "value_str")), ("events", ("group",))):
            rewrite_parquet(encoded / f"{table}.parquet", *names)
        left = tool.extract(plain, plain_root / "out")
        right = tool.extract(encoded, encoded_root / "out")
        self.assertEqual((left["counts"], left["rejection_reasons"]),
                         (right["counts"], right["rejection_reasons"]))
        for name in tool.OUTPUTS:
            self.assertEqual((plain_root / "out" / f"{name}.ndjson").read_bytes(),
                             (encoded_root / "out" / f"{name}.ndjson").read_bytes())

    def test_physical_records_and_both_report_views(self):
        out, c = self.export()
        self.assertEqual(c["selected_rows"], len(records()) - 1)
        self.assertEqual([c[k] for k in ("point", "player_body", "balanced_life", "fatal_body", "with_death_event",
                                        "complete_elements", "partial_elements", "with_kill_data", "assist_reports")],
                         [1] * 9)
        self.assertEqual([c[k] for k in ("rejected", "plus_2s_kill_data", "plus_2s_death_event", "plus_2s_assist_reports",
                                        "report_only", "damage_only", "base", "no_life_array", "unbalanced_life")],
                         [0] * 9)
        self.assertEqual((c["mirrored"], c["both_sides"], c["regional"]), (2, 2, 1))
        self.assertEqual((c["report_interactions"], c["identified_interactions"]), (3, 3))
        raw = records()
        hit, = load(out, "damage")
        self.assertEqual(hit["first_row_ordinal"], len(source()))
        self.assertEqual(hit["last_row_ordinal"], len(source()) + len(call()) - 1)
        self.assertEqual([x["physical_row_ordinal"] for x in load(out, "history")],
                         [*range(1, len(source())), *range(len(records()) - 3, len(records()))])
        self.assertEqual(hit["victim"]["player_state_net_guid"], 90)
        self.assertEqual(hit["function"], d.POINT)
        self.assertEqual(hit["parameters"]["DamagedBone"], "Spine_2")
        self.assertEqual(hit["life_residual"], 0)
        self.assertEqual(len(hit["windows"]), len(call()) - 8)
        for part in hit["windows"]:
            row = raw[part["physical_row_ordinal"]]
            self.assertEqual(part["name"], row["field_name"].split(".", 1)[1])
            self.assertEqual((part["raw_bits_hex"], part["bit_count"], part["compatible_checksum"]),
                             (row["raw_bits"].hex(), row["bit_count"], row["compatible_checksum"]))
        total, region = load(out, "comparisons")
        self.assertEqual([total["region"], region["region"]], [None, 1])
        self.assertTrue(region["dealt"]["wall_agrees"])
        for entry in (total, region):
            self.assertEqual(entry["damage_row_ordinals"], [len(source())])
            for side in ("dealt", "received"):
                outcome = entry[side]
                self.assertTrue(outcome["dealt_agrees"] and outcome["kill_agrees"] and outcome["hit_count_agrees"])
                self.assertIs(outcome["taken_agrees"], False)
        for record in load(out, "reports"):
            self.assertEqual(record["parent_row_ordinal"], record["last_row_ordinal"])
            end = raw[record["parent_row_ordinal"]]
            self.assertEqual((end["field_name"], end["bit_count"]), ("Rounds", record["last_bit_count"]))

    def test_death_links_remain_evidence_even_on_disagreement(self):
        out, c = self.export()
        self.assertEqual((c["candidate_agrees"], c["raw_agrees"], c["after_last_score"]), (3, 3, 1))
        record, = load(out, "deaths")
        self.assertEqual(record["death_events"], [{"event_row_ordinal": 1, "lag_ms": 6, "instigator_agrees": True}])
        kill, = record["kill_data"]
        self.assertTrue(kill["after_call"] and kill["assister_order_agrees"] and kill["region_agrees"])
        self.assertIs(kill["amount_agrees"], False)  # 14 in KillData, 80 in the RPC
        self.assertEqual(kill["parent_row_ordinal"], load(out, "kill_updates")[0]["last_row_ordinal"])
        self.assertEqual([a["report_type_agrees"] for a in record["assists"]], [True, None])
        scores = {x["player_state_net_guid"]: x for x in load(out, "scores")}
        self.assertEqual(scores[90]["delay_ms"], [20])
        self.assertEqual(scores[202]["other_row_ordinals"], [len(source())])
        self.assertIsNone(scores[202]["candidate_agrees"])
        self.assertEqual([x["redacted"] for x in load(out, "history")[:2]], [True, True])

    @staticmethod
    def team_fixture(sides):
        team = "/Script/ShooterGame.BombTeamComponent"
        profiles = a.declarations() | d.decl() | r.declaration(False) | {GROUP: DECL, team: {2: ("241", 965928656)}}
        components, calls = {}, []
        for i, (actor, code) in enumerate(sides.items()):
            obj = 400 + 2 * i
            components[obj] = ("BombTeam", actor)
            calls.append(dict(a.row(actor, "PlayerId", code), object_net_guid=obj, group_path=team,
                              handle=2, field_name="241", compatible_checksum=965928656,
                              raw_bits=bytes([code]), bit_count=8))
        return calls, dict(declarations=profiles, registry=components)

    def test_standalone_ledger_uses_the_assisters_team_even_without_a_report(self):
        calls, kwargs = self.team_fixture({30: 0, 90: 1, 200: 1, 202: 0})
        out, c = self.export([*calls, *records()], **kwargs)
        self.assertEqual((c["side_agrees"], c["side_disagrees"], c["side_unknown"], c["side_after_last_score"]),
                         (2, 1, 0, 1))
        row, = load(out, "deaths")
        self.assertEqual(row["damager_team"], {"code": 0, "row_ordinal": 0})
        self.assertEqual(row["victim_team"], {"code": 1, "row_ordinal": 1})
        self.assertTrue(row["damager_opposes_victim"])
        self.assertEqual(row["opposition_evidence"], "opposed")
        self.assertEqual([a["opposes_victim"] for a in row["assists"]], [False, True])

    def test_side_at_hit_requires_earlier_team_and_current_reciprocal_body(self):
        for same in (False, True):
            (damager, victim), kwargs = self.team_fixture({30: int(same), 90: 1})
            damager.update(time_ms=100, packet_id=11)
            moved = a.row(90, "SpawnedCharacter", 100, 100, 11)
            damage = call(players=())
            for before, after, status, verdict in (
                    ([damager], [], "same_team" if same else "opposed", not same),
                    ([], [damager], "unknown_team", None), ([], [], "unknown_team", None),
                    ([damager, moved], [], "unconfirmed_body", None)):
                with self.subTest(same=same, status=status, later=bool(after)):
                    fields = [*source(), victim, *before, *damage, *after]
                    out, _ = self.export(fields, **kwargs)
                    row, = load(out, "deaths")
                    self.assertEqual(row["opposition_evidence"], status)
                    self.assertIs(row["damager_opposes_victim"], verdict)

    def test_conflicting_death_labels_are_rejected_without_a_join(self):
        for override in ({"group": "other", "payload_name": None}, {"group": None, "payload_tag": None}):
            with self.subTest(override=override):
                out, counts = self.export(event=dict(death(seconds=.09375), **override), code=1)
                self.assertEqual((counts["death_events"], counts["rejected"], counts["with_death_event"]),
                                 (1, 1, 0))
                record, = load(out, "death_events")
                self.assertEqual((record["event_row_ordinal"], record["status"]), (1, "group"))
                self.assertEqual(load(out, "deaths")[0]["death_events"], [])

    def test_one_rejection_per_bad_source_and_no_partial_joins(self):
        fields = records()
        fields[1]["raw_bits"] = bytes(51)
        d.get(fields[1:], "DamageType")["compatible_checksum"] ^= 1
        r.find(fields[1:], "ParticipantSubject")["value_str"] = a.ONE
        next(row for row in fields if row["field_name"] == "KillData")["bit_count"] -= 1
        out, c = self.export(fields, death() | {"word1": 300}, code=1)
        self.assertEqual((c["rejected"], c["fatal_body"], c["deaths"], c["complete_elements"]), (5, 0, 0, 0))
        # The other player's report needs the rejected identity.
        self.assertEqual(c["report_only"], 0)
        for key in ("damage", "history", "reports", "kill_updates", "death_events"):
            self.assertNotEqual(load(out, key)[0]["status"], "decoded")
        self.assertIsNone(load(out, "history")[0]["raw_bits_hex"])
        self.assertIsNone(load(out, "reports")[0]["views"])
        self.assertIsNone(load(out, "kill_updates")[0]["updates"])
        self.assertEqual(load(out, "death_events")[0]["raw_payload_hex"], death()["raw_payload"].hex())
        item, = load(out, "damage")
        self.assertIsNone(item["parameters"])
        self.assertIsNone(item["victim"])
        self.assertEqual(len(item["windows"]), len(call()))
        for window, row in zip(item["windows"], call()):
            self.assertEqual(window["raw_bits_hex"], row["raw_bits"].hex())

    def test_gap_and_unrelated_rows_cannot_join_parameter_slices(self):
        rows = call()
        interrupted = rows[:12] + [field_row(field_name="NotThisCall")] + rows[12:]
        out, c = self.export(source() + interrupted + call(fn=d.DIRECT), code=1)
        self.assertEqual((c["rejected"], c["point"], c["base"]), (2, 0, 1))
        self.assertEqual(c["damage_rows"], len(rows) + len(call(fn=d.DIRECT)))
        one, two, three = load(out, "damage")
        self.assertEqual(two["first_row_ordinal"], one["last_row_ordinal"] + 2)
        self.assertEqual(three["function"], d.DIRECT)
        self.assertEqual(c["damage_only"], 2)
        self.assertEqual([x["first_row_ordinal"] for x in load(out, "deaths")], [three["first_row_ordinal"]])

    def test_bad_group_or_name_still_identified_by_the_other(self):
        wrong = [dict(x, group_path="corrupt") for x in call()]
        other = [dict(x, field_name="other") for x in call()]
        out, c = self.export(source() + wrong + other + [field_row()], code=1)
        self.assertEqual((c["damage_rows"], c["rejected"]), (len(call()) * 2, 2))
        self.assertFalse(load(out, "deaths"))
        self.assertEqual([len(x["windows"]) for x in load(out, "damage")], [len(wrong), len(other)])

    def test_bad_report_clears_baseline_and_keeps_source_coordinates(self):
        good = r.fixture(subject=a.TWO)
        bad = r.fixture(patch=True)
        bad[0]["bit_count"] -= 1
        patch = r.fixture(patch=True, pts=74., hits=2)
        out, c = self.export(source() + good + bad + patch, code=1)
        self.assertEqual((c["rejected"], c["report_views"], c["identified_interactions"]), (1, 2, 1))
        self.assertEqual(c["report_only"], 2)
        a1, a2, a3 = load(out, "reports")
        self.assertEqual(a1["last_row_ordinal"] + 1, a2["first_row_ordinal"])
        self.assertEqual(a2["last_row_ordinal"] + 1, a3["first_row_ordinal"])
        after = a3["views"][0]["interactions"][0]
        self.assertIsNone(after["participant"])
        self.assertEqual(after["dealt"]["basis"], "unknown")

    def test_prior_nonfatal_damage_and_ambiguous_death_candidates(self):
        earlier = call(players=())
        d.put(earlier, "bDamageKilledTarget", (b"\0", 1))
        d.put(earlier, "DamagerPlayerState", (b"\x91\x02", 16))  # 200
        out, c = self.export(source() + earlier + call() + killdata() + killdata(name=1))
        row, = load(out, "deaths")
        self.assertEqual((c["damage"], c["deaths"], c["with_kill_data"]), (2, 1, 1))
        self.assertEqual(row["assists"][0]["prior_damage_row_ordinals"], [len(source())])
        self.assertEqual([x["element_index"] for x in row["kill_data"]], [0, 1])

    def test_later_actor_writes_cannot_identify_an_earlier_hit(self):
        out, c = self.export(call() + source() + killdata())
        hit, = load(out, "damage")
        self.assertIsNone(hit["victim"])
        self.assertEqual((c["damage"], c["deaths"], c["complete_elements"]), (1, 1, 1))
        self.assertEqual((c["fatal_body"], c["with_kill_data"], c["with_death_event"]), (0, 0, 0))
        self.assertFalse(load(out, "comparisons"))

    def test_fatal_without_assists_is_retained(self):
        out, c = self.export(source() + call(players=()))
        self.assertEqual((c["fatal_body"], c["with_death_event"], c["with_kill_data"], c["assist_entries"]),
                         (1, 1, 0, 0))
        self.assertEqual(load(out, "deaths")[0]["assists"], [])

    def test_shifted_witnesses_are_counted_separately(self):
        before = call()
        d.put(before, "DamageTaken", (bytes(4), 32))
        report = r.fixture(subject=a.TWO, pts=0., hits=0, assist=1, tm=2100, parent_actor=52, obj=56, channel=13)
        fields = source() + before + report + killdata(tm=2100)
        out, c = self.export(fields, death(seconds=2.09375))
        self.assertEqual((c["unbalanced_life"], c["balanced_life"]), (1, 0))
        for now, later in (("with_kill_data", "plus_2s_kill_data"), ("assist_reports", "plus_2s_assist_reports"),
                           ("with_death_event", "plus_2s_death_event")):
            self.assertEqual((c[now], c[later]), (0, 1))
        self.assertEqual(load(out, "damage")[0]["life_residual"], -80)

    def test_post_death_missing_life_keeps_the_distinct_omission(self):
        rows = call(life=False, players=(), fn=d.DIRECT)
        d.put(rows, "DamageTaken", (bytes(4), 32))
        d.put(rows, "Character", (b"\xd8", 8))
        src = source() + [dict(x, actor_net_guid=108) for x in rows]
        root = self.tmp()
        inp = fixture(root, src, extra=[r.actor(108, 7, d.POST)])
        registry = inp / "net_guids.parquet"
        with pq.ParquetFile(registry) as data:
            refs = data.read().to_pylist()
        next(x for x in refs if x["net_guid"] == 82)["outer_net_guid"] = 108
        write_rows(registry, refs)
        c = tool.extract(inp, root / "out")["counts"]
        self.assertEqual((c["base"], c["no_life_array"], c["rejected"]), (1, 1, 0))
        row, = load(root / "out", "damage")
        self.assertIsNone(row["life_residual"])
        self.assertNotIn("LifeChangeEvents", row["parameters"])

    def test_input_error_is_private_and_no_clobber(self):
        root = self.tmp()
        src, out = fixture(root), root / "out"
        for inp, dest in ((root / a.ONE, out), (src, src / "inside")):
            code, stdout, stderr = run_cli(tool.main, "--export-dir", inp, "--out-dir", dest)
            self.assertEqual((code, stdout), (1, ""))
            self.assertNotIn(a.ONE, stderr)
            self.assertNotIn(str(root), stderr)
            self.assertFalse(dest.exists())
        out.mkdir()
        (out / "keep").write_bytes(b"previous")
        with self.assertRaises(ValueError):
            tool.extract(src, out)
        self.assertEqual((out / "keep").read_bytes(), b"previous")
        manifest = src / "manifest.json"
        manifest.write_text('{"uid":1,"uid":2}', encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "duplicate"):
            tool.extract(src, root / "absent")
        self.assertFalse((root / "absent").exists())
        self.assertFalse(list(root.glob(".combat-*")))

    def test_failed_history_write_closes_the_reader(self):
        src = fixture(self.tmp())
        with self.assert_failed_write_closes_readers(domain_report, "history.ndjson") as out:
            tool.extract(src, out)


if __name__ == "__main__":
    unittest.main()
