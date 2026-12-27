import contextlib
import io
import json

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, read_parquet, replace_column_value, rewrite_parquet, run_cli
import extract_ability_lifecycle as lifecycle
import test_controlled_pawns as pawn
from wire_fixtures import FIELD_SCHEMA

ACTOR_SCHEMA = pa.schema([
    ("time_ms", pa.uint32()), ("packet_id", pa.uint32()),
    ("channel_index", pa.uint32()), ("actor_net_guid", pa.uint32()),
    ("event", pa.string()), ("class_path", pa.string())])


class AbilityLifecycleTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp()
        (self.root / "manifest.json").write_text(json.dumps({"players": [
            {"character_net_guid": 50, "subject": "player-50"}]}), encoding="utf-8")

    def write(self, actors, fields):
        # Only actor-level properties have a null object_net_guid.
        field_schema = pa.schema([
            ("time_ms", pa.uint32()), ("packet_id", pa.uint32()),
            ("channel_index", pa.uint32()), ("actor_net_guid", pa.uint32()),
            ("object_net_guid", pa.uint32()),
            ("group_path", pa.string()), ("field_name", pa.string()),
            ("value_i64", pa.int64())])
        pq.write_table(pa.Table.from_pylist(actors, schema=ACTOR_SCHEMA), self.root / "actors.parquet")
        pq.write_table(pa.Table.from_pylist(fields, schema=field_schema), self.root / "fields.parquet")
        return lifecycle.build(self.root)

    @staticmethod
    def actor(time, packet, channel, guid, event, path=None):
        return {"time_ms": time, "packet_id": packet, "channel_index": channel,
                "actor_net_guid": guid, "event": event, "class_path": path}

    @staticmethod
    def field(time, packet, channel, guid, name, value,
              group="/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"):
        return {"time_ms": time, "packet_id": packet, "channel_index": channel,
                "actor_net_guid": guid, "group_path": group,
                "field_name": name, "value_i64": value}

    def test_links_only_replicated_manifest_player_reference(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path),
                          self.actor(30, 3, 7, 100, "close")],
                         [self.field(20, 2, 7, 100, "Instigator", 50)])
        row = doc["records"][0]
        self.assertEqual(row["linked_player_subject"], "player-50")
        self.assertEqual(row["replicated_instigator"]["evidence"][0]["packet_id"], 2)

    def test_links_an_earlier_pawn_of_a_reconnected_player(self):
        """The manifest keeps only the last SpawnedCharacter; the pawn the
        player had before reconnecting is still that player's body."""
        (self.root / "manifest.json").write_text(json.dumps({"players": [
            {"actor_net_guid": 256, "character_net_guid": 50, "subject": "player-50"}]}),
            encoding="utf-8")
        state = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path),
                          self.actor(30, 3, 7, 100, "close")],
                         [self.field(1, 1, 5, 256, "SpawnedCharacter", 40, state),
                          self.field(2, 2, 5, 256, "SpawnedCharacter", 0, state),
                          self.field(3, 3, 5, 256, "SpawnedCharacter", 50, state),
                          self.field(20, 2, 7, 100, "Instigator", 40)])
        row = doc["records"][0]
        self.assertEqual(row["linked_player_net_guid"], 40)
        self.assertEqual(row["linked_player_subject"], "player-50")
        self.assertEqual(row["player_reference_provenance"],
                         "spawned_character_history_reference")
        self.assertEqual(doc["totals"]["linked_via_non_final_spawned_character"], 1)
        self.assertEqual(doc["totals"]["player_identity"]["non_final_spawned_character_pawns"], 1)
        again, main, checkpoints = self.counted_field_scans(lifecycle.build, self.root)
        self.assertEqual((again, main, checkpoints), (doc, 1, 0))
        rewrite_parquet(self.root / "fields.parquet", "field_name", row_group_size=2)
        encoded, main, checkpoints = self.counted_field_scans(lifecycle.build, self.root)
        self.assertEqual((encoded, main, checkpoints), (doc, 1, 0))

    def test_spawned_character_row_on_candidate_channel_and_duplicate_owner(self):
        state = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"),
                          self.actor(30, 3, 7, 100, "close")],
                         [self.field(15, 1, 7, 100, "SpawnedCharacter", 50, state),
                          self.field(20, 2, 7, 100, "Owner", 50),
                          self.field(20, 2, 7, 100, "Owner", 50)])
        row = doc["records"][0]
        self.assertEqual((row["replicated_owner"]["status"],
                          len(row["replicated_owner"]["evidence"])), ("resolved", 2))
        self.assertEqual((row["linked_player_net_guid"], row["unresolved_reasons"]), (50, ["instigator_missing"]))

    def test_malformed_spawned_character_precedes_malformed_actor(self):
        self.write([self.actor(10, 1, 7, 100, "open")],
                   [self.field(5, 1, 5, 256, "SpawnedCharacter", 50,
                              "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C")])
        replace_column_value(self.root / "fields.parquet", "value_i64", -1)
        replace_column_value(self.root / "actors.parquet", "time_ms", 10.5)
        with self.assertRaisesRegex(ValueError, "SpawnedCharacter"):
            lifecycle.build(self.root)

    def test_dormant_is_last_seen_evidence_and_not_close(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path),
                          self.actor(40, 4, 7, 100, "dormant")], [])
        row = doc["records"][0]
        self.assertEqual(row["lifecycle_status"], "right_censored")
        self.assertIsNone(row["closed_time_ms"])
        self.assertEqual(row["last_seen_event_time_ms"], 40)
        self.assertEqual(doc["totals"]["went_dormant"], 1)

    def test_a_wake_on_the_same_channel_keeps_the_same_instance(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path),
                          self.actor(20, 2, 7, 100, "dormant"),
                          self.actor(30, 3, 7, 100, "open", path),
                          self.actor(40, 4, 7, 100, "close")], [])
        self.assertEqual(len(doc["records"]), 1)
        row = doc["records"][0]
        self.assertEqual((row["opened_time_ms"], row["closed_time_ms"],
                          row["lifecycle_status"]), (10, 40, "closed"))
        self.assertEqual(row["dormant_observations"],
                         [{"time_ms": 20, "packet_id": 2}])
        self.assertNotIn("channel_reused_without_close", row["unresolved_reasons"])
        self.assertEqual(doc["totals"]["went_dormant"], 1)

    def test_reopen_on_another_channel_without_dormancy_supersedes_the_old_instance(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path),
                          self.actor(20, 2, 8, 100, "open", path),
                          self.actor(30, 3, 8, 100, "close")], [])
        first, second = doc["records"]
        self.assertIn("channel_reused_without_close", first["unresolved_reasons"])
        self.assertIsNone(first["closed_time_ms"])
        self.assertEqual((second["channel_index"], second["closed_time_ms"]), (8, 30))

    def test_a_dormant_event_on_another_channel_does_not_mark_this_channel_dormant(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path),
                          self.actor(20, 2, 8, 100, "dormant"),
                          self.actor(30, 3, 7, 100, "open", path)], [])
        first, second = doc["records"]
        self.assertIn("channel_reused_without_close", first["unresolved_reasons"])
        self.assertEqual(first["dormant_observations"], [])
        self.assertEqual(doc["totals"]["went_dormant"], 0)
        self.assertEqual((second["opened_time_ms"], second["channel_index"]), (30, 7))

    def test_a_wake_on_another_channel_continues_the_instance(self):
        """The sleeping actor holds no channel: another actor may take it."""
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path),
                          self.actor(20, 2, 7, 100, "dormant"),
                          self.actor(25, 3, 7, 200, "open", path),
                          self.actor(30, 4, 8, 100, "open", path),
                          self.actor(40, 8, 8, 100, "close")],
                         [self.field(31, 6, 7, 100, "Owner", 60),
                          self.field(35, 7, 8, 100, "Owner", 50)])
        self.assertEqual([row["actor_net_guid"] for row in doc["records"]], [100, 200])
        first = doc["records"][0]
        self.assertEqual((first["opened_time_ms"], first["channel_index"], first["closed_time_ms"]),
                         (10, 7, 40))
        self.assertNotIn("channel_reused_without_close", first["unresolved_reasons"])
        self.assertEqual(first["replicated_owner"]["net_guid"], 50)
        self.assertEqual(first["linked_player_subject"], "player-50")
        self.assertEqual(doc["totals"]["woke_from_dormancy"], 1)

    def test_owner_writes_need_both_clocks_and_an_active_channel(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        actors = [self.actor(10, 10, 7, 100, "open", path), self.actor(20, 20, 7, 100, "dormant"),
                  self.actor(30, 30, 8, 100, "open", path), self.actor(40, 40, 8, 100, "close")]
        for ms, packet, channel, valid in ((11, 9, 7, False), (10, 10, 7, True), (20, 20, 7, True),
                                            (25, 25, 7, False), (31, 29, 8, False), (30, 30, 8, True),
                                            (39, 41, 8, False), (40, 40, 8, True)):
            with self.subTest(ms=ms, packet=packet, channel=channel):
                row, = self.write(actors, [self.field(ms, packet, channel, 100, "Owner", 50)])["records"]
                self.assertEqual(row["linked_player_net_guid"], 50 if valid else None)

    def test_wake_class_conflict_keeps_references_without_a_player_link(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        other = "/Game/Characters/Sarge/S0/Ability_E/Wall.Wall_C"
        actors = [self.actor(10, 10, 7, 100, "open", path), self.actor(20, 20, 7, 100, "dormant"),
                  self.actor(30, 30, 8, 100, "open", other)]
        fields = [self.field(15, 15, 7, 100, "Owner", 50), self.field(35, 35, 8, 100, "Owner", 50, other)]
        for row in self.write(actors, fields)["records"]:
            with self.subTest(path=row["class_path"]):
                self.assertEqual(row["replicated_owner"]["net_guid"], 50)
                self.assertIn("wake_class_conflict", row["unresolved_reasons"])
                self.assertIsNone(row["linked_player_subject"])

    def test_missing_character_or_asset_segment_is_not_an_ability_class(self):
        for path in ("/Game/Characters//S0/Ability_E/A.A_C", "/Game/Characters/Sarge/S0/Ability_E/"):
            with self.subTest(path=path):
                self.assertIsNone(lifecycle.classify_candidate(path))

    def test_exact_asset_can_supply_a_slot_outside_an_ability_folder(self):
        leaf = "GameObject_Aggrobot_Reclaim_Orb_SeekerNade"
        orb = f"/Game/Characters/AggroBot/S0/ReclaimOrbs/{leaf}.{leaf}_C"
        unknown = "/Game/Characters/AggroBot/S0/Ability_Q/Unknown.Unknown_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", orb),
                          self.actor(20, 2, 8, 200, "open", unknown)], [])
        first, second = doc["records"]
        self.assertEqual((first["ability_slot"], first["actor_category"],
                          first["classification_provenance"]), ("Ability1", "reclaim_orb", "exact_class_path"))
        self.assertIsNone(first["linked_player_net_guid"])
        self.assertEqual((second["ability_slot"], second["actor_category"],
                          second["classification_evidence"]), (None, None, "Ability_Q"))
        self.assertEqual(doc["totals"]["exact_class_matches"], 1)
        self.assertEqual(doc["totals"]["actor_categories"], {"reclaim_orb": 1, "unmapped": 1})
        for other in (orb.replace("AggroBot", "Aggrobot"), orb + "_ClassNetCache",
                      orb.replace("ReclaimOrbs", "Other")):
            with self.subTest(path=other):
                self.assertIsNone(lifecycle.classify_candidate(other))

    def test_a_wake_under_another_class_is_a_conflict_not_a_continuation(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        other = "/Game/Characters/Sarge/S0/Ability_E/Wall.Wall_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path),
                          self.actor(20, 2, 7, 100, "dormant"),
                          self.actor(30, 3, 7, 100, "open", other),
                          self.actor(40, 4, 7, 100, "close")], [])
        first, second = doc["records"]
        self.assertEqual((first["class_path"], first["closed_time_ms"]), (path, None))
        self.assertEqual((second["class_path"], second["closed_time_ms"]), (other, 40))
        for row in (first, second):
            self.assertIn("wake_class_conflict", row["unresolved_reasons"])
            self.assertNotIn("channel_reused_without_close", row["unresolved_reasons"])
        self.assertEqual(doc["totals"]["woke_from_dormancy"], 0)

    def test_summary_prints_every_reason_and_counter_including_zeros(self):
        self.write([self.actor(10, 1, 7, 100, "open", "/Game/Props/X.X_C"),
                    self.actor(20, 2, 7, 100, "close")], [])
        out = self.root / "out.json"
        with contextlib.redirect_stdout(io.StringIO()) as printed:
            self.assertEqual(lifecycle.main(["--export", str(self.root), "--out", str(out)]), 0)
        text = printed.getvalue()
        for reason in lifecycle.UNRESOLVED_REASONS:
            self.assertIn(f'"{reason}": ', text)
        self.assertIn('"channel_reused_without_close": 0', text)
        self.assertIn('"dormant": 0', text)
        self.assertIn("went dormant: 0", text)
        self.assertIn("lifetimes continued by a wake: 0", text)

    def test_channel_reuse_cannot_attach_old_actors_owner(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path),
                          self.actor(20, 2, 7, 100, "close"),
                          self.actor(30, 3, 7, 200, "open", path)],
                         [self.field(15, 1, 7, 100, "Owner", 50)])
        self.assertIsNone(doc["records"][1]["linked_player_net_guid"])

    def test_reopened_same_guid_does_not_look_into_new_instance(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path),
                          self.actor(30, 3, 7, 100, "open", path)],
                         [self.field(31, 4, 7, 100, "Owner", 50)])
        first, second = doc["records"]
        self.assertIsNone(first["linked_player_net_guid"])
        self.assertEqual(second["linked_player_net_guid"], 50)

    def test_late_owner_update_after_close_remains_unresolved(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path),
                          self.actor(20, 2, 7, 100, "close")],
                         [self.field(21, 3, 7, 100, "Owner", 50)])
        row = doc["records"][0]
        self.assertIsNone(row["linked_player_net_guid"])
        self.assertIn("owner_missing", row["unresolved_reasons"])

    def test_vague_keyword_class_is_not_a_candidate(self):
        doc = self.write([self.actor(10, 1, 7, 100, "open",
                          "/Game/Props/SmokeWallTrap.SmokeWallTrap_C")], [])
        self.assertEqual(doc["records"], [])

    def test_conflicting_replicated_updates_are_preserved_unresolved(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path)],
                         [self.field(11, 2, 7, 100, "Owner", 50),
                          self.field(12, 3, 7, 100, "Owner", 60)])
        owner = doc["records"][0]["replicated_owner"]
        self.assertEqual(owner["status"], "conflicting_updates")
        self.assertIsNone(owner["net_guid"])
        self.assertEqual(len(owner["evidence"]), 2)

    def test_component_owner_is_ignored_despite_same_outer_actor(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path)],
                         [self.field(11, 2, 7, 100, "Owner", 50,
                          "/Game/Characters/Components/AbilityComponent.AbilityComponent_C")])
        row = doc["records"][0]
        self.assertIsNone(row["linked_player_net_guid"])
        self.assertIn("component_reference_rows_ignored", row["unresolved_reasons"])

    def test_nested_reference_is_not_actor_evidence_even_with_same_group(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        field = dict(self.field(11, 2, 7, 100, "Instigator", 50), object_net_guid=101)
        doc = self.write([self.actor(10, 1, 7, 100, "open", path)], [field])
        row = doc["records"][0]
        self.assertIsNone(row["linked_player_net_guid"])
        self.assertIn("component_reference_rows_ignored", row["unresolved_reasons"])

    def test_conflicting_manifest_subjects_fail_closed(self):
        (self.root / "manifest.json").write_text(json.dumps({"players": [
            {"character_net_guid": 50, "subject": "one"},
            {"character_net_guid": 50, "subject": "two"}]}), encoding="utf-8")
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path)],
                         [self.field(11, 2, 7, 100, "Owner", 50)])
        row = doc["records"][0]
        self.assertIsNone(row["linked_player_net_guid"])
        self.assertIn("manifest_character_guid_conflict", row["unresolved_reasons"])
        self.assertEqual(doc["totals"]["conflicting_manifest_character_guids"], 1)

    def test_conflicting_body_claim_blocks_the_other_role(self):
        (self.root / "manifest.json").write_text(json.dumps({"players": [
            {"character_net_guid": 50, "subject": "one"},
            {"character_net_guid": 50, "subject": "two"},
            {"character_net_guid": 60, "subject": "three"}]}), encoding="utf-8")
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        for owner, instigator in ((50, 60), (60, 50)):
            with self.subTest(owner=owner):
                doc = self.write([self.actor(10, 1, 7, 100, "open", path)],
                                 [self.field(11, 2, 7, 100, "Owner", owner),
                                  self.field(12, 3, 7, 100, "Instigator", instigator)])
                row, = doc["records"]
                self.assertIsNone(row["linked_player_net_guid"])
                self.assertIsNone(row["linked_player_subject"])
                self.assertIn("manifest_character_guid_conflict", row["unresolved_reasons"])

    def test_zero_is_preserved_as_explicit_null_reference(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path)],
                         [self.field(11, 2, 7, 100, "Owner", 0)])
        owner = doc["records"][0]["replicated_owner"]
        self.assertEqual(owner["status"], "null_reference")
        self.assertEqual(owner["evidence"][0]["net_guid"], 0)

    def test_same_packet_channel_reopen_is_visible_ambiguity(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path),
                          self.actor(10, 1, 7, 200, "open", path)],
                         [self.field(10, 1, 7, 200, "Owner", 50)])
        reasons = [reason for row in doc["records"]
                   for reason in row["unresolved_reasons"]]
        self.assertIn("channel_reused_without_close", reasons)
        self.assertIn("same_packet_channel_reopen_ambiguous", reasons)
        self.assertIsNone(doc["records"][1]["linked_player_net_guid"])

    def test_same_packet_close_then_reopen_blocks_new_identity_link(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path),
                          self.actor(20, 2, 7, 100, "close"),
                          self.actor(20, 2, 7, 100, "open", path)],
                         [self.field(20, 2, 7, 100, "Owner", 50)])
        reopened = doc["records"][1]
        self.assertIn("same_packet_channel_reopen_ambiguous",
                      reopened["unresolved_reasons"])
        self.assertIsNone(reopened["linked_player_net_guid"])
        self.assertIsNone(doc["records"][0]["linked_player_net_guid"])

    def test_later_reuse_preserves_ambiguity_at_open_only_for_affected_instances(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path),
                          self.actor(20, 2, 7, 100, "close"),
                          self.actor(20, 2, 7, 200, "open", path),
                          self.actor(30, 3, 7, 300, "open", path)],
                         [self.field(20, 2, 7, 200, "Owner", 50),
                          self.field(30, 3, 7, 300, "Owner", 50)])
        _, middle, last = doc["records"]
        self.assertIn("same_packet_channel_reopen_ambiguous", middle["unresolved_reasons"])
        self.assertIn("channel_reused_without_close", middle["unresolved_reasons"])
        self.assertIsNone(middle["linked_player_net_guid"])
        self.assertEqual(last["linked_player_net_guid"], 50)

    def test_conflict_in_one_role_blocks_stable_other_role_link(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path)], [
            self.field(11, 2, 7, 100, "Owner", 50),
            self.field(12, 3, 7, 100, "Owner", 60),
            self.field(13, 4, 7, 100, "Instigator", 50),
        ])
        row = doc["records"][0]
        self.assertEqual(row["replicated_instigator"]["net_guid"], 50)
        self.assertEqual(row["replicated_owner"]["status"], "conflicting_updates")
        self.assertIsNone(row["linked_player_net_guid"])

    def assert_rejected(self, filename, column, value):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        self.write([self.actor(10, 1, 7, 100, "open", path)],
                   [self.field(20, 2, 7, 100, "Owner", 50),
                    self.field(20, 2, 7, 100, "Instigator", 50)])
        replace_column_value(self.root / filename, column, value)
        with self.subTest(filename=filename, column=column, value=value), self.assertRaises(ValueError):
            lifecycle.build(self.root)

    def test_rejects_malformed_float_clocks(self):
        for filename in ("actors.parquet", "fields.parquet"):
            for column in ("time_ms", "packet_id"):
                for value in (10.5, float("inf")):
                    self.assert_rejected(filename, column, value)

    def test_rejects_negative_and_too_large_u32(self):
        for filename in ("actors.parquet", "fields.parquet"):
            for column in ("time_ms", "packet_id", "actor_net_guid", "channel_index"):
                for value in (-1, 2**32):
                    self.assert_rejected(filename, column, value)

    def test_rejects_integral_float_join_keys(self):
        for filename in ("actors.parquet", "fields.parquet"):
            for column, value in (("actor_net_guid", 100.0), ("channel_index", 7.0)):
                self.assert_rejected(filename, column, value)

    def test_lifecycle_links_require_one_verified_typed_reference(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        state = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
        for name in ("Owner", "Instigator", "SpawnedCharacter"):
            for column, value in (("raw_bits", b"\x00"), ("value_bool", False), ("bit_count", 7)):
                with self.subTest(field=name, column=column):
                    row = self.field(20, 2, 7, 100, name, 50, state if name == "SpawnedCharacter" else path)
                    self.write([self.actor(10, 1, 7, 100, "open", path)], [row])
                    fields = self.root / "fields.parquet"
                    with pq.ParquetFile(fields) as table:
                        source = table.read()
                    extra = {"raw_bits": b"\x64", "bit_count": 8, column: value}
                    for key, item in extra.items():
                        source = source.append_column(key, pa.array([item]))
                    pq.write_table(source, fields)
                    with self.assertRaises(ValueError):
                        lifecycle.build(self.root)

    def test_self_owner_is_not_an_instigator(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        actors = [self.actor(10, 1, 7, 100, "open", path)]
        doc = self.write(actors, [self.field(20, 2, 7, 100, "Instigator", 100)])
        self.assertEqual(doc["records"][0]["replicated_instigator"]["net_guid"], 100)
        with self.assertRaisesRegex(ValueError, "Owner"):
            self.write(actors, [self.field(20, 2, 7, 100, "Owner", 100)])

    def test_rejects_malformed_value_i64_on_linked_reference(self):
        for value in (50.5, 50.0, "50", True, -1, 2**32):
            self.assert_rejected("fields.parquet", "value_i64", value)

    def test_ignored_component_value_is_never_used_as_a_reference(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        nested = self.field(11, 2, 7, 100, "Owner", 50)
        nested["object_net_guid"] = 101
        self.write([self.actor(10, 1, 7, 100, "open", path)], [nested])
        replace_column_value(self.root / "fields.parquet", "value_i64", 50.5)
        row = lifecycle.build(self.root)["records"][0]
        self.assertIn("component_reference_rows_ignored", row["unresolved_reasons"])
        self.assertIsNone(row["linked_player_net_guid"])

    def test_null_reference_value_is_preserved(self):
        path = "/Game/Characters/Sarge/S0/Ability_Q/Zone.Zone_C"
        doc = self.write([self.actor(10, 1, 7, 100, "open", path)],
                         [self.field(11, 2, 7, 100, "Owner", None)])
        owner = doc["records"][0]["replicated_owner"]
        self.assertEqual((owner["status"], owner["evidence"]), ("missing", []))


class InstigatorTests(TempDirTestCase):
    DART = ("/Game/Characters/Hunter/S0/Ability_E/Drone/"
            "GameObject_Hunter_E_Drone_RevealDart.GameObject_Hunter_E_Drone_RevealDart_C")

    def setUp(self):
        self.root = self.tmp()
        self.classes = pawn.CLASSES | {80: self.DART}
        self.actors = [AbilityLifecycleTests.actor(1, 1, a // 2, a, "open", path)
                       for a, path in self.classes.items()]
        groups = [{"path": path, "fields": [
            {"name": name, "handle": h, "compatible_checksum": crc}
            for name, (h, crc) in pawn.FIELDS.items()]} for path in sorted(set(self.classes.values()))]
        self.manifest = {"replay_build": pawn.BUILD, "net_field_export_groups": groups,
                         "players": [{"actor_net_guid": 20, "character_net_guid": 40, "subject": "first"},
                                     {"actor_net_guid": 24, "character_net_guid": 44, "subject": "second"}]}
        self.links = [self.row(i, a, key, v) for i, a, key, v in pawn.LINKS]

    def row(self, i=40, a=80, key="Instigator", v=60, **options):
        return pawn.row(a, key, v, i, classes=self.classes, value_i64=v, **options)

    def write(self, rows):
        (self.root / "manifest.json").write_text(json.dumps(self.manifest), encoding="utf-8")
        pq.write_table(pa.Table.from_pylist(self.actors, schema=ACTOR_SCHEMA), self.root / "actors.parquet")
        pq.write_table(pa.Table.from_pylist(rows, schema=FIELD_SCHEMA), self.root / "fields.parquet",
                       row_group_size=3)

    @staticmethod
    def dart(doc):
        return next(r for r in doc["records"] if r["actor_net_guid"] == 80)

    def evidence(self, *rows, links=None):
        self.write([*(self.links if links is None else links), *rows])
        return self.dart(lifecycle.build(self.root, with_instigators=True))["instigator_evidence"]

    def test_one_scan_prior_body_and_drone_keep_the_original_lifetime_links(self):
        self.write([*self.links, self.row(), self.row(41)])
        doc, main, checkpoints = self.counted_field_scans(lambda: lifecycle.build(self.root, with_instigators=True))
        self.assertEqual((main, checkpoints), (1, 0))
        self.assertEqual((doc["totals"]["verified_instigators"], doc["totals"]["via_controlled_pawn"]), (2, 1))
        drone = next(r for r in doc["records"] if r["actor_net_guid"] == 60)
        self.assertEqual(drone["linked_player_net_guid"], 40)
        self.assertIsNone(drone["instigator_evidence"]["controlled_pawn"])
        dart = self.dart(doc)
        self.assertIsNone(dart["linked_player_net_guid"])
        proof = dart["instigator_evidence"]
        self.assertEqual(proof["physical_row_ordinal"], 7)
        self.assertEqual(proof["body"], drone["instigator_evidence"]["body"])
        self.assertTrue(proof["same_character_path_segment"])
        self.assertEqual(proof["body"]["player_state_net_guid"], 20)
        self.assertEqual(proof["controlled_pawn"]["pawn_player_state_row_ordinal"], 6)
        self.assertNotIn("first", json.dumps(proof))
        for record in doc["records"]:
            del record["instigator_evidence"]
        for key in ("verified_instigators", "via_controlled_pawn"):
            del doc["totals"][key]
        self.assertEqual(doc, lifecycle.build(self.root))

    def test_a_proxy_on_another_character_preserves_the_instigator_without_matching_the_class(self):
        path = ("/Game/Characters/Sequoia/S0/Ability_X/"
                "Equippable_Sequoia_X_ArenaTeleport.Equippable_Sequoia_X_ArenaTeleport_C")
        self.classes[80] = self.actors[-1]["class_path"] = path
        for entry in self.manifest["net_field_export_groups"]:
            if entry["path"] == self.DART:
                entry["path"] = path
        proof = self.evidence(self.row(v=40))
        self.assertEqual(proof["body"]["character_net_guid"], 40)
        self.assertFalse(proof["same_character_path_segment"])

    def test_no_chain_through_owner_or_another_player(self):
        self.assertIsNone(self.evidence(self.row(key=pawn.OWNER)))
        self.assertIsNone(self.evidence(self.row(key=pawn.OWNER, v=44), self.row()))
        self.assertIsNone(self.evidence(self.row(key=pawn.OWNER, v=44), self.row(v=40)))
        self.assertIsNone(self.evidence(self.row(key=pawn.OWNER), self.row(41, key=pawn.OWNER, v=44), self.row()))
        self.assertIsNone(self.evidence(self.row(v=80)))
        self.assertIsNone(self.evidence(self.row(v=44)))
        self.assertIsNone(self.evidence(self.row(v=88)))
        self.assertIsNone(self.evidence(self.row(), self.row(41, v=44)))
        self.manifest["players"][1]["character_net_guid"] = 60
        self.assertIsNone(self.evidence(self.row()))

    def test_an_anonymous_final_body_cannot_supply_the_earlier_state_identity(self):
        del self.manifest["players"][0]["actor_net_guid"]
        self.assertIsNone(self.evidence(self.row()))
        self.assertIsNone(self.evidence(self.row(v=40)))

    def test_first_positive_write_cannot_borrow_later_evidence_or_another_clock(self):
        self.assertIsNone(self.evidence(self.row(32), self.links[-1], self.row(41), links=self.links[:-1]))
        self.assertIsNone(self.evidence(self.row(), links=self.links[:-1] + [dict(self.links[-1], packet_id=42)]))
        self.assertIsNone(self.evidence(self.row(), links=self.links[:-1] + [dict(self.links[-1], time_ms=42)]))
        self.assertIsNone(self.evidence(self.row(36, 60, pawn.PS, 0), self.row()))
        self.assertIsNone(self.evidence(self.row(36, 20, pawn.BODY, 0), self.row(v=40)))
        self.assertEqual(self.evidence(self.row(v=0), self.row(41))["physical_row_ordinal"], 8)

    def test_invalid_declaration_and_untyped_conflict_block_the_proof(self):
        for change in ({"handle": 12}, {"compatible_checksum": 0}, {"object_net_guid": 82}):
            with self.subTest(change=change):
                self.assertIsNone(self.evidence(self.row(**change)))
        self.assertIsNone(self.evidence(self.row(), dict(self.row(41, v=44), value_i64=None)))
        self.manifest["net_field_export_groups"] = [g for g in self.manifest["net_field_export_groups"]
                                                    if g["path"] != self.DART]
        self.assertIsNone(self.evidence(self.row()))

    def test_channel_reuse_clears_prior_proof_on_the_closed_actor(self):
        self.actors.extend([AbilityLifecycleTests.actor(50, 50, 40, 80, "close"),
                            AbilityLifecycleTests.actor(50, 50, 40, 90, "open", self.DART)])
        self.assertIsNone(self.evidence(self.row()))

    def test_cli_requires_full_evidence_only_when_requested(self):
        self.write([*self.links, self.row()])
        out = self.root / "result.json"
        argv = ["--export", str(self.root), "--out", str(out)]
        code, text, errors = run_cli(lifecycle.main, *argv, "--with-instigators")
        self.assertEqual((code, errors), (0, ""))
        self.assertIn("verified instigators: 2; via controlled pawn: 1", text)
        saved = out.read_bytes()
        self.assertEqual(self.dart(json.loads(saved))["instigator_evidence"]["physical_row_ordinal"], 7)
        fields = self.root / "fields.parquet"
        reduced = read_parquet(fields).drop(["handle", "compatible_checksum"])
        pq.write_table(reduced, fields)
        code, _, error = run_cli(lifecycle.main, *argv, "--with-instigators")
        self.assertEqual(code, 1)
        self.assertIn("handle", error)
        self.assertEqual(out.read_bytes(), saved)
        self.assertEqual(run_cli(lifecycle.main, *argv)[0], 0)
        self.assertNotIn("instigator_evidence", self.dart(json.loads(out.read_bytes())))
