"""Reward lifetimes, projected children and end-of-round credit controls."""
from __future__ import annotations

import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

import pyarrow as pa
import pyarrow.parquet as pq

from tests.support.economy import (INFO, REWARDS, balance, member, packed, reward, reward_window, rewards,
                                  viewer)
from vrfkit_tools.extract import write_view
from vrfkit_tools.extract.round_rewards import AFTER, CAP, CARRIED, DISCONNECTED, EARLIER, EXTRA, PREFIX, RESET, SPLIT, build
from vrfkit_tools.parquet import Export
from vrfkit_tools.wire import InputError


def payments(*grants, money=3100, before=100, previous=None, early=False, skip=False, viewers=()):
    rows = list(viewers)
    if previous is not None:
        rows.append(balance(90, previous))
    rows.extend(reward_window(120, *enumerate(grants or [reward()])))
    marker = member(INFO, REWARDS, 1, 14, 120, before, packed("i", before) if before is not None else None)
    if not skip:
        rows.append(balance(120, money))
    rows.insert(len(rows) if skip or early else len(rows) - 1, marker)
    return rows


class Rewards(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name) / "inputs"
        self.out = self.root.parent / "rewards.parquet"

    def read(self, rows=None, **kwargs):
        rewards(self.root, rows=rows, **kwargs)
        return build(Export.open(self.root))

    def test_renamed_and_truncated_slot(self):
        table = self.read()
        self.assertFalse(table.problems)
        first, last = table.records
        self.assertEqual((first["credits"], last["credits"]), (3000, 1800))
        self.assertEqual(first["end"], "ended by rename")
        self.assertEqual(last["end"], "ended by truncation")
        self.assertEqual(first["rewards"][2:], last["rewards"][2:])
        self.assertEqual(table.counts[PREFIX + CAP], 1)
        self.assertEqual(table.counts["child Rewards rows equal to their leaf"], 10)
        self.assertEqual(table.counts["windows with a zero trailer"], 1)
        write_view(self.root, view="round_rewards", out=self.out)
        data = pq.read_table(self.out)
        self.assertEqual(data.schema.field("rewards").type, pa.list_(pa.int64()))
        self.assertEqual(data.to_pylist(), table.records)

    def test_grants_and_tied_clocks(self):
        extra = reward("MissingPlayer(s)", 300, 0)
        for label, sequence in (
                (AFTER, payments(reward(), extra, money=3400)),
                (EARLIER, payments(reward(), extra, money=3400, early=True)),
                (CARRIED, payments(skip=True, previous=3100)),
                (RESET, payments(reward("GameStart", 800, 0), money=800)),
                (EXTRA, payments(reward("OvertimeStart", 5000, 0), extra, before=5000, money=5300)),
                (SPLIT, payments(reward("LoseSaveRoundDefender", 1000, 0), extra,
                                 previous=800, before=1800, money=2100))):
            with self.subTest(label=label):
                table = self.read(sequence)
                self.assertFalse(table.problems)
                self.assertEqual(table.counts[PREFIX + label], 1)

    def test_missing_is_never_zero(self):
        for label, sequence in (("E without a value", payments(before=None)),
                                ("earlier Money without a value", payments(early=True, money=None)),
                                ("next Money without a value", payments(money=None)),
                                ("an element without Rewards", payments(reward(credits=None)))):
            with self.subTest(label=label):
                self.assertEqual(self.read(sequence).counts[PREFIX + label], 1)

    def test_money_cannot_be_its_own_component(self):
        rows = payments()
        money = next(row for row in rows if row["field_name"] == "Money")
        money["object_net_guid"] = money["actor_net_guid"]
        with self.assertRaisesRegex(InputError, "object_net_guid"):
            self.read(rows)

    def test_viewer_slot_reset(self):
        for evidence in (viewer(80), viewer(80, status=4, afk=True)):
            table = self.read(payments(viewers=evidence, money=3101))
            self.assertEqual(table.counts[PREFIX + DISCONNECTED], 1)
            self.assertEqual(table.counts["child status rows equal to their leaf"], 2)
            cleared = [*evidence, *reward_window(90, player=True)]
            bad = self.read(payments(viewers=cleared, money=3101))
            self.assertTrue(bad.problems)
            self.assertEqual(bad.counts[PREFIX + "unexplained"], 1)

    def test_declared_width_and_reconciliation(self):
        self.assertTrue(self.read(declared={h: x for h, x in REWARDS.items() if h != 10}).problems)
        self.assertTrue(self.read(owners=False).problems)
        self.assertTrue(self.read(reward_window(50, (0, reward()))[:-1]).problems)
        with self.assertRaises(InputError):
            self.read(reward_window(50, (0, reward(strategy=2))))
        with self.assertRaises(InputError):
            self.read(reward_window(50, (0, [(9, packed("h", 1))])))
        duplicate = reward_window(50, (0, reward()))
        with self.assertRaises(InputError):
            self.read([duplicate[0], *duplicate])

    def test_no_publish_on_bad_child(self):
        rows = reward_window(50, (0, reward()))
        rows[0]["raw_bits"] = bytes(4)
        self.assertTrue(self.read(rows).problems)
        self.out.write_bytes(b"prior")
        with self.assertRaises(InputError):
            write_view(self.root, view="round_rewards", out=self.out)
        self.assertEqual(self.out.read_bytes(), b"prior")
