"""Only an unambiguous, completed hold can confirm an orb claim."""
from collections import Counter
from dataclasses import replace
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from tests.support.isolated import typed
from tests.support.match import points
from tests.support.orbs import orb_export
from vrfkit_tools.extract.ultimate_evidence import build
from vrfkit_tools.parquet.ultimate_orbs import collect


class PickupTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.source = Path(tmp.name).resolve() / "source"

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

    def test_unordered_counter_deltas_keep_physical_order_but_cannot_confirm_pickups(self):
        for times in ([1001, 1000, 1002], [701, 700, 702]):
            with self.subTest(times=times):
                series = [points(h, value, stamp, packet_id=1000 + value)
                          for value, stamp in enumerate(times, 1) for h in (201, 202)]
                history = self.report(pickup_ms=500, before=(), after=series)
                self.assertEqual([s.observation.time_ms for s in history.steps], times)
                self.assertEqual([s.observation.status for s in history.steps], ["decoded", "counter_order", "decoded"])
                self.assertEqual(history.steps[0].conditional.delta, 1)
                self.assertEqual(bool(history.steps[0].actions), times[0] <= 1000)
                self.assertFalse(list(history.matching_pickups(0)))
                pickup, = history.pickups
                self.assertIsNone(pickup.comparison.first)
                self.assertEqual(pickup.comparison.candidates, ())
                self.assertIsNone(pickup.comparison.delay_ms)

    def test_gain_window_includes_500_ms_and_starts_after_the_second_delivery(self):
        for stamp, packet, earlier, delay in ((1000, 1000, False, 500), (1001, 1001, False, None),
                                              (500, 502, False, 0), (500, 501, False, None),
                                              (500, 502, True, None), (499, 503, False, None)):
            with self.subTest(stamp=stamp, packet=packet, earlier=earlier):
                rows = [points(h, 1, stamp, packet_id=packet) for h in (201, 202)]
                history = self.report(pickup_ms=500, before=rows if earlier else (), after=() if earlier else rows)
                pickup, = history.pickups
                self.assertEqual(pickup.comparison.delay_ms, delay)
                self.assertEqual(list(history.matching_pickups(0)), [] if delay is None else [pickup])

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
