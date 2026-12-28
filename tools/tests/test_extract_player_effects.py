import json
from unittest.mock import patch

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, declaration_groups, read_parquet, run_cli, write_manifest, write_rows
import blind_fixtures as blind
import extract_player_effects as effects
from wire_fixtures import FIELD_SCHEMA, array, field_schema


class PlayerEffectTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()

    def export(self, fields, players=None, *, legacy=False, build=None):
        if players is None:
            players = [{"character_net_guid": 20, "subject": "target",
                        "possessed_character": 412}]
        write_manifest(self.root, {"players": players, **({"replay_build": build} if build else {})})
        schema = field_schema(effects.COLUMNS) if legacy else FIELD_SCHEMA
        write_rows(self.root / "fields.parquet", fields, schema)
        pq.write_table(pa.table({"net_guid": [99],
                                "path": ["FXC_Wraith_Q_NearsightMissile_Nearsight_C"]}),
                       self.root / "net_guids.parquet")
        before = (self.root / "fields.parquet").read_bytes()
        result = effects.build(self.root)
        self.assertEqual(before, (self.root / "fields.parquet").read_bytes())
        return result

    @staticmethod
    def row(actor, name, value=None, packet=1, rpc=False):
        return {"time_ms": packet * 100, "packet_id": packet,
                "channel_index": 4, "actor_net_guid": actor, "object_net_guid": actor + 1,
                "group_path": effects.EFFECT_GROUP if rpc else effects.BLIND_GROUP,
                "field_name": name, "value_i64": value}

    def blind(self, actor, effect_id=1, packet=1):
        return [self.row(actor, "ActiveBlinds[0].EffectID", effect_id, packet),
                self.row(actor, "ActiveBlinds[0].CausingActor", 100, packet),
                self.row(actor, "ActiveBlinds", packet=packet)]

    def test_blind_coverage_distinguishes_parent_only_exports_from_absence(self):
        for rows, expected in (([], "no_rows"), ([self.row(20, "ActiveBlinds")],
                                                 "parents_without_children"),
                               (self.blind(20), "children_observed")):
            with self.subTest(expected=expected):
                self.assertEqual(self.export(rows)["totals"]["blind_coverage"], expected)

    def wire_blind(self):
        effect = b"\xff" * 8
        actor = b"\x00"
        raw, width = array([(0, [(4, 64, effect), (11, 8, actor)])])
        return [
            dict(self.row(20, "ActiveBlinds[0].EffectID", -1),
                 handle=4, bit_count=64, raw_bits=effect),
            dict(self.row(20, "ActiveBlinds[0].CausingActor", 0),
                 handle=11, bit_count=8, raw_bits=actor),
            dict(self.row(20, "ActiveBlinds"), handle=2,
                 compatible_checksum=3853965310, bit_count=width, raw_bits=raw),
        ]

    def test_coverage_distinguishes_partial_and_empty_deltas_in_a_mixed_export(self):
        effect, actor, parent = self.wire_blind()
        empty = dict(parent, raw_bits=b"\x02\0\0", bit_count=24)
        unsupported = dict(parent, compatible_checksum=17)
        malformed = dict(parent, raw_bits=b"\x02", bit_count=8)
        doc = self.export([effect, actor, parent, effect, parent, parent, empty,
                           unsupported, malformed])
        totals = doc["totals"]
        self.assertEqual(totals["blind_coverage"], "children_observed")
        self.assertEqual(totals["blind_coverage_counts"],
                         {"verified": 1, "empty_delta": 1, "missing_or_partial": 2, "unknown": 2,
                          "unsupported_build": 0})
        self.assertEqual(sum(totals["blind_coverage_counts"].values()), totals["blind_parent_rows"])
        self.assertEqual(totals["blind_orphan_child_rows"], 0)
        self.assertEqual((totals["verified_blind_updates"], totals["unverified_blind_updates"]), (1, 1))
        self.assertEqual([(r["blind_evidence"], r["blind_parent_row_ordinal"]) for r in doc["records"]],
                         [("verified", 2), ("missing_or_partial", 4)])
        self.assertEqual([r["values"] for r in doc["records"]],
                         [{"EffectID": -1, "CausingActor": 0}, {"EffectID": -1}])

    def cli_totals(self):
        out = self.root / "effects.json"
        code, stdout, stderr = run_cli(effects.main, "--export", self.root, "--out", out)
        self.assertEqual(code, 0, stderr)
        totals = json.loads(stdout)
        self.assertEqual(totals, json.loads(out.read_bytes())["totals"])
        return totals, stderr

    def test_cli_preserves_the_record_indices_and_document_across_batches(self):
        rows = [dict(row, packet_id=packet) for packet in range(1, 74) for row in self.wire_blind()]
        expected = self.export(rows)
        self.assertEqual([r["observation_index"] for r in expected["records"]], list(range(73)))
        out = self.root / "effects.json"
        code, _, err = run_cli(effects.main, "--export", self.root, "--out", out)
        self.assertEqual((code, err), (0, ""))
        self.assertEqual(out.read_bytes(), (json.dumps(expected, indent=2) + "\n").encode())

    def test_legacy_or_unavailable_wire_evidence_is_unknown(self):
        effect, actor, parent = self.wire_blind()
        for doc in (self.export([effect, actor, parent], legacy=True),
                    self.export([effect, actor, dict(parent, raw_bits=None)]),
                    self.export([effect, dict(actor, raw_bits=None), parent])):
            self.assertEqual(doc["totals"]["blind_coverage_counts"]["unknown"], 1)
            self.assertEqual(doc["totals"]["player_blind_update"], 1)

    def test_blind_coverage_checks_values_and_actor_context(self):
        effect, actor, parent = self.wire_blind()
        doc = self.export([dict(effect, value_i64=0), actor, parent,
                           dict(effect, actor_net_guid=412), dict(actor, actor_net_guid=412),
                           parent, effect])
        self.assertEqual(doc["totals"]["blind_coverage_counts"]["missing_or_partial"], 2)
        self.assertEqual(doc["totals"]["blind_orphan_child_rows"], 3)
        self.assertEqual([(r["blind_evidence"], r["blind_parent_row_ordinal"]) for r in doc["records"]],
                         [("missing_or_partial", 2), ("orphan", None), ("orphan", None)])
        self.assertEqual([r["target_subject"] for r in doc["records"]], ["target", None, "target"])

    def test_legacy_parent_only_builds_point_to_the_raw_blind_reader_even_without_parents(self):
        for build, parents in (("11.06", []), ("12.04", [self.wire_blind()[-1]]),
                               ("12.09", [self.row(20, "ActiveBlinds")])):
            with self.subTest(build=build):
                self.export(parents)
                path = self.root / "manifest.json"
                manifest = json.loads(path.read_bytes())
                manifest["replay_build"] = "++Ares-Core+release-" + build
                write_manifest(self.root, manifest)
                totals, stderr = self.cli_totals()
                self.assertEqual(totals["blind_coverage"], "unsupported_build")
                counts = totals["blind_coverage_counts"]
                self.assertEqual(counts["unsupported_build"], len(parents))
                self.assertEqual(sum(counts.values()), len(parents))
                self.assertIn("extract_blinds.py", stderr)
                self.assertNotIn("Re-export", stderr)

    def indexed(self, build, rows, *, owner=200):
        player = {"character_net_guid": 200, "subject": "target"}
        self.export(rows, [player])
        write_manifest(self.root, {"players": [player], "replay_build": build,
                                   "net_field_export_groups": declaration_groups(blind.declarations(build))})
        write_rows(self.root / "actors.parquet", [blind.actor()])
        pq.write_table(pa.table({"net_guid": [208], "path": ["BlindManagerComponent"],
                                 "outer_net_guid": [owner]}), self.root / "net_guids.parquet")
        return effects.build(self.root)

    def test_both_indexed_orders_keep_the_sparse_mask_and_explicit_zero_causer(self):
        for build in (blind.OLD, blind.MIDDLE):
            item = blind.item(build=build, source=0)
            sparse = {h: item[h] for h in (3, 4, 9)}
            rows = [blind.delta(build=build, updates=[(0, patch)])[-1][1] for patch in (item, sparse)]
            rows.append(blind.delta(0, [], build=build)[0][1])
            doc = self.indexed(build, rows)
            first, second = doc["records"]
            self.assertEqual(first["values"]["CausingActor"], 0)
            self.assertEqual(first["values"]["SourceID"], "0")
            self.assertEqual(first["target_subject"], "target")
            self.assertEqual(second["blind_parent_row_ordinal"], 1)
            self.assertEqual(first["blind_evidence"], "raw_parent")
            self.assertEqual(set(second["values"]), {"BlindId", "StartNetMovementTime",
                                                    "SourceID" if build == blind.OLD else "EffectID"})
            self.assertEqual(doc["totals"]["blind_updates_from_parent"], 2)
            self.assertEqual(doc["totals"]["blind_coverage_counts"]["empty_delta"], 1)

    def test_manifest_build_controls_fourth_append_coverage(self):
        rows = [r for _, r in blind.delta(4, [(3, blind.item())])]
        for release, expected in (("13.11", "verified"), ("china-13.11", "blind_profile_capacity")):
            with self.subTest(release=release):
                doc = self.export(rows, build=blind.PREFIX + release)
                self.assertEqual(doc["totals"]["blind_coverage_counts"][expected], 1)
                self.assertEqual(doc["totals"]["verified_blind_updates"], int(expected == "verified"))
                self.assertEqual([r["blind_evidence"] for r in doc["records"]], [expected])

    def test_unmeasured_blind_layouts_preserve_only_observed_updates(self):
        for build in (blind.OLD, blind.MODERN):
            with self.subTest(build=build):
                rows = [r for _, r in blind.delta(4, build=build)]
                doc = self.indexed(build, rows) if build == blind.OLD else self.export(rows)
                totals = doc["totals"]
                self.assertEqual(totals["blind_coverage_counts"]["blind_profile_capacity"], 1)
                self.assertEqual(totals["verified_blind_updates"], 0)
                self.assertEqual(totals["unverified_blind_updates"], int(build == blind.MODERN))
                self.assertEqual([r["blind_evidence"] for r in doc["records"]],
                                 ["blind_profile_capacity"] if build == blind.MODERN else [])
                actual, stderr = self.cli_totals()
                self.assertEqual(actual, totals)
                self.assertIn("unmeasured ActiveBlinds", stderr)

    def test_indexed_children_are_checked_once_and_never_patched_over(self):
        for build in (blind.OLD, blind.MIDDLE):
            values = blind.item(build=build)
            names = blind.declarations(build)[blind.GROUP]
            children = [blind.parent(field_name=f"ActiveBlinds[0].{names[h][0]}", handle=h,
                                     compatible_checksum=None, bit_count=width, raw_bits=raw, **{key: value})
                        for h, (raw, width, key, value) in values.items()]
            parent = blind.delta(build=build)[0][1]
            gap = {"group_path": "Other", "field_name": "Other"}
            for rows, outcome in ((children, "verified"), (children[:-1], "missing_or_partial"),
                                  ([*children, gap], "missing_or_partial")):
                doc = self.indexed(build, [*rows, parent])
                self.assertEqual(doc["totals"]["blind_coverage_counts"][outcome], 1)
                self.assertEqual(doc["totals"]["blind_updates_from_parent"], 0)
                self.assertEqual(len(doc["records"]), 1)
                self.assertEqual(doc["records"][0]["blind_evidence"], outcome)

    def test_indexed_parent_requires_the_manager_outer_and_source_form(self):
        old = blind.delta(build=blind.OLD)[0][1]
        for build, owner in ((blind.OLD, 202), (blind.MIDDLE, 200)):
            doc = self.indexed(build, [old], owner=owner)
            self.assertEqual(doc["totals"]["blind_parent_decode_rejections"], 1)
            self.assertEqual(doc["records"], [])

    def test_indexed_parent_needs_both_lifetime_and_outer_columns(self):
        for table, columns in (("actors", {"actor_net_guid": [200]}),
                               ("net_guids", {"net_guid": [208], "path": ["BlindManagerComponent"]})):
            self.indexed(blind.OLD, [blind.delta(build=blind.OLD)[0][1]])
            pq.write_table(pa.table(columns), self.root / f"{table}.parquet")
            doc = effects.build(self.root)
            self.assertEqual(doc["totals"]["blind_coverage"], "unsupported_build")
            self.assertEqual(doc["records"], [])

    def test_cli_warns_on_missing_children_and_preserves_json_stdout(self):
        parent = self.wire_blind()[-1]
        for row, warn in ((parent, True), (dict(parent, raw_bits=b"\x02\0", bit_count=16), False)):
            totals = self.export([row])["totals"]
            actual, stderr = self.cli_totals()
            self.assertEqual(actual, totals)
            self.assertEqual("Re-export" in stderr, warn)

    def test_possessed_devices_keep_evidence_without_player_hits(self):
        for device in (412, 798, 1170, 1534, 1884):
            with self.subTest(device=device):
                doc = self.export(self.blind(device) + self.blind(20, 2, 2)
                                  + self.blind(device, 3, 3))
                self.assertEqual(doc["totals"]["player_blind_update"], 1)
                self.assertEqual(doc["totals"]["unconfirmed_target_observations"], 2)
                self.assertEqual([r["values"]["CausingActor"] for r in doc["records"]], [100] * 3)
                self.assertEqual(doc["records"][1]["target_subject"], "target")

    def test_device_only_flash_is_preserved_with_zero_player_observations(self):
        doc = self.export(self.blind(412))
        self.assertEqual(len(doc["records"]), 1)
        self.assertEqual(doc["totals"]["player_blind_update"], 0)
        self.assertEqual(doc["records"][0]["values"]["CausingActor"], 100)

    def test_active_blinds_reject_a_self_owned_component(self):
        with self.assertRaisesRegex(ValueError, "object_net_guid"):
            self.export([dict(r, object_net_guid=20) for r in self.blind(20)])

    def test_invalid_coordinates_in_other_groups_cannot_affect_an_observation(self):
        row = self.row(20, "MulticastPlayContinuousEffect.EffectID", 51, rpc=True)
        unrelated = dict(row, group_path="Other", time_ms=None, actor_net_guid=None)
        record, = self.export([unrelated, row])["records"]
        self.assertEqual(record["values"], {"EffectID": 51})
        for column in ("time_ms", "packet_id", "channel_index", "actor_net_guid"):
            with self.subTest(column=column), self.assertRaises(ValueError):
                self.export([row, dict(row, **{column: None})])
        self.assertIsNone(self.export([dict(row, object_net_guid=None)])["records"][0]["object_net_guid"])

    def test_a_float_alias_cannot_identify_a_subject_or_a_container_path(self):
        self.export([self.row(20, "MulticastPlayContinuousEffect.EffectContainer", 99, rpc=True)])
        path = self.root / "fields.parquet"
        table = read_parquet(path)
        for name in ("actor_net_guid", "time_ms", "packet_id", "channel_index",
                     "object_net_guid", "value_i64"):
            with self.subTest(name=name):
                index = table.column_names.index(name)
                pq.write_table(table.set_column(index, name, table[name].cast(pa.float64())), path)
                self.assert_export_refused(effects.main, self.root, self.root / "out", prior=b"old")

    def test_effect_container_checks_type_raw_value_and_range(self):
        field = self.row(20, "MulticastPlayContinuousEffect.EffectContainer", 99, rpc=True)
        for changes in ({"raw_bits": bytes(1), "bit_count": 8}, {"value_i64": -1},
                        {"value_i64": 2**32}, {"value_i64": None, "value_f64": 99.0}):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                self.export([dict(field, **changes)])

    def test_blind_index_must_be_canonical_before_publication(self):
        for name in ("ActiveBlinds[-1].EffectID", "ActiveBlinds[01].EffectID",
                     "ActiveBlinds[INVALID].EffectID", "ActiveBlinds[0]."):
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "ActiveBlinds"):
                self.export([self.row(20, name, 1)])

    def test_non_text_effect_parameter_name_is_a_controlled_failure(self):
        self.export([self.row(20, "MulticastPlayContinuousEffect.EffectID", 7, rpc=True)])
        path = self.root / "fields.parquet"
        table = read_parquet(path)
        pq.write_table(table.set_column(table.column_names.index("field_name"),
                                        "field_name", pa.array([7])), path)
        self.assert_export_refused(effects.main, self.root, self.root / "out", prior=b"old")

    def test_nearsight_start_and_stop_use_body_identity(self):
        fields = []
        for actor in (412, 20):
            for rpc in ("MulticastPlayContinuousEffect", "MulticastStopContinuousEffect"):
                fields.append(self.row(actor, rpc + ".EffectID", 1, rpc=True))
                if rpc.startswith("MulticastPlay"):
                    fields.append(self.row(actor, rpc + ".EffectContainer", 99, rpc=True))
        doc = self.export(fields)
        self.assertEqual(doc["totals"]["player_continuous_start"], 1)
        self.assertEqual(doc["totals"]["player_continuous_stop"], 1)
        self.assertEqual(len(doc["records"]), 4)
        self.assertEqual(doc["records"][0]["effect_container_path"],
                         "FXC_Wraith_Q_NearsightMissile_Nearsight_C")

    def test_same_packet_invocations_and_array_items_do_not_merge(self):
        fields = [self.row(20, "MulticastPlayContinuousEffect.EffectID", n, rpc=True)
                  for n in (1, 2)]
        fields += [self.row(20, f"ActiveBlinds[{n}].EffectID", n + 3) for n in (0, 1)]
        doc = self.export(fields)
        self.assertEqual([r["values"]["EffectID"] for r in doc["records"]], [1, 2, 3, 4])
        self.assertEqual(doc["totals"]["same_packet_parameter_restarts"], 1)

    def test_invocations_and_blind_evidence_span_batches_but_not_unrelated_effects(self):
        prefix = "MulticastPlayContinuousEffect"
        first = self.row(20, prefix + ".EffectID", 0, rpc=True)
        other = dict(first, group_path="Unrelated")
        active = dict(self.row(20, prefix + ".Active", rpc=True), value_bool=False)
        rows = [first, other, active, self.row(20, prefix, rpc=True),
                self.row(20, prefix + ".EffectContainer", 99, rpc=True), *self.wire_blind()]
        original = effects.iter_selected

        def small(*args, **kwargs):
            return original(*args, **{**kwargs, "batch_size": 1})

        with patch.object(effects, "iter_selected", small):
            doc = self.export(rows)
        self.assertEqual([r["values"] for r in doc["records"]],
                         [{"EffectID": 0, "Active": False}, {"EffectContainer": 99},
                          {"EffectID": -1, "CausingActor": 0}])
        self.assertIs(doc["records"][0]["values"]["Active"], False)
        self.assertEqual(doc["totals"]["other_effect_rows"], 1)
        self.assertEqual(doc["totals"]["blind_coverage_counts"]["verified"], 1)
        self.assertEqual(doc["totals"]["untyped_members"], 0)
        with self.assert_parquet_error(ValueError, "multiple typed values"):
            self.export([dict(first, value_bool=False)])

    def test_missing_and_conflicting_identities_are_not_players(self):
        for players in ([], [{"character_net_guid": 20, "subject": "a"},
                             {"character_net_guid": 20, "subject": "b"}]):
            doc = self.export(self.blind(20), players)
            self.assertEqual(doc["totals"]["player_blind_update"], 0)
            self.assertIsNone(doc["records"][0]["target_subject"])

    @staticmethod
    def spawned(state, value, time_ms, name="SpawnedCharacter",
                group="/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"):
        return {"time_ms": time_ms, "packet_id": time_ms, "channel_index": 33,
                "actor_net_guid": state, "object_net_guid": None,
                "group_path": group, "field_name": name, "value_i64": value}

    def reconnect(self, extra=()):
        """PlayerState 256 is given 1510, loses it on a disconnect, and
        reconnects as 45530 -- the manifest keeps 45530."""
        players = [{"actor_net_guid": 256, "subject": "reconnected",
                    "character_net_guid": 45530}]
        fields = [self.spawned(256, 1510, 66), self.spawned(256, 0, 1851838),
                  self.spawned(256, 45530, 1948245), *extra]
        for actor in (1510, 45530, 777):
            fields += [self.row(actor, "MulticastPlayContinuousEffect.EffectID", 1, rpc=True),
                       self.row(actor, "MulticastPlayContinuousEffect.EffectContainer", 99,
                                rpc=True)]
        return self.export(fields, players)

    def test_an_earlier_pawn_of_a_reconnected_player_is_still_a_player_body(self):
        doc = self.reconnect()
        by_actor = {r["actor_net_guid"]: r for r in doc["records"]}
        self.assertEqual(by_actor[1510]["target_identity"], "player_body")
        self.assertEqual(by_actor[1510]["target_subject"], "reconnected")
        self.assertIn("SpawnedCharacter history", by_actor[1510]["identity_provenance"])
        self.assertEqual(by_actor[45530]["identity_provenance"],
                         "manifest.players.character_net_guid (SpawnedCharacter)")
        self.assertEqual(doc["totals"]["player_continuous_start"], 2)
        self.assertEqual(doc["totals"]["player_body_via_non_final_spawned_character"], 1)
        self.assertEqual(
            doc["totals"]["player_identity"]["non_final_spawned_character_pawns"], 1)

    def test_a_pawn_carrying_the_players_state_but_never_spawned_is_not_a_body(self):
        """Astra's Rift_TargetingForm_PC_C: its own PlayerState names the player
        and PossessedCharacter points at it, but SpawnedCharacter never does."""
        form = "/Game/Characters/Rift/Rift_TargetingForm_PC.Rift_TargetingForm_PC_C"
        doc = self.reconnect([self.spawned(777, 256, 90, "PlayerState", form),
                              self.spawned(256, 777, 90, "PossessedCharacter")])
        by_actor = {r["actor_net_guid"]: r for r in doc["records"]}
        self.assertEqual(by_actor[777]["target_identity"], "unconfirmed_actor")
        self.assertIsNone(by_actor[777]["target_subject"])
        self.assertEqual(doc["totals"]["unconfirmed_target_observations"], 1)

    def test_every_identity_count_is_reported_with_its_zero(self):
        totals = self.export(self.blind(20))["totals"]
        self.assertEqual(totals["player_body_via_non_final_spawned_character"], 0)
        self.assertEqual(totals["player_identity"]["pawns_claimed_by_multiple_player_states"], 0)

    def test_untyped_member_stays_missing_and_wrong_group_is_ignored(self):
        fields = [self.row(20, "ActiveBlinds[0].InitialDuration")]
        wrong = self.row(20, "ActiveBlinds[0].EffectID", 1)
        wrong["group_path"] = "/unrelated"
        doc = self.export(fields + [wrong])
        self.assertIsNone(doc["records"][0]["values"]["InitialDuration"])
        self.assertNotIn("EffectID", doc["records"][0]["values"])
        self.assertEqual(doc["totals"]["untyped_members"], 1)
