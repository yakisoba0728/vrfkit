"""A pickup must agree with its recipient, physical slot, and complete release path."""
import tempfile
import unittest
from pathlib import Path

from tests.support.custody import (CALL, GROUPS, INVENTORY, PAWN, REGISTRY, STATE, custody_export, item, pickup,
                                    role, slot)
from tests.support.evidence import actor, field, ref
from tests.support.isolated import typed
from tests.support.match import CACHE, CONTROL, IDENTITY, PHASES
from vrfkit_tools.extract.item_custody import build


class CustodyTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve() / "input"

    def result(self, **options):
        return build(custody_export(self.root, **options), with_inputs=False, with_combat=False)

    def test_review_ground_transfer(self):
        root = custody_export(self.root, route="ground", delay=20, departure=15)
        typed("extract_item_custody", source=root, probe="""
history = bridge.build(root, with_inputs=False, with_combat=False)
assert history.input_checked is history.combat_checked is False
assert not list(history.unconfirmed()) and not history.refused
item, = history.items
release, = history.releases
receipt, = history.receipts
assert history.gun_calls == 1 and receipt.release == release and receipt.item == item.generation
edges = {(edge.item, edge.position.row) for edge in item.edges if edge.verified}
assert (receipt.item, release.owner.row) in edges and (receipt.item, receipt.owner.row) in edges
assert release.restriction.value == release.sender.body == release.outgoing_slot.body == 8
assert release.outgoing_slot.contents.time_ms == 415 and release.sender.slot.binding == release.outgoing_slot.binding
assert receipt.owner.time_ms == 600 and receipt.confirmed_ms == 620 and receipt.relation == "enemy"
assert receipt.holder.slot.binding.value == receipt.holder.slot.contents.component
assert receipt.holder.player == receipt.pickup.player == 12 and receipt.pickup.last_row < receipt.owner.row
assert [proxy.kind for proxy in receipt.proxies] == ["flight", "ground"]
assert all(proxy.reference.value == item.generation.guid for proxy in receipt.proxies)
assert hash(receipt) == hash(history.receipts[0]) and item.terminal.censored
""")

    def test_interval_begins_at_confirmation(self):
        for kind, ms in (("direct", 400), ("air", 500), ("ground", 600)):
            result = self.result(route=kind, delay=20)
            receipt, = result.receipts
            item, = result.items
            self.assertEqual(receipt.route, kind)
            self.assertEqual(item.at(ms).kind, "unknown")
            self.assertFalse(list(result.held_at(12, ms + 19)))
            self.assertEqual(list(result.equipped_at(12, ms + 20)), [item])
            self.assertEqual(list(result.held_at(6, 399)), [item])
            self.assertEqual(list(result.held_at(6, 400)), [])
            self.assertEqual(list(result.for_item(receipt.item)), [receipt])

    def test_bad_claims_do_not_become_receipts(self):
        def changed(rows, _):
            rows.insert(-2, item(4, 410, 8))

        def competing(rows, _):
            rows.insert(-2, slot(8, 410, 18))

        def duplicate(rows, _):
            rows.insert(-2, pickup(14, 400))

        def rebound(rows, _):
            rows.insert(-2, role(INVENTORY, 2, 14, 410, 26, 22))

        def wrong_sender(rows, _):
            next(r for r in rows if r["field_name"] == "PreventPickupCharacter")["packet_id"] += 1

        for edit in (changed, competing, duplicate, rebound, wrong_sender):
            result = self.result(delay=25, edit=edit)
            self.assertFalse(result.receipts, edit.__name__)
            self.assertEqual(len(list(result.unconfirmed())), result.gun_calls)
            self.assertEqual(len(list(result.unconfirmed_evidence())), result.gun_calls)

    def test_invalid_proxy_and_pickup_calls(self):
        def corrupt(rows, people):
            next(r for r in rows if r["field_name"] == "MyEquippable_0")["value_i64"] = 200
            next(r for r in rows if r["field_name"] == CALL + ".Item")["value_i64"] = 20

        history = self.result(route="ground", edit=corrupt)
        self.assertEqual(len(history.refused), 2)
        self.assertEqual(history.gun_calls, 0)
        self.assertFalse(history.releases)
        self.assertFalse(history.receipts)
        self.assertTrue(any(not edge.verified for edge in history.items[0].edges))

    def test_controller_evidence_is_optional(self):
        function = "ClientReplayReceiveInputEventProcessingCapture"
        groups = {**GROUPS, STATE: {**IDENTITY[STATE], 14: ("PlayerId", 2396673102)},
                  CONTROL + CACHE: {**PHASES[CONTROL + CACHE], 0: (function, 1158893449)},
                  "/Script/ShooterGame.ReplayPlayerController:" + function: {
                      0: ("PlayerID", 2396673102), 1: ("InputEventData", 2690731358)}}

        def capture(rows, people):
            number = (b"\x01\0\0\0", 32)
            data = bytes([82, 208, 0, 0, 0, 0, 0, 0])
            rows.extend([field("PlayerId", 350, 6, 1, group=STATE, handle=14, checksum=2396673102, bits=number),
                         field(function + ".PlayerID", 395, 4, 1, group=CONTROL + CACHE, checksum=2396673102, bits=number),
                         field(function + ".InputEventData", 395, 4, group=CONTROL + CACHE, checksum=2690731358,
                               bits=(data, 64))])
            rows.sort(key=lambda r: r["time_ms"])

        src = custody_export(self.root, edit=capture, groups=groups)
        result = build(src)
        self.assertTrue(result.combat_checked and result.input_checked)
        self.assertTrue(result.releases[0].button)
        self.assertFalse(build(src, with_inputs=False).releases[0].button)
