"""`extract_economy.py`: round snapshots from RoundInfos (child rows or raw
bits), money from the component, and the purchase log."""
from __future__ import annotations

import json
import struct

import pyarrow as pa
import pyarrow.parquet as pq

from support import ExportTestCase, denied_stat, run_cli
from wire_fixtures import FIELD_SCHEMA, array, field_row, write_checkpoint_declarations
import extract_economy as economy

PS_GROUP = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
GUN_GROUP = "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C_ClassNetCache"
HANDLES = {"RoundInfos": 39, "RoundNumber": 40, "StartOfRoundMoney": 41,
           "StartOfRoundLoadoutValue": 42, "EndOfRoundMoney": 43, "EndOfRoundLoadoutValue": 44}
#: player state, its pawn, controller and OwnerExclusivePlayerInfo actor
A = {"ps": 10, "pawn": 100, "ctrl": 900, "info": 11, "subject": "subject-a"}
B = {"ps": 20, "pawn": 200, "ctrl": 901, "info": 21, "subject": "subject-b"}
ROUNDS = [(1000, 0), (2000, 1)]
VANDAL = "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C"


def int32(value):
    return struct.pack("<i", value)


def round_info_window(index, **members):
    """The raw bits of one changed RoundInfos element."""
    leaves = [(HANDLES[name], 32, int32(value)) for name, value in members.items()]
    return array([(index, leaves)])


def row(t, packet, actor, group, name, **kw):
    return field_row(time_ms=t, packet_id=packet, actor_net_guid=actor, group_path=group,
                     field_name=name, **kw)


def info_rows(player, t, packet, index, children=True, raw=True, **members):
    """The rows the exporter writes for one RoundInfos element update."""
    out = []
    if children:
        out += [row(t, packet, player["info"], economy.OEPI_GROUP, f"RoundInfos[{index}].{name}",
                    value_i64=value, handle=0, bit_count=0) for name, value in members.items()]
    if raw:
        bits, count = round_info_window(index, **members)
        out.append(row(t, packet, player["info"], economy.OEPI_GROUP, "RoundInfos",
                       handle=39, bit_count=count, raw_bits=bits))
    return out


class EconomyFixture(ExportTestCase):
    def base_rows(self):
        rows = []
        for player in (A, B):
            rows += [row(8, 1, player["ps"], PS_GROUP, "Owner", value_i64=player["ctrl"]),
                     row(8, 1, player["ps"], PS_GROUP, "SpawnedCharacter", value_i64=player["pawn"]),
                     row(8, 2, player["info"], economy.OEPI_GROUP, "Owner", value_i64=player["ctrl"])]
        return rows

    def write(self, rows, *, declared=True, events=ROUNDS, switches=(), actors=None, net_guids=None,
              extra_manifest=None):
        pq.write_table(pa.Table.from_pylist(sorted(rows, key=lambda r: (r["time_ms"], r["packet_id"])),
                                            schema=FIELD_SCHEMA), self.export / "fields.parquet")
        pq.write_table(pa.table({"group": ["roundStarted"] * len(events) + ["switchTeams"] * len(switches),
                                 "time1": pa.array([t for t, _ in events] + list(switches), pa.uint32()),
                                 "word0": pa.array([n for _, n in events] + [None] * len(switches),
                                                   pa.uint32())}),
                       self.export / "events.parquet")
        actors = {500: VANDAL, 501: VANDAL, 502: VANDAL} if actors is None else actors
        pq.write_table(pa.table({"actor_net_guid": pa.array(list(actors), pa.uint32()),
                                 "class_path": list(actors.values())}), self.export / "actors.parquet")
        names = {7001: "Default__AK47WeaponPurchase_C"} if net_guids is None else net_guids
        pq.write_table(pa.table({"net_guid": pa.array(list(names), pa.uint32()),
                                 "path": list(names.values())}), self.export / "net_guids.parquet")
        groups = [{"path": "/Script/ShooterGame.OwnerExclusivePlayerInfo",
                   "fields": [{"handle": h, "name": n, "compatible_checksum": 1}
                              for n, h in HANDLES.items()] if declared else []}]
        manifest = {"replay_build": "++Ares-Core+release-test", "net_field_export_groups": groups,
                    "players": [{"actor_net_guid": p["ps"], "subject": p["subject"],
                                 "character_net_guid": p["pawn"], "character_net_guids": [p["pawn"]]}
                                for p in (A, B)], **(extra_manifest or {})}
        (self.export / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        return self.export

    def money(self, player, t, name, value, packet=50):
        return row(t, packet, player["ps"], economy.MONEY_GROUP, name, value_i64=value)


class RoundSnapshotTests(EconomyFixture):
    def rows(self, **kw):
        return [*self.base_rows(),
                *info_rows(A, 1900, 10, 0, RoundNumber=0, StartOfRoundMoney=0, StartOfRoundLoadoutValue=0,
                           EndOfRoundMoney=2250, EndOfRoundLoadoutValue=300, **kw),
                *info_rows(B, 1900, 11, 0, RoundNumber=0, StartOfRoundMoney=0, StartOfRoundLoadoutValue=0,
                           EndOfRoundMoney=150, EndOfRoundLoadoutValue=0, **kw),
                self.money(A, 1010, "StartOfRoundMoney", 800), self.money(A, 1500, "Money", 350),
                self.money(A, 1890, "Money", 2250), self.money(A, 1890, "TotalMoneyGranted", 3000),
                self.money(B, 1010, "StartOfRoundMoney", 800), self.money(B, 1500, "Money", 100)]

    def snapshots(self, rows, **kw):
        document = economy.build(self.write(rows, **kw))
        return document, {r["subject"]: r for r in document["round_snapshots"]}

    def test_info_actors_do_not_accept_round_or_reward_rows_from_subobjects(self):
        for name in ("RoundInfos", "RoundInfos[0].EndOfRoundMoney", economy.BEFORE_REWARDS):
            rows = self.rows() + [row(1880, 3, A["info"], economy.OEPI_GROUP, economy.BEFORE_REWARDS,
                                      value_i64=350)]
            next(r for r in rows if r["field_name"] == name)["object_net_guid"] = 66
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "actor property"):
                self.snapshots(rows)

    def test_a_controller_must_be_distinct_from_the_owning_player_state(self):
        rows = self.rows()
        for r in rows:
            if r["field_name"] == "Owner" and r["value_i64"] == A["ctrl"]:
                r["value_i64"] = A["ps"]
        with self.assertRaisesRegex(ValueError, "Owner"):
            self.snapshots(rows)

    def test_a_money_component_cannot_authorize_two_players(self):
        rows = self.rows()
        for r in rows:
            if r["field_name"] == "Money":
                r["object_net_guid"] = 66
        with self.assertRaisesRegex(ValueError, "component"):
            self.snapshots(rows)

    def test_money_requires_a_component_distinct_from_its_actor(self):
        rows = self.rows()
        money = next(r for r in rows if r["field_name"] == "Money")
        money["object_net_guid"] = money["actor_net_guid"]
        with self.assertRaisesRegex(ValueError, "object_net_guid"):
            self.snapshots(rows)

    def test_a_subobject_owner_cannot_authorize_a_snapshot(self):
        rows = self.rows()
        next(r for r in rows if r["actor_net_guid"] == A["info"])["object_net_guid"] = 12
        with self.assertRaisesRegex(ValueError, "Owner"):
            self.snapshots(rows)

    def test_money_and_round_rows_require_exclusive_exact_projections(self):
        for field, edits in (("Owner", {"bit_count": 8, "raw_bits": b"\\x00"}),
                             ("Money", {"bit_count": 32, "raw_bits": int32(0)}),
                             ("StartOfRoundMoney", {"value_i64": 1 << 31}),
                             ("Money", {"value_str": ""}),
                             ("RoundInfos", {"value_bool": False}),
                             ("RoundInfos[0].RoundNumber", {"value_f64": 0.0})):
            rows = self.rows()
            next(r for r in rows if r["field_name"] == field).update(edits)
            with self.subTest(field=field, edits=edits), self.assertRaises(ValueError):
                self.snapshots(rows)

    def test_float_field_aliases_are_rejected_before_publication(self):
        self.write(self.rows())
        self.assert_rejects_float_keys(economy, ("fields", "actor_net_guid"), ("fields", "packet_id"),
                                      ("fields", "time_ms"), ("fields", "value_i64"))

    def test_an_empty_fields_table_still_requires_the_economy_columns(self):
        export = self.write([])
        fields = pa.Table.from_pylist([], schema=FIELD_SCHEMA)
        for key in ("actor_net_guid", "value_i64", "value_str", "value_f64", "value_bool", "raw_bits"):
            with self.subTest(key=key):
                pq.write_table(fields.drop_columns([key]), export / "fields.parquet")
                error = self.assert_export_refused(economy.main, export, self.root / "out", prior=b"saved")
                self.assertIn(key, error)

    def test_child_index_and_member_must_name_a_real_unique_leaf(self):
        for name in ("RoundInfos[-1].RoundNumber", "RoundInfos[00].RoundNumber",
                     "RoundInfos[ 0].RoundNumber", "RoundInfos[\u0660].RoundNumber",
                     "RoundInfos[0].Round", "RoundInfos[0].RoundNumber"):
            rows = self.rows(raw=False)
            rows.insert(0, row(1900, 10, A["info"], economy.OEPI_GROUP, name, value_i64=7))
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "RoundInfos"):
                self.snapshots(rows)

    def test_undecodable_or_contradictory_parent_cannot_be_hidden_by_children(self):
        for damage in ("incomplete", "nonminimal", "overwrite"):
            rows = self.rows()
            parent = next(r for r in rows if r["field_name"] == "RoundInfos")
            raw = parent["raw_bits"]
            if damage == "incomplete":
                parent.update(raw_bits=raw[:-1], bit_count=len(raw) * 8 - 8)
            elif damage == "nonminimal":
                parent.update(raw_bits=bytes([raw[0] | 1, 0]) + raw[1:], bit_count=len(raw) * 8 + 8)
            else:
                rows[:0] = info_rows(A, 1900, 10, 0, RoundNumber=9, children=False)
            with self.subTest(damage=damage), self.assertRaisesRegex(ValueError, "RoundInfos"):
                self.snapshots(rows)

    def test_two_declared_handles_cannot_overwrite_the_same_round_member(self):
        raw, size = round_info_window(0, RoundNumber=4, StartOfRoundMoney=100)
        with self.assertRaisesRegex(ValueError, "RoundInfos"):
            economy.decode_round_infos(raw, size, {40: "RoundNumber", 41: "RoundNumber"})

    def test_a_snapshot_joins_round_infos_money_and_player(self):
        document, snaps = self.snapshots(self.rows())
        a = snaps["subject-a"]
        self.assertEqual((a["round_number"], a["end_money"], a["end_loadout_value"], a["start_money"],
                          a["total_money_granted"], a["money_low"]), (0, 2250, 300, 800, 3000, 350))
        self.assertEqual((a["player_state_net_guid"], a["owner_info_net_guid"]), (10, 11))
        self.assertEqual(snaps["subject-b"]["end_money"], 150)
        self.assertEqual(document["counts"]["end money equals the last Money write"], 1)
        self.assertEqual(document["counts"]["end money differs from the last Money write"], 1)
        self.assertEqual(document["counts"]["RoundInfos windows with both (agreeing)"], 2)

    def test_a_money_write_at_the_exact_round_start_belongs_to_the_new_round(self):
        rows = [*self.rows(), *info_rows(A, 2900, 12, 1, RoundNumber=1, StartOfRoundMoney=0,
                                         StartOfRoundLoadoutValue=0, EndOfRoundMoney=40,
                                         EndOfRoundLoadoutValue=0),
                self.money(A, 2000, "Money", 40, packet=70)]
        document = economy.build(self.write([*self.base_rows(), *rows]))
        by_round = {(r["subject"], r["round_number"]): r for r in document["round_snapshots"]}
        self.assertEqual(by_round[("subject-a", 1)]["money_low"], 40)
        self.assertEqual(by_round[("subject-a", 0)]["money_low"], 350)

    def test_the_always_zero_start_members_are_not_reported(self):
        """Start members were 0 on every measured row: a 0 start loadout is not a measurement."""
        document, snaps = self.snapshots(self.rows())
        a = snaps["subject-a"]
        self.assertEqual((a["start_loadout_value"], a["round_infos_start_money"],
                          a["round_infos_start_loadout_value"]), (None, None, None))
        self.assertEqual(document["counts"]["RoundInfos start members non-zero"], 0)
        self.assertFalse(document["summary"]["start_members_reported"])

    def test_a_start_member_that_turns_non_zero_is_reported_not_dropped(self):
        rows = [r for r in self.rows() if "RoundInfos" not in (r["field_name"] or "")]
        rows += info_rows(A, 1900, 10, 0, RoundNumber=0, StartOfRoundMoney=800,
                          StartOfRoundLoadoutValue=400, EndOfRoundMoney=1, EndOfRoundLoadoutValue=2)
        document, snaps = self.snapshots(rows)
        a = snaps["subject-a"]
        self.assertEqual((a["round_infos_start_money"], a["round_infos_start_loadout_value"]), (800, 400))
        self.assertEqual(document["counts"]["RoundInfos start members non-zero"], 2)
        self.assertTrue(document["summary"]["start_members_reported"])

    def owner(self, t, player, controller, packet=90):
        """The player's two actors change controller together."""
        return [row(t, packet, player["ps"], PS_GROUP, "Owner", value_i64=controller),
                row(t, packet, player["info"], economy.OEPI_GROUP, "Owner", value_i64=controller)]

    def test_a_player_who_left_keeps_the_rounds_they_played(self):
        rows = [*self.rows(), *self.owner(2500, A, 0)]
        document, snaps = self.snapshots(rows)
        self.assertEqual(snaps["subject-a"]["player_state_net_guid"], 10)
        self.assertEqual(snaps["subject-a"]["total_money_granted"], 3000)
        self.assertEqual(document["counts"]["RoundInfos actors without a player"], 0)
        self.assertEqual(document["counts"]["RoundInfos actors with more than one owner"], 0)

    def test_a_reconnected_players_two_controllers_are_counted_and_resolve_to_one_player(self):
        rows = [*self.rows(), *self.owner(2500, A, 0), *self.owner(2600, A, 955)]
        document, snaps = self.snapshots(rows)
        self.assertEqual(snaps["subject-a"]["player_state_net_guid"], 10)
        self.assertEqual(document["counts"]["RoundInfos actors with more than one owner"], 1)
        self.assertEqual(document["counts"]["RoundInfos actors whose controller names two players"], 0)

    def test_a_later_controller_change_cannot_reattribute_an_earlier_window(self):
        rows = [*self.rows(), row(2600, 91, A["info"], economy.OEPI_GROUP, "Owner", value_i64=B["ctrl"])]
        document, snaps = self.snapshots(rows)
        self.assertEqual(snaps["subject-a"]["player_state_net_guid"], 10)
        counts = document["counts"]
        self.assertEqual((counts["RoundInfos actors with more than one owner"],
                          counts["RoundInfos actors whose controller names two players"]), (1, 0))

    def test_a_cleared_owner_between_rounds_interrupts_the_join_until_reconnect(self):
        rows = [*self.two_rounds((1200, 200), (2400, 100)), *self.owner(2200, A, 0),
                *self.owner(2900, A, 955, packet=22),  # later than the second update
                *info_rows(A, 3900, 30, 2, RoundNumber=2, EndOfRoundMoney=700)]
        for raw, children in ((True, False), (False, True), (True, True)):
            kept = [r for r in rows if ((raw or r["field_name"] != "RoundInfos")
                    and (children or not r["field_name"].startswith("RoundInfos[")))]
            document = economy.build(self.write(kept, events=ROUNDS + [(3000, 2)]))
            snapshots = sorted(document["round_snapshots"], key=lambda r: r["round_index"])
            self.assertEqual([r["subject"] for r in snapshots], ["subject-a", None, "subject-a"])
            self.assertIsNone(snapshots[1]["money_low"])
            self.assertEqual(document["counts"]["RoundInfos elements without a current player"], 1)

    def test_an_unassigned_later_update_counts_the_actor_once(self):
        rows = [*self.two_rounds(), *self.owner(2000, A, 0),
                *info_rows(A, 3900, 30, 2, RoundNumber=2, EndOfRoundMoney=700)]
        document = economy.build(self.write(rows, events=ROUNDS + [(3000, 2)]))
        self.assertEqual(document["counts"]["RoundInfos elements without a current player"], 2)
        self.assertEqual(document["counts"]["RoundInfos actors without a player"], 1)

    def test_a_controller_reused_after_a_clear_names_only_the_current_player(self):
        rows = [*self.two_rounds(), *self.owner(2001, A, 0),
                row(2050, 92, A["info"], economy.OEPI_GROUP, "Owner", value_i64=A["ctrl"]),
                row(2050, 92, B["ps"], PS_GROUP, "Owner", value_i64=A["ctrl"])]
        document = economy.build(self.write(rows))
        self.assertEqual([r["subject"] for r in document["round_snapshots"]], ["subject-a", "subject-b"])

    def test_a_controller_with_two_current_player_states_is_ambiguous(self):
        rows = [*self.rows(), row(1500, 3, B["ps"], PS_GROUP, "Owner", value_i64=A["ctrl"])]
        document, snaps = self.snapshots(rows)
        self.assertNotIn("subject-a", snaps)
        self.assertEqual(document["counts"]["RoundInfos actors whose controller names two players"], 1)

    def test_conflicting_owner_writes_at_the_same_time_and_packet_break_the_join(self):
        rows = [*self.rows(), *self.owner(800, A, 0), *self.owner(800, A, A["ctrl"])]
        document, snaps = self.snapshots(rows)
        self.assertNotIn("subject-a", snaps)
        self.assertEqual(document["counts"]["ambiguous Owner updates"], 2)

    def test_an_element_that_spans_two_controller_assignments_has_no_single_player(self):
        rows = [*self.rows(), *self.owner(2001, A, 0), *self.owner(2001, B, 0),
                row(2050, 92, A["info"], economy.OEPI_GROUP, "Owner", value_i64=B["ctrl"]),
                row(2050, 92, B["ps"], PS_GROUP, "Owner", value_i64=B["ctrl"]),
                *info_rows(A, 2100, 94, 0, EndOfRoundMoney=10)]
        document = economy.build(self.write(rows))
        a = next(r for r in document["round_snapshots"] if r["owner_info_net_guid"] == A["info"])
        self.assertIsNone(a["subject"])
        self.assertIsNone(a["start_money"])

    def test_an_owner_that_names_no_player_beside_one_that_does_keeps_the_match(self):
        rows = [*self.rows(), row(2600, 91, A["info"], economy.OEPI_GROUP, "Owner", value_i64=955)]
        document, snaps = self.snapshots(rows)
        self.assertEqual(snaps["subject-a"]["player_state_net_guid"], 10)
        self.assertEqual(document["counts"]["RoundInfos actors with more than one owner"], 1)
        self.assertEqual(document["counts"]["RoundInfos actors without a player"], 0)

    def test_two_info_actors_that_name_one_player_are_both_left_null(self):
        rows = [*self.rows(), row(1600, 91, B["info"], economy.OEPI_GROUP, "Owner", value_i64=A["ctrl"]),
                row(2600, 92, B["ps"], PS_GROUP, "Owner", value_i64=0)]
        rows = [r for r in rows if not (r["actor_net_guid"] == B["info"] and r["field_name"] == "Owner"
                                        and r["value_i64"] == B["ctrl"])]
        document, snaps = self.snapshots(rows)
        self.assertNotIn("subject-a", snaps)
        self.assertEqual(document["counts"]["RoundInfos actors sharing a player with another info actor"], 2)
        self.assertEqual(document["counts"]["RoundInfos actors without a player"], 2)

    def two_rounds(self, *money):
        """A's two snapshots, and these component writes."""
        rows = [*self.base_rows()]
        for t, index, end in ((1900, 0, 100), (2900, 1, 200)):
            rows += info_rows(A, t, 10 + index, index, RoundNumber=index, StartOfRoundMoney=0,
                              StartOfRoundLoadoutValue=0, EndOfRoundMoney=end, EndOfRoundLoadoutValue=0)
        return rows + [self.money(A, t, "Money", value) for t, value in money]

    def lows(self, rows, **kw):
        document = economy.build(self.write(rows, **kw))
        lows = [r["money_low"] for r in sorted(document["round_snapshots"], key=lambda r: r["round_number"])]
        return lows, document["counts"]["Money writes excluded from money_low as the side-switch credit reset"]

    def test_money_low_counts_the_balance_carried_into_the_round(self):
        """A save round: the only write is the end-of-round reward."""
        self.assertEqual(self.lows(self.two_rounds((1500, 2250), (2900, 5250))), ([2250, 2250], 0))

    def test_the_component_start_is_a_low_candidate_even_without_an_earlier_money_write(self):
        rows = [*self.two_rounds((1900, 2700)), self.money(A, 1010, "StartOfRoundMoney", 800)]
        self.assertEqual(self.lows(rows), ([800, 800], 0))

    def test_overtime_reset_without_a_switch_does_not_overwrite_the_previous_round(self):
        rows = [*self.two_rounds((1500, 6900), (1850, 5000), (2100, 4800)),
                self.money(A, 1010, "StartOfRoundMoney", 6500),
                self.money(A, 1030, "TotalMoneyGranted", 6600),
                self.money(A, 1850, "StartOfRoundMoney", 0),
                self.money(A, 1850, "TotalMoneyGranted", 5000),
                self.money(A, 2010, "StartOfRoundMoney", 5000)]
        result = economy.build(self.write(rows))
        self.assertEqual([(r["start_money"], r["money_low"], r["total_money_granted"])
                          for r in result["round_snapshots"]], [(6500, 6500, 6600), (5000, 4800, 5000)])
        self.assertEqual(result["counts"]["overtime credit resets without switchTeams"], 1)
        # Without a matching next round, a zero alone cannot prove a reset.
        self.assertEqual(self.lows(rows[:-1])[0][0], 0)

    def test_two_missing_packet_ids_cannot_prove_an_overtime_reset(self):
        rows = [*self.two_rounds(), self.money(A, 1850, "StartOfRoundMoney", 0, None),
                self.money(A, 1850, "TotalMoneyGranted", 5000, None),
                self.money(A, 2010, "StartOfRoundMoney", 5000)]
        result = economy.build(self.write(rows))
        self.assertEqual(result["counts"]["overtime credit resets without switchTeams"], 0)
        self.assertEqual(result["round_snapshots"][0]["start_money"], 0)

    def test_money_low_of_a_round_without_a_write_is_the_carried_balance(self):
        self.assertEqual(self.lows(self.two_rounds((900, 800))), ([800, 800], 0))

    def test_the_side_switch_reset_is_carried_into_the_next_round_only(self):
        rows = self.two_rounds((1500, 2900), (1960, 800), (2500, 3000))
        self.assertEqual(self.lows(rows, switches=[1950]), ([2900, 800], 1))
        self.assertEqual(self.lows(rows), ([800, 800], 0))

    def test_a_cleared_start_at_the_switch_is_not_a_zero_start_in_the_next_round(self):
        rows = [*self.two_rounds((1350, 2400), (1960, 800), (2050, 1700)),
                self.money(A, 1010, "StartOfRoundMoney", 2200),
                self.money(A, 1960, "StartOfRoundMoney", 0)]
        result = economy.build(self.write(rows, switches=[1950]))
        self.assertEqual([(r["start_money"], r["money_low"]) for r in result["round_snapshots"]],
                         [(2200, 2200), (None, 800)])

    def test_the_side_switch_does_not_rewrite_the_half_it_ends(self):
        rows = [*self.two_rounds((1500, 2900), (1960, 800), (2500, 3000)),
                self.money(A, 1010, "StartOfRoundMoney", 2900), self.money(A, 1020, "TotalMoneyGranted", 9000),
                self.money(A, 1960, "StartOfRoundMoney", 0), self.money(A, 1960, "TotalMoneyGranted", 800),
                self.money(A, 2010, "StartOfRoundMoney", 800)]
        document = economy.build(self.write(rows, switches=[1950]))
        found = [(r["start_money"], r["total_money_granted"]) for r in document["round_snapshots"]
                 if r["subject"] == "subject-a"]
        self.assertEqual(found, [(2900, 9000), (800, 800)])

    def test_a_carried_balance_without_a_value_is_not_guessed(self):
        rows = self.two_rounds((1500, 2900), (2500, 3000))
        rows.append(row(1600, 60, A["ps"], economy.MONEY_GROUP, "Money", value_i64=None))
        self.assertEqual(self.lows(rows), ([None, 3000], 0))

    def test_an_explicit_zero_of_a_filled_start_member_is_published_as_zero(self):
        rows = [r for r in self.rows() if "RoundInfos" not in (r["field_name"] or "")]
        rows += info_rows(A, 1900, 10, 0, RoundNumber=0, StartOfRoundMoney=800,
                          StartOfRoundLoadoutValue=0, EndOfRoundMoney=1, EndOfRoundLoadoutValue=2)
        rows += info_rows(B, 1900, 11, 0, RoundNumber=0, StartOfRoundMoney=0,
                          StartOfRoundLoadoutValue=0, EndOfRoundMoney=1, EndOfRoundLoadoutValue=2)
        document, snaps = self.snapshots(rows)
        self.assertEqual((snaps["subject-a"]["round_infos_start_money"],
                          snaps["subject-b"]["round_infos_start_money"]), (800, 0))
        # The loadout member is zero everywhere, so it is still never filled.
        self.assertIsNone(snaps["subject-b"]["round_infos_start_loadout_value"])
        self.assertEqual(document["counts"]["RoundInfos start members non-zero"], 1)

    def test_windows_without_child_rows_are_decoded_from_their_bits(self):
        document, snaps = self.snapshots(self.rows(children=False))
        self.assertEqual(snaps["subject-a"]["end_money"], 2250)
        counts = document["counts"]
        self.assertEqual((counts["RoundInfos windows decoded from bits"],
                          counts["RoundInfos windows from child rows"],
                          counts["RoundInfos child rows"]), (2, 0, 0))

    def test_child_rows_without_a_raw_window_are_enough(self):
        document, snaps = self.snapshots(self.rows(raw=False))
        self.assertEqual(snaps["subject-a"]["end_money"], 2250)
        self.assertEqual(document["counts"]["RoundInfos windows from child rows"], 2)
        self.assertEqual(document["counts"]["RoundInfos windows with both (agreeing)"], 0)

    def test_child_rows_that_disagree_with_their_bits_fail_the_run(self):
        rows = self.rows()
        for r in rows:
            if r["field_name"] == "RoundInfos[0].EndOfRoundMoney" and r["actor_net_guid"] == A["info"]:
                r["value_i64"] = 9999
        self.write(rows)
        out = self.root / "economy.json"
        code, _, stderr = run_cli(economy.main, "--export", self.export, "--out", out)
        self.assertEqual(code, 1)
        self.assertIn("disagree with their raw windows in 1 window", stderr)
        self.assertFalse(out.exists())

    def test_a_window_that_does_not_decode_is_counted_and_never_guessed(self):
        rows = [r for r in self.rows(children=False) if r["actor_net_guid"] != B["info"]
                or r["field_name"] == "Owner"]
        for r in rows:
            if r["field_name"] == "RoundInfos" and r["actor_net_guid"] == A["info"]:
                r["raw_bits"], r["bit_count"] = r["raw_bits"][:-1], r["bit_count"] - 8
        document, snaps = self.snapshots(rows)
        self.assertEqual(document["counts"]["RoundInfos windows that did not decode"], 1)
        self.assertEqual(document["round_snapshots"], [])

    def test_a_handle_the_export_does_not_declare_is_not_decoded(self):
        document, _ = self.snapshots(self.rows(children=False), declared=False)
        self.assertEqual(document["counts"]["RoundInfos windows that did not decode"], 2)
        self.assertEqual(document["round_snapshots"], [])

    def test_an_info_actor_without_a_controller_match_has_no_subject_and_is_counted(self):
        rows = [r for r in self.rows() if not (r["actor_net_guid"] == B["info"] and r["field_name"] == "Owner")]
        document, snaps = self.snapshots(rows)
        self.assertIn(None, snaps)
        self.assertEqual(document["counts"]["RoundInfos actors without a player"], 1)
        self.assertIsNone(snaps[None]["player_state_net_guid"])
        self.assertIsNone(snaps[None]["start_money"])

    def test_a_component_value_that_was_not_resent_is_carried_and_counted(self):
        rows = self.rows() + info_rows(A, 2900, 20, 1, RoundNumber=1, StartOfRoundMoney=0,
                                       StartOfRoundLoadoutValue=0, EndOfRoundMoney=50,
                                       EndOfRoundLoadoutValue=0)
        document, _ = self.snapshots(rows)
        second = [r for r in document["round_snapshots"] if r["subject"] == "subject-a"][1]
        self.assertEqual((second["round_number"], second["start_money"]), (1, 800))
        self.assertEqual(document["counts"]["start money carried from an earlier round"], 1)

    def test_before_rewards_money_is_placed_in_its_round(self):
        rows = self.rows() + [row(1880, 3, A["info"], economy.OEPI_GROUP, "EndOfRoundBeforeRewardsMoney",
                                  value_i64=350)]
        _, snaps = self.snapshots(rows)
        self.assertEqual(snaps["subject-a"]["end_money_before_rewards"], 350)
        self.assertIsNone(snaps["subject-b"]["end_money_before_rewards"])

    def test_declared_members_agree_across_the_manifest_and_the_checkpoint_tables(self):
        export = self.write(self.rows())
        pq.write_table(pa.table({"checkpoint_index": pa.array([0], pa.uint32()),
                                 "ordinal": pa.array([4], pa.uint32()),
                                 "group_path": ["/Script/ShooterGame.OwnerExclusivePlayerInfo"]}),
                       export / "checkpoint_export_groups.parquet")
        fields = {"checkpoint_index": [0, 0], "group_ordinal": [4, 4], "handle": [40, 41],
                  "rendered_name": ["RoundNumber", "StartOfRoundMoney"]}
        pq.write_table(pa.table(fields), export / "checkpoint_export_fields.parquet")
        manifest = json.loads((export / "manifest.json").read_text(encoding="utf-8"))
        found = economy.declared_members(export, manifest, "OwnerExclusivePlayerInfo",
                                         names=set(economy.ROUND_INFO_MEMBERS))
        self.assertEqual(found[40], "RoundNumber")
        self.assertEqual(len(found), 5)
        fields["rendered_name"][1] = "EndOfRoundMoney"  # handle 41 now declared two ways
        pq.write_table(pa.table(fields), export / "checkpoint_export_fields.parquet")
        with self.assertRaisesRegex(ValueError, "handle 41 is declared as"):
            economy.declared_members(export, manifest, "OwnerExclusivePlayerInfo",
                                     names=set(economy.ROUND_INFO_MEMBERS))

    def test_declarations_come_from_the_checkpoint_tables_alone_when_the_manifest_has_none(self):
        export = self.write(self.rows(children=False), declared=False)
        pq.write_table(pa.table({"checkpoint_index": pa.array([0], pa.uint32()),
                                 "ordinal": pa.array([4], pa.uint32()),
                                 "group_path": ["/Script/ShooterGame.OwnerExclusivePlayerInfo"]}),
                       export / "checkpoint_export_groups.parquet")
        pq.write_table(pa.table({"checkpoint_index": pa.array([0] * 5, pa.uint32()),
                                 "group_ordinal": pa.array([4] * 5, pa.uint32()),
                                 "handle": pa.array(list(HANDLES.values())[1:], pa.uint32()),
                                 "rendered_name": list(HANDLES)[1:]}),
                       export / "checkpoint_export_fields.parquet")
        document = economy.build(export)
        self.assertEqual(document["counts"]["RoundInfos windows decoded from bits"], 2)
        self.assertEqual(len(document["round_snapshots"]), 2)
        self.assertEqual(document["summary"]["checkpoint_only_member_handles"], [40, 41, 42, 43, 44])

    def test_a_checkpoint_cannot_rename_a_main_field_to_money_or_change_its_checksum(self):
        for label, checksum in (("Unrelated", 1), ("StartOfRoundMoney", 2)):
            with self.subTest(label=label):
                export = self.write(self.rows(children=False))
                path = export / "manifest.json"
                manifest = json.loads(path.read_bytes())
                main = manifest["net_field_export_groups"][0]["fields"]
                next(f for f in main if f["handle"] == 41)["name"] = label
                path.write_text(json.dumps(manifest), encoding="utf-8")
                field = dict(self.FIELD, handle=41, rendered_name="StartOfRoundMoney", compatible_checksum=checksum)
                write_checkpoint_declarations(export, [self.GROUP], [field])
                with self.assertRaisesRegex(ValueError, "handle 41"):
                    economy.build(export)

    def test_checkpoint_fallback_requires_unanimous_exact_group_declarations(self):
        groups = [self.GROUP, dict(self.GROUP, checkpoint_index=1)]
        for labels in (("RoundNumber", "Other"), ("Other", "RoundNumber")):
            fields = [dict(self.FIELD, checkpoint_index=i, rendered_name=name) for i, name in enumerate(labels)]
            with self.assertRaisesRegex(ValueError, "handle 40"):
                self.declarations(groups, fields)
        groups[1] = dict(groups[1], group_path="/Script/Other.OwnerExclusivePlayerInfo")
        self.assertEqual(self.declarations(groups, fields), {})
        self.assertEqual(self.declarations(groups, [self.FIELD, dict(fields[1], rendered_name="Other")]),
                         {40: "RoundNumber"})

    def test_a_partial_main_declaration_cannot_be_extended_by_a_checkpoint(self):
        export = self.tmp()
        write_checkpoint_declarations(export, [self.GROUP], [self.FIELD])
        fields = [{"name": "RoundInfos", "handle": 39}]
        manifest = {"net_field_export_groups": [{"path": economy.OEPI_GROUP, "fields": fields}]}
        self.assertEqual(economy.declared_members(export, manifest, economy.OEPI_GROUP), {39: "RoundInfos"})

    def test_a_round_start_without_a_round_number_keeps_its_time_boundary(self):
        rows = [*self.base_rows(),
                *info_rows(A, 1900, 10, 0, RoundNumber=0, StartOfRoundMoney=0,
                           StartOfRoundLoadoutValue=0, EndOfRoundMoney=100,
                           EndOfRoundLoadoutValue=0),
                *info_rows(A, 3900, 12, 1, RoundNumber=2, StartOfRoundMoney=0,
                           StartOfRoundLoadoutValue=0, EndOfRoundMoney=200,
                           EndOfRoundLoadoutValue=0),
                self.money(A, 1010, "StartOfRoundMoney", 800),
                self.money(A, 1500, "Money", 100),
                self.money(A, 2500, "Money", 5),
                self.money(A, 3100, "Money", 50)]
        document, snaps = self.snapshots(rows, events=[(1000, 0), (2000, None), (3000, 2)])
        self.assertEqual(document["counts"]["roundStarted events without a round number"], 1)
        by_number = {r["round_number"]: r for r in document["round_snapshots"]}
        self.assertEqual((by_number[0]["money_low"], by_number[0]["round_number"]), (100, 0))
        self.assertEqual(by_number[2]["money_low"], 5)  # the 5 written in the unnumbered round is carried in

    def test_round_start_requires_a_u32_time_and_an_optional_u32_number(self):
        self.write(self.rows())
        for time, number, key in ((None, 0, "time"), (-1, 0, "time"), (1000, 1 << 32, "round number")):
            with self.subTest(time=time, number=number):
                events = pa.table({"group": ["roundStarted"], "time1": [time], "word0": [number]})
                pq.write_table(events, self.export / "events.parquet")
                with self.assertRaisesRegex(ValueError, "roundStarted event has no usable " + key):
                    economy.build(self.export)

    def test_same_time_component_writes_are_ordered_by_packet_not_by_value(self):
        rows = [*self.base_rows(),
                *info_rows(A, 1900, 10, 0, RoundNumber=0, StartOfRoundMoney=0,
                           StartOfRoundLoadoutValue=0, EndOfRoundMoney=100,
                           EndOfRoundLoadoutValue=0),
                *info_rows(A, 2900, 20, 1, RoundNumber=1, StartOfRoundMoney=0,
                           StartOfRoundLoadoutValue=0, EndOfRoundMoney=200,
                           EndOfRoundLoadoutValue=0),
                self.money(A, 1010, "StartOfRoundMoney", 800, packet=5),
                self.money(A, 1010, "StartOfRoundMoney", 700, packet=6),
                self.money(A, 1010, "TotalMoneyGranted", 3000, packet=5),
                self.money(A, 1010, "TotalMoneyGranted", 2500, packet=6)]
        document, snaps = self.snapshots(rows)
        second = snaps["subject-a"]
        self.assertEqual(second["start_money"], 700)
        self.assertEqual(second["total_money_granted"], 2500)
        self.assertEqual(document["counts"]["start money carried from an earlier round"], 1)

    def test_an_untyped_money_write_is_counted_and_keeps_the_minimum_null(self):
        rows = [*self.base_rows(),
                *info_rows(A, 1900, 10, 0, RoundNumber=0, StartOfRoundMoney=0,
                           StartOfRoundLoadoutValue=0, EndOfRoundMoney=100,
                           EndOfRoundLoadoutValue=0),
                self.money(A, 1010, "StartOfRoundMoney", 800),
                self.money(A, 1500, "Money", 100, packet=50),
                row(1600, 51, A["ps"], economy.MONEY_GROUP, "Money", value_i64=None)]
        document, snaps = self.snapshots(rows)
        self.assertEqual(document["counts"]["money component rows without a value"], 1)
        self.assertIsNone(snaps["subject-a"]["money_low"])
        self.assertEqual(document["counts"]["end money with an untyped last Money write"], 1)

    def test_an_untyped_round_infos_child_row_is_counted(self):
        rows = [*self.base_rows(),
                row(1900, 10, A["info"], economy.OEPI_GROUP, "RoundInfos[0].RoundNumber",
                    value_i64=0, handle=0, bit_count=0),
                row(1900, 10, A["info"], economy.OEPI_GROUP, "RoundInfos[0].EndOfRoundMoney",
                    value_i64=None, handle=0, bit_count=0)]
        document, snaps = self.snapshots(rows)
        self.assertEqual(document["counts"]["RoundInfos child rows without a value"], 1)
        self.assertIsNone(snaps["subject-a"]["end_money"])

    def test_one_checkpoint_declaration_table_alone_fails(self):
        export = self.write(self.rows())
        pq.write_table(pa.table({"checkpoint_index": pa.array([0], pa.uint32()),
                                 "ordinal": pa.array([4], pa.uint32()),
                                 "group_path": [economy.OEPI_GROUP]}),
                       export / "checkpoint_export_groups.parquet")
        with self.assertRaisesRegex(ValueError, "must exist together"):
            economy.build(export)

    def test_denied_checkpoint_declaration_tables_fail_instead_of_publishing(self):
        export = self.write(self.rows())
        write_checkpoint_declarations(export, [self.GROUP], [self.FIELD])
        out = self.root / "economy.json"
        with denied_stat(export / "checkpoint_export_groups.parquet"), denied_stat(
                export / "checkpoint_export_fields.parquet"):
            self.assert_export_refused(economy.main, export, out)

    GROUP = {"checkpoint_index": 0, "ordinal": 4, "path_name_index": 5,
             "group_path": economy.OEPI_GROUP}
    FIELD = {"checkpoint_index": 0, "group_ordinal": 4, "path_name_index": 5,
             "handle": 40, "rendered_name": "RoundNumber"}

    def declarations(self, groups, fields):
        export = self.tmp()
        write_checkpoint_declarations(export, groups, fields)
        return economy.declared_members(export, {}, "OwnerExclusivePlayerInfo",
                                        names=set(economy.ROUND_INFO_MEMBERS))

    def test_duplicate_checkpoint_group_key_with_an_unrelated_path_fails_in_either_order(self):
        other = {**self.GROUP, "path_name_index": 9, "group_path": "/Game/Unrelated.Other_C"}
        for groups in ([self.GROUP, other], [other, self.GROUP]):
            with self.subTest(groups=groups), self.assertRaisesRegex(
                    ValueError, "checkpoint declarations conflict"):
                self.declarations(groups, [self.FIELD])

    def test_mismatched_path_name_index_between_group_and_field_fails(self):
        with self.assertRaisesRegex(ValueError, "checkpoint declarations conflict"):
            self.declarations([self.GROUP], [{**self.FIELD, "path_name_index": 6}])

    def test_null_group_declaration_coordinates_fail(self):
        for group, reason in (({**self.GROUP, "checkpoint_index": None}, "null checkpoint_index"),
                              ({**self.GROUP, "group_path": None}, "null group_path")):
            with self.subTest(group=group), self.assertRaisesRegex(ValueError, reason):
                self.declarations([group], [{**self.FIELD, "checkpoint_index": group["checkpoint_index"]}])

    def test_null_field_identity_fails(self):
        for field, reason in (({**self.FIELD, "handle": None}, "null handle"),
                              ({**self.FIELD, "rendered_name": None}, "null rendered_name")):
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, reason):
                self.declarations([self.GROUP], [field])

    def test_valid_path_name_index_and_ordinal_in_multiple_checkpoints(self):
        groups = [self.GROUP, {**self.GROUP, "checkpoint_index": 1, "path_name_index": 6}]
        fields = [self.FIELD, {**self.FIELD, "checkpoint_index": 1, "path_name_index": 6,
                               "handle": 41, "rendered_name": "StartOfRoundMoney"}]
        self.assertEqual(self.declarations(groups, fields),
                         {40: "RoundNumber", 41: "StartOfRoundMoney"})

    def test_non_string_declaration_path_fails_controlled(self):
        export = self.write(self.rows())
        (export / "manifest.json").write_text(
            json.dumps({"net_field_export_groups": [{"path": 5, "fields": []}]}),
            encoding="utf-8")
        out = self.root / "economy.json"
        self.assert_export_refused(economy.main, export, out)

    def test_declared_members_rejects_aliased_handles(self):
        export = self.tmp()
        def declared(*fields):
            manifest = {"net_field_export_groups": [{"path": economy.OEPI_GROUP, "fields": list(fields)}]}
            return economy.declared_members(export, manifest, "OwnerExclusivePlayerInfo",
                                            names=set(economy.ROUND_INFO_MEMBERS))

        for handle in (True, 1.0, 40.0, 40.5, "40", -1, 2**32):
            with self.subTest(handle=handle), self.assertRaises(ValueError):
                declared({"handle": handle, "name": "RoundNumber"})
        with self.assertRaises(ValueError):
            declared({"handle": 41, "name": 5})
        got = declared({"handle": 40, "name": "RoundNumber_12_" + "A" * 32},
                       {"handle": 41, "name": "NotWanted"})
        self.assertEqual(got, {40: "RoundNumber"})

    def test_declared_members_preserves_absent_key(self):
        self.assertEqual(economy.declared_members(self.tmp(), {}, "OwnerExclusivePlayerInfo"), {})


class PurchaseTests(EconomyFixture):
    def purchase(self, t, actor, *, buyer=A, owner=A, source=None, item=7001, session=True):
        rows = [row(t, 60 + actor, actor, economy.PURCHASED_GROUP, "Purchaseable", value_i64=item),
                row(t, 60 + actor, actor, GUN_GROUP, "Owner", value_i64=owner["pawn"])]
        if buyer is not None:
            rows.append(row(t, 60 + actor, actor, economy.PURCHASED_GROUP, "PurchasingPlayerState",
                            value_i64=buyer["ps"]))
        if source is not None:
            rows.append(row(t, 60 + actor, actor, economy.PURCHASED_GROUP, "PurchasableTransactionSource",
                            value_i64=source))
        if session is not None:
            rows.append(row(t, 60 + actor, actor, economy.PURCHASED_GROUP, "bIsCurrentSessionPurchase",
                            value_bool=session))
        return rows

    def purchases(self, rows, **kw):
        return economy.build(self.write([*self.base_rows(), *rows], **kw))

    def test_purchase_owner_history_and_round_scan_share_the_same_input(self):
        self.assert_shared_bodies(economy.build, self.write([*self.base_rows(), *self.purchase(1100, 500)]))

    def test_purchase_fields_can_cross_packets_but_not_components_or_conflicting_writes(self):
        rows = self.purchase(1100, 500, owner=B, source=2)
        for i, r in enumerate(rows):
            if r["group_path"] == economy.PURCHASED_GROUP:
                r.update(object_net_guid=88, packet_id=80 + i)
        self.assertTrue(self.purchases(rows)["purchases"][0]["purchased_for_other"])
        buyer = next(r for r in rows if r["field_name"] == "PurchasingPlayerState")
        conflicting = dict(buyer, packet_id=100, value_i64=B["ps"])
        with self.assertRaisesRegex(ValueError, "PurchasingPlayerState"):
            self.purchases([*rows, conflicting])
        buyer["object_net_guid"] = 89
        with self.assertRaisesRegex(ValueError, "component"):
            self.purchases(rows)

    def test_purchase_raw_fields_cannot_disagree_with_their_projection(self):
        for name, size in (("Purchaseable", 8), ("PurchasingPlayerState", 8),
                           ("PurchasableTransactionSource", 5), ("bIsCurrentSessionPurchase", 1)):
            rows = self.purchase(1100, 500, source=2)
            next(r for r in rows if r["field_name"] == name).update(raw_bits=b"\\x00", bit_count=size)
            with self.subTest(name=name), self.assertRaises(ValueError):
                self.purchases(rows)

    def test_duplicate_registry_paths_must_agree_and_null_close_rows_are_ignored(self):
        for table, key, guid, name, path, output in (
                ("actors", "actor_net_guid", 500, "class_path", VANDAL, "equippable_class_path"),
                ("net_guids", "net_guid", 7001, "path", "Weapon", "purchaseable")):
            export = self.write([*self.base_rows(), *self.purchase(1100, 500)])
            for other in (None, path, "another"):
                labels = [other, path] if table == "actors" else [path, other]
                pq.write_table(pa.table({key: [guid, guid], name: labels}), export / f"{table}.parquet")
                with self.subTest(table=table, other=other):
                    if other == "another":
                        with self.assertRaisesRegex(ValueError, "conflict"):
                            economy.build(export)
                    else:
                        self.assertEqual(economy.build(export)["purchases"][0][output], path)

    def test_a_purchase_names_its_item_buyer_round_and_class(self):
        document = self.purchases(self.purchase(1100, 500))
        (p,) = document["purchases"]
        self.assertEqual((p["time_ms"], p["round_number"], p["buyer_subject"], p["owner_subject"],
                          p["purchased_for_other"], p["transaction_source"]),
                         (1100, 0, "subject-a", "subject-a", False, None))
        self.assertEqual((p["purchaseable"], p["equippable_class_path"], p["equippable_name"],
                          p["is_current_session_purchase"]),
                         ("Default__AK47WeaponPurchase_C", VANDAL, "Vandal", True))

    def test_a_purchase_at_the_exact_round_start_belongs_to_the_new_round(self):
        document = self.purchases([*self.purchase(1999, 500), *self.purchase(2000, 501)])
        by_actor = {p["equippable_net_guid"]: p["round_number"] for p in document["purchases"]}
        self.assertEqual(by_actor, {500: 0, 501: 1})

    def test_purchase_log_breaks_time_ties_by_actor_guid(self):
        rows = [*self.purchase(1100, 501), *self.purchase(1100, 500)]
        for row in rows:
            row["packet_id"] = 10 if row["actor_net_guid"] == 501 else 20
        purchases = self.purchases(rows)["purchases"]
        self.assertEqual([p["equippable_net_guid"] for p in purchases], [500, 501])

    def test_a_purchase_for_a_teammate_is_flagged_and_checked_against_its_source(self):
        rows = self.purchase(2100, 500, buyer=A, owner=B, source=2) + self.purchase(2200, 501, source=12)
        document = self.purchases(rows)
        by_actor = {p["equippable_net_guid"]: p for p in document["purchases"]}
        self.assertEqual((by_actor[500]["round_number"], by_actor[500]["purchased_for_other"],
                          by_actor[500]["owner_subject"]), (1, True, "subject-b"))
        self.assertEqual(by_actor[501]["purchased_for_other"], False)
        counts = document["counts"]
        self.assertEqual((counts["purchases for another player"], counts["purchase source 2 with buyer == owner"]),
                         (1, 0))
        self.assertEqual(document["summary"]["purchases_by_transaction_source"],
                         {"12": 1, "2": 1})
        bad = self.purchases(self.purchase(2100, 500, buyer=A, owner=A, source=2))
        self.assertEqual(bad["counts"]["purchase source 2 with buyer == owner"], 1)

    def test_a_purchase_without_a_buyer_or_item_keeps_the_absence_visible(self):
        document = self.purchases(self.purchase(1100, 502, buyer=None, item=9999, session=None))
        (p,) = document["purchases"]
        self.assertEqual((p["buyer_subject"], p["purchased_for_other"], p["purchaseable"],
                          p["is_current_session_purchase"]), (None, None, None, None))
        self.assertEqual(document["counts"]["purchases without a buyer"], 1)
        self.assertEqual(document["counts"]["purchases without a resolvable item"], 1)
        self.assertEqual(p["evidence"], "incomplete")

    def test_armor_items_are_named_separately_from_priced_weapons(self):
        actors = {a: path for a, path in enumerate(economy.ARMOR_BY_PATH, 500)}
        rows = [row for actor in actors for row in self.purchase(1500, actor)]
        doc = self.purchases(rows, actors=actors)
        self.assertEqual({p["equippable_name"] for p in doc["purchases"]},
                         {"Plasma Armor", "Light Armor", "Heavy Armor"})
        self.assertEqual({p["equippable_category"] for p in doc["purchases"]}, {"armor"})
        self.assertTrue(set(actors.values()).isdisjoint(economy.EQUIPPABLE_BY_PATH))

    def test_ability_components_without_buyers_do_not_count_as_identified_transactions(self):
        ability = "/Game/Characters/Wushu/S0/Ability_Q/Ability_Wushu_Q_CycloneBoost.Ability_Wushu_Q_CycloneBoost_C"
        actors = {500: ability, 501: ability, 502: ability.lower()}
        rows = self.purchase(1100, 500, buyer=None, item=612)
        rows.extend(self.purchase(1100, 501, buyer=None, item=611))
        rows.extend(self.purchase(1100, 502, buyer=None, item=614))
        doc = self.purchases(rows, actors=actors)
        self.assertEqual(doc["summary"]["components_by_evidence"], {"unattributed_ability": 1, "incomplete": 2})
        self.assertEqual(doc["counts"]["buyer and item identified"], 0)
        a, b, c = doc["purchases"]
        self.assertEqual((a["ability_slot"], a["ability_name"], a["buyer_subject"]), ("Ability1", "Updraft", None))
        self.assertEqual((b["evidence"], c["ability_slot"]), ("incomplete", None))

    def test_a_buyer_the_manifest_does_not_list_is_counted(self):
        stranger = {"ps": 77, "pawn": 300}
        document = self.purchases(self.purchase(1100, 500, buyer=stranger))
        self.assertEqual(document["counts"]["purchases with an unknown buyer"], 1)
        self.assertIsNone(document["purchases"][0]["buyer_subject"])

    def test_a_purchase_before_the_first_round_has_no_round(self):
        document = self.purchases(self.purchase(500, 500))
        self.assertIsNone(document["purchases"][0]["round_number"])
        self.assertEqual(document["counts"]["purchases before the first round"], 1)

    def test_actors_with_only_an_owner_are_not_purchases(self):
        document = self.purchases([row(1100, 80, 500, GUN_GROUP, "Owner", value_i64=A["pawn"])])
        self.assertEqual((document["purchases"], document["counts"]["purchase actors"]), ([], 0))


    def test_a_component_row_without_purchaseable_is_kept_with_a_null_item(self):
        rows = self.purchase(1100, 500)
        rows = [r for r in rows if r["field_name"] != "Purchaseable"]
        document = self.purchases(rows)
        (p,) = document["purchases"]
        self.assertIsNone(p["purchaseable_net_guid"])
        self.assertIsNone(p["purchaseable"])
        self.assertEqual(document["counts"]["purchases without a resolvable item"], 1)
        self.assertEqual(p["buyer_subject"], "subject-a")

    def test_a_null_purchaseable_reference_is_null_not_guid_zero(self):
        document = self.purchases(self.purchase(1100, 500, item=0))
        (p,) = document["purchases"]
        self.assertIsNone(p["purchaseable_net_guid"])
        self.assertIsNone(p["purchaseable"])
        self.assertEqual(document["counts"]["purchases without a resolvable item"], 1)

    def test_float_registry_keys_are_refused_before_publishing(self):
        self.write([*self.base_rows(), *self.purchase(1100, 500)])
        self.assert_rejects_float_keys(economy, ("actors", "actor_net_guid"), ("net_guids", "net_guid"))


class CliTests(EconomyFixture):
    def test_the_cli_writes_sorted_json_and_prints_every_count(self):
        rows = [*self.base_rows(), *info_rows(A, 1900, 10, 0, RoundNumber=0, StartOfRoundMoney=0,
                                              StartOfRoundLoadoutValue=0, EndOfRoundMoney=5,
                                              EndOfRoundLoadoutValue=1)]
        self.write(rows)
        out = self.root / "economy.json"
        self.assert_json_counts(
            economy, out,
            "1 round snapshot(s) for 1 player(s), 0 purchase(s)")

    def test_bad_roster_is_refused_before_publishing(self):
        self.assert_rejects_bad_roster(economy.main, self.write(self.base_rows()))

    def test_the_output_may_not_overwrite_its_inputs_or_its_source(self):
        self.write(self.base_rows())
        self.assert_output_aliases_refused(economy, "fields.parquet", "manifest.json")
