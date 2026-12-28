"""The direct player link must precede the matching RoundInfos update."""
from __future__ import annotations

import json
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import read_parquet
import extract_economy as economy
import extract_match_observations as observations
from export_scan import release_builds
from movement_evidence import Actors
import player_info
from test_extract_economy import A, B, EconomyFixture, PS_GROUP, info_rows, row
from wire_fixtures import packed

INFO = 42


def actors():
    return [dict(event="open", time_ms=opened, packet_id=opened, actor_net_guid=actor,
                 channel_index=actor // 2, class_path=path)
            for actor, opened, path in ((10, 1, PS_GROUP), (20, 1, PS_GROUP), (INFO, 5, player_info.GROUP))]


def reference(state=10, target=INFO, **changes):
    raw = packed(target)
    return row(2, 2, state, PS_GROUP, "PlayerInfo", channel_index=state // 2,
               handle=29, compatible_checksum=2773443645, value_i64=target,
               bit_count=8 * len(raw), raw_bits=raw) | changes


def update():
    return row(8, 8, INFO, player_info.GROUP, "RoundInfos", channel_index=INFO // 2)


class BindingTests(unittest.TestCase):
    def setUp(self):
        self.bindings = player_info.Bindings(Actors(actors()))

    def write(self, i, candidate):
        self.bindings.observe(i, candidate, {PS_GROUP}, 29)

    def test_forward_actor_reference_needs_both_active_actors_at_use(self):
        self.write(7, reference())
        self.assertEqual(self.bindings.prior(8, update()), {10: 7})
        self.assertFalse(self.bindings.prior(7, update()))
        for changes in (dict(time_ms=4), dict(packet_id=4), dict(actor_net_guid=20),
                        dict(object_net_guid=4), dict(channel_index=4)):
            self.assertFalse(self.bindings.prior(8, update() | changes))
        self.bindings.actors.add(6, dict(actors()[0], event="close", time_ms=7, packet_id=7))
        self.assertFalse(self.bindings.prior(8, update()))

    def test_a_clear_or_rejected_write_never_revives_an_old_reference(self):
        changes = (dict(target=0), dict(target=60), dict(raw_bits=None), dict(value_bool=False),
                   dict(value_i64=40), dict(compatible_checksum=0), dict(handle=26), dict(channel_index=6),
                   dict(packet_id=9), dict(time_ms=9), dict(object_net_guid=80), dict(group_path="Wrong"))
        for i, change in enumerate(changes):
            with self.subTest(change=change):
                self.write(2 * i, reference(value_i64=None))
                self.write(2 * i + 1, reference(**change))
                self.assertEqual(self.bindings.prior(2 * i + 1, update()), {10: 2 * i})
                self.assertFalse(self.bindings.prior(2 * i + 2, update()))

    def test_reverse_collision_conflict_and_incomplete_history(self):
        self.write(2, reference())
        self.write(3, reference(20))
        matches = self.bindings.prior(4, update())
        self.assertEqual(matches, {10: 2, 20: 3})
        for controller, candidates in ((10, [matches]), (10, [{20: 3}]), (None, [{10: 2}, {20: 3}])):
            link = player_info.reconcile(controller, candidates)
            self.assertEqual((link.player, link.source), (None, "conflict"))
        self.assertIsNone(player_info.reconcile(None, [{10: 2}, {}]).player)
        self.write(5, reference(20, 0))
        self.assertEqual(self.bindings.prior(6, update()), {10: 2})


class BalanceTests(EconomyFixture):
    def documents(self, fields, *, build="12.06", handle=29, history=False):
        target = A | {"info": INFO}
        writes = [dict(r, channel_index=INFO // 2) for r in
                  info_rows(target, 1900, 10, 0, RoundNumber=0, StartOfRoundMoney=0, EndOfRoundMoney=800)]
        self.write([*fields, *writes])
        pq.write_table(pa.Table.from_pylist(actors()), self.export / "actors.parquet")
        path = self.export / "manifest.json"
        manifest = json.loads(path.read_bytes())
        manifest["replay_build"], = release_builds(build)
        manifest["net_field_export_groups"].append({"path": PS_GROUP, "fields": [
            dict(handle=handle, name="PlayerInfo", compatible_checksum=2773443645)]})
        path.write_text(json.dumps(manifest), encoding="utf-8")
        net = self.export / "net_guids.parquet"
        table = read_parquet(net)
        pq.write_table(table.append_column("outer_net_guid", pa.nulls(table.num_rows, pa.uint32())), net)
        money = economy.build(self.export)
        if history:
            return money["round_snapshots"][0], money["counts"]
        records = observations.build(self.export)
        snapshot, = money["round_snapshots"]
        balance, = records["round_balances"]
        self.assertEqual(balance["player_state_guid"], snapshot["player_state_net_guid"])
        self.assertEqual(balance["player_link"], snapshot["player_join_source"])
        self.assertEqual(balance["player_info_row_ordinals"], snapshot["player_info_row_ordinals"])
        self.assertEqual(balance["controller_player_state_candidates"], snapshot["controller_player_state_candidates"])
        return snapshot, money["counts"]

    def test_direct_binding_recovers_money_across_the_handle_shift_and_keeps_explicit_zero(self):
        for build, handle in (("12.05", 26), ("12.06", 29)):
            with self.subTest(build=build):
                fields = [reference(handle=handle), self.money(A, 1000, "StartOfRoundMoney", 800)]
                result, counts = self.documents(fields, build=build, handle=handle)
                self.assertEqual((result["subject"], result["start_money"]), ("subject-a", 800))
                self.assertEqual(result["round_infos_values"]["StartOfRoundMoney"], 0)
                self.assertIsNone(result["round_infos_start_money"])
                self.assertEqual(result["player_info_row_ordinals"], [0])
                self.assertEqual(counts["RoundInfos elements recovered by PlayerInfo"], 1)

    def test_wrong_build_or_declaration_cannot_supply_a_missing_controller(self):
        for build, handle in (("12.05", 29), ("12.06", 26), ("invalid", 29)):
            result, _ = self.documents([reference()], build=build, handle=handle)
            self.assertIsNone(result["player_state_net_guid"])
            self.assertEqual(result["player_join_source"], "unknown")

    def test_controller_disagreement_suppresses_credit_but_keeps_both_links(self):
        for player, status in ((A, "both"), (B, "conflict")):
            result, _ = self.documents([reference(), row(9, 8, INFO, player_info.GROUP, "Owner", value_i64=90),
                                        row(9, 8, player["ps"], PS_GROUP, "Owner", value_i64=90)])
            self.assertEqual(result["player_join_source"], status)
            self.assertEqual(result["direct_player_state_net_guid"], A["ps"])
            self.assertEqual(result["controller_player_state_net_guid"], player["ps"])
            self.assertEqual(result["subject"], A["subject"] if player is A else None)

    def test_controller_changes_and_partial_histories_preserve_contrary_witnesses(self):
        for first, last, expected in ((A, B, "conflict"), (B, A, "conflict"), (B, None, "conflict"),
                                      (None, B, "conflict"), (A, None, "player_info"),
                                      (None, A, "player_info"), (A, A, "both")):
            with self.subTest(first=first, last=last):
                fields = [reference()]
                for packet, player in ((3, first), (7, last)):
                    owner = 90 + packet if player else 0
                    fields.append(row(10, packet, INFO, player_info.GROUP, "Owner", value_i64=owner))
                    if player:
                        fields.append(row(10, packet, player["ps"], PS_GROUP, "Owner", value_i64=owner))
                    if packet == 3:
                        fields.extend(dict(r, channel_index=INFO // 2) for r in
                                      info_rows(A | {"info": INFO}, 10, 5, 0, StartOfRoundMoney=300))
                result, counts = self.documents(fields, history=True)
                self.assertEqual(result["player_join_source"], expected)
                self.assertEqual(result["controller_player_state_candidates"],
                                 sorted({p["ps"] for p in (first, last) if p}))
                self.assertEqual(result["subject"], None if expected == "conflict" else A["subject"])
                self.assertEqual(result["round_infos_values"]["EndOfRoundMoney"], 800)
                self.assertEqual(counts["RoundInfos elements with conflicting player links"], expected == "conflict")

    def test_ambiguous_controller_writes_cannot_erase_a_conflicting_player(self):
        fields = [reference()]
        for player in (A, B):
            for actor, group in ((INFO, player_info.GROUP), (player["ps"], PS_GROUP)):
                fields.append(row(9, 8, actor, group, "Owner", value_i64=player["ctrl"]))
        result, _ = self.documents(fields, history=True)
        self.assertEqual(result["player_join_source"], "conflict")
        self.assertEqual(result["controller_player_state_candidates"], [10, 20])
        self.assertIsNone(result["subject"])
