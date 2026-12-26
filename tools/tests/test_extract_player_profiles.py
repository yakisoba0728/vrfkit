"""`extract_player_profiles.py`: loadouts, tiers, crosshairs, callouts, force modules, frame times."""
from __future__ import annotations

import json
import struct

import pyarrow as pa
import pyarrow.parquet as pq

from support import DEEP_JSON, ExportTestCase, denied_stat, replace_column_value, run_cli
from wire_fixtures import FIELD_SCHEMA, field_row, packed
import extract_player_profiles as profiles

PS = profiles.PLAYER_STATE
CALLOUT = "/Script/ShooterGame.CalloutRegionTrackingComponent"
FORCE = "/Script/ShooterGame.ForceModuleManagerComponent_ClassNetCache"
GAME_STATE = "/Game/GameModes/Bomb/BombGameState.BombGameState_C_ClassNetCache"
#: player state, pawn
A = {"ps": 10, "pawn": 100, "subject": "subject-a"}
B = {"ps": 20, "pawn": 200, "subject": "subject-b"}
LOADOUT = {"subject": "subject-a", "characterId": "char-1", "loadout": {
    "sprays": {"spraySelections": [{"assetId": "S1"}]},
    "expressions": {"aESSelections": [{"assetId": "E1", "typeId": "T1"}]},
    "items": {"I1": {"iD": "I1", "typeId": "IT", "sockets": {
        "SK": {"iD": "SK", "item": {"iD": "SKI", "typeId": "SKT"}}}}},
    "dynamicOptions": {}}}


def row(t, packet, actor, group, name, **kw):
    return field_row(time_ms=t, packet_id=packet, actor_net_guid=actor, group_path=group,
                     field_name=name, **kw)


def float32(value):
    return struct.pack("<f", value)


class ProfileFixture(ExportTestCase):
    def base_rows(self):
        return [row(1, 1, p["ps"], PS, "SpawnedCharacter", value_i64=p["pawn"], bit_count=16)
                for p in (A, B)]

    def write(self, rows, *, game_specific=None, net_guids=None, actors=None):
        pq.write_table(pa.Table.from_pylist(sorted(rows, key=lambda r: (r["time_ms"], r["packet_id"])),
                                            schema=FIELD_SCHEMA), self.export / "fields.parquet")
        names = {7001: "/Game/Force/ForceModule_Tag_Heavy_C", 7002: "/Game/Force/DeathForceModule_C"} \
            if net_guids is None else net_guids
        pq.write_table(pa.table({"net_guid": pa.array(list(names), pa.uint32()),
                                 "path": list(names.values())}), self.export / "net_guids.parquet")
        actors = {8001: "/Game/Weapons/Vandal.Vandal_C"} if actors is None else actors
        pq.write_table(pa.table({"actor_net_guid": pa.array(list(actors), pa.uint32()),
                                 "class_path": list(actors.values())}), self.export / "actors.parquet")
        data = [json.dumps({"serializedVersion": 1}), json.dumps({"playerLoadouts": [LOADOUT]})] \
            if game_specific is None else game_specific
        manifest = {"replay_build": "++Ares-Core+release-test", "game_specific_data": data,
                    "players": [{"actor_net_guid": p["ps"], "subject": p["subject"],
                                 "character_net_guid": p["pawn"], "character_net_guids": [p["pawn"]]}
                                for p in (A, B)]}
        (self.export / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        return self.export

    def build(self, rows, **kw):
        return profiles.build(self.write([*self.base_rows(), *rows], **kw))

    def build_with_raw_bits(self, rows, raw_bits):
        self.write([*self.base_rows(), *rows])
        replace_column_value(self.export / "fields.parquet", "raw_bits", raw_bits)
        return profiles.build(self.export)

    def player(self, document, subject):
        return next(p for p in document["players"] if p["subject"] == subject)


class PlayerStateTests(ProfileFixture):
    def test_field_mask_handles_suffixes_and_local_dictionaries(self):
        suffix = "_0_" + "AB" * 16
        labels = ["Ping" + suffix, "CurrentRegion" + suffix, profiles.APPLY + "Module",
                  profiles.FRAME_TIME + suffix, "Ping" + suffix.lower(),
                  "Ping" + suffix.replace("0", "\u0660"), "Ping" + suffix + "\n", None]
        groups = [PS, CALLOUT, FORCE, GAME_STATE, PS, PS, PS, PS, PS, None]
        indices = pa.array([0, 1, 2, 3, 4, 5, 6, 7, None, 0], pa.int8())
        names = pa.DictionaryArray.from_arrays(indices, pa.array(labels))
        first = pa.record_batch([pa.array(groups).dictionary_encode(), names],
                                names=["group_path", "field_name"])
        second = pa.record_batch([pa.array([PS]).dictionary_encode(),
                                  pa.array(["Other"]).dictionary_encode().cast(names.type)],
                                 names=first.schema.names)
        expected = [True] * 4 + [False] * 3 + [None] * 3
        table = pa.Table.from_batches([first, second])
        self.assertEqual(profiles._mask(first).to_pylist(), expected)
        self.assertEqual(profiles._mask(table.slice(1)).to_pylist(), expected[1:] + [False])
        self.assertEqual(profiles._mask(pa.table(table.to_pydict())).to_pylist(), expected + [False])

    def test_mask_checks_group_before_field(self):
        with self.assertRaisesRegex(KeyError, "group_path"):
            profiles._mask(pa.table({"time_ms": [1]}))

    def test_player_body_resolution_uses_the_profile_scan(self):
        rows = [*self.base_rows(), row(9, 3, A["pawn"], CALLOUT, "CurrentRegion", value_i64=7),
                row(9, 3, B["pawn"], CALLOUT, "CurrentRegion"), row(9, 4, 500, CALLOUT, "CurrentRegion")]
        result = profiles.build(self.write(rows))
        self.assertEqual(result["counts"]["rows with no usable value"], 1)
        self.assertEqual(result["counts"]["callout rows of actors that are not a player body"], 1)
        self.assert_shared_bodies(profiles.build, self.export)

    def test_game_specific_data_must_be_a_sequence_of_entries(self):
        for value in ("text", {}, False, 5):
            with self.subTest(value=value), self.assertRaisesRegex(ValueError, "game_specific_data"):
                self.build([], game_specific=value)

    def test_a_callout_component_cannot_be_the_pawn_itself(self):
        with self.assertRaisesRegex(ValueError, "object_net_guid"):
            self.build([row(9, 3, A["pawn"], CALLOUT, "CurrentRegion", object_net_guid=A["pawn"], value_i64=7)])

    def test_float_profile_join_keys_are_not_coerced(self):
        self.write([row(9, 3, A["pawn"], CALLOUT, "CurrentRegion", value_i64=7)])
        self.assert_rejects_float_keys(profiles, ("actors", "actor_net_guid"),
                                      ("fields", "time_ms"), ("fields", "packet_id"),
                                      ("fields", "actor_net_guid"))

    def test_unrelated_paths_ending_with_a_known_class_name_are_ignored(self):
        rows = [row(10, 2, A["pawn"], "/Other" + CALLOUT, "CurrentRegion", value_i64=7),
                row(20, 3, 5, "/Other" + GAME_STATE, profiles.FRAME_TIME, value_f64=9.0),
                row(30, 4, A["pawn"], "/Other" + FORCE, profiles.APPLY + "Character", value_i64=100)]
        document = self.build(rows)
        self.assertIsNone(document["summary"]["server_frame_time_ms"])
        self.assertEqual(document["force_modules"], [])
        self.assertEqual(document["counts"]["callout rows"], 0)

    def test_profile_references_and_integers_outside_the_wire_range_are_counted(self):
        rows = [row(10, 2, A["ps"], PS, "Ping", value_i64=1 << 16),
                row(10, 3, A["ps"], PS, "SpectatedPlayer", value_i64=-1),
                row(10, 4, A["pawn"], CALLOUT, "CurrentRegion", value_i64=1 << 32),
                row(10, 5, A["ps"], PS, "NumUltimatePoints", value_i64=1 << 31),
                row(10, 6, A["pawn"], FORCE, profiles.APPLY + "HandleNumber", value_i64=-1),
                row(10, 7, A["pawn"], FORCE, profiles.APPLY + "Source",
                    raw_bits=b"\\x03\\x00", bit_count=16)]
        document = self.build(rows)
        self.assertEqual(document["counts"]["rows with no usable value"], len(rows))
        player = self.player(document, A["subject"])
        self.assertIsNone(player["ping_ms"])
        self.assertIsNone(player["ultimate"]["points_last"])
        self.assertEqual(player["spectating"]["subjects"], {})
        self.assertEqual(player["callout_regions"]["visits"], {})
        handle, source = document["force_modules"]
        self.assertIsNone(handle["handle_number"])
        self.assertIsNone(source["source_net_guid"])

    def test_a_loadout_is_joined_by_subject_with_opaque_ids_only(self):
        document = self.build([])
        loadout = self.player(document, "subject-a")["loadout"]
        self.assertEqual(loadout["character_id"], "char-1")
        self.assertEqual(loadout["expressions"], [{"asset_id": "E1", "type_id": "T1"}])
        self.assertEqual(loadout["items"], [{"id": "I1", "type_id": "IT", "sockets": [
            {"socket_id": "SK", "item_id": "SKI", "item_type_id": "SKT"}]}])
        self.assertIsNone(self.player(document, "subject-b")["loadout"])
        counts = document["counts"]
        self.assertEqual((counts["game_specific_data entries"], counts["loadouts"],
                          counts["manifest players without a loadout"]), (2, 1, 1))

    def test_a_game_specific_entry_that_is_not_json_is_counted_and_the_rest_still_read(self):
        document = self.build([], game_specific=["{not json", json.dumps({"playerLoadouts": [LOADOUT]})])
        self.assertEqual(document["counts"]["game_specific_data entries that did not parse"], 1)
        self.assertIsNotNone(self.player(document, "subject-a")["loadout"])

    def test_a_game_specific_entry_that_is_not_an_object_is_counted(self):
        document = self.build([], game_specific=["[]", "null", json.dumps({"playerLoadouts": [LOADOUT]})])
        self.assertEqual(document["counts"]["game_specific_data entries that did not parse"], 2)
        self.assertIsNotNone(self.player(document, "subject-a")["loadout"])

    def test_a_loadout_for_a_player_the_manifest_lacks_is_counted(self):
        stranger = {**LOADOUT, "subject": "subject-z"}
        document = self.build([], game_specific=[json.dumps({"playerLoadouts": [LOADOUT, stranger]})])
        self.assertEqual(document["counts"]["loadouts of players not in the manifest"], 1)

    def test_malformed_nested_loadout_shapes_count_the_entry_and_apply_nothing(self):
        for loadout in (
                [1], [], {"items": ["I1"]}, {"items": []}, {"sprays": ["S1"]},
                {"sprays": {"spraySelections": {"S1": 1}}}, {"expressions": ["E1"]},
                {"expressions": {"aESSelections": {"E1": 1}}}, {"expressions": {"aESSelections": ["E1"]}},
                {"items": {"I1": []}}, {"items": {"I1": {"sockets": ["SK"]}}},
                {"items": {"I1": {"sockets": {"SK": []}}}},
                {"items": {"I1": {"sockets": {"SK": {"item": ["SKI"]}}}}}):
            with self.subTest(loadout=loadout):
                bad = {"subject": "subject-b", "loadout": loadout}
                document = self.build([], game_specific=[json.dumps({"playerLoadouts": [LOADOUT, bad]})])
                counts = document["counts"]
                self.assertEqual((counts["game_specific_data entries that did not parse"],
                                  counts["loadouts"]), (1, 0))
                self.assertEqual([p["loadout"] for p in document["players"]], [None, None])

    def test_wrong_player_loadouts_shapes_count_the_entry_not_a_loadout(self):
        for value in ({"subject": "subject-a"}, "subject-a", 5):
            with self.subTest(value=value):
                document = self.build([], game_specific=[
                    json.dumps({"playerLoadouts": value}), json.dumps({"playerLoadouts": [LOADOUT]})])
                counts = document["counts"]
                self.assertEqual((counts["game_specific_data entries that did not parse"],
                                  counts["loadouts"]), (1, 1))
                self.assertIsNotNone(self.player(document, "subject-a")["loadout"])

    def test_duplicate_nonfinite_and_deep_json_entries_are_counted_and_skipped(self):
        loadout = json.dumps(LOADOUT)
        bad_entries = {
            "duplicate key": '{"playerLoadouts": [%s], "playerLoadouts": []}' % loadout,
            "nested duplicate key": '{"playerLoadouts": [{"subject": "subject-a", '
                                    '"loadout": {"items": {}, "items": []}}]}',
            "NaN": '{"playerLoadouts": [{"subject": "subject-a", '
                   '"loadout": {"dynamicOptions": NaN}}]}',
            "Infinity": '{"playerLoadouts": [{"subject": "subject-a", '
                        '"loadout": {"dynamicOptions": Infinity}}]}',
            "overflow": '{"playerLoadouts": [{"subject": "subject-a", '
                        '"loadout": {"dynamicOptions": 1e309}}]}',
            "deep": DEEP_JSON,
        }
        for name, bad in bad_entries.items():
            with self.subTest(name):
                document = self.build([], game_specific=[bad, json.dumps({"playerLoadouts": [LOADOUT]})])
                counts = document["counts"]
                self.assertEqual((counts["game_specific_data entries that did not parse"],
                                  counts["loadouts"]), (1, 1))
                self.assertIsNotNone(self.player(document, "subject-a")["loadout"])

    def test_non_loadout_metadata_and_duplicate_subjects_keep_their_semantics(self):
        second = json.loads(json.dumps(LOADOUT))
        second["characterId"] = "char-2"
        document = self.build([], game_specific=[
            json.dumps({"serializedVersion": 1}),
            json.dumps({"subject": "subject-a"}),
            json.dumps({"playerLoadouts": []}),
            json.dumps({"playerLoadouts": None}),
            json.dumps({"playerLoadouts": [LOADOUT]}),
            json.dumps({"playerLoadouts": [second]}),
        ])
        counts = document["counts"]
        self.assertEqual((counts["game_specific_data entries"],
                          counts["game_specific_data entries that did not parse"],
                          counts["loadouts"]), (6, 0, 2))
        self.assertEqual(self.player(document, "subject-a")["loadout"]["character_id"], "char-2")

    def test_loadouts_without_a_subject_are_counted_without_failing_the_entry(self):
        document = self.build([], game_specific=[json.dumps({"playerLoadouts": [
            "not an object", {"loadout": {}}, LOADOUT]})])
        counts = document["counts"]
        self.assertEqual((counts["game_specific_data entries that did not parse"],
                          counts["loadouts"], counts["loadouts without a subject"]), (0, 3, 2))
        self.assertIsNotNone(self.player(document, "subject-a")["loadout"])

    def test_tier_crosshair_ultimate_and_ping_come_from_the_player_state(self):
        rows = [row(10, 2, A["ps"], PS, "CompetitiveTier", value_i64=8),
                row(10, 2, A["ps"], PS, "Opacity", value_f64=0.75),
                row(11, 3, A["ps"], PS, "Opacity", value_f64=0.5),
                row(10, 2, A["ps"], PS, "bHasOutline", value_bool=True),
                row(10, 2, A["ps"], PS, "NumUltimatePoints", value_i64=3),
                row(20, 4, A["ps"], PS, "NumUltimatePoints", value_i64=0),
                row(20, 4, A["ps"], PS, "TotalAcquiredUltimatePoints", value_i64=7),
                row(30, 5, A["ps"], PS, "bUltimateActive", value_bool=True, bit_count=1, raw_bits=b"\1"),
                row(30, 5, A["ps"], PS, "bUltimateActive", value_bool=True),
                row(31, 6, A["ps"], PS, "bUltimateActive", value_bool=False),
                row(32, 7, A["ps"], PS, "bUltimateActive", value_bool=True),
                *[row(40 + i, 10 + i, A["ps"], PS, "Ping", value_i64=v) for i, v in enumerate((30, 50, 40))]]
        a = self.player(self.build(rows), "subject-a")
        self.assertEqual(a["competitive_tier"], 8)
        self.assertEqual((a["crosshair"]["Opacity"], a["crosshair"]["bHasOutline"]), (0.5, True))
        self.assertEqual(a["ultimate"], {"points_peak": 3, "points_last": 0, "total_acquired_last": 7,
                                         "activations": 2})
        self.assertEqual(a["ping_ms"], {"count": 3, "min": 30, "median": 40, "p99": 50, "max": 50})

    def test_an_unreadable_ultimate_write_does_not_make_a_second_activation(self):
        rows = [row(30, 5, A["ps"], PS, "bUltimateActive", value_bool=True),
                row(31, 6, A["ps"], PS, "bUltimateActive", bit_count=8, raw_bits=b"\1"),
                row(32, 7, A["ps"], PS, "bUltimateActive", value_bool=True)]
        document = self.build(rows)
        self.assertEqual(self.player(document, "subject-a")["ultimate"]["activations"], 1)
        self.assertEqual(document["counts"]["rows with no usable value"], 1)

    def test_region_zero_is_no_region_counted_and_not_a_visit(self):
        rows = [row(10 + i, 2 + i, A["pawn"], CALLOUT, "CurrentRegion", value_i64=v)
                for i, v in enumerate((5, 0, 5))]
        document = self.build(rows)
        self.assertEqual(self.player(document, "subject-a")["callout_regions"],
                         {"transitions": 1, "distinct": 1, "visits": {5: 2}})
        self.assertEqual(document["counts"]["callout rows naming no region"], 1)

    def test_end_of_life_cleanup_lists_are_counted(self):
        document = self.build([row(10, 2, 6, FORCE, profiles.CLEANUP, bit_count=16, raw_bits=b"\0\0")])
        self.assertEqual(document["counts"]["force module end-of-life cleanup rows"], 1)
        self.assertEqual(document["force_modules"], [])

    def test_only_a_present_but_unreadable_force_member_counts_as_a_failed_read(self):
        document = self.build([row(10, 2, 6, FORCE, profiles.APPLY + "ModuleType", bit_count=3,
                                   raw_bits=b"\1"),
                               row(10, 2, 6, FORCE, profiles.APPLY + "Duration", bit_count=0)])
        self.assertEqual(document["force_modules"][0]["module_type"], 1)
        self.assertEqual(document["counts"]["force apply members read from raw bits"], 1)
        self.assertIsNone(document["force_modules"][0]["duration"])
        self.assertEqual(document["counts"]["rows with no usable value"], 1)

    def test_a_member_never_replicated_is_null_not_zero(self):
        b = self.player(self.build([]), "subject-b")
        self.assertIsNone(b["competitive_tier"])
        self.assertIsNone(b["ping_ms"])
        self.assertTrue(all(v is None for v in b["crosshair"].values()))
        self.assertIsNone(b["ultimate"]["points_peak"])
        self.assertEqual(b["ultimate"]["activations"], 0)

    def test_an_untyped_one_bit_member_is_read_from_the_bit_and_counted(self):
        rows = [row(10, 2, A["ps"], PS, "bUseCustomColor", bit_count=1, raw_bits=b"\x01"),
                row(10, 2, B["ps"], PS, "bUseCustomColor", bit_count=1, raw_bits=b"\x00")]
        document = self.build(rows)
        self.assertIs(self.player(document, "subject-a")["crosshair"]["bUseCustomColor"], True)
        self.assertIs(self.player(document, "subject-b")["crosshair"]["bUseCustomColor"], False)
        self.assertEqual(document["counts"]["untyped one-bit rows read from the bit"], 2)

    def test_a_malformed_one_bit_raw_window_is_no_usable_value_not_decoded(self):
        rows = [row(10, 2, A["ps"], PS, "bUseCustomColor", value_bool=True),
                row(11, 3, B["ps"], PS, "bUseCustomColor", bit_count=1)]
        for bad in ([1], "x", b"\x01\x02"):
            with self.subTest(raw_bits=bad):
                document = self.build_with_raw_bits(rows, bad)
                self.assertIs(self.player(document, "subject-a")["crosshair"]["bUseCustomColor"], True)
                self.assertIsNone(self.player(document, "subject-b")["crosshair"]["bUseCustomColor"])
                counts = document["counts"]
                self.assertEqual((counts["untyped one-bit rows read from the bit"],
                                  counts["rows with no usable value"]), (0, 1))

    def test_a_row_with_no_value_is_counted_and_leaves_the_member_null(self):
        rows = [row(10, 2, A["ps"], PS, "Opacity", bit_count=32, raw_bits=float32(1.0))]
        document = self.build(rows)
        self.assertIsNone(self.player(document, "subject-a")["crosshair"]["Opacity"])
        self.assertEqual(document["counts"]["rows with no usable value"], 1)

    def test_a_non_finite_crosshair_value_is_null_and_counted(self):
        rows = [row(10, 2, A["ps"], PS, "Opacity", value_f64=0.5),
                row(11, 3, A["ps"], PS, "Opacity", value_f64=float("nan")),
                row(10, 2, A["ps"], PS, "LineLength", value_f64=float("inf"))]
        document = self.build(rows)
        a = self.player(document, "subject-a")
        self.assertEqual((a["crosshair"]["Opacity"], a["crosshair"]["LineLength"]), (None, None))
        self.assertEqual(document["counts"]["rows with no usable value"], 2)

    def test_an_unreadable_last_write_keeps_history_but_clears_the_current_value(self):
        names = ("CompetitiveTier", "NumUltimatePoints", "TotalAcquiredUltimatePoints")
        rows = [row(10, 2, A["ps"], PS, key, value_i64=7) for key in names]
        rows += [row(11, 3, A["ps"], PS, key, value_bool=False, value_i64=8) for key in names]
        document = self.build(rows)
        player = self.player(document, "subject-a")
        self.assertEqual(player["competitive_tiers_seen"], [7])
        self.assertEqual(player["ultimate"]["points_peak"], 7)
        self.assertIsNone(player["competitive_tier"])
        self.assertIsNone(player["ultimate"]["points_last"])
        self.assertIsNone(player["ultimate"]["total_acquired_last"])
        self.assertEqual(document["counts"]["rows with no usable value"], 3)

    def test_state_conflicts_cannot_supply_a_measurement(self):
        rows = [row(10, 2, A["ps"], PS, "Ping", value_bool=False, value_i64=41),
                row(11, 3, A["ps"], PS, "bHasOutline", value_i64=1),
                row(12, 4, A["ps"], PS, "Ping", value_i64=42, bit_count=16, raw_bits=b"\x28\0"),
                row(13, 5, A["ps"], PS, "bShowLines", value_bool=True, bit_count=1, raw_bits=b"\0"),
                row(14, 6, A["ps"], PS, "CompetitiveTier", value_i64=3, bit_count=32, raw_bits=b"\2\0\0\0"),
                row(15, 7, A["ps"], PS, "Opacity", value_f64=0., bit_count=32, raw_bits=float32(-0.)),
                row(16, 8, A["ps"], PS, "SpectatedPlayer", value_i64=20, bit_count=8, raw_bits=packed(10))]
        result = self.build(rows)
        profile = self.player(result, "subject-a")
        self.assertIsNone(profile["ping_ms"])
        self.assertIsNone(profile["competitive_tier"])
        self.assertFalse(any(v is not None for v in profile["crosshair"].values()))
        self.assertEqual(profile["spectating"]["switches"], 0)
        self.assertEqual(result["counts"]["rows with no usable value"], len(rows))

    def test_a_player_state_field_with_a_property_guid_suffix_is_read(self):
        suffixed = "Opacity_0_" + "A" * 32
        document = self.build([row(10, 2, A["ps"], PS, suffixed, value_f64=0.5)])
        self.assertEqual(self.player(document, "subject-a")["crosshair"]["Opacity"], 0.5)

    def test_spectating_counts_switches_and_names_the_targets(self):
        rows = [row(10 + i, 2 + i, A["ps"], PS, "SpectatedPlayer", value_i64=v)
                for i, v in enumerate((0, 20, 20, 10, 0, 20))]
        a = self.player(self.build(rows), "subject-a")
        self.assertEqual(a["spectating"], {"switches": 3, "subjects": {"subject-a": 1, "subject-b": 3}})

    def test_the_swiftplay_player_state_group_is_read_like_the_bomb_one(self):
        swiftplay = profiles.PLAYER_STATE_GROUPS[1]
        rows = [row(10, 2, A["ps"], swiftplay, "CompetitiveTier", value_i64=11),
                row(10, 2, A["ps"], swiftplay, "Ping", value_i64=20)]
        a = self.player(self.build(rows), "subject-a")
        self.assertEqual((a["competitive_tier"], a["ping_ms"]["count"]), (11, 1))

    def test_a_player_state_the_manifest_lacks_is_counted_not_attributed(self):
        rows = [row(10, 2, 999, PS, "Ping", value_i64=5)]
        document = self.build(rows)
        self.assertEqual(document["counts"]["player state rows of players not in the manifest"], 1)
        self.assertEqual([p["ping_ms"] for p in document["players"]], [None, None])

    def test_a_repeated_net_guid_fails_loudly(self):
        self.write(self.base_rows())
        pq.write_table(pa.table({"net_guid": pa.array([7001, 7001], pa.uint32()),
                                 "path": ["/A/A_C", "/B/B_C"]}), self.export / "net_guids.parquet")
        with self.assertRaisesRegex(ValueError, "repeats"):
            profiles.build(self.export)


class ServerAndWorldTests(ProfileFixture):
    def frame(self, t, packet, **kw):
        return row(t, packet, 5, GAME_STATE, profiles.FRAME_TIME, **kw)

    def test_the_frame_time_is_read_typed_or_from_32_raw_bits(self):
        rows = [self.frame(10, 2, value_f64=8.0, bit_count=32, raw_bits=float32(8.0)),
                self.frame(11, 3, bit_count=32, raw_bits=float32(10.0)),
                self.frame(12, 4, bit_count=32, raw_bits=float32(100.0)),
                self.frame(13, 5, bit_count=32, raw_bits=float32(9.0))]
        document = self.build(rows)
        self.assertEqual(document["summary"]["server_frame_time_ms"],
                         {"count": 4, "min": 8.0, "median": 9.5, "p99": 100.0, "max": 100.0})
        counts = document["counts"]
        self.assertEqual((counts["frame times typed"], counts["frame times read from 32 raw bits"],
                          counts["frame times unreadable"]), (1, 3, 0))

    def test_typed_values_survive_missing_optional_columns(self):
        rows = [*self.base_rows(), self.frame(10, 2, value_f64=8.0),
                row(11, 3, A["ps"], PS, "Ping", value_i64=41)]
        self.write(rows)
        path = self.export / "fields.parquet"
        table = pa.Table.from_pylist(rows, schema=FIELD_SCHEMA)
        pq.write_table(table.drop(["value_str", "bit_count", "raw_bits"]), path)
        result = profiles.build(self.export)
        self.assertEqual(result["summary"]["server_frame_time_ms"]["median"], 8.)
        self.assertEqual(self.player(result, "subject-a")["ping_ms"]["median"], 41)

    def test_a_frame_time_that_is_neither_typed_nor_32_bits_is_unreadable_not_guessed(self):
        rows = [self.frame(10, 2, bit_count=16, raw_bits=b"\x00\x00"),
                self.frame(11, 3, bit_count=32, raw_bits=float32(float("inf"))),
                self.frame(12, 4, bit_count=32, raw_bits=float32(10.), value_f64=float("nan"))]
        document = self.build(rows)
        self.assertIsNone(document["summary"]["server_frame_time_ms"])
        counts = document["counts"]
        self.assertEqual((counts["frame times typed"], counts["frame times unreadable"],
                          counts["frame times not finite"]), (1, 1, 2))

    def test_a_malformed_frame_time_raw_window_is_unreadable_not_decoded(self):
        rows = [self.frame(10, 2, value_f64=8.0), self.frame(11, 3, bit_count=32)]
        for bad in ([0, 0, 192, 63], "abcd", b"\x00\x00\xc0?\x00"):
            with self.subTest(raw_bits=bad):
                document = self.build_with_raw_bits(rows, bad)
                self.assertEqual(document["summary"]["server_frame_time_ms"],
                                 {"count": 1, "min": 8.0, "median": 8.0, "p99": 8.0, "max": 8.0})
                counts = document["counts"]
                self.assertEqual((counts["frame times typed"], counts["frame times read from 32 raw bits"],
                                  counts["frame times unreadable"], counts["frame times not finite"]),
                                 (1, 0, 1, 0))

    def test_overlapping_or_wrong_typed_frame_times_are_unreadable_not_typed_or_raw(self):
        for kw in ({"value_f64": 10.0, "value_i64": 123}, {"value_i64": 123}, {"value_f64": 99.0}):
            with self.subTest(kw=kw):
                document = self.build([self.frame(10, 2, bit_count=32, raw_bits=float32(10.0), **kw)])
                self.assertIsNone(document["summary"]["server_frame_time_ms"])
                c = document["counts"]
                self.assertEqual((c["frame times typed"], c["frame times read from 32 raw bits"],
                                  c["frame times unreadable"], c["frame times not finite"]), (0, 0, 1, 0))

    def test_swiftplay_game_state_frame_time_is_read_like_the_bomb_one(self):
        swiftplay = ("/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/"
                     "Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C_ClassNetCache")
        rows = [row(10, 2, 5, swiftplay, profiles.FRAME_TIME, value_f64=8.0),
                self.frame(11, 3, bit_count=32, raw_bits=float32(10.0))]
        document = self.build(rows)
        stats = document["summary"]["server_frame_time_ms"]
        self.assertEqual((stats["count"], stats["min"], stats["max"]), (2, 8.0, 10.0))
        self.assertEqual(document["counts"]["frame times typed"], 1)

    def test_p99_is_the_nearest_rank_of_a_hundred_values(self):
        rows = [self.frame(10 + i, 2 + i, value_f64=float(i + 1)) for i in range(100)]
        stats = self.build(rows)["summary"]["server_frame_time_ms"]
        self.assertEqual((stats["p99"], stats["median"], stats["max"]), (99.0, 50.5, 100.0))

    def test_callouts_are_attributed_to_the_pawn_and_other_actors_are_counted(self):
        rows = [row(10 + i, 2 + i, A["pawn"], CALLOUT, "CurrentRegion", value_i64=v)
                for i, v in enumerate((5, 5, 6, 5))]
        rows.append(row(20, 9, 8001, CALLOUT, "CurrentRegion", value_i64=5))
        document = self.build(rows)
        self.assertEqual(self.player(document, "subject-a")["callout_regions"],
                         {"transitions": 3, "distinct": 2, "visits": {5: 3, 6: 1}})
        self.assertEqual(document["counts"]["callout rows"], 5)
        self.assertEqual(document["counts"]["callout rows of actors that are not a player body"], 1)

    def test_a_callout_row_with_no_value_is_counted_not_dropped(self):
        document = self.build([row(10, 2, A["pawn"], CALLOUT, "CurrentRegion")])
        self.assertEqual(document["counts"]["callout rows"], 1)
        self.assertEqual(document["counts"]["rows with no usable value"], 1)
        self.assertEqual(self.player(document, "subject-a")["callout_regions"]["distinct"], 0)

    def apply(self, t, packet, character=A["pawn"], module=7001, source=None, **kw):
        rows = [row(t, packet, 6, FORCE, profiles.APPLY + "Character", value_i64=character),
                row(t, packet, 6, FORCE, profiles.APPLY + "Module", value_i64=module),
                row(t, packet, 6, FORCE, profiles.APPLY + "ModuleType", value_i64=0),
                row(t, packet, 6, FORCE, profiles.APPLY + "HandleNumber", value_i64=packet),
                row(t, packet, 6, FORCE, profiles.APPLY + "SourceLocation", value_str="(1,2,3)")]
        if source is not None:
            rows.append(row(t, packet, 6, FORCE, profiles.APPLY + "Source", value_i64=source))
        if kw.get("duration") is not None:
            rows.append(row(t, packet, 6, FORCE, profiles.APPLY + "Duration", value_f64=kw["duration"]))
        return rows

    def test_force_members_may_not_bracket_a_gap_or_cross_a_component(self):
        character, module = self.apply(10, 2)[:2]
        split = [character, row(10, 2, 9, "Other", "Unknown"), module]
        for rows in (split, [character, dict(module, object_net_guid=12)],
                     [character, dict(module, channel_index=10)]):
            with self.subTest(rows=rows):
                document = self.build(rows)
                self.assertEqual([(m["subject"], m["module"]) for m in document["force_modules"]],
                                 [(A["subject"], None), (None, "ForceModule_Tag_Heavy_C")])
                self.assertEqual(document["counts"]["force module applies sharing a packet"], 1)

    def test_a_force_module_apply_names_module_source_and_player(self):
        rows = [*self.apply(10, 2, source=8001, duration=1.5), *self.apply(20, 3, module=7002)]
        document = self.build(rows)
        first, second = document["force_modules"]
        self.assertEqual((first["module"], first["source"], first["subject"], first["duration"]),
                         ("ForceModule_Tag_Heavy_C", "Vandal_C", "subject-a", 1.5))
        self.assertEqual((first["source_x"], first["source_y"], first["source_z"]), (1.0, 2.0, 3.0))
        self.assertEqual((second["module"], second["source"], second["duration"]),
                         ("DeathForceModule_C", None, None))
        self.assertEqual(document["summary"]["force_modules_by_module"],
                         {"DeathForceModule_C": 1, "ForceModule_Tag_Heavy_C": 1})
        self.assertEqual(document["counts"]["force module applies with an unnamed module"], 0)
        self.assertEqual(document["counts"]["force module applies sharing a packet"], 0)

        # Two applies in the same packet split cleanly when a member repeats.
        same_pkt = self.build([*self.apply(10, 2, module=7001), *self.apply(10, 2, module=7002)])
        self.assertEqual([m["module"] for m in same_pkt["force_modules"]],
                         ["ForceModule_Tag_Heavy_C", "DeathForceModule_C"])
        self.assertEqual(same_pkt["counts"]["force module applies"], 2)
        self.assertEqual(same_pkt["counts"]["force module applies sharing a packet"], 1)

    def test_untyped_force_members_use_only_complete_windows_and_count_absent_data(self):
        raw = {"Character": packed(A["pawn"]), "Module": packed(7001), "Source": packed(8001),
               "SourceLocation": struct.pack("<3d", 1, 2, 3), "Duration": float32(0.5),
               "HandleNumber": bytes([255]) * 4, "ModuleType": bytes([3]), "NetTimestamp": float32(1.)}
        rows = [row(10, 2, 6, FORCE, profiles.APPLY + name, raw_bits=data, bit_count=8 * len(data))
                for name, data in raw.items()]
        rows += [row(12, 3, 6, FORCE, profiles.APPLY + name) for name in raw]
        rows.append(row(13, 4, 6, FORCE, profiles.APPLY + "Source", raw_bits=bytes([1]), bit_count=8))
        result = self.build(rows)
        first, missing, invalid = result["force_modules"]
        self.assertEqual((first["subject"], first["module"], first["source"], first["module_type"]),
                         ("subject-a", "ForceModule_Tag_Heavy_C", "Vandal_C", 3))
        self.assertEqual((first["source_z"], first["duration"], first["handle_number"], first["net_timestamp"]),
                         (3.0, 0.5, 0xffffffff, 1.0))
        self.assertIsNone(missing["subject"])
        self.assertIsNone(invalid["source_net_guid"])
        self.assertEqual(result["counts"]["force apply members without typed values"], 17)
        self.assertEqual(result["counts"]["force apply members read from raw bits"], 8)
        self.assertEqual(result["counts"]["rows with no usable value"], 9)
        self.assertEqual(result["counts"]["untyped one-bit rows read from the bit"], 0)

    def test_agreeing_force_values_and_an_unsigned_handle(self):
        rows = self.apply(10, 2)
        raw = {"Module": packed(7001), "ModuleType": b"\0", "HandleNumber": b"\xff" * 4,
               "SourceLocation": struct.pack("<3d", 1, 2, 3)}
        for item in rows:
            member = item["field_name"][len(profiles.APPLY):]
            if member in raw:
                item.update(raw_bits=raw[member], bit_count=len(raw[member]) * 8)
            if member == "HandleNumber":
                item["value_i64"] = 0xffffffff
        document = self.build(rows)
        self.assertEqual(document["counts"]["rows with no usable value"], 0)
        self.assertEqual(document["force_modules"][0]["handle_number"], 0xffffffff)

    def test_an_apply_whose_module_cannot_be_named_is_counted_not_dropped(self):
        document = self.build(self.apply(10, 2, module=9999, source=9998))
        (apply,) = document["force_modules"]
        self.assertIsNone(apply["module"])
        counts = document["counts"]
        self.assertEqual((counts["force module applies"], counts["force module applies with an unnamed module"],
                          counts["force module applies with an unnamed source"]), (1, 1, 1))

    def test_denied_optional_lookup_tables_fail_without_replacing_the_report(self):
        self.write([*self.base_rows(), *self.apply(10, 2, source=8001)])
        out = self.root / "player_profiles.json"
        for name in ("net_guids.parquet", "actors.parquet"):
            with self.subTest(table=name), denied_stat(self.export / name):
                self.assert_export_refused(profiles.main, self.export, out, prior=b"previous")

    def test_non_finite_force_module_values_are_null_and_counted(self):
        rows = [row(10, 2, 6, FORCE, profiles.APPLY + "Character", value_i64=A["pawn"]),
                row(10, 2, 6, FORCE, profiles.APPLY + "Module", value_i64=7001),
                row(10, 2, 6, FORCE, profiles.APPLY + "Duration", value_f64=float("nan")),
                row(10, 2, 6, FORCE, profiles.APPLY + "SourceLocation", value_str="(nan,2,3)")]
        document = self.build(rows)
        (apply,) = document["force_modules"]
        self.assertIsNone(apply["duration"])
        self.assertEqual((apply["source_x"], apply["source_y"], apply["source_z"]),
                         (None, None, None))
        self.assertEqual(document["counts"]["rows with no usable value"], 2)

    def test_bad_force_apply_members_and_noncanonical_vectors_are_unusable_and_counted_once(self):
        for member, kw in (
                ("Module", {"value_i64": 7001, "value_bool": True}),
                ("Module", {"value_i64": 7001, "raw_bits": packed(7002), "bit_count": 16}),
                ("Duration", {"value_i64": 9}),
                ("Duration", {"value_f64": 3., "raw_bits": float32(4.), "bit_count": 32}),
                ("SourceLocation", {"value_str": "(9,2,3)", "value_i64": 7}),
                ("SourceLocation", {"value_str": "(1,2,3)", "raw_bits": struct.pack("<3d", 1, 2, 4),
                                    "bit_count": 192}),
                *[("SourceLocation", {"value_str": v}) for v in ("((1,2,3))", "(1,2,3))", "1,2,3)")]):
            with self.subTest(member=member, kw=kw):
                rows = [r for r in self.apply(10, 2, source=8001) if r["field_name"] != profiles.APPLY + member]
                document = self.build([*rows, row(10, 2, 6, FORCE, profiles.APPLY + member, **kw)])
                (apply,) = document["force_modules"]
                self.assertEqual((document["counts"]["rows with no usable value"], apply["module"],
                                  apply["duration"]),
                                 (1, None if member == "Module" else "ForceModule_Tag_Heavy_C", None))
                self.assertEqual((apply["source_x"], apply["source_y"], apply["source_z"]),
                                 (None, None, None) if member == "SourceLocation" else (1.0, 2.0, 3.0))

    def test_actor_close_rows_without_a_class_do_not_erase_class_resolution(self):
        self.write([*self.base_rows(), *self.apply(10, 2, source=8001)], actors={})
        pq.write_table(pa.table({
            "actor_net_guid": pa.array([8001, 8001], pa.uint32()),
            "class_path": pa.array(["/Game/Weapons/Vandal.Vandal_C", None], pa.string()),
        }), self.export / "actors.parquet")
        document = profiles.build(self.export)
        (apply,) = document["force_modules"]
        self.assertEqual(apply["source"], "Vandal_C")

    def test_removes_are_counted_by_module_type(self):
        rows = [row(10 + i, 2 + i, 6, FORCE, profiles.REMOVE + "ModuleType", value_i64=t)
                for i, t in enumerate((1, 1, 2))]
        document = self.build(rows)
        self.assertEqual(document["counts"]["force module removes"], 3)
        self.assertEqual(document["summary"]["force_module_removes_by_type"], {1: 2, 2: 1})

    def test_a_force_remove_without_a_module_type_is_counted_not_a_null_category(self):
        document = self.build([row(10, 2, 6, FORCE, profiles.REMOVE + "ModuleType")])
        self.assertEqual(document["counts"]["force module removes"], 1)
        self.assertEqual(document["counts"]["rows with no usable value"], 1)
        self.assertEqual(document["summary"]["force_module_removes_by_type"], {})

    def test_overlapping_or_wrong_typed_callouts_and_removes_are_unusable_and_counted_once(self):
        rows = [row(10, 2, A["pawn"], CALLOUT, "CurrentRegion", value_i64=5, value_bool=True),
                row(11, 3, A["pawn"], CALLOUT, "CurrentRegion", value_bool=True),
                row(12, 4, 6, FORCE, profiles.REMOVE + "ModuleType", value_i64=1, value_bool=True),
                row(13, 5, 6, FORCE, profiles.REMOVE + "ModuleType", value_bool=True),
                row(14, 6, 6, FORCE, profiles.REMOVE + "ModuleType", value_i64=2, bit_count=3, raw_bits=b"\1")]
        document = self.build(rows)
        c = document["counts"]
        self.assertEqual((c["callout rows"], c["force module removes"], c["rows with no usable value"]), (2, 3, 5))
        self.assertEqual(self.player(document, "subject-a")["callout_regions"]["distinct"], 0)
        self.assertEqual(document["summary"]["force_module_removes_by_type"], {})


class CliTests(ProfileFixture):
    def test_the_cli_writes_json_and_prints_every_count_including_zeros(self):
        self.write(self.base_rows())
        out = self.root / "player_profiles.json"
        self.assert_json_counts(
            profiles, out,
            "2 player(s): 1 loadout(s)")

    def test_the_output_may_not_overwrite_its_inputs_or_its_source(self):
        self.write(self.base_rows())
        self.assert_output_aliases_refused(profiles, "fields.parquet", "manifest.json")

    def test_bad_roster_is_refused_before_publishing(self):
        self.assert_rejects_bad_roster(profiles.main, self.write(self.base_rows()))

    def test_duplicate_player_keys_in_manifest_are_rejected(self):
        self.write(self.base_rows())
        out = self.root / "player_profiles.json"
        (self.export / "manifest.json").write_bytes(
            b'{"players":[{"actor_net_guid":1,"subject":"a","subject":"b"}]}')
        code, _, stderr = run_cli(profiles.main, "--export", self.export, "--out", out)
        self.assertEqual(code, 1, stderr)
        self.assertIn("duplicate", stderr.lower())
        self.assertFalse(out.exists())
