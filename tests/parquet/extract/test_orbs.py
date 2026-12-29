"""Only an unambiguous, completed hold can confirm an orb claim."""
from collections import Counter
from dataclasses import replace
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from tests.support.isolated import typed
from tests.support.orbs import orb_export
from vrfkit_tools.extract.ultimate_evidence import build
from vrfkit_tools.parquet.ultimate_orbs import collect


class PickupTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.source = Path(tmp.name) / "source"

    def report(self, **options):
        return build(orb_export(self.source, **options), with_combat=False)

    def test_twin_and_counter_correspondence(self):
        report = self.report()
        receipt, = report.orbs.receipts
        a, b, hold = receipt.first, receipt.second, receipt.hold
        self.assertTrue(a.twin(b))
        self.assertFalse(b.twin(a))
        for key in a.__dataclass_fields__:
            self.assertFalse(a.twin(replace(b, **{key: getattr(b, key) + 1})), key)
        self.assertTrue(hold.completed and hold.reciprocal and hold.auth_row is not None)
        self.assertEqual((hold.start_ms, hold.end_ms, a.body, a.player), (400, 900, 200, 6))
        self.assertEqual(Counter(report.orbs.calls), Counter([a, b]))
        self.assertEqual(tuple(report.orbs.for_player(6)), (receipt,))
        self.assertEqual([p.receipt for p in report.matching_pickups(1)], [receipt])
        self.assertEqual(report.pickups[0].comparison.delay_ms, 20)
        self.assertEqual(report.totals().granted, 1)
        self.assertEqual(report.totals(conditional_zero=True).granted, 3)
        closes = {300: dict(physical_row_ordinal=6, packet_id=910, time_ms=900)}
        self.assertEqual(tuple(collect([a, b], [hold, hold], closes)), ())
        closes[300]["packet_id"] = a.packet_id
        self.assertEqual(tuple(collect([a, b], [hold], closes)), ())

    def test_reciprocal_and_interruption_controls(self):
        self.assertEqual(self.report(late=True).orbs.receipts[0].hold.auth_delay_ms, 8)
        for settings in (dict(count=1), dict(count=3), dict(authority=False), dict(finish=2),
                         dict(overwrites=True), dict(bad_value=True)):
            with self.subTest(settings=settings):
                result = self.report(**settings)
                self.assertEqual(result.pickups, ())
                self.assertEqual(result.orbs.receipts, ())
                self.assertEqual(result.orbs.unmatched, result.orbs.calls)
                if settings.get("finish") == 2:
                    self.assertEqual(len(list(result.orbs.interrupted())), 1)
                if settings.get("bad_value"):
                    self.assertEqual(len(result.orbs.refused), 1)

    def test_isolated_typed_receipts(self):
        typed("ultimate_evidence", source=orb_export(self.source), probe="""
record = bridge.build(root, with_combat=False)
assert record.combat_checked is False
assert tuple(row.receipt for row in record.pickups) == record.orbs.receipts
item, = record.orbs.receipts
assert item.first.twin(item.second) and item.hold.completed
assert item.hold.reciprocal is True and item.hold.body == item.first.body
assert len(record.orbs.calls) == 2 and not record.orbs.unmatched and not record.orbs.refused
""")
