"""A request is distinct from delivery, a debit, and the current inventory."""
from __future__ import annotations

from copy import deepcopy
import json
import struct
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase
from combat_actors import Roster
import extract_match_observations as observations
import gun_requests as gun
from movement_evidence import Actors
import test_combat_actors as f
from test_combat_reports import actor
from wire_bits import WireError
from test_extract_match_observations import write_export
from wire_fixtures import FIELD_SCHEMA, field_row, packed

ITEM = "/Game/Test/Rifle.Rifle_C"
GUN, PACKAGE = 501, 503
TEAM = "/Script/ShooterGame.BombTeamComponent"
REQUEST = "/Script/ShooterGame.GunRequestComponent"
MAKE, CANCEL, FULFILL = ("NetMulticast" + s + "GunRequest" for s in ("Make", "Cancel", "Fulfill"))
PARAMS = {0: ("RequestedGun", 2534735593), 1: ("RequestState", 2305320373)}
MEMBERS = {MAKE: PARAMS, CANCEL: PARAMS, FULFILL: PARAMS | {2: ("FulfillingPlayer", 570991431)}}
REQUESTERS = {30: (4, 34, 20), 90: (8, 94, 80), 200: (9, 204, 100)}


def fixture():
    declared = f.declarations()
    declared[TEAM] = {2: ("241", 965928656)}
    declared[REQUEST + "_ClassNetCache"] = {0: (CANCEL, 4271824674),
                                          1: (FULFILL, 1564672233), 2: (MAKE, 1542813171)}
    declared.update({REQUEST + ":" + name: fields.copy() for name, fields in MEMBERS.items()})
    declared[gun.PURCHASE] = {2: ("Purchaseable", 1335589074), 4: ("PurchasingPlayerState", 1171100612)}
    declared[gun.MONEY] = {2: ("Money", 2437143533)}
    declared[ITEM] = {11: ("Owner", 1022089157)}
    actors = Actors([*f.ACTORS, actor(400, 12, ITEM), actor(402, 14, ITEM)])
    registry = {GUN: ("Default__MiXeD_C", PACKAGE), PACKAGE: ("/Game/Test/MiXeD", None),
                206: ("MoneyManagementComponent", 200)}
    for state, (_, component, _) in REQUESTERS.items():
        registry[component] = ("GunRequestComponent", state)
        registry[component + 4] = ("BombTeam", state)
    return Roster(f.BUILD, declared, registry, actors)


def request(fn, i, *, player=30, payer=200, time=120, packet=None):
    packet = time if packet is None else packet
    channel, obj, _ = REQUESTERS[player]
    args = [(0 if fn == CANCEL else GUN), int(fn != CANCEL), payer]
    out = []
    for j, (name, checksum) in MEMBERS[fn].items():
        raw = bytes([args[j]]) if j == 1 else packed(args[j])
        out.append((i + j, field_row(time_ms=time, packet_id=packet, actor_net_guid=player,
                                     channel_index=channel, group_path=REQUEST + "_ClassNetCache",
                                     handle={MAKE: 2, CANCEL: 0, FULFILL: 1}[fn],
                                     compatible_checksum=checksum, object_net_guid=obj,
                                     field_name=fn + "." + name, raw_bits=raw, value_i64=args[j],
                                     bit_count=2 if j == 1 else len(raw) * 8)))
    return out


def delivery(ledger, i, *, owner=20, payer=200, item=400, component=410, at=120, packet=None):
    packet = at if packet is None else packet
    for j, (name, value) in enumerate((("Owner", owner), ("Purchaseable", GUN), ("PurchasingPlayerState", payer))):
        group = ITEM if name == "Owner" else gun.PURCHASE
        h, crc = {"Owner": (11, 1022089157), "Purchaseable": (2, 1335589074),
                  "PurchasingPlayerState": (4, 1171100612)}[name]
        data = packed(value)
        row = field_row(time_ms=at, packet_id=packet, actor_net_guid=item, channel_index=12 if item == 400 else 14,
                        group_path=group, handle=h, compatible_checksum=crc,
                        object_net_guid=component if j else None, field_name=name,
                        raw_bits=data, bit_count=8 * len(data))
        ledger.evidence.observe(ledger.roster, i + j, row)


def prepared(opponent=0):
    roster = fixture()
    for j, (state, (channel, obj, pawn)) in enumerate(REQUESTERS.items()):
        row = field_row(time_ms=12, packet_id=3, actor_net_guid=state, channel_index=channel,
                        group_path=TEAM, field_name="241", handle=2, compatible_checksum=965928656,
                        object_net_guid=obj + 4, raw_bits=bytes([(opponent or 0) if state == 200 else 0]), bit_count=8)
        if state != 200 or opponent is not None:
            roster.observe(j, row)
        roster.observe(4 + j, f.row(state, "SpawnedCharacter", pawn))
        roster.observe(8 + j, f.row(pawn, "PlayerState", state))
    return gun.Ledger(roster)


def sequence(ledger, i=20, **kwargs):
    for k, fn in enumerate((MAKE, CANCEL, FULFILL)):
        ledger.call(request(fn, i + 3 * k, **kwargs))


class DecodeTests(unittest.TestCase):
    def test_default_object_needs_an_exact_label_and_root_package(self):
        roster = fixture()
        self.assertEqual(gun.decode(roster, request(MAKE, 1))["requested_gun"], "Default__MiXeD_C")
        self.assertIsNone(gun.decode(roster, request(CANCEL, 3))["requested_gun"])
        for changes, reason in (
            ({GUN: ("Default__Mixed_C", PACKAGE)}, "request_default"),
            ({GUN: ("MiXeD_C", PACKAGE)}, "request_default"),
            ({PACKAGE: ("/Game/Test/MiXeD", 99)}, "request_default"),
            ({34: ("GunRequestComponent", 90)}, "request_identity"),
        ):
            with self.subTest(changes=changes):
                roster = fixture()
                roster.registry.update(changes)
                args = request(MAKE, 10)
                with self.assertRaisesRegex(WireError, f"^{reason}$"):
                    gun.decode(roster, args)
        a, b = request(MAKE, 0)
        roster = fixture()
        roster.registry[51] = roster.registry[GUN]
        with self.assertRaisesRegex(WireError, "request_width"):
            gun.decode(roster, [(0, a[1] | dict(raw_bits=packed(51), bit_count=8, value_i64=51)), b])

    def test_truncated_nonadjacent_reordered_or_contradictory_arguments_fail(self):
        roster = fixture()
        a, b, c = request(FULFILL, 0)
        for parts in ([a, c], [a, (3, b[1]), c], [b, a, c], [a, b, c, c],
                      [a, (1, b[1] | dict(raw_bits=bytes(1), value_i64=0)), c]):
            with self.subTest(parts=parts), self.assertRaises(WireError):
                gun.decode(roster, parts)
        for changes in (dict(compatible_checksum=1), dict(handle=3), dict(time_ms=121),
                        dict(object_net_guid=94), dict(bit_count=12), dict(value_bool=False)):
            with self.subTest(changes=changes), self.assertRaises(WireError):
                gun.decode(roster, [a, b, (2, c[1] | changes)])
        roster.declared[REQUEST + ":" + FULFILL].pop(2)
        with self.assertRaises(WireError):
            gun.decode(roster, [a, b, c])


class DeliveryTests(unittest.TestCase):
    def test_known_contradictions_disqualify_the_item_but_leave_the_request_and_debit(self):
        for obj, entry in ((206, None), (401, None), (400, None), (402, None), (30, None),
                           (410, ("PurchasedItemComponent", 402)), (410, ("Other", 400)),
                           (410, ("MoneyManagementComponent", None)), (410, (None, 200))):
            with self.subTest(obj=obj, entry=entry):
                ledger = prepared()
                if entry:
                    ledger.roster.registry[obj] = entry
                sequence(ledger)
                ledger.evidence.debits[120, 200].append({"amount": 850})
                delivery(ledger, 40, component=obj)
                result = ledger.results()
                self.assertEqual(result["counts"]["fulfill"], 1)
                self.assertEqual(result["counts"]["exact_purchase"], 0)
                self.assertEqual(result["calls"][-1]["same_time_debits"], [{"amount": 850}])
                self.assertIsNone(result["calls"][-1]["purchase"])

    def test_absent_partial_and_matching_dynamic_component_evidence_remain_distinct(self):
        for entry, expected in ((None, "unregistered"), ((None, 400), "partial"),
                                (("PurchasedItemComponent", None), "partial"),
                                (("PurchasedItemComponent", 400), "verified")):
            with self.subTest(entry=entry):
                ledger = prepared()
                if entry:
                    ledger.roster.registry[410] = entry
                sequence(ledger)
                delivery(ledger, 40)
                received = ledger.results()["calls"][-1]
                self.assertEqual(received["purchase_status"], "exact_purchase")
                self.assertEqual(received["purchase"]["item_component_net_guid"], 410)
                self.assertEqual(received["purchase"]["component_registry"], expected)

    def test_same_gun_two_recipients_one_payer_and_an_independent_debit(self):
        ledger = prepared()
        ledger.call(request(MAKE, 20, time=90))
        ledger.call(request(MAKE, 22, player=90, time=100))
        ledger.call(request(CANCEL, 24))
        ledger.call(request(CANCEL, 26, player=90))
        ledger.call(request(FULFILL, 28))
        ledger.call(request(FULFILL, 31, player=90))
        delivery(ledger, 40, owner=80, item=402, component=412)
        delivery(ledger, 50)
        for i, time, value in ((18, 110, 1800), (60, 120, 0)):
            ledger.evidence.observe(ledger.roster, i, field_row(
                time_ms=time, packet_id=time, actor_net_guid=200, object_net_guid=206,
                group_path=gun.MONEY, field_name="Money", channel_index=9, handle=2,
                compatible_checksum=2437143533, raw_bits=struct.pack("<i", value), bit_count=32))
        result = ledger.results()
        first = deepcopy(result)
        second = ledger.results()
        self.assertEqual(result, first)
        self.assertEqual(second, first)
        self.assertEqual([c["function"] for c in first["calls"]], [MAKE, MAKE, CANCEL, CANCEL, FULFILL, FULFILL])
        self.assertEqual(first["counts"]["exact_purchase"], 2)
        self.assertEqual(first["counts"]["no_debit"], 0)
        for row, (state, pawn, make, cancel, item, delivered) in zip(
                first["calls"][-2:], [(30, 20, 20, 24, 400, 50), (90, 80, 22, 26, 402, 40)], strict=True):
            with self.subTest(requester=state):
                self.assertEqual(row["requester_player_state_net_guid"], state)
                self.assertEqual(row["body"]["character_net_guid"], pawn)
                self.assertEqual(row["payer_player_state_net_guid"], 200)
                self.assertEqual((row["make_row_ordinal"], row["cancel_row_ordinal"]), (make, cancel))
                self.assertEqual(row["purchase_status"], "exact_purchase")
                self.assertEqual(row["purchase"]["actor_net_guid"], item)
                self.assertEqual(row["purchase"]["first_row_ordinal"], delivered)
                self.assertEqual(row["same_time_debits"], [{"row_ordinal": 60, "prior_row_ordinal": 18,
                                                            "amount": 1800}])

    def test_a_cancellation_can_end_without_a_delivery(self):
        ledger = prepared()
        ledger.call(request(MAKE, 16))
        ledger.call(request(CANCEL, 18))
        ledger.call(request(MAKE, 20))
        ledger.call(request(CANCEL, 22))
        counts = ledger.results()["counts"]
        self.assertEqual((counts["superseded_request"], counts["pending_at_end"], counts["live_at_end"]), (1, 1, 0))
        self.assertEqual(counts["fulfill"], 0)

    def test_equal_time_purchase_needs_a_nonregressing_packet_and_strictly_later_row(self):
        for start, packet, exact in ((40, 16, False), (40, 17, True), (40, 18, True),
                                     (28, 17, False), (29, 17, True)):
            with self.subTest(start=start, packet=packet):
                ledger = prepared()
                sequence(ledger, packet=17)
                delivery(ledger, start, packet=packet)
                result = ledger.results()
                call = result["calls"][-1]
                self.assertEqual((call["last_row_ordinal"], call["packet_id"], call["time_ms"]), (28, 17, 120))
                self.assertEqual(call["purchase_status"], "exact_purchase" if exact else "no_purchase")
                self.assertEqual(result["counts"]["exact_purchase"], int(exact))
                if exact:
                    self.assertEqual(call["purchase"]["first_row_ordinal"], start)
                    self.assertEqual(call["purchase"]["first_packet_id"], packet)
                else:
                    self.assertIsNone(call["purchase"])

    def test_regressing_packet_clears_only_the_affected_request(self):
        for bad in (CANCEL, FULFILL):
            with self.subTest(bad=bad):
                ledger = prepared()
                ledger.call(request(MAKE, 20, packet=17))
                ledger.call(request(MAKE, 22, player=90, packet=17))
                ledger.call(request(CANCEL, 24, packet=16 if bad == CANCEL else 18))
                ledger.call(request(FULFILL, 26, packet=17 if bad == FULFILL else 19))
                ledger.call(request(CANCEL, 29, player=90, packet=20))
                ledger.call(request(FULFILL, 31, player=90, packet=21))
                delivery(ledger, 40)
                delivery(ledger, 50, owner=80, item=402, component=412)
                result = ledger.results()
                lost, preserved = result["calls"][3::2]
                for key in ("make_row_ordinal", "cancel_row_ordinal", "purchase"):
                    self.assertIsNone(lost[key])
                self.assertEqual((preserved["make_row_ordinal"], preserved["cancel_row_ordinal"]), (22, 29))
                self.assertEqual(preserved["purchase"]["actor_net_guid"], 402)
                counts = result["counts"]
                self.assertEqual(counts["cancelled_without_make"], int(bad == CANCEL))
                self.assertEqual((counts["fulfilled_without_cancel"], counts["exact_purchase"]), (1, 1))
                self.assertEqual((counts["pending_at_end"], counts["live_at_end"]), (0, 0))

    def test_no_fulfillment_from_a_future_or_different_participant(self):
        reasons = {"early": (), "time": (), "other_payer": (), "wrong_owner": (),
                   "enemy": ("foreign_team",), "unknown": ("unknown_team",), "self": ("payer_equals_recipient",),
                   "cancel": ("fulfilled_without_cancel",), "clear": ("no_body",),
                   "broken": ("rejected_calls", "fulfilled_without_cancel")}
        for option, expected in reasons.items():
            ledger = prepared(opponent=None if option == "unknown" else int(option == "enemy"))
            if option == "clear":
                ledger.roster.observe(16, f.row(30, "SpawnedCharacter", 0))
            ledger.call(request(MAKE, 20, time=80))
            ledger.call(request(CANCEL, 24, time=100 if option == "cancel" else 120))
            if option == "broken":
                ledger.call(request(MAKE, 26)[:1])
            ledger.call(request(FULFILL, 30, payer=30 if option == "self" else 200))
            delivery(ledger, 10 if option == "early" else 40, at=119 if option == "time" else 120,
                     owner=80 if option == "wrong_owner" else 20, payer=90 if option == "other_payer" else 200)
            result = ledger.results()
            with self.subTest(option=option):
                self.assertIsNone(result["calls"][-1]["purchase"])
                counts = result["counts"]
                self.assertEqual((counts["fulfill"], counts["no_purchase"]), (1, 1))
                self.assertEqual((counts["pending_at_end"], counts["live_at_end"], counts["exact_purchase"]),
                                 (0, 0, 0))
                for reason in sorted(set().union(*reasons.values())):
                    self.assertEqual(counts[reason], int(reason in expected), reason)

    def test_ambiguous_delivery_still_claims_another_calls_only_candidate(self):
        ledger = prepared()
        sequence(ledger)
        delivery(ledger, 30, item=402, component=412)
        sequence(ledger, 32)
        delivery(ledger, 50)
        rows = [r for r in ledger.results()["calls"] if r["function"] == FULFILL]
        self.assertEqual([r["purchase_status"] for r in rows], ["ambiguous_purchase", "used_purchase"])
        self.assertEqual([r["purchase"] for r in rows], [None, None])

    def test_multiple_candidates_and_multiple_claims_preserve_ambiguity(self):
        for repeated in (True, False):
            ledger = prepared()
            sequence(ledger)
            if repeated:
                sequence(ledger, 32)
            else:
                delivery(ledger, 42, item=402, component=412)
            delivery(ledger, 50)
            result = ledger.results()
            self.assertEqual(result["counts"]["exact_purchase"], 0)
            self.assertEqual(result["counts"]["used_purchase"], 2 if repeated else 0)
            self.assertEqual(result["counts"]["ambiguous_purchase"], 0 if repeated else 1)


class RequestExportTests(TempDirTestCase):
    def test_optional_manifest_and_physical_gaps_in_a_real_parquet_scan(self):
        root = self.tmp()
        write_export(root)
        roster = fixture()
        pq.write_table(pa.Table.from_pylist(f.ACTORS), root / "actors.parquet")
        pq.write_table(pa.Table.from_pylist([
            {"net_guid": guid, "path": name, "outer_net_guid": outer}
            for guid, (name, outer) in roster.registry.items()]), root / "net_guids.parquet")
        decl = [{"path": path, "fields": [
            {"handle": h, "name": name, "compatible_checksum": crc} for h, (name, crc) in headers.items()]}
                for path, headers in roster.declared.items()]
        first, second = (r for _, r in request(MAKE, 1))
        gap = field_row(field_name="Unrelated", group_path="Other")
        path = root / "fields.parquet"
        pq.write_table(pa.Table.from_pylist([gap, first, second], schema=FIELD_SCHEMA), path)
        self.assertIsNone(observations.build(root)["gun_requests"])
        (root / "manifest.json").write_text(json.dumps({
            "replay_build": f.BUILD, "net_field_export_groups": decl}), encoding="utf8")
        doc = observations.extract(root)
        self.assertIn("manifest.json", doc["provenance"]["input_sha256"])
        self.assertEqual(doc["gun_requests"]["calls"][0]["first_row_ordinal"], 1)
        self.assertEqual(doc["gun_requests"]["counts"]["make"], 1)
        pq.write_table(pa.Table.from_pylist([first, gap, second], schema=FIELD_SCHEMA), path)
        counts = observations.build(root)["gun_requests"]["counts"]
        self.assertEqual((counts["make"], counts["rejected_calls"]), (0, 2))
