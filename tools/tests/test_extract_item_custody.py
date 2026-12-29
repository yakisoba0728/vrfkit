"""Synthetic transfer routes, failed corroboration, lifetime and time controls."""
from dataclasses import replace
from types import SimpleNamespace
import unittest

import support  # noqa: F401
from combat_actors import Roster, PLAYER_STATE_GROUPS, SPAWN
import extract_item_custody as q
from movement_evidence import Actors
from wire_bits import WireError


BODY = "/Game/Characters/Gumshoe/Gumshoe_PC.Gumshoe_PC_C"
GUN = "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C"


def put(book, row, actor, key, value, ms=None, obj=None):
    t = row // 10 if ms is None else ms
    w = q.Write(row, t, t, actor, obj, key, value)
    if key == "contents":
        book.contents[actor, obj].append(w)
    else:
        book.writes[actor, key].append(w)
    if key == q.OWNER and actor in book.guns:
        book.owners[value, t].append(w)
    if key == q.PULLED and value:
        book.pulling[value, t].append(w)
    return w


def slot(b, row, body, item):
    return put(b, row, body, "contents", item, obj=body + 100)


def role(b, row, body):
    for offset, (key, value) in enumerate(((q.ATTACH, body), (q.OWNER, body),
                                           (q.SOURCE, body if body in (2, 4) else 0))):
        put(b, row + offset, 20, key, value)


def call(b, row, target, dropped=None):
    w = q.Write(row, row // 10, row // 10, target, None, q.ITEM, 20)
    p = q.Pickup(w, row + int(dropped is not None), dropped, target + 10)
    b.pickups.append(p)
    b.picked[20, w.time_ms].append(p)
    return p


def setup(route="ground", *, collect=True):
    actors = Actors()
    player = next(iter(PLAYER_STATE_GROUPS))
    ordinal = 0

    def event(guid, path, status, ms):
        nonlocal ordinal
        actors.add(ordinal, dict(actor_net_guid=guid, event=status, time_ms=ms, packet_id=ms,
                                 channel_index=guid, class_path=path))
        ordinal += 1

    for i in (2, 4):
        event(i, BODY, "open", 0)
        event(i + 10, player, "open", 0)
    event(20, GUN, "open", 1)
    if route != "direct":
        event(22, q.FLIGHT, "open", 2)
        event(22, q.FLIGHT, "close", 3)
    if route in ("ground", "pull", "reland", "interrupt"):
        event(24, q.GROUND, "open", 3)
        event(24, q.GROUND, "close", 4)
    if route in ("pull", "interrupt"):
        event(26, q.PASSIVE, "open", 1)
        if not collect:
            event(26, q.PASSIVE, "close", 6)
            event(20, GUN, "close", 6)
    offset = 2 if route == "interrupt" else 0
    if route in ("reland", "interrupt"):
        event(28, q.FLIGHT, "open", 4 + offset)
        event(28, q.FLIGHT, "close", 5 + 2 * offset)
        event(30, q.GROUND, "open", 5 + 2 * offset)
        event(30, q.GROUND, "close", 6 + 2 * offset)
    roster = Roster("++Ares-Core+release-13.11", {}, {}, actors)
    b = q._Book(roster)
    b.timeline = SimpleNamespace(transitions=[dict(time_ms=0, phase=4)], starts=[dict(time_ms=0)])
    for i in (2, 4):
        roster.history[i, "PlayerState"].append((1, 0, 0, i + 10))
        roster.history[i + 10, SPAWN].append((2, 0, 0, i))
        put(b, 3, i, "slot_0", i + 100, obj=200 + i)
    slot(b, 11, 2, 20)
    role(b, 12, 2)
    put(b, 15, 2, q.EQUIP, 20)
    slot(b, 22, 2, 0)
    role(b, 23, 4 if route == "direct" else 22)
    put(b, 26, 20, q.RESTRICT, 2)
    if route != "direct":
        put(b, 27, 22, q.F_ITEM, 20)
    if route in ("ground", "pull", "reland", "interrupt"):
        put(b, 30, 24, q.G_ITEM, 20)
        put(b, 31, 24, "LastOwner", 2)
        role(b, 32, 24)
    if route in ("pull", "interrupt"):
        for index, key in enumerate((q.OWNER, q.SOURCE, q.CREATOR)):
            put(b, 16 + index, 26, key, 4)
        put(b, 40, 20, q.ATTACH, 0)
        put(b, 41, 26, q.START, (1., 2., 3.))
        put(b, 42, 26, q.PULLED, 20)
        if collect:
            put(b, 78 if offset else 68, 26, q.PULLED, 0)
    if route in ("reland", "interrupt"):
        role(b, 42 + 10 * offset, 28)
        put(b, 46 + 10 * offset, 28, q.F_ITEM, 20)
        put(b, 51 + 20 * offset, 30, q.G_ITEM, 20)
        role(b, 52 + 20 * offset, 30)
    if collect:
        base = {"direct": 20, "air": 30, "ground": 40, "pull": 60, "reland": 60, "interrupt": 100}[route]
        call(b, base, 4)
        if route != "direct":
            role(b, base + 3, 4)
        slot(b, base + 7, 4, 20)
    return b


def finish(b, deaths=None):
    b.index_slots()
    return q._assemble(b, deaths)


def cleared_and_refilled(*, call_row=46, source=4, duplicate=False):
    b = setup("ground", collect=False)
    for a, path, t in ((32, GUN, 1), (34, q.FLIGHT, 4)):
        b.actors.add(100 + a, dict(actor_net_guid=a, event="open", time_ms=t, packet_id=t,
                                   channel_index=a, class_path=path))
        b.paths[a] = path
    b.guns[32], b.slots[32] = b.guns[20], b.slots[20]
    slot(b, 16, 4, 32)
    for n, key in enumerate((q.ATTACH, q.OWNER, q.SOURCE), 17):
        put(b, n, 32, key, 4)
    slot(b, 40, 4, 0)
    put(b, 41, 32, q.ATTACH, 34)
    put(b, 42, 32, q.OWNER, 34)
    put(b, 43, 32, q.SOURCE, 0)
    put(b, 44, 32, q.RESTRICT, 4)
    put(b, 45, 34, q.F_ITEM, 32)
    if call_row is not None:
        call(b, call_row, 4)
    slot(b, 47, 4, 20)
    put(b, 48, 20, q.ATTACH, 4)
    put(b, 49, 20, q.OWNER, 4)
    put(b, 50, 20, q.SOURCE, source, ms=4)
    if duplicate:
        put(b, 51, 4, "contents", 20, obj=104, ms=4)
    return finish(b)


class Custody(unittest.TestCase):
    def test_clear_before_refill_keeps_each_physical_slot_write(self):
        h = cleared_and_refilled()
        receipt, = h.receipts
        self.assertEqual((receipt.replacement, receipt.previous_item), ("unmarked", 32))
        out, = (r for r in h.releases if r.item.guid == 32)
        self.assertEqual((out.outgoing_slot.contents.value, out.outgoing_slot.contents.row), (0, 40))
        self.assertEqual((receipt.holder.slot.contents.value, receipt.holder.slot.contents.row), (20, 47))
        self.assertEqual(h.item(out.item).terminal.kind, "flight")
        self.assertEqual(h.replacement_release(receipt), out)
        self.assertNotEqual(out.item, receipt.release.item)
        other = replace(receipt, item=q.Generation(receipt.item.guid, receipt.item.opening + 1))
        self.assertIsNone(h.replacement_release(other))

    def test_refill_requires_one_ordered_call_and_reciprocal_slot_owner(self):
        for args in (dict(call_row=None), dict(call_row=41), dict(source=2), dict(duplicate=True)):
            with self.subTest(args=args):
                h = cleared_and_refilled(**args)
                self.assertFalse(any(r.item.guid == 32 for r in h.releases))

    def test_buyer_request_payer_and_recipient_queries_are_independent(self):
        h = finish(setup())
        purchase = q.Purchase(12, 3, 40, True, 12, 13, True, None, 16, 10, None)
        item = replace(h.items[0], purchase=purchase)
        h = replace(h, items=(item,))
        self.assertEqual(list(h.by_buyer(12)), [item])
        self.assertEqual(list(h.by_request_payer(16)), [item])
        self.assertEqual(list(h.releases_by(12)), list(h.releases))
        self.assertEqual(list(h.for_player(14)), list(h.receipts))
        self.assertFalse(list(h.by_buyer(14)))
        self.assertFalse(list(h.by_request_payer(12)))
        self.assertFalse(list(h.releases_by(14)))
        self.assertIsNone(h.replacement_release(h.receipts[0]))

    def test_ground_flight_and_direct_each_keep_one_item(self):
        for route, count in (("ground", 2), ("air", 1), ("direct", 0), ("reland", 4)):
            with self.subTest(route=route):
                h = finish(setup(route))
                receipt, = h.receipts
                self.assertEqual((receipt.route, len(receipt.proxies)), (route, count))
                self.assertEqual(receipt.holder.player, 14)
                self.assertIsNone(receipt.in_hand)
                self.assertTrue(receipt.release.prior_in_hand)
                self.assertIsNone(receipt.pickup.dropped)
                self.assertEqual(list(h.for_player(14)), [receipt])
                self.assertEqual(list(h.for_item(receipt.item)), [receipt])
                self.assertIsNone(h.item(q.Generation(20, receipt.item.opening + 1)))
                item = h.item(receipt.item)
                self.assertTrue(item.terminal.censored)
                self.assertIsNone(item.at(0))
                self.assertEqual(list(h.held_at(12, 1)), [item])
                self.assertEqual(list(h.held_at(12, 2)), [])
                self.assertEqual(list(h.held_at(14, receipt.owner.time_ms)), [item])
                self.assertEqual(list(h.unconfirmed()), [])

    def test_pull_has_a_gap_and_a_separate_start_origin(self):
        h = finish(setup("pull"))
        pull, = h.pulls
        self.assertEqual(pull.origin.value, (1., 2., 3.))
        self.assertEqual((pull.start.time_ms, pull.clear.time_ms), (4, 6))
        self.assertEqual(h.receipts[0].route, "pull")
        self.assertEqual([h.items[0].at(i).kind for i in range(3, 7)], ["ground", "pull", "pull", "body"])
        self.assertTrue(pull.received)
        stopped = finish(setup("pull", collect=False))
        self.assertFalse(stopped.pulls[0].received)
        self.assertEqual(stopped.pulls[0].ended_ms, 6)
        self.assertEqual(stopped.receipts, ())
        self.assertIsNone(stopped.items[0].at(6))

    def test_missing_or_ambiguous_physical_links_do_not_confirm(self):
        for effect in ("slot", "prior", "reverse", "wrong_body", "attached", "duplicate", "restriction", "lifetime"):
            with self.subTest(effect=effect):
                b = setup()
                if effect == "slot":
                    b.contents[4, 104].clear()
                elif effect == "prior":
                    b.contents[2, 102].pop(0)
                elif effect == "reverse":
                    put(b, 38, 24, q.G_ITEM, 20)
                elif effect == "wrong_body":
                    b.roster.history[14, SPAWN].clear()
                elif effect == "attached":
                    b.writes[20, q.ATTACH].pop()
                elif effect == "duplicate":
                    call(b, 41, 4)
                elif effect == "restriction":
                    b.writes[20, q.RESTRICT].clear()
                else:
                    b.actors.conflicts.add(24)
                h = finish(b)
                self.assertFalse(h.receipts)
                self.assertTrue(list(h.unconfirmed()))
                self.assertTrue(any(e.failures for e in h.items[0].edges))

    def test_released_pull_and_subsequent_receipt_are_independent(self):
        h = finish(setup("interrupt"))
        p, = h.pulls
        self.assertEqual((p.start.time_ms, p.ended_ms, p.clear.time_ms), (4, 6, 7))
        self.assertFalse(p.received)
        r, = h.receipts
        self.assertEqual(r.route, "reland")
        self.assertEqual(p.relaunch, r.proxies[2].actor)
        self.assertIsNone(r.pull)
        self.assertEqual([h.items[0].at(t).kind for t in (5, 6, 9, 10)], ["pull", "flight", "ground", "body"])
        self.assertEqual(len(h.pulled_writes), 2)
        self.assertEqual(h.origins[0], p.origin)
        for clear in (None, 5, 9):
            b = setup("interrupt")
            b.writes[26, q.PULLED].pop()
            if clear:
                put(b, clear * 10 + 8, 26, q.PULLED, 0)
            self.assertFalse(finish(b).receipts)

    def test_never_combine_two_simultaneous_body_slots(self):
        b = setup()
        slot(b, 49, 2, 20)
        self.assertFalse(finish(b).receipts)

    def test_relaunch_or_pull_cannot_invent_a_body(self):
        b = setup("reland")
        put(b, 56, 30, "LastOwner", 2)
        self.assertFalse(finish(b).receipts)
        b = setup("pull")
        b.writes[26, q.CREATOR].clear()
        self.assertFalse(finish(b).receipts)
        b = setup("pull")
        b.writes[26, q.PULLED].pop()
        self.assertFalse(finish(b).receipts)

    def test_prior_equipped_state_and_button_hints_never_replace_custody(self):
        b = setup()
        put(b, 19, 2, q.EQUIP, 0)
        put(b, 19, 2, q.LEGACY_EQUIP, 20)
        b.inputs = (q.Input(21, 2, 12, 2, 20, False), q.Input(22, 2, 12, 2, 20, False),
                    q.Input(23, 2, 12, 2, None, True), q.Input(24, 2, 14, 4, 20, False))
        h = finish(b)
        r, = h.releases
        self.assertFalse(r.prior_in_hand)
        self.assertEqual(len(r.relinquish), 2)
        self.assertTrue(r.button)
        self.assertIsNone(r.death_event)

    def test_death_gate_is_one_way_unique_and_requires_a_fatal_section(self):
        drop = finish(setup()).releases[0]
        drop = q.replace(drop, owner=drop.owner._replace(time_ms=100))
        d = dict(pawn=2, victim=12, event_ms=50, time_ms=100, event_row=0, fatal_health=True)
        fatal = SimpleNamespace(**d)
        self.assertEqual(q._death_links([fatal], [drop]), {drop.owner.row: fatal})
        for update in (dict(event_ms=49), dict(event_ms=101), dict(fatal_health=False),
                       dict(time_ms=99), dict(pawn=4)):
            self.assertFalse(q._death_links([SimpleNamespace(**(d | update))], [drop]))
        self.assertFalse(q._death_links([fatal, fatal], [drop]))
        self.assertFalse(q._death_links([fatal], [drop, q.replace(drop, owner=drop.owner._replace(row=200))]))

    def test_invalid_reference_width_and_explicit_zero_are_distinct(self):
        for version, expected in (("11.08", 57), ("11.09", 58), ("12.08", 57), ("13.11", 55)):
            self.assertEqual(q._restrict(version), expected)
        b = setup()
        b.roster.declared[GUN] = {55: (q.RESTRICT, 1492247966)}
        f = dict(time_ms=4, packet_id=4, channel_index=20, actor_net_guid=20, object_net_guid=None,
                 group_path=GUN, handle=55, field_name=q.RESTRICT, compatible_checksum=1492247966,
                 raw_bits=bytes([0]), bit_count=8, value_i64=0, value_str=None, value_bool=None, value_f64=None)
        self.assertEqual(q._actor_value(b.roster, f, GUN, "13.11"), 0)
        for bad in (dict(value_i64=2), dict(handle=57), dict(bit_count=7), dict(raw_bits=bytes([2]), value_i64=1)):
            with self.assertRaises(WireError):
                q._actor_value(b.roster, f | bad, GUN, "13.11")

    def test_first_unchanged_recipient_slot_can_confirm_late_without_backdating(self):
        for interference in (None, "attachment", "content", "binding", "player"):
            with self.subTest(interference=interference):
                b = setup()
                b.contents[4, 104].clear()
                if interference == "attachment":
                    put(b, 50, 20, q.ATTACH, 0)
                    put(b, 52, 20, q.ATTACH, 4)
                if interference == "content":
                    slot(b, 52, 4, 0)
                if interference == "binding":
                    put(b, 52, 4, "slot_0", 104, obj=204)
                if interference == "player":
                    b.roster.history[14, SPAWN].extend([(50, 5, 5, 0), (51, 5, 5, 4)])
                slot(b, 71, 4, 20)
                h = finish(b)
                if interference is not None:
                    self.assertFalse(h.receipts)
                else:
                    receipt, = h.receipts
                    self.assertEqual((receipt.owner.time_ms, receipt.confirmed_ms), (4, 7))
                    self.assertEqual(h.items[0].at(5).kind, "unknown")
                    self.assertEqual(len(list(h.held_at(14, 7))), 1)
                    self.assertEqual(len(list(h.equipped_at(14, 7))), 0)
                    self.assertEqual(len(list(h.equipped_at(12, 1))), 1)

    def test_map_targets_are_never_equippable_receipts(self):
        registry = {1: ("Door", 3), 3: ("PersistentLevel", 5), 5: ("MapName", 7),
                    7: ("/Game/Maps/Test/MapName", None)}
        self.assertEqual(q._usable(registry, 1), 1)
        self.assertEqual(q._usable({}, 0), 0)
        with self.assertRaises(WireError):
            q._usable({**registry, 7: ("/Game/Maps/Test/Other", None)}, 1)
        with self.assertRaises(WireError):
            q._usable({}, 1)

    def test_persistence_requires_an_independent_slot_departure(self):
        for clear in (False, True):
            b = setup()
            b.timeline.transitions = [dict(time_ms=1, phase=4), dict(time_ms=7, phase=2),
                                      dict(time_ms=8, phase=3)]
            b.timeline.starts.append(dict(time_ms=8))
            if clear:
                slot(b, 70, 4, 0)
            put(b, 71, 20, q.STORE, True)
            put(b, 72, 20, q.OWNER, 0)
            put(b, 73, 20, q.SOURCE, 0)
            put(b, 74, 20, q.PERSIST, True)
            put(b, 81, 20, q.OWNER, 4)
            put(b, 82, 20, q.SOURCE, 4)
            put(b, 83, 20, q.PERSIST, False)
            slot(b, 84, 4, 20)
            h = finish(b)
            cycle, = h.storage
            self.assertEqual(cycle.returned.player, 14)
            self.assertEqual(cycle.rounds_later, 1)
            self.assertEqual(len(list(h.complete_storage())), int(clear))
            self.assertEqual(len(h.receipts), 1)

    def test_coalesced_call_and_relaunch_keep_the_intermediate_recipient_unconfirmed(self):
        b = setup("reland")
        call(b, 40, 4)
        put(b, 47, 20, q.RESTRICT, 4)
        put(b, 56, 30, "LastOwner", 4)
        h = finish(b)
        p, = h.receipts
        self.assertEqual((p.route, p.release.sender.body), ("reland", 2))
        self.assertEqual(p.proxies[2].relaunch_call.first.row, 40)
        self.assertEqual([u.first.row for u in h.unconfirmed()], [40])
        self.assertFalse(list(h.held_at(14, 4)))

    def test_lift_call_requires_a_reciprocal_slot_before_receipt(self):
        for valid in (True, False):
            b = setup("pull")
            if not valid:
                b.contents.pop((4, 104))
            h = finish(b)
            lift, = h.lifts_by(14)
            self.assertEqual((lift.kind, lift.body, lift.pickup.first.row), ("gun", 4, 60))
            self.assertEqual(h.receipt_for_lift(lift) is not None, valid)

    def test_lift_closes_at_item_destruction_before_the_passive_clear(self):
        b = setup("pull")
        b.writes[20, q.OWNER].pop()
        b.writes[20, q.SOURCE].pop()
        b.writes[20, q.ATTACH].pop()
        b.contents.pop((4, 104))
        b.pickups.clear()
        b.picked.clear()
        b.actors.add(40, dict(actor_net_guid=20, event="close", time_ms=5,
                              packet_id=5, channel_index=20, class_path=GUN))
        h = finish(b)
        p, = h.pulls
        self.assertEqual((p.ended_ms, p.clear.time_ms, h.lifts[0].closed_ms), (5, 6, 5))
        self.assertEqual(h.items[0].at(4).kind, "pull")
        self.assertIsNone(h.items[0].at(5))
        self.assertFalse(h.receipts)

    def test_a_spike_and_a_matching_call_are_not_a_gun_receipt(self):
        b = setup("pull")
        b.paths[20] = q.SPIKE
        del b.guns[20]
        b.writes[26, q.START].clear()
        h = finish(b)
        lift, = h.lifts
        self.assertEqual((lift.kind, lift.pickup.player), ("spike", 14))
        self.assertIsNone(lift.origin)
        self.assertIsNone(h.receipt_for_lift(lift))
        self.assertFalse(h.pulls)

    def test_lift_origin_only_joins_an_earlier_unique_write_in_the_exact_packet(self):
        for changes in (dict(row=43), dict(packet_id=3), dict(component=96), dict(value=None), None):
            b = setup("pull")
            seq = b.writes[26, q.START]
            if changes:
                seq[0] = seq[0]._replace(**changes)
            else:
                seq.append(seq[0])
            h = finish(b)
            self.assertIsNone(h.lifts[0].origin)
            self.assertIsNone(h.pulls[0].origin)
            self.assertEqual(len(h.receipts), 1)

    def test_future_ownership_or_nonunique_lift_refuses_the_join(self):
        for case in ("actor", "creator", "rival"):
            b = setup("pull")
            if case == "rival":
                put(b, 43, 28, q.PULLED, 20)
            elif case == "creator":
                seq = b.writes[26, q.CREATOR]
                seq[0] = seq[0]._replace(packet_id=5)
            else:
                b.actors.opens[20]["packet_id"] = 5
            h = finish(b)
            self.assertFalse(h.lifts)
            self.assertFalse(h.pulls)
            self.assertFalse(h.receipts)

    def test_misnamed_passive_handle_invalidates_its_previous_binding(self):
        b = setup("pull")
        bad = dict(actor_net_guid=26, object_net_guid=None, group_path=q.PASSIVE, handle=58,
                   field_name=None, time_ms=3, packet_id=3, channel_index=26)
        b.observe(None, 35, bad)
        self.assertIsNone(b.writes[26, q.CREATOR][-1].value)
        self.assertFalse(finish(b).lifts)
