"""Economic snapshots, raw declarations and independent payment witnesses."""
from __future__ import annotations

import json
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from tests.support.economy import INFO, balance, economy, field, observed, payments, round_info
from vrfkit_tools.extract import write_view
from vrfkit_tools.extract.economy import build
from vrfkit_tools.parquet import Export
from vrfkit_tools.wire import InputError


class Economy(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)

    def read(self, **options):
        self.root = economy(self.base / "data", **options)
        return build(Export.open(self.root))

    def test_round_inputs_and_redundant_projections(self):
        report = self.read(saved=True)
        self.assertEqual(report["summary"]["checkpoint_only_member_handles"], list(range(10, 15)))
        self.assertEqual(report["counts"]["RoundInfos windows with both (agreeing)"], 1)
        first, second, third = report["round_snapshots"]
        self.assertEqual(first["player_join_source"], "both")
        self.assertEqual(first["money_low"], 540)
        self.assertEqual(second["start_money"], third["start_money"])
        self.assertEqual(second["end_money_before_rewards"], 540)
        self.assertEqual(first["round_infos_values"]["StartOfRoundLoadoutValue"], 0)
        self.assertIsNone(first["round_infos_start_loadout_value"])
        self.assertEqual(third["round_infos_start_money"], 0)
        out = self.base / "economy.json"
        write_view(self.root, view="economy", out=out)
        self.assertEqual(json.loads(out.read_bytes()), report)

    def test_purchase_assignment(self):
        report = self.read()
        gift, ability = report["purchases"]
        self.assertEqual(gift["equippable_category"], "armor")
        self.assertTrue(gift["purchased_for_other"])
        self.assertTrue(gift["is_current_session_purchase"])
        self.assertEqual(ability["evidence"], "unattributed_ability")
        self.assertIsNone(ability["buyer_subject"])

    def test_switch_and_overtime_require_their_own_evidence(self):
        for overtime in (False, True):
            first = self.read(overtime=overtime, extra=[balance(250, 1)])
            self.assertEqual(first["counts"]["overtime credit resets without switchTeams"], int(overtime))
            self.assertEqual(first["round_snapshots"][0]["money_low"], 540)
            self.assertEqual(first["round_snapshots"][1]["money_low"], 1)
        unknown = self.read(extra=[balance(190, None)])
        self.assertIsNone(unknown["round_snapshots"][0]["money_low"])

    def test_temporal_identity(self):
        self.assertEqual(self.read(controller=0)["round_snapshots"][0]["player_join_source"], "player_info")
        first = self.read(direct=10)["round_snapshots"][0]
        self.assertEqual(first["player_join_source"], "conflict")
        self.assertIsNone(first["player_state_net_guid"])
        self.assertIsNone(first["start_money"])
        self.assertEqual(first["end_money_before_rewards"], 540)

    def test_repeated_numbers(self):
        report = self.read(events=[observed("roundStarted", 100, 0), observed("roundStarted", 300, 0)])
        self.assertIsNone(report["round_snapshots"][0]["end_money_before_rewards"])
        self.assertEqual(report["purchases"][0]["round_number"], 0)

    def test_refusals(self):
        rows = round_info(0, 200, 123)
        rows[0].update(value_i64=4, raw_bits=None)
        for values in (rows, [*payments(), dict(payments()[2], value_i64=0)],
                       [balance(190, 10), balance(200, 2, owner=10)],
                       [field("RoundInfos[00].RoundNumber", 120, 14, 0, group=INFO)]):
            with self.assertRaises(InputError):
                self.read(rows=values)
