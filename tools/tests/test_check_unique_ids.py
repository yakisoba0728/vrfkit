"""Synthetic PlayerState strings. No account or replay data."""
import json
import struct
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, malformed_manifests, read_parquet, run_cli
from check_checksum_types import compatible_checksum
import check_unique_ids as checker
from wire_bits import WireError
from wire_fixtures import CHECKPOINT_FIELD_SCHEMA, FIELD_SCHEMA, field_row

BUILD = "++Ares-Core+release-11.06"
GROUP = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
OBSERVER = "/Game/GameModes/Common/BaseObserverPlayerState.BaseObserverPlayerState_C"
ONE, TWO = ["-".join(c * n for n in (8, 4, 4, 4, 12)) for c in ("a", "2")]


def string(value):
    return struct.pack("<i", len(value) + 1) + value.encode("ascii") + bytes(1)


def account(value):
    return bytes([248]) + string("Riot") + string(value)


def projection(prefix=248, kind="Riot", subject=ONE):
    return json.dumps({"prefix": prefix, "type": kind, "id": subject}, separators=(",", ":"))


def pair(actor=8, account_id=ONE, subject=ONE):
    defaults = dict(time_ms=80, packet_id=7, channel_index=3, actor_net_guid=actor,
                    group_path=GROUP, checkpoint_id="shared", checkpoint_index=4)
    return [
        field_row(defaults, handle=20, field_name="UniqueId", compatible_checksum=1496955607,
                  bit_count=408, raw_bits=account(account_id)),
        field_row(defaults, handle=23, field_name="Subject", compatible_checksum=739601100,
                  bit_count=328, raw_bits=string(subject), value_str=subject),
    ]


class WireTests(unittest.TestCase):
    def test_width_cannot_be_a_float_alias(self):
        with self.assertRaises(WireError):
            checker.decode(account(ONE), 408.)

    def test_type_checksum_and_complete_window(self):
        self.assertEqual(compatible_checksum("UniqueId", "FUniqueNetIdRepl"), 1496955607)
        for value in (ONE, TWO):
            self.assertEqual(checker.decode(account(value), 408), value)

    def test_rejects_every_bad_position_including_subsystem_and_nuls(self):
        raw = account(ONE)
        for i in range(len(raw)):
            for replacement in (b"\xff", b"g"):
                with self.assertRaises(WireError):
                    checker.decode(raw[:i] + replacement + raw[i + 1:], 408)
        for n in range(408):
            with self.assertRaises(WireError):
                checker.decode(raw[:(n + 7) // 8], n)
        for bad in (raw + bytes(1), account(ONE.upper()), account(ONE.replace("-", "a")),
                    bytes([248]) + string("Riot") + struct.pack("<i", -37) + raw[14:]):
            with self.assertRaises(WireError):
                checker.decode(bad, len(bad) * 8)


class CheckTests(TempDirTestCase):
    def fixture(self, main, snapshot, *, conflict=False, observer=False, players=((8, ONE), (10, TWO))):
        root = self.tmp()
        decl = [dict(handle=h, name=n, compatible_checksum=c)
                for h, n, c in [(20, "UniqueId", 1496955607), (23, "Subject", 739601100)]]
        doc = dict(replay_build=BUILD, players=[dict(actor_net_guid=a, subject=s) for a, s in players],
                   net_field_export_groups=[dict(path=GROUP, fields=decl)])
        if observer:
            doc["net_field_export_groups"].append(dict(path=OBSERVER, fields=decl))
            doc["replay_build"] = "++Ares-Core+release-13.04"
        (root / "manifest.json").write_text(json.dumps(doc), encoding="utf-8")
        groups = [dict(checkpoint_index=i, ordinal=2, path_name_index=9, group_path=GROUP, declared_slots=220)
                  for i in (4, 5)]
        fields = [dict(checkpoint_index=i, group_ordinal=2, path_name_index=9, handle=f["handle"],
                       rendered_name=f["name"], compatible_checksum=f["compatible_checksum"])
                  for i in (4, 5) for f in decl]
        if observer:
            groups += [dict(g, ordinal=3, path_name_index=10, group_path=OBSERVER) for g in groups]
            fields += [dict(f, group_ordinal=3, path_name_index=10) for f in fields]
        if conflict:
            fields[0]["compatible_checksum"] += 1
        for name, rows, schema in (("fields", main, FIELD_SCHEMA),
                                   ("checkpoint_fields", snapshot, CHECKPOINT_FIELD_SCHEMA),
                                   ("checkpoint_export_groups", groups, None),
                                   ("checkpoint_export_fields", fields, None)):
            pq.write_table(pa.Table.from_pylist(rows, schema=schema), root / f"{name}.parquet")
        return root

    def test_disagreeing_checkpoint_id_or_number_cannot_supply_a_subject(self):
        uid, subject = pair()
        for label in ("other", "", None):
            rows = [uid, dict(subject, checkpoint_id=label)]
            with self.subTest(label=label):
                result = checker.check(self.fixture(pair(), rows, players=((8, ONE),)))
                self.assertEqual(result["checkpoint_fields"]["verified"], 0)
        for key in ("checkpoint_index", "actor_net_guid", "compatible_checksum", "handle", "bit_count"):
            src = self.fixture(pair(), pair(), players=((8, ONE),))
            path = src / "checkpoint_fields.parquet"
            table = read_parquet(path)
            pq.write_table(table.set_column(table.schema.get_field_index(key), key,
                                            table[key].cast(pa.float64())), path)
            with self.subTest(key=key):
                self.assertEqual(checker.check(src)["checkpoint_fields"]["verified"], 0)

    def test_identity_cannot_reuse_a_differently_labeled_declaration(self):
        for name in ("checkpoint_export_groups", "checkpoint_export_fields"):
            with self.subTest(name=name):
                src = self.fixture(pair(), pair(), players=((8, ONE),))
                path = src / f"{name}.parquet"
                table = read_parquet(path)
                pq.write_table(table.append_column("checkpoint_id", [pa.array(["other"] * len(table))]), path)
                status, out, err = run_cli(checker.main, "--export-dir", src)
                self.assertEqual(status, 1)
                self.assertNotIn(ONE, out + err)
                self.assertEqual(json.loads(out)["checkpoint_fields"]["verified"], 0)

    def test_manifest_actor_must_be_a_netguid_even_on_a_match(self):
        for key, actor in ((True, 1), (8., 8)):
            src = self.fixture(pair(actor), [], players=((key, ONE),))
            code, out, error = run_cli(checker.main, "--export-dir", src)
            self.assertEqual(code, 1)
            self.assertNotIn(ONE, out + error)

    def test_checkpoint_fields_require_projection_even_with_no_selected_rows(self):
        src = self.fixture(pair(), [], players=((8, ONE),))
        path = src / "checkpoint_fields.parquet"
        pq.write_table(read_parquet(path).drop(["value_str"]), path)
        code, out, error = run_cli(checker.main, "--export-dir", src)
        self.assertEqual(code, 1)
        self.assertNotIn(ONE, out + error)

    def test_observers_match_their_own_subject_and_remain_outside_the_player_list(self):
        other = ONE.replace("a", "c")
        obs = [dict(r, group_path=OBSERVER) for r in pair(12, other, other)]
        src = self.fixture(pair() + obs, obs, observer=True, players=((8, ONE),))
        status, printed, error = run_cli(checker.main, "--export-dir", src)
        self.assertEqual(status, 0)
        self.assertNotIn(other, printed + error)
        for stream, total in (("fields", 2), ("checkpoint_fields", 1)):
            counts = json.loads(printed)[stream]
            self.assertEqual((counts["checked"], counts["verified"]), (total, total))
            self.assertEqual((counts["observer_checked"], counts["observer_verified"]), (1, 1))
        for altered, reason in (([dict(r, actor_net_guid=8) for r in obs], "observer_in_players"),
                                ([dict(r, group_path=OBSERVER) for r in pair(12)], "observer_in_players"),
                                ([obs[0], dict(obs[1], group_path=GROUP)], "missing_or_ambiguous_subject"),
                                ([obs[0], dict(obs[1], value_str=ONE)], "subject_mismatch")):
            report = checker.check(self.fixture(altered, [], observer=True))["fields"]
            self.assertEqual(report["reasons"], {reason: 1})
            self.assertEqual(report["observer_verified"], 0)
        report = checker.check(self.fixture(obs, []))["fields"]
        self.assertEqual(report["reasons"], {"unvalidated_observer_build": 1})

    def test_accepts_canonical_typed_unique_id_overlay_on_both_streams(self):
        typed = projection()
        uid, subject = pair()
        row = dict(uid, value_str=typed)
        src = self.fixture([row, subject], [row, subject], players=((8, ONE),))
        status, printed, error = run_cli(checker.main, "--export-dir", src)
        self.assertEqual((status, error), (0, ""))
        for private in (ONE, typed, account(ONE).hex()):
            self.assertNotIn(private, printed + error)
        report = json.loads(printed)
        for stream in ("fields", "checkpoint_fields"):
            self.assertEqual((report[stream]["checked"], report[stream]["decoded"],
                              report[stream]["verified"]), (1, 1, 1))
            self.assertEqual(report[stream]["reasons"], {})

    def test_rejects_noncanonical_or_disagreeing_typed_unique_id_without_leaking(self):
        bad_values = [
            projection(prefix=7), projection(prefix=249), projection(kind="Steam"),
            projection(subject=TWO),
            '{"prefix":248,"type":"Riot"}',
            '{"prefix":248,"type":"Riot","id":"' + ONE + '","extra":1}',
            '{"prefix":248,"prefix":248,"type":"Riot","id":"' + ONE + '"}',
            '{"prefix":248.0,"type":"Riot","id":"' + ONE + '"}',
            '{"prefix":"248","type":"Riot","id":"' + ONE + '"}',
            '{"prefix":248,"type":"Riot","id":248}',
            '{"type":"Riot","prefix":248,"id":"' + ONE + '"}',
            '{"prefix": 248, "type": "Riot", "id": "' + ONE + '"}',
            "{not json", "[]", "null",
        ]
        for bad in bad_values:
            with self.subTest(bad=bad[:40]):
                uid, subject = pair()
                rows = [dict(uid, value_str=bad), subject]
                src = self.fixture(rows, rows)
                status, printed, error = run_cli(checker.main, "--export-dir", src)
                self.assertEqual(status, 1)
                for private in (ONE, TWO, account(ONE).hex(), bad):
                    self.assertNotIn(private, printed + error)
                report = json.loads(printed)
                for stream in ("fields", "checkpoint_fields"):
                    self.assertEqual(report[stream]["decoded"], 1)
                    self.assertEqual(report[stream]["verified"], 0)
                    self.assertEqual(sum(report[stream]["reasons"].values()), 1)

    def test_a_listed_player_with_no_verified_unique_id_fails_the_run(self):
        for rows, players, missing in (([], ((8, ONE), (10, TWO)), 2), (pair(), ((8, ONE), (10, TWO)), 1),
                                       (pair() + pair(10, TWO, TWO), ((8, ONE), (10, TWO)), 0),
                                       (pair(), ((8, ONE),), 0)):
            with self.subTest(rows=len(rows), players=len(players)):
                status, printed, _ = run_cli(checker.main, "--export-dir",
                                             self.fixture(rows, pair(), players=players))
                self.assertEqual((status, json.loads(printed)["unverified_players"]), (int(bool(missing)), missing))
        status, printed, _ = run_cli(checker.main, "--export-dir", self.fixture([], [], players=()))
        self.assertEqual((status, json.loads(printed)["fields"]["checked"]), (1, 0))

    def test_missing_actor_net_guid_closes_the_input(self):
        src = self.fixture(pair(), [])
        path = src / "fields.parquet"
        pq.write_table(read_parquet(path).drop(["actor_net_guid"]), path)
        with self.assert_parquet_error(KeyError, "actor_net_guid"):
            checker.check(src)

    def test_other_typed_columns_on_identity_rows_remain_fail_closed(self):
        for key, value in (("value_i64", 1), ("value_bool", True), ("value_f64", 1.0)):
            for target in ("UniqueId", "Subject"):
                with self.subTest(key=key, target=target):
                    uid, subject = pair()
                    if target == "UniqueId":
                        rows = [dict(uid, value_str=projection(), **{key: value}), subject]
                    else:
                        rows = [uid, dict(subject, **{key: value})]
                    report = checker.check(self.fixture(rows, []))["fields"]
                    self.assertEqual(report["verified"], 0)
                    self.assertEqual(sum(report["reasons"].values()), 1)

    def test_counts_only_even_when_the_decoded_identities_disagree(self):
        for bad in (False, True):
            roots = pair() + pair(10, TWO, ONE if bad else TWO)
            src = self.fixture(roots, pair())
            status, printed, error = run_cli(checker.main, "--export-dir", src)
            for private in (ONE, TWO, account(ONE).hex(), account(TWO).hex()):
                self.assertNotIn(private, printed + error)
            self.assertEqual(status, int(bad))
            report = json.loads(printed)
            self.assertEqual(report["fields"]["verified"], 2 - bad)
            self.assertEqual(report["checkpoint_fields"]["verified"], 1)
            self.assertEqual(report["fields"]["other_state_matches"], int(bad))
            self.assertEqual(report["fields"]["checked"], 2)

    def test_does_not_cross_actors_snapshots_or_use_final_subject_as_missing_evidence(self):
        a, b = pair()
        for other in (dict(b, checkpoint_index=5), dict(b, actor_net_guid=10),
                      dict(b, object_net_guid=4), dict(b, handle=24), dict(b, value_str=TWO),
                      dict(b, raw_bits=string(TWO))):
            src = self.fixture(pair(), [a, other])
            receipt = checker.check(src)
            self.assertEqual(receipt["fields"]["verified"], 1)
            self.assertEqual(receipt["checkpoint_fields"]["verified"], 0)
        src = self.fixture(pair(), pair(), conflict=True)
        self.assertEqual(checker.check(src)["checkpoint_fields"]["verified"], 0)

    def test_single_corrupt_field_does_not_hide_following_rows(self):
        uid, subject = pair()
        for mutation in (dict(compatible_checksum=2), dict(handle=19), dict(object_net_guid=10),
                         dict(raw_bits=None), dict(bit_count=407)):
            src = self.fixture([dict(uid, **mutation), subject, *pair(10, TWO, TWO)], [])
            report = checker.check(src)["fields"]
            self.assertEqual((report["checked"], report["verified"]), (2, 1))
            self.assertEqual(sum(report["reasons"].values()), 1)
        for extra in (subject, dict(subject, value_str=TWO, raw_bits=string(TWO))):
            src = self.fixture([uid, subject, extra], [])
            self.assertEqual(checker.check(src)["fields"]["verified"], 0)

    def test_malformed_manifest_is_rejected_without_leaking_identity(self):
        src = self.fixture(pair(), [])
        path = src / "manifest.json"
        for label, text in malformed_manifests(json.loads(path.read_bytes())):
            with self.subTest(label=label):
                path.write_text(text, encoding="utf-8")
                with self.assertRaises(ValueError):
                    checker.check(src)
                status, out, err = run_cli(checker.main, "--export-dir", src)
                self.assertEqual(status, 1)
                self.assertTrue(err)
                self.assertNotIn("Traceback", out + err)
                self.assertNotIn(ONE, out + err)

    def test_wrong_manifest_and_unknown_build_cannot_confirm_a_valid_pair(self):
        src = self.fixture(pair(), [])
        path = src / "manifest.json"
        doc = json.loads(path.read_text(encoding="utf-8"))
        doc["players"][0]["subject"] = TWO
        path.write_text(json.dumps(doc), encoding="utf-8")
        self.assertEqual(checker.check(src)["fields"]["reasons"], {"manifest_mismatch": 1})
        doc["replay_build"] = "++Ares-Core+release-99.99"
        path.write_text(json.dumps(doc), encoding="utf-8")
        self.assertEqual(checker.check(src)["fields"]["reasons"], {"unvalidated_build": 1})
        path.write_text(json.dumps({ONE: TWO}), encoding="utf-8")
        status, printed, error = run_cli(checker.main, "--export-dir", src)
        self.assertEqual(status, 1)
        self.assertNotIn(ONE, error + printed)
        self.assertNotIn(TWO, error + printed)
