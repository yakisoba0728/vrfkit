"""Regression coverage for evidence-labelled derived match observations."""

from __future__ import annotations

from collections import Counter
import tempfile
from unittest import mock
import unittest
from pathlib import Path

import pyarrow as pa
import pyarrow.parquet as pq


from support import TempDirTestCase, read_parquet, replace_column_value, run_cli
import extract_match_observations as observations


def write_export(root: Path) -> None:
    pq.write_table(pa.table({
        "net_guid": [100, 300, 400, 401, 402, 500, 601, 700],
        "path": ["MagazineAmmo", None, "/State/ReloadState", "/State/IdleState", "/State/ReloadStateEmpty", None, None, "InventoryComponent"],
        "outer_net_guid": [200, 200, None, None, None, 600, None, 600],
    }), root / "net_guids.parquet")
    pq.write_table(pa.table({
        "group": ["roundStarted", "spikeDefused"],
        "time1": [0, 55],
    }), root / "events.parquet")
    rows = [
        (10, 1, 0, 100, "/Script/ShooterGame.AmmoComponent", "AuthResourceAmount", 30, None),
        (11, 1, 0, 100, "/Script/ShooterGame.AmmoComponent", "AuthResourceAmount", 30, None),
        (20, 2, 0, 100, "/Script/ShooterGame.AmmoComponent", "AuthResourceAmount", 28, None),
        (21, 2, 0, 0, "/Script/ShooterGame.ReplayEffectComponent_ClassNetCache", "ReplayPlayContinuousEffectAtLocation.EffectID", 7, None),
        (5, 1, 701, 700, "/Script/ShooterGame.AresInventory", "CurrentEquippable", 200, None),
        (30, 1, 701, 700, "/Script/ShooterGame.AresInventory", "NewCurrentEquippable", 201, None),
        (12, 1, 0, 300, "/Script/ShooterGame.EquippableStateMachineComponent", "CurrentState", 400, None),
        (25, 1, 0, 300, "/Script/ShooterGame.EquippableStateMachineComponent", "CurrentState", 401, None),
        (40, 1, 800, 0, "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C", "DefuseProgress", None, 0.0),
        (50, 1, 800, 0, "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C", "DefuseProgress", None, 1.0),
        (60, 1, 800, 0, "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C", "DefuseProgress", None, 0.0),
        (70, 1, 601, 0, "/Script/ShooterGame.OwnerExclusivePlayerInfo", "RoundInfos[3].StartOfRoundMoney", 800, None),
        (71, 1, 601, 0, "/Script/ShooterGame.OwnerExclusivePlayerInfo", "RoundInfos[3].EndOfRoundMoney", 900, None),
        (69, 1, 600, 0, "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C", "Owner", 42, None),
        (69, 2, 601, 0, "/Script/ShooterGame.OwnerExclusivePlayerInfo", "Owner", 42, None),
        (82, 1, 602, 0, "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C", "Owner", 43, None),
        (82, 2, 601, 0, "/Script/ShooterGame.OwnerExclusivePlayerInfo", "Owner", 43, None),
        (90, 1, 601, 0, "/Script/ShooterGame.OwnerExclusivePlayerInfo", "RoundInfos[4].EndOfRoundMoney", 1000, None),
        (80, 1, 900, 0, "/Script/ShooterGame.BaseTeamState", "LoadoutValue", 5000, None),
        (80, 1, 900, 0, "/Script/ShooterGame.BaseTeamState", "AverageLoadoutValue", 1000, None),
        (81, 1, 901, 0, "/Game/GameModes/Bomb/BombGameState.BombGameState_C", "TeamEconomy[0].LoadoutValue", 4500, None),
        (81, 1, 901, 0, "/Game/GameModes/Bomb/BombGameState.BombGameState_C", "TeamEconomy[0].AverageLoadoutValue", 900, None),
        (90, 1, 0, 500, "/Script/ShooterGame.MoneyManagementComponent", "Money", 1000, None),
        (100, 1, 0, 500, "/Script/ShooterGame.MoneyManagementComponent", "Money", 700, None),
        # The component state arrives across packets. A later duplicate must
        # not become a second observation.
        (101, 1, 910, 911, "/Script/ShooterGame.PurchasedItemComponent", "PurchasingPlayerState", 600, None),
        (102, 2, 910, 911, "/Script/ShooterGame.PurchasedItemComponent", "Purchaseable", 200, None),
        (102, 2, 910, 911, "/Script/ShooterGame.PurchasedItemComponent", "PurchasableTransactionSource", 2, None),
        (103, 3, 910, 911, "/Script/ShooterGame.PurchasedItemComponent", "Purchaseable", 200, None),
        (102, 2, 912, 913, "/Script/ShooterGame.PurchasedItemComponent", "Purchaseable", 201, None),
    ]
    names = ("time_ms", "packet_id", "actor_net_guid", "object_net_guid",
             "group_path", "field_name", "value_i64", "value_f64")
    table = pa.table({name: [row[index] for row in rows]
                      for index, name in enumerate(names)})
    # Match vrfkit's exported schema, including dictionary-encoded names.
    for name in ("group_path", "field_name"):
        table = table.set_column(table.schema.get_field_index(name), name,
                                 table[name].dictionary_encode())
    pq.write_table(table, root / "fields.parquet")


def append_field_rows(root: Path, rows: list[tuple]) -> None:
    """Append rows using the fixture's exported Arrow schema."""
    path = root / "fields.parquet"
    table = read_parquet(path)
    names = table.schema.names
    addition = pa.Table.from_pylist(
        [{name: row[index] for index, name in enumerate(names)} for row in rows],
        schema=table.schema,
    )
    pq.write_table(pa.concat_tables([table, addition]), path)


class MatchObservationTests(TempDirTestCase):
    def _replace_state_rows(self, root: Path, rows: list[tuple]) -> None:
        table = read_parquet(root / "fields.parquet")
        keep = pa.array([not group.endswith("EquippableStateMachineComponent")
                         for group in table["group_path"].to_pylist()])
        pq.write_table(table.filter(keep), root / "fields.parquet")
        append_field_rows(root, rows)

    def test_build_deduplicates_and_labels_all_v1_evidence(self):
        root = self.tmp()
        write_export(root)
        result = observations.build(root)

        self.assertEqual(len(result["ammo_changes"]), 1)
        self.assertEqual(result["ammo_changes"][0]["delta"], -2)
        self.assertTrue(result["ammo_changes"][0]["global_effect_id_within_300ms"])
        self.assertEqual({row["source_field"] for row in result["equip_intervals"]},
                         {"CurrentEquippable", "NewCurrentEquippable"})
        self.assertTrue(all(row["duration_ms"] is None
                            for row in result["equip_intervals"]))
        self.assertEqual(result["equip_intervals"][0]["inventory_component_guid"], 700)
        self.assertEqual(result["equip_intervals"][0]["inventory_actor_guid"], 701)
        self.assertEqual(result["equip_intervals"][0]["owner_guid"], 600)
        self.assertIsNone(result["reload_intervals"][0]["duration_ms"])
        self.assertEqual(result["reload_intervals"][0]["observed_span_ms"], 13)
        self.assertTrue(result["reload_intervals"][0]["left_censored"])
        self.assertFalse(result["defuse_progress_transitions"][0]["authoritative_completion"])
        self.assertEqual(result["defuse_completions"][0]["time_ms"], 55)
        self.assertEqual(result["round_balances"][1]["money"], 900)
        self.assertEqual(result["round_balances"][1]["player_state_guid"], 600)
        self.assertEqual(result["round_balances"][1]["owner_controller_guid"], 42)
        self.assertEqual(result["round_balances"][1]["player_join_source"],
                         "OwnerExclusivePlayerInfo.Owner@time -> BombPlayerState.Owner@time")
        self.assertEqual(result["round_balances"][2]["owner_controller_guid"], 43)
        self.assertEqual(result["round_balances"][2]["player_state_guid"], 602)
        self.assertEqual(result["round_balances"][1]["round_info_slot"], 3)
        self.assertEqual({row["source"] for row in result["team_loadouts"]},
                         {"BaseTeamState", "BombGameState.TeamEconomy"})
        self.assertTrue(all(row["average_times_five_matches_total"]
                            for row in result["team_loadouts"]))
        self.assertEqual(result["money_decreases"][0]["amount"], 300)
        self.assertEqual(len(result["transaction_snapshots"]), 1)
        self.assertEqual(result["transaction_snapshots"][0]["source_packet_id"], 2)
        self.assertEqual(result["transaction_snapshots"][0]["round_ordinal"], 0)
        self.assertEqual(result["transaction_snapshots"][0]["nearby_money_decrease_count_2s"], 1)
        self.assertEqual(result["transaction_snapshots"][0]["transaction_source"], 2)
        self.assertIn("state transition; not a purchase ledger",
                      result["transaction_snapshots"][0]["evidence"])
        self.assertEqual(result["attribution_coverage"]["equip_owner_outer"], {
            "joined": 2,
            "total": 2,
            "source": "net_guids.outer_net_guid(InventoryComponent)",
        })
        self.assertEqual(result["attribution_coverage"]["round_balance_player"]["joined"], 3)

    def test_familiar_scalar_names_still_require_the_right_group(self):
        root = self.tmp()
        write_export(root)
        expected = observations.build(root)
        append_field_rows(root, [
            (110, 5, 601, 500, "OwnerExclusivePlayerInfo", "Money", 1, None),
            (111, 5, 601, 100, "AresInventory", "AuthResourceAmount", 2, None),
            (112, 6, 900, 0, "PurchasedItemComponent", "LoadoutValue", 3, None),
            (10, 1, 0, 300, "MoneyManagementComponent", "CurrentState", 401, None),
        ])
        self.assertEqual(observations.build(root), expected)

    def test_identical_writes_after_a_close_begin_a_new_inventory_interval(self):
        root = self.tmp()
        write_export(root)
        append_field_rows(root, [
            (6, 1, 701, 700, "AresInventory", "CurrentEquippable", 200, None),
            (6, 2, 701, 700, "AresInventory", "CurrentEquippable", 200, None),
            (6, 3, 701, 700, "AresInventory", "CurrentEquippable", 200, None),
        ])
        pq.write_table(pa.table({"time_ms": [6, 6], "packet_id": [1, 2],
                                 "actor_net_guid": [701, 701], "event": ["close", "open"]}),
                       root / "actors.parquet")
        intervals = observations.build(root)["equip_intervals"]
        self.assertEqual([(r["from_ms"], r["to_ms"], r["end_boundary"]) for r in intervals
                          if r["source_field"] == "CurrentEquippable"],
                         [(5, 6, "actor_close"), (6, None, "end_of_stream")])

    def test_same_state_reobserved_at_round_reset_restores_only_left_censored_evidence(self):
        root = self.tmp()
        write_export(root)
        append_field_rows(root, [
            (15, 2, 0, 300, "EquippableStateMachineComponent", "CurrentState", 400, None),
            (17, 3, 0, 300, "EquippableStateMachineComponent", "CurrentState", 400, None),
        ])
        pq.write_table(pa.table({"group": ["roundStarted"], "time1": [15]}), root / "events.parquet")
        intervals = observations.build(root)["reload_intervals"]
        self.assertEqual([(r["from_ms"], r["to_ms"], r["start_boundary"], r["duration_ms"])
                          for r in intervals],
                         [(12, 15, "first_observation", None), (15, 25, "after_round_reset", None)])

    def test_component_suffixes_and_foreign_array_paths_do_not_produce_evidence(self):
        root = self.tmp()
        write_export(root)
        before = observations.build(root)
        append_field_rows(root, [
            (15, 5, 0, 100, "NotAmmoComponent", "AuthResourceAmount", 25, None),
            (101, 5, 0, 500, "/Other/MoneyManagementComponent", "Money", 1, None),
            (105, 5, 701, 700, "/Other/AresInventory", "CurrentEquippable", 20, None),
            (111, 5, 601, 0, "Other", "RoundInfos[3].EndOfRoundMoney", 1, None),
            (112, 6, 901, 0, "Other", "TeamEconomy[0].LoadoutValue", 3, None),
        ])
        self.assertEqual(observations.build(root), before)

    def test_purchase_and_inventory_writes_require_a_component(self):
        root = self.tmp()
        write_export(root)
        append_field_rows(root, [
            (140, 1, 910, None, "PurchasedItemComponent", "PurchasingPlayerState", 600, None),
            (141, 2, 910, None, "PurchasedItemComponent", "Purchaseable", 200, None),
            (142, 3, 701, 0, "AresInventory", "CurrentEquippable", 200, None),
        ])
        report = observations.build(root)
        self.assertEqual(report["missing_component_guid"], 3)
        self.assertEqual(len(report["transaction_snapshots"]), 1)
        self.assertEqual(len(report["equip_intervals"]), 2)

    def test_published_purchase_state_is_a_snapshot(self):
        states = list(observations._purchase_transitions([
            (1, 1, 1, "PurchasingPlayerState", 6), (1, 1, 2, "Purchaseable", 1),
            (2, 2, 3, "Purchaseable", 2), (3, 3, 4, "PurchasingPlayerState", 0),
        ], Counter()))
        self.assertEqual([(s["PurchasingPlayerState"], s["Purchaseable"]) for _, _, s in states],
                         [(6, 1), (6, 2)])

    def test_information_actor_cannot_identify_itself_as_the_controller(self):
        root = self.tmp()
        write_export(root)
        append_field_rows(root, [(101, 4, 601, 0, "OwnerExclusivePlayerInfo", "Owner", 601, None)])
        self.assert_export_refused(observations.main, root, root / "report.json", prior=b"saved")

    def test_observed_components_cannot_equal_their_actor_or_switch_owners_between_properties(self):
        root = self.tmp()
        for actor, obj in ((616, 616), (916, 911)):
            with self.subTest(actor=actor):
                write_export(root)
                append_field_rows(root, [(110, 5, actor, obj, "AresInventory", "CurrentEquippable", 2, None)])
                self.assert_export_refused(observations.main, root, root / "result.json", prior=b"saved")

    def test_incompatible_actor_or_nested_owner_and_malformed_scalars_fail_closed(self):
        root = self.tmp()
        for row in (
            (16, 2, 999, 100, "AmmoComponent", "AuthResourceAmount", 12, None),
            (16, 2, 601, 999, "OwnerExclusivePlayerInfo", "Owner", 42, None),
            (16, 2, 0, 500, "MoneyManagementComponent", "Money", None, 5.0),
            (16, 2, 0, 500, "MoneyManagementComponent", "Money", 2**31, None),
            (16, 2, 601, 0, "OwnerExclusivePlayerInfo", "RoundInfos[-1].EndOfRoundMoney", 1, None),
            (16, 2, 601, 0, "OwnerExclusivePlayerInfo", "RoundInfos[4096].EndOfRoundMoney", 1, None),
        ):
            with self.subTest(row=row):
                write_export(root)
                append_field_rows(root, [row])
                self.assert_export_refused(observations.main, root, root / "report.json", prior=b"saved")

    def test_present_raw_payloads_and_other_projections_must_agree(self):
        root = self.tmp()
        write_export(root)
        path = root / "fields.parquet"
        table = read_parquet(path)
        for value, raw, bits in ((True, None, None), (None, b"abcd", 32), (None, bytes(4), 31)):
            with self.subTest(value=value, bits=bits):
                fields = table
                for column, x in (("value_bool", value), ("raw_bits", raw), ("bit_count", bits)):
                    fields = fields.append_column(column, pa.array([x] + [None] * (table.num_rows - 1)))
                pq.write_table(fields, path)
                self.assert_export_refused(observations.main, root, root / "report.json", prior=b"saved")

    def test_weapon_scoped_rpcs_are_counted_per_ammo_decrease(self):
        """Magazine 100's weapon is its outer 200, a dynamic actor with no
        net_guids row; the decrease 30 -> 28 is at t=20."""
        gun = "/Game/Equippables/Guns/Rifles/Test.Test_C_ClassNetCache"
        other = [(21, 1, 201, 0, gun, observations.WEAPON_RPC, 7, None),
                 (21, 1, 200, 0, "/Script/ShooterGame.X_ClassNetCache", observations.WEAPON_RPC, 7, None)]
        for times, count, tally in (((), 0, "none"), ((21,), 1, "unique"),
                                    ((15, 320), 2, "multiple"), ((321,), 0, "none")):
            with self.subTest(times=times), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                write_export(root)
                append_field_rows(root, other + [(t, 1, 200, 0, gun, observations.WEAPON_RPC, 7, None)
                                                 for t in times])
                result = observations.build(root)
            self.assertEqual(result["ammo_changes"][0]["weapon_rpc_within_300ms"], count)
            self.assertEqual(result["ammo_decrease_weapon_rpc_within_300ms"],
                             {k: int(k == tally) for k in observations.WEAPON_RPC_TALLY})
        root = self.tmp()
        write_export(root)
        net = read_parquet(root / "net_guids.parquet").to_pylist()
        pq.write_table(pa.Table.from_pylist([dict(r, outer_net_guid=None) if r["net_guid"] == 100
                                             else r for r in net]), root / "net_guids.parquet")
        result = observations.build(root)
        self.assertIsNone(result["ammo_changes"][0]["weapon_rpc_within_300ms"])
        self.assertEqual(result["ammo_decrease_weapon_rpc_within_300ms"]["no_weapon"], 1)

    def test_same_packet_conflict_is_not_value_sorted_into_a_change(self):
        changes, ambiguous = observations._changes([
            (10, 1, 0, 30),
            (10, 1, 1, 28),
            (20, 2, 2, 27),
        ])
        self.assertEqual(changes, [])
        self.assertEqual(ambiguous, 1)

    def test_equal_samples_keep_the_first_physical_value(self):
        nan = float("nan")
        compact, conflicts = observations._collapse([
            (1, 1, 2, 0.0), (1, 1, 1, -0.0),
            (2, 2, 3, nan), (2, 2, 4, nan),
            (3, 3, 5, nan), (3, 3, 6, float("nan")),
        ])
        self.assertEqual(conflicts, 1)
        self.assertEqual(repr(compact[0][2]), "-0.0")
        self.assertIs(compact[1][2], nan)
        self.assertIsNone(compact[2][2])

    def test_reload_conflict_closes_at_an_unknown_boundary(self):
        root = self.tmp()
        write_export(root)
        append_field_rows(root, [
            (20, 3, 0, 300, "/Script/ShooterGame.EquippableStateMachineComponent", "CurrentState", 400, None),
            (20, 3, 0, 300, "/Script/ShooterGame.EquippableStateMachineComponent", "CurrentState", 401, None),
        ])
        result = observations.build(root)

        self.assertEqual(len(result["reload_intervals"]), 1)
        interval = result["reload_intervals"][0]
        self.assertEqual(interval["to_ms"], 20)
        self.assertIsNone(interval["duration_ms"])
        self.assertFalse(interval["closed_by_state_change"])
        self.assertEqual(interval["end_boundary"], "ambiguous_same_packet")

    def test_reload_magazine_evidence_is_same_weapon_and_inside_interval(self):
        root = self.tmp()
        write_export(root)
        append_field_rows(root, [
            # 30 -> 35 is a positive magazine observation while the
            # observed ReloadState interval is still open.
            (18, 2, 0, 100, "/Script/ShooterGame.AmmoComponent", "AuthResourceAmount", 35, None),
            # Different component/object has no proven same-weapon outer
            # join and must not be attached.
            (19, 1, 0, 999, "/Script/ShooterGame.AmmoComponent", "AuthResourceAmount", 99, None),
        ])
        result = observations.build(root)

        interval = result["reload_intervals"][0]
        self.assertEqual(interval["magazine_increase_count"], 1)
        self.assertEqual(interval["magazine_increase_join"],
                         "same_weapon_outer_guid; observed_interval")
        self.assertEqual(len(result["reload_magazine_increases"]), 1)
        self.assertEqual(result["reload_magazine_increases"][0]["time_ms"], 18)
        self.assertEqual(result["reload_magazine_increases"][0]["magazine_component_guid"], 100)

    def test_unknown_state_path_breaks_reload_interval(self):
        root = self.tmp()
        write_export(root)
        append_field_rows(root, [
            (20, 2, 0, 300, "/Script/ShooterGame.EquippableStateMachineComponent", "CurrentState", 999, None),
        ])
        result = observations.build(root)

        interval = result["reload_intervals"][0]
        self.assertEqual(interval["end_boundary"], "unknown_state_path")
        self.assertIsNone(interval["duration_ms"])
        self.assertTrue(interval["left_censored"])

    def test_known_nonreload_then_reload_empty_has_observed_entry(self):
        root = self.tmp()
        write_export(root)
        self._replace_state_rows(root, [
            (5, 1, 0, 300, "/Script/ShooterGame.EquippableStateMachineComponent", "CurrentState", 401, None),
            (12, 1, 0, 300, "/Script/ShooterGame.EquippableStateMachineComponent", "CurrentState", 402, None),
            (25, 1, 0, 300, "/Script/ShooterGame.EquippableStateMachineComponent", "CurrentState", 401, None),
        ])
        result = observations.build(root)

        interval = result["reload_intervals"][0]
        self.assertEqual(interval["state_guid"], 402)
        self.assertFalse(interval["left_censored"])
        self.assertFalse(interval["right_censored"])
        self.assertEqual(interval["end_boundary"], "state_change")

    def test_first_reload_normal_exit_is_left_censored(self):
        root = self.tmp(); write_export(root)
        interval = observations.build(root)["reload_intervals"][0]
        self.assertTrue(interval["left_censored"])
        self.assertFalse(interval["right_censored"])

    def test_known_idle_reload_stream_end_is_not_left_censored(self):
        root = self.tmp(); write_export(root)
        self._replace_state_rows(root, [
            (5, 1, 0, 300, "/Script/ShooterGame.EquippableStateMachineComponent", "CurrentState", 401, None),
            (12, 1, 0, 300, "/Script/ShooterGame.EquippableStateMachineComponent", "CurrentState", 400, None),
        ])
        interval = observations.build(root)["reload_intervals"][0]
        self.assertFalse(interval["left_censored"])
        self.assertTrue(interval["right_censored"])

    def test_same_timestamp_later_packet_is_inside_but_boundary_packet_is_excluded(self):
        root = self.tmp(); write_export(root)
        append_field_rows(root, [
            # Same state-entry packet is unorderable and excluded; packet 2
            # at the same timestamp is strictly inside the interval.
            (12, 1, 0, 100, "/Script/ShooterGame.AmmoComponent", "AuthResourceAmount", 35, None),
            (12, 2, 0, 100, "/Script/ShooterGame.AmmoComponent", "AuthResourceAmount", 40, None),
        ])
        rows = observations.build(root)["reload_magazine_increases"]
        self.assertEqual([(row["time_ms"], row["packet_id"]) for row in rows], [(12, 2)])

    def test_unknown_then_reload_is_left_censored(self):
        root = self.tmp(); write_export(root)
        append_field_rows(root, [
            (13, 1, 0, 300, "/Script/ShooterGame.EquippableStateMachineComponent", "CurrentState", 999, None),
            (14, 1, 0, 300, "/Script/ShooterGame.EquippableStateMachineComponent", "CurrentState", 400, None),
        ])
        rows = observations.build(root)["reload_intervals"]
        self.assertTrue(rows[-1]["left_censored"])

    def test_empty_fields_still_requires_the_observation_columns(self):
        root = self.tmp()
        write_export(root)
        fields, out = root / "fields.parquet", root / "report.json"
        empty = read_parquet(fields).slice(0, 0)
        pq.write_table(empty, fields)
        self.assertEqual(run_cli(observations.main, "--export", root, "--out", out)[0], 0)
        pq.write_table(empty.drop(["packet_id"]), fields)
        error = self.assert_export_refused(observations.main, root, out, prior=b"previous")
        self.assertIn("packet_id", error)

    def test_malformed_integer_clocks_and_guids_are_refused(self):
        root = self.tmp()
        for table, column, values in (
            ("fields", "time_ms", (10.0, 20.5, -1, 2**32, None)),
            ("fields", "packet_id", (1.0, 1.5, -1, 2**32, None)),
            ("fields", "actor_net_guid", (701.0, -1, 2**32, None)),
            ("fields", "object_net_guid", (100.0, -1, 2**32)),
            ("net_guids", "net_guid", (100.0, -1, 2**32, None)),
            ("net_guids", "outer_net_guid", (600.0, -1, 2**32)),
            ("events", "time1", (55.0, 55.5, -1, 2**32, None)),
        ):
            write_export(root)
            path = root / f"{table}.parquet"
            if column == "net_guid":  # Avoid hitting the duplicate guard first.
                pq.write_table(read_parquet(path).slice(0, 1), path)
            for value in values:
                with self.subTest(table=table, column=column, value=value):
                    replace_column_value(path, column, value)
                    error = self.assert_export_refused(
                        observations.main, root, root / "report.json", prior=b"previous")
                    self.assertIn(column, error)

    def test_untyped_writes_break_scalar_history_and_owner_joins(self):
        root = self.tmp()
        write_export(root)
        append_field_rows(root, [
            (15, 20, 0, 300, "EquippableStateMachineComponent", "CurrentState", None, None),
            (15, 20, 0, 100, "AmmoComponent", "AuthResourceAmount", None, None),
            (15, 20, 701, 700, "AresInventory", "CurrentEquippable", None, None),
            (45, 20, 800, 0, "TimedBomb_C", "DefuseProgress", None, None),
            (70, 20, 601, 0, "OwnerExclusivePlayerInfo", "Owner", None, None),
            (95, 20, 0, 500, "MoneyManagementComponent", "Money", None, None),
        ])
        report = observations.build(root)
        self.assertEqual(report["ammo_changes"], [])
        self.assertEqual(report["money_decreases"], [])
        self.assertEqual(len(report["defuse_progress_transitions"]), 1)
        self.assertIsNone(report["round_balances"][1]["player_state_guid"])
        self.assertEqual(report["reload_intervals"][0]["end_boundary"], "untyped_value")
        self.assertIsNone(report["reload_intervals"][0]["duration_ms"])
        self.assertEqual(report["equip_intervals"][0]["end_boundary"], "untyped_value")
        self.assertEqual(report["equip_intervals"][0]["to_ms"], 15)
        for name in ("CurrentState", "AuthResourceAmount", "CurrentEquippable", "DefuseProgress",
                     "Owner", "Money"):
            self.assertEqual(report["untyped_value_counts"][name], 1, name)
        self.assertEqual(report["untyped_value_counts"]["NewCurrentEquippable"], 0)
        self.assertFalse(any(report["ambiguous_same_packet_counts"].values()))

    def test_missing_component_guids_do_not_join_disjoint_actors(self):
        root = self.tmp()
        write_export(root)
        append_field_rows(root, [
            (110, 1, 600, None, "MoneyManagementComponent", "Money", 5000, None),
            (120, 2, 602, None, "MoneyManagementComponent", "Money", 800, None),
            (110, 1, 600, None, "EquippableStateMachineComponent", "CurrentState", 400, None),
            (120, 2, 602, None, "EquippableStateMachineComponent", "CurrentState", 401, None),
            (125, 2, 601, None, "AmmoComponent", "AuthResourceAmount", 17, None),
        ])
        report = observations.build(root)
        self.assertEqual(report["missing_component_guid"], 5)
        self.assertEqual(len(report["reload_intervals"]), 1)
        self.assertEqual([x["amount"] for x in report["money_decreases"]], [300])

    def test_cli_brackets_optional_actors_and_all_input_tables(self):
        root = self.tmp()
        write_export(root)
        output = root / "match.json"
        report = observations.extract(root)
        proof = report["provenance"]
        self.assertEqual(set(proof["input_sha256"]), {"net_guids.parquet", "fields.parquet", "events.parquet"})
        self.assertTrue({"extract_match_observations.py", "atomic_io.py", "export_scan.py",
                         "wire_bits.py", "player_identity.py"} <= proof["source_sha256"].keys())
        original = observations.build

        def changing(export):
            result = original(export)
            (export / "actors.parquet").write_bytes(b"appeared")
            return result

        with mock.patch.object(observations, "build", changing):
            self.assert_export_refused(observations.main, root, output, prior=b"safe")

    def test_optional_integer_key_nulls_remain_valid(self):
        root = self.tmp()
        write_export(root)
        replace_column_value(root / "fields.parquet", "object_net_guid", None)
        replace_column_value(root / "net_guids.parquet", "outer_net_guid", None)
        observations.build(root)

    def test_nontext_labels_and_wrong_numeric_types_never_publish(self):
        root = self.tmp()
        for table, name, values in (
            ("fields", "field_name", (1, b"Money")),
            ("fields", "group_path", (1,)),
            ("net_guids", "path", (1,)),
            ("events", "group", (1,)),
            ("fields", "value_i64", (1.5, 1.0, "1", True)),
            ("fields", "value_f64", (1, True)),
        ):
            write_export(root)
            path = root / f"{table}.parquet"
            if name.startswith("value_"):
                fields = read_parquet(path)
                keep = [v is not None for v in fields[name].to_pylist()]
                pq.write_table(fields.filter(pa.array(keep)), path)
            for value in values:
                with self.subTest(table=table, name=name, value=value):
                    replace_column_value(path, name, value)
                    error = self.assert_export_refused(
                        observations.main, root, root / "report.json", prior=b"saved")
                    self.assertIn(name, error)

    def test_invalid_reference_values_and_misplaced_defuse_progress_are_refused(self):
        root = self.tmp()
        for group, name, value in (
            ("AresInventory", "CurrentEquippable", -1),
            ("AresInventory", "NewCurrentEquippable", 2**32),
            ("EquippableStateMachineComponent", "CurrentState", -1),
            ("OwnerExclusivePlayerInfo", "Owner", 2**32),
            ("PurchasedItemComponent", "Purchaseable", -1),
            ("PurchasedItemComponent", "PurchasingPlayerState", 2**32),
            ("TimedBomb_C", "DefuseProgress", 1),
        ):
            with self.subTest(name=name):
                write_export(root)
                append_field_rows(root, [(100, 7, 600, 300, group, name, value, None)])
                self.assert_export_refused(observations.main, root, root / "report.json", prior=b"saved")

    def test_overlapping_numeric_projections_cannot_choose_a_value(self):
        root = self.tmp()
        for group, name in (("TimedBomb_C", "DefuseProgress"), ("MoneyManagementComponent", "Money")):
            with self.subTest(name=name):
                write_export(root)
                append_field_rows(root, [(100, 7, 600, 300, group, name, 1, 1.0)])
                self.assert_export_refused(observations.main, root, root / "report.json", prior=b"saved")

    def test_noncanonical_slots_cannot_alias_an_observed_slot(self):
        root = self.tmp()
        for template in ("RoundInfos[{}].StartOfRoundMoney", "TeamEconomy[{}].LoadoutValue"):
            for slot in ("03", "4294967296"):
                with self.subTest(template=template, slot=slot):
                    write_export(root)
                    append_field_rows(root, [(70, 1, 601, 0, "group", template.format(slot), 20, None)])
                    self.assert_export_refused(observations.main, root, root / "report.json", prior=b"saved")

    def test_a_repeated_net_guid_fails_loudly(self):
        root = self.tmp(); write_export(root)
        net = read_parquet(root / "net_guids.parquet")
        pq.write_table(pa.concat_tables([net, net.slice(0, 1)]), root / "net_guids.parquet")
        with self.assertRaisesRegex(ValueError, "repeats"):
            observations.build(root)

    def test_a_second_weapons_magazine_does_not_join(self):
        root = self.tmp(); write_export(root)
        net = read_parquet(root / "net_guids.parquet")
        pq.write_table(pa.concat_tables([net, pa.table({
            "net_guid": [101], "path": ["MagazineAmmo"], "outer_net_guid": [201],
        })]), root / "net_guids.parquet")
        append_field_rows(root, [
            (10, 1, 0, 101, "/Script/ShooterGame.AmmoComponent", "AuthResourceAmount", 30, None),
            (18, 1, 0, 101, "/Script/ShooterGame.AmmoComponent", "AuthResourceAmount", 35, None),
        ])
        rows = observations.build(root)["reload_magazine_increases"]
        self.assertEqual(rows, [])

    def test_round_reset_breaks_reload_magazine_join(self):
        root = self.tmp()
        write_export(root)
        append_field_rows(root, [
            (18, 2, 0, 100, "/Script/ShooterGame.AmmoComponent", "AuthResourceAmount", 35, None),
        ])
        events = read_parquet(root / "events.parquet")
        pq.write_table(pa.concat_tables([events, pa.table({
            "group": ["roundStarted"], "time1": [20],
        })]), root / "events.parquet")
        result = observations.build(root)

        interval = result["reload_intervals"][0]
        self.assertTrue(interval["reset_boundary_crossed"])
        self.assertEqual(interval["to_ms"], 20)
        self.assertIsNone(interval["to_packet_id"])
        self.assertTrue(interval["right_censored"])
        self.assertIsNone(interval["duration_ms"])
        self.assertEqual(interval["magazine_increase_count"], 0)
        self.assertEqual(result["reload_magazine_increases"], [])

    def test_team_conflicts_are_null_and_row_order_independent(self):
        temp = self.tmp()
        original = temp / "original"
        shuffled = temp / "shuffled"
        original.mkdir()
        shuffled.mkdir()
        write_export(original)
        write_export(shuffled)
        conflict = [
            (80, 1, 900, 0, "/Script/ShooterGame.BaseTeamState", "LoadoutValue", 5100, None),
        ]
        append_field_rows(original, conflict)
        append_field_rows(shuffled, conflict)
        table = read_parquet(shuffled / "fields.parquet")
        reverse = pa.array(range(table.num_rows - 1, -1, -1))
        pq.write_table(table.take(reverse), shuffled / "fields.parquet")
        result = observations.build(original)
        self.assertEqual(result, observations.build(shuffled))

        base = next(row for row in result["team_loadouts"] if row["source"] == "BaseTeamState")
        self.assertIsNone(base["loadout_value"])
        self.assertEqual(base["average_loadout_value"], 1000)
        self.assertIsNone(base["average_times_five_matches_total"])
        self.assertEqual(result["ambiguous_same_packet_counts"]["team_loadout"], 1)

    def test_owner_join_does_not_look_ahead_to_a_later_same_time_packet(self):
        root = self.tmp()
        write_export(root)
        append_field_rows(root, [
            (82, 1, 601, 0, "/Script/ShooterGame.OwnerExclusivePlayerInfo", "RoundInfos[5].EndOfRoundMoney", 1200, None),
            (95, 1, 700, 0, observations.PLAYER_STATE_GROUPS[1], "Owner", 101, None),
            (96, 1, 701, 0, "/Script/ShooterGame.OwnerExclusivePlayerInfo", "Owner", 101, None),
            (97, 1, 701, 0, "/Script/ShooterGame.OwnerExclusivePlayerInfo", "RoundInfos[6].EndOfRoundMoney", 700, None),
            (104, 4, 910, 911, "/Script/ShooterGame.PurchasedItemComponent", "Purchaseable", 0, None),
        ])
        result = observations.build(root)

        balance = next(row for row in result["round_balances"]
                       if row["round_info_slot"] == 5)
        self.assertEqual(balance["packet_id"], 1)
        self.assertEqual(next(r["player_state_guid"] for r in result["round_balances"]
                              if r["round_info_slot"] == 6), 700)
        self.assertEqual(len(result["transaction_snapshots"]), 1)
        self.assertEqual(balance["owner_controller_guid"], 42)
        self.assertEqual(balance["player_state_guid"], 600)

    def test_all_zero_starts_are_counted_without_publishing_a_balance(self):
        root = self.tmp()
        write_export(root)
        path = root / "fields.parquet"
        fields = read_parquet(path)
        values = fields["value_i64"].to_pylist()
        values[fields["field_name"].to_pylist().index("RoundInfos[3].StartOfRoundMoney")] = 0
        pq.write_table(fields.set_column(fields.schema.get_field_index("value_i64"),
                                         "value_i64", pa.array(values)), path)
        result = observations.build(root)
        self.assertEqual([r["money"] for r in result["round_balances"]], [900, 1000])
        self.assertEqual(result["suppressed_zero_round_starts"], 1)
        self.assertEqual(result["attribution_coverage"]["round_balance_player"]["total"], 2)
        self.assertIn("  suppressed zero round starts: 1", list(observations.summary(result, path)))

    def test_zero_start_is_evidence_in_a_populated_export_and_zero_ends_always_are(self):
        root = self.tmp()
        write_export(root)
        info = "/Script/ShooterGame.OwnerExclusivePlayerInfo"
        append_field_rows(root, [
            (93, 1, 601, 0, info, "RoundInfos[5].StartOfRoundMoney", 0, None),
            (94, 2, 601, 0, info, "RoundInfos[5].EndOfRoundMoney", 0, None),
        ])
        result = observations.build(root)
        self.assertEqual([(r["value_kind"], r["money"]) for r in result["round_balances"][-2:]],
                         [("StartOfRoundMoney", 0), ("EndOfRoundMoney", 0)])
        self.assertEqual(result["suppressed_zero_round_starts"], 0)
        self.assertIn("  suppressed zero round starts: 0", list(observations.summary(result, root)))

    def test_a_cleared_owner_ends_the_round_balance_join(self):
        """Owner 43 is cleared to 0 on both links (a disconnect), then a
        balance is written: no controller holds it, so no player joins."""
        root = self.tmp()
        write_export(root)
        append_field_rows(root, [
            (95, 1, 602, 0, "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C", "Owner", 0, None),
            (95, 2, 601, 0, "/Script/ShooterGame.OwnerExclusivePlayerInfo", "Owner", 0, None),
            (100, 1, 601, 0, "/Script/ShooterGame.OwnerExclusivePlayerInfo", "RoundInfos[6].EndOfRoundMoney", 1300, None),
        ])
        result = observations.build(root)

        balance = next(row for row in result["round_balances"] if row["round_info_slot"] == 6)
        self.assertEqual((balance["owner_controller_guid"], balance["player_state_guid"],
                          balance["player_join_source"]), (0, None, "unavailable"))
        self.assertEqual(result["attribution_coverage"]["round_balance_player"]["joined"], 3)

    def test_packet_order_is_stable_when_source_rows_are_shuffled(self):
        samples = [
            (20, 2, 4, 28),
            (10, 1, 2, 30),
            (30, 3, 8, 27),
        ]
        self.assertEqual(observations._changes(samples),
                         observations._changes(list(reversed(samples))))

    def test_round_balance_player_stays_null_without_the_owner_chain(self):
        root = self.tmp()
        write_export(root)
        table = read_parquet(root / "fields.parquet")
        keep = pa.array([
            not (group.endswith("BombPlayerState_C") and name == "Owner")
            for group, name in zip(table.column("group_path").to_pylist(),
                                   table.column("field_name").to_pylist())
        ])
        pq.write_table(table.filter(keep), root / "fields.parquet")
        result = observations.build(root)

        self.assertTrue(all(row["player_state_guid"] is None
                            for row in result["round_balances"]))
        self.assertTrue(all(row["player_join_source"] == "unavailable"
                            for row in result["round_balances"]))
        self.assertEqual(result["attribution_coverage"]["round_balance_player"]["joined"], 0)

    @staticmethod
    def _team_switch(root: Path, events: dict, money: list[tuple], buyer_snapshot_ms=None):
        """Append switch/round events, a Money component 510 of PlayerState 610,
        and optionally a PurchasedItemComponent snapshot of that player."""
        net = read_parquet(root / "net_guids.parquet")
        pq.write_table(pa.concat_tables([net, pa.table({
            "net_guid": [510, 511], "path": pa.array([None, None], pa.string()),
            "outer_net_guid": [610, 611],
        })]), root / "net_guids.parquet")
        old = read_parquet(root / "events.parquet")
        pq.write_table(pa.concat_tables([old, pa.table(events)]), root / "events.parquet")
        group = "/Script/ShooterGame.MoneyManagementComponent"
        rows = [(time_ms, packet_id, 0, component, group, "Money", value, None)
                for time_ms, packet_id, component, value in money]
        if buyer_snapshot_ms is not None:
            item = "/Script/ShooterGame.PurchasedItemComponent"
            rows += [(buyer_snapshot_ms, 1, 920, 921, item, "PurchasingPlayerState", 610, None),
                     (buyer_snapshot_ms, 1, 920, 921, item, "Purchaseable", 202, None)]
        append_field_rows(root, rows)

    def test_team_switch_credit_reset_is_not_a_money_decrease(self):
        """Shaped like 0002c486 (13.02): the resets 8 ms after switchTeams,
        before the round start, are no snapshot's nearest decrease."""
        root = self.tmp()
        write_export(root)
        self._team_switch(
            root, {"group": ["switchTeams", "roundStarted"], "time1": [200, 250]},
            [(100, 1, 510, 5200), (208, 2, 510, 800),
             (100, 1, 511, 2300), (209, 2, 511, 0)],
            buyer_snapshot_ms=300)
        result = observations.build(root)

        self.assertEqual([row["money_component_guid"] for row in result["money_decreases"]],
                         [500])
        window = result["money_decreases_in_team_switch_window"]
        self.assertEqual([(row["money_component_guid"], row["before"], row["after"],
                           row["amount"], row["team_switch_ms"], row["next_round_start_ms"])
                          for row in window],
                         [(510, 5200, 800, 4400, 200, 250), (511, 2300, 0, 2300, 200, 250)])
        snapshot = next(row for row in result["transaction_snapshots"]
                        if row["purchasing_player_state_guid"] == 610)
        self.assertEqual(snapshot["nearby_money_decrease_count_2s"], 0)
        self.assertIsNone(snapshot["nearest_money_decrease_ms"])
        self.assertIsNone(snapshot["nearest_money_decrease_amount"])
        self.assertEqual(result["team_switch_windows"], {
            "switches": 1, "closed_by_round_start": 1, "closed_by_end_of_stream": 0})

    def test_a_carried_over_800_then_a_buy_after_the_round_start_is_a_decrease(self):
        """The buy's collapsed interval spans the switch; its own time does not
        (see `_team_switch_windows`)."""
        root = self.tmp()
        write_export(root)
        self._team_switch(
            root, {"group": ["switchTeams", "roundStarted"], "time1": [200, 250]},
            [(100, 1, 510, 800), (208, 2, 510, 800), (300, 3, 510, 300)],
            buyer_snapshot_ms=300)
        result = observations.build(root)

        self.assertEqual(result["money_decreases_in_team_switch_window"], [])
        buy = next(row for row in result["money_decreases"]
                   if row["money_component_guid"] == 510)
        self.assertEqual((buy["time_ms"], buy["before"], buy["after"]), (300, 800, 300))
        snapshot = next(row for row in result["transaction_snapshots"]
                        if row["purchasing_player_state_guid"] == 610)
        self.assertEqual(snapshot["nearest_money_decrease_ms"], 300)
        self.assertEqual(snapshot["nearest_money_decrease_amount"], 500)

    def test_a_final_switch_with_no_later_round_start_windows_to_the_end(self):
        """As in the overtime replays that end soon after their last switch."""
        root = self.tmp()
        write_export(root)
        self._team_switch(root, {"group": ["switchTeams"], "time1": [200]},
                          [(100, 1, 510, 300), (208, 2, 510, 0)])
        result = observations.build(root)

        window = result["money_decreases_in_team_switch_window"]
        self.assertEqual([(row["after"], row["next_round_start_ms"]) for row in window],
                         [(0, None)])
        self.assertEqual(result["team_switch_windows"]["closed_by_end_of_stream"], 1)

    def test_a_decrease_before_the_switch_is_untouched(self):
        root = self.tmp()
        write_export(root)
        self._team_switch(
            root, {"group": ["switchTeams", "roundStarted"], "time1": [200, 250]},
            [(100, 1, 510, 5200), (199, 2, 510, 800)])
        result = observations.build(root)

        self.assertEqual(result["money_decreases_in_team_switch_window"], [])
        self.assertIn(199, [row["time_ms"] for row in result["money_decreases"]])

    def _transactions(self, root, money, snapshots):
        write_export(root)
        m, p = "/Script/ShooterGame.MoneyManagementComponent", "/Script/ShooterGame.PurchasedItemComponent"
        rows = [(t, i, 0, c, m, "Money", v, None) for t, i, c, v in money]
        for i, (t, buyer, item) in enumerate(snapshots):
            rows += [(t, i + 1, 910, 911, p, "PurchasingPlayerState", buyer, None),
                     (t, i + 1, 910, 911, p, "Purchaseable", item, None)]
        append_field_rows(root, rows)
        return observations.build(root)

    def test_transaction_snapshot_duplicate_times_and_tie_keep_insertion_order(self):
        root = self.tmp()
        result = self._transactions(root, [
            (0, 1, 100, 1100), (0, 1, 300, 1200),
            (10, 2, 100, 1000), (10, 2, 300, 1000),
            (4900, 3, 100, 1600), (4900, 3, 300, 1600),
            (5200, 4, 100, 1100), (5000, 4, 300, 1000),
        ], [(15, 200, 200), (10, 200, 201), (5100, 200, 202)])
        rows = [(r["time_ms"], r["nearby_money_decrease_count_2s"],
                 r["nearest_money_decrease_ms"], r["nearest_money_decrease_amount"])
                for r in result["transaction_snapshots"]
                if r["purchasing_player_state_guid"] == 200]
        self.assertEqual(rows, [(10, 2, 10, 100), (15, 2, 10, 100), (5100, 2, 5200, 500)])

    def test_transaction_snapshot_window_boundaries_and_empty_buyer(self):
        root = self.tmp()
        result = self._transactions(root, [
            (0, 1, 100, 1100), (0, 2, 100, 1000), (3999, 3, 100, 2000), (4000, 4, 100, 1000),
            (0, 1, 300, 1200), (0, 2, 300, 1000), (3999, 3, 300, 2100), (4001, 4, 300, 1000),
            (0, 1, 400, 1100), (0, 2, 400, 1000),
        ], [(2000, 200, 200), (2000, 999, 201), (9000, 200, 202), (100, 400, 203)])
        rows = {(r["purchasing_player_state_guid"], r["time_ms"]):
                (r["nearby_money_decrease_count_2s"], r["nearest_money_decrease_ms"],
                 r["nearest_money_decrease_amount"]) for r in result["transaction_snapshots"]}
        self.assertEqual(rows[(200, 2000)], (3, 0, 100))
        self.assertEqual([rows[(999, 2000)], rows[(200, 9000)], rows[(400, 100)]],
                         [(0, None, None)] * 3)

    def test_a_non_finite_defuse_progress_is_an_unknown_boundary_and_counted(self):
        root = self.tmp()
        write_export(root)
        append_field_rows(root, [
            (45, 1, 800, 0, "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C",
             "DefuseProgress", None, float("nan")),
            (55, 1, 800, 0, "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C",
             "DefuseProgress", None, 1.0),
        ])
        result = observations.build(root)

        self.assertEqual(result["nonfinite_value_counts"], {"defuse_progress": 1})
        self.assertEqual([row["time_ms"] for row in result["defuse_progress_transitions"]],
                         [60])
        self.assertEqual(result["defuse_progress_transitions"][0]["delta_seconds"], -1.0)

    def test_conflicting_owner_values_in_one_packet_are_counted(self):
        root = self.tmp()
        write_export(root)
        append_field_rows(root, [
            (69, 2, 601, 0, "/Script/ShooterGame.OwnerExclusivePlayerInfo", "Owner", 43, None),
            (69, 1, 600, 0, "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C",
             "Owner", 43, None),
        ])
        result = observations.build(root)

        counts = result["ambiguous_same_packet_counts"]
        self.assertEqual((counts["owner_info"], counts["player_owner"]), (1, 1))

    def test_summary_prints_every_list_and_ambiguous_counter_even_at_zero(self):
        root = self.tmp()
        write_export(root)
        out = root / "observations.json"
        code, stdout, _ = run_cli(observations.main, "--export", root, "--out", out)
        self.assertEqual(code, 0)
        self.assertIn("  reload_magazine_increases: 0", stdout)
        self.assertIn("  ambiguous same-packet owner_info: 0", stdout)
        self.assertIn("  ambiguous same-packet purchased_item: 0", stdout)
        self.assertIn("  non-finite defuse_progress: 0", stdout)
        self.assertIn("  untyped Money: 0", stdout)
        self.assertIn("  missing component GUID: 0", stdout)
        self.assertIn('"actors_unavailable": 2', stdout)


class EquipIntervalEndTests(TempDirTestCase):
    """The fixture's inventory actor 701 writes at (5, 1) and (30, 1)."""

    def intervals(self, *closes) -> dict:
        root = self.tmp()
        write_export(root)
        if closes:
            pq.write_table(pa.Table.from_pylist(
                [{"time_ms": time, "packet_id": packet, "actor_net_guid": actor, "event": event}
                 for time, packet, actor, event in closes]), root / "actors.parquet")
        result = observations.build(root)
        self.counts = result.get("equip_end_boundary_counts")
        return {row["source_field"]: (row["to_ms"], row["duration_ms"], row.get("end_boundary"))
                for row in result["equip_intervals"]}

    def test_an_interval_without_a_later_write_ends_at_the_actors_close(self):
        rows = self.intervals((45, 9, 701, "close"), (46, 9, 700, "close"))
        self.assertEqual(rows["CurrentEquippable"], (45, 40, "actor_close"))
        self.assertEqual(rows["NewCurrentEquippable"], (45, 15, "actor_close"))
        self.assertEqual(self.counts["actor_close"], 2)
        self.assertEqual(self.counts["end_of_stream"], 0)

    def test_a_reopened_actor_uses_the_close_that_follows_the_start(self):
        rows = self.intervals((4, 1, 701, "close"), (60, 1, 701, "close"), (8, 1, 701, "open"))
        self.assertEqual(rows["CurrentEquippable"], (60, 55, "actor_close"))

    def test_the_next_write_ends_an_interval_before_a_later_close(self):
        root = self.tmp()
        write_export(root)
        append_field_rows(root, [(35, 1, 701, 700, "/Script/ShooterGame.AresInventory",
                                  "CurrentEquippable", 0, None)])
        pq.write_table(pa.table({"time_ms": [45], "packet_id": [1], "actor_net_guid": [701],
                                 "event": ["close"]}), root / "actors.parquet")
        rows = [(row["from_ms"], row["to_ms"], row.get("end_boundary"))
                for row in observations.build(root)["equip_intervals"]
                if row["source_field"] == "CurrentEquippable"]
        self.assertEqual(rows, [(5, 35, "inventory_change"), (35, 45, "actor_close")])

    def test_without_a_close_the_end_stays_open_and_says_why(self):
        rows = self.intervals((45, 9, 999, "close"))
        self.assertEqual(rows["CurrentEquippable"], (None, None, "end_of_stream"))
        rows = self.intervals()
        self.assertEqual(rows["CurrentEquippable"], (None, None, "actors_unavailable"))
        self.assertEqual(self.counts["actors_unavailable"], 2)


class CoverageSourceTests(TempDirTestCase):
    def test_the_round_balance_source_names_the_player_state_that_joined(self):
        root = self.tmp()
        write_export(root)
        table = read_parquet(root / "fields.parquet")
        swiftplay = observations.PLAYER_STATE_GROUPS[1]
        groups = [swiftplay if "BombPlayerState" in group else group
                  for group in table["group_path"].to_pylist()]
        table = table.set_column(table.schema.get_field_index("group_path"), "group_path",
                                 pa.array(groups).dictionary_encode())
        pq.write_table(table, root / "fields.parquet")
        coverage = observations.build(root)["attribution_coverage"]["round_balance_player"]
        self.assertEqual(coverage["joined"], 3)
        self.assertEqual(coverage["source"], "OwnerExclusivePlayerInfo.Owner@time -> "
                                             "Swiftplay_EoRCredits_PlayerState.Owner@time")


class StableRowsTests(unittest.TestCase):
    def test_order_equals_sorting_every_row_on_time_then_json_text(self):
        import json
        import random
        rng = random.Random(3)
        for _ in range(300):
            rows = [{"time_ms": rng.choice((1, 2, 2, 10, 9)), "v": rng.choice((9, 10, 100, "b", "a")),
                     "k": rng.choice((None, 1, "x"))} for _ in range(rng.randint(0, 12))]
            rows += [{"from_ms": rng.choice((1, 2)), "z": rng.randint(0, 3)} for _ in range(rng.randint(0, 3))]
            rng.shuffle(rows)
            expected = sorted(rows, key=lambda r: (r.get("time_ms", r.get("from_ms")),
                                                   json.dumps(r, sort_keys=True, separators=(",", ":"))))
            with self.subTest(rows=rows):
                self.assertEqual(observations._stable_rows(list(rows)), expected)

    def test_tie_break_is_the_text_not_the_numeric_value(self):
        rows = [{"time_ms": 1, "v": 9}, {"time_ms": 1, "v": 10}]
        self.assertEqual(observations._stable_rows(rows), [{"time_ms": 1, "v": 10}, {"time_ms": 1, "v": 9}])
