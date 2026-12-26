"""Construct effect state from independent parent bits and exported leaves."""
from __future__ import annotations

import copy
import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from movement_evidence import Actors
from wire_bits import WireError
from wire_fixtures import BitWriter, array, field_row, packed
import effect_snapshots as snapshots

BASE = "/Script/ShooterGame.EffectManagerComponent"
ROOT = "ServerActiveEffects"
TAGS = "NetworkGameplayTagNodeIndex"
BUILD, OLD, MID = ("++Ares-Core+release-" + v for v in ("13.01", "12.04", "12.05"))
CHAR = "/Game/Characters/Test/Test_PC.Test_PC_C"
REG = {22: ("EffectManager", 20), 41: ("FXC_Test_C", 43), 43: ("/Game/Effects/FXC_Test", None)}
SLOTS = {
    2: (ROOT, 3301618856), 3: ("EffectID", 1129645208), 4: ("SourceID", 1889256837),
    5: ("bLocalEffect", 188844999), 6: ("bTransient", 1050480628), 7: ("EffectType", 3979845188),
    8: ("WaitOnReplicationActor", 379828422), 9: ("FloatValues", 3597032544),
    10: ("58", 68903861), 11: ("Float", 400309560), 13: ("VectorValues", 3133045507),
    14: ("58", 3075005098), 15: ("59", 1853709313), 17: ("ObjectValues", 865691585),
    18: ("58", 2655104283), 19: ("100", 2185215010), 29: ("249", 4117640325),
    30: ("Translation", 2319708401), 31: ("Scale3D", 1718874636), 32: ("Socket", 1606293411),
    33: ("StartTimeStamp", 3801979459), 34: ("AllianceFilter", 4140995033),
}
LABELS = {501: ("FXC.EffectContext", 0), 502: ("FXC.FinalLocation", 0), 503: ("FXC.Duration", 0)}
OPEN = dict(actor_net_guid=20, event="open", class_path=CHAR, channel_index=3, packet_id=4, time_ms=50)
ZERO = b"\1\0", 9


def declarations(build):
    slots = SLOTS.copy()
    if build == OLD:
        slots[3], slots[4] = slots[4], slots[3]
    return {BASE: slots, TAGS: LABELS.copy()}


def server():
    name = b"DedicatedServerWorldSourceID\0"
    return BitWriter().write(0, 1).write(len(name), 32).raw(name, len(name) * 8).write(0, 32).to_bytes()


def tagged(h, tag, val):
    return array([(0, [(h, len(packed(tag)) * 8, packed(tag)), (h + 1, len(val) * 8, val)])])


def item(build=BUILD, ident=82):
    source = server() if build == BUILD else ZERO
    number = struct.pack("<q", ident)
    return {
        3: source if build == OLD else number, 4: number if build == OLD else source,
        5: (b"\0", 1), 6: (b"\0", 1), 7: packed(41), 8: packed(0),
        9: tagged(10, 503, struct.pack("<f", 1.25)),
        13: tagged(14, 502, struct.pack("<ddd", -5., 2., 1.5)), 17: tagged(18, 501, packed(20)),
        29: bytes(24), 30: struct.pack("<ddd", 31., -8., 0.), 31: struct.pack("<ddd", 1., 1., 1.),
        32: ZERO, 33: struct.pack("<f", 17.25), 34: (b"\3", 3),
    }


def group(items, build=BUILD, cp=None, *, scope=None):
    specs = declarations(build)[BASE]
    coordinates = dict(time_ms=17260, packet_id=60, actor_net_guid=20, object_net_guid=22,
                       channel_index=3, group_path=BASE)
    if cp is not None:
        coordinates.update(checkpoint_index=cp, checkpoint_id="shared")
    coordinates.update(scope or {})
    elements, rows = [], []
    for i, record in enumerate(items):
        leaves = []
        for h, value in record.items():
            buf, w = value if isinstance(value, tuple) else (value, 8 * len(value))
            leaves.append((h, w, buf))
            rows.append(field_row(**coordinates, field_name=f"{ROOT}[{i}].{specs[h][0]}", handle=h,
                                  raw_bits=buf, bit_count=w))
        elements.append((i, leaves))
    raw, size = array(elements)
    rows.append(field_row(**coordinates, field_name=ROOT, handle=2, compatible_checksum=3301618856,
                          raw_bits=raw, bit_count=size))
    return list(enumerate(rows, 200))


def read(rows, build=BUILD, *, cp=None, slots=37, declared=None, registry=REG, actors=None):
    if actors is None:
        actors = Actors([OPEN])
    decoder = snapshots.Decoder(build, declarations(build) if declared is None else declared,
                                registry, actors, checkpoint_index=cp, declared_slots=slots)
    return decoder.decode(rows)


class SnapshotTests(unittest.TestCase):
    def test_main_includes_original_indices_transform_and_typed_nested_members(self):
        seq = group([item(), item(ident=83)])
        event = read(seq)
        self.assertEqual(event["manager_net_guid"], 22)
        self.assertEqual(event["target_net_guid"], 20)
        self.assertEqual(event["target_class"], CHAR)
        self.assertEqual(event["target_open_ordinal"], 0)
        first, second = event["items"]
        self.assertEqual(first["index"], 0)
        self.assertEqual(second["index"], 1)
        self.assertEqual(second["first_row_ordinal"], first["last_row_ordinal"] + 1)
        self.assertEqual(second["last_row_ordinal"], seq[-1][0] - 1)
        self.assertEqual(first["first_row_ordinal"], 200)
        self.assertEqual([x["effect_id"] for x in event["items"]], [82, 83])
        self.assertEqual(first["container_path"], "FXC_Test_C")
        self.assertEqual(first["container_package"], "/Game/Effects/FXC_Test")
        self.assertEqual(first["source_id"], "DedicatedServerWorldSourceID")
        self.assertEqual(first["local"], False)
        self.assertEqual(first["transient"], False)
        self.assertEqual(first["wait_on_actor_net_guid"], 0)
        self.assertEqual(first["socket"], "0")
        self.assertEqual(first["alliance_filter"], 3)
        self.assertEqual(first["start_time_stamp"], 17.25)
        self.assertEqual(first["floats"], {"FXC.Duration": 1.25})
        self.assertEqual(first["objects"], {"FXC.EffectContext": 20})
        self.assertEqual(first["vectors"], {"FXC.FinalLocation": (-5., 2., 1.5)})
        self.assertEqual(first["transform"], {"249": (0., 0., 0.), "Translation": (31., -8., 0.),
                                             "Scale3D": (1., 1., 1.)})

    def test_identifier_order_and_form_are_independent_build_changes(self):
        for build in (OLD, MID):
            seq = group([item(build)], build)
            event = read(seq, build)["items"][0]
            self.assertEqual((event["effect_id"], event["source_id"]), (82, "0"))
            with self.assertRaises(WireError):
                read(seq, BUILD)
        for build, change in ((BUILD, {4: ZERO}), (MID, {4: server()}), (OLD, {3: server()})):
            with self.assertRaises(WireError):
                read(group([item(build) | change], build), build)

    def test_checkpoint_distinguishes_missing_empty_and_zero(self):
        later = {3: struct.pack("<q", 1), 7: packed(41), 17: array([]), 33: struct.pack("<f", .5)}
        seq = group([item(), later], cp=8)
        seq[-3][1]["value_str"] = "[]"
        record = read(seq, cp=8)["items"][1]
        self.assertIsNone(record["source_id"])
        self.assertIsNone(record["transient"])
        self.assertIsNone(record["local"])
        self.assertIsNone(record["wait_on_actor_net_guid"])
        self.assertIsNone(record["floats"])
        self.assertIsNone(record["vectors"])
        self.assertEqual(record["objects"], {})
        self.assertEqual(record["transform"], {})
        self.assertIsNone(record["alliance_filter"])
        self.assertIsNone(record["socket"])
        self.assertEqual(read(group([], cp=8), cp=8)["items"], [])
        self.assertEqual(read(group([item(ident=1) | {4: ZERO}], cp=8), cp=8)["items"][0]["source_id"], "0")
        seq[-3][1]["value_str"] = '[{"tag":501,"value":20}]'
        with self.assertRaises(WireError):
            read(seq, cp=8)
        for rows in (group([later], cp=8), group([item(), {3: later[3], 7: packed(41)}], cp=8),
                     group([item(), {7: packed(41), 33: later[33]}], cp=8),
                     group([item(), {3: later[3], 33: later[33]}], cp=8)):
            with self.assertRaises(WireError):
                read(rows, cp=8)
        for rows in (group([item(), later]), group([]), group([item() | {17: array([])}])):
            with self.assertRaises(WireError):
                read(rows)

    def test_first_item_can_have_only_seven_fields_in_13_04_checkpoints(self):
        build = "++Ares-Core+release-13.04"
        raw = item()
        first = {h: raw[h] for h in (3, 4, 7, 9, 17, 33, 34)}
        for empty in (9, 17):
            record = first | {empty: array([])}
            rows = group([record, item(ident=83)], cp=13)
            observed, full = read(rows, build, cp=13)["items"]
            self.assertEqual(observed["effect_id"], 82)
            self.assertEqual(observed["source_id"], "DedicatedServerWorldSourceID")
            self.assertEqual(observed["alliance_filter"], 3)
            self.assertEqual(observed["start_time_stamp"], 17.25)
            self.assertEqual(observed["floats"], {} if empty == 9 else {"FXC.Duration": 1.25})
            self.assertEqual(observed["objects"], {} if empty == 17 else {"FXC.EffectContext": 20})
            self.assertEqual(observed["transform"], {})
            for name in ("local", "transient", "socket", "wait_on_actor_net_guid", "vectors"):
                self.assertIsNone(observed[name])
            self.assertFalse(full["local"])
            self.assertEqual(full["first_row_ordinal"], 207)
        for key in raw:
            changed = first.copy()
            if key in changed:
                del changed[key]
            else:
                changed = dict(sorted((first | {key: raw[key]}).items()))
            with self.subTest(handle=key), self.assertRaises(WireError):
                read(group([changed], cp=13), build, cp=13)
        for version in (BUILD, "++Ares-Core+release-13.05"):
            with self.assertRaises(WireError):
                read(group([first], cp=13), version, cp=13)
        with self.assertRaises(WireError):
            read(group([first]), build)

    def test_checkpoint_empty_vector_with_no_declared_pair(self):
        record = item() | {13: array([])}
        seq = group([record], cp=0)
        sparse = declarations(BUILD)
        for h in (14, 15):
            del sparse[BASE][h]
        self.assertEqual(read(seq, cp=0, declared=sparse)["items"][0]["vectors"], {})
        seq[7][1]["value_str"] = '[{"tag":502,"value":{"x":0,"y":0,"z":0}}]'
        with self.assertRaises(WireError):
            read(seq, cp=0, declared=sparse)
        for bad in (item(), record | {13: b"\0\0\0"}, record | {13: b"\0\1"}, record | {13: (b"\0\0", 9)}):
            with self.assertRaisesRegex(WireError, "declaration"):
                read(group([bad], cp=0), cp=0, declared=sparse)
        with self.assertRaisesRegex(WireError, "declaration"):
            read(group([record]), declared=sparse)
        for h in (13, 14, 15):
            changed = copy.deepcopy(sparse)
            changed[BASE][h] = SLOTS[h][0], SLOTS[h][1] ^ 1
            with self.assertRaisesRegex(WireError, "declaration"):
                read(group([record], cp=0), cp=0, declared=changed)
        for h in (14, 15):
            partial = copy.deepcopy(sparse)
            partial[BASE][h] = SLOTS[h]
            with self.assertRaisesRegex(WireError, "declaration"):
                read(group([record], cp=0), cp=0, declared=partial)
        for h in (9, 17):
            changed = copy.deepcopy(sparse)
            del changed[BASE][h + 1], changed[BASE][h + 2]
            with self.assertRaisesRegex(WireError, "declaration"):
                read(group([record | {h: array([])}], cp=0), cp=0, declared=changed)

    def test_identity_is_scoped_to_registry_channel_and_snapshot(self):
        seq = group([item()], cp=8)
        for kw in (dict(cp=9), dict(cp=None), dict(cp=8, slots=36), dict(cp=8, registry={}),
                   dict(cp=8, registry=REG | {22: ("EffectManager", 24)}),
                   dict(cp=8, registry=REG | {22: ("Manager", 20)}),
                   dict(cp=8, registry=REG | {43: ("/Game/Effects/Foo", None)}),
                   dict(cp=8, actors=Actors([OPEN | {"packet_id": 61}])),
                   dict(cp=8, actors=Actors([OPEN | {"channel_index": 4}])),
                   dict(cp=8, actors=Actors([OPEN, OPEN]))):
            with self.subTest(kw=list(kw)), self.assertRaises(WireError):
                read(seq, **kw)
        for change in (dict(checkpoint_index=9), dict(checkpoint_id="other"), dict(channel_index=4),
                       dict(object_net_guid=24), dict(actor_net_guid=24), dict(group_path="/Bad"),
                       dict(time_ms=0), dict(packet_id=61)):
            changed = copy.deepcopy(seq)
            changed[3][1].update(change)
            with self.assertRaises(WireError):
                read(changed, cp=8)
        with self.assertRaises(WireError):
            read(group([item()]), "future")

    def test_static_open_is_valid_only_with_the_odd_registered_manager(self):
        opening = OPEN | {"actor_net_guid": 21, "class_path": None}
        reg = REG | {23: ("EffectManager", 21), 21: ("Lift", 51)}
        args = dict(cp=4, registry=reg, actors=Actors([opening], include_static=True))
        seq = group([item()], cp=4, scope={"actor_net_guid": 21, "object_net_guid": 23})
        self.assertIsNone(read(seq, **args)["target_class"])
        args["registry"] = reg | {22: ("EffectManager", 21)}
        with self.assertRaises(WireError):
            read(group([item()], cp=4, scope={"actor_net_guid": 21}), **args)

    def test_parent_and_child_coordinates_declarations_bytes_and_ordinals(self):
        seq = group([item()])
        for h in SLOTS:
            with self.subTest(slot=h):
                d = declarations(BUILD)
                name, crc = d[BASE][h]
                d[BASE][h] = name, crc ^ 1
                with self.assertRaises(WireError):
                    read(seq, declared=d)
        for i, change in ((0, dict(field_name=ROOT + "[2].EffectID")), (1, dict(handle=3)),
                          (0, dict(compatible_checksum=SLOTS[3][1])), (2, dict(raw_bits=b"\1")),
                          (5, dict(bit_count=7)), (-1, dict(handle=3)), (-1, dict(compatible_checksum=None)),
                          (-1, dict(field_name="Other")), (-1, dict(group_path=BASE + "_ClassNetCache"))):
            changed = copy.deepcopy(seq)
            changed[i][1].update(change)
            with self.assertRaises(WireError):
                read(changed)
        for rows in ([], seq[:-1], seq[1:], seq[:2] + seq[3:], [(190, seq[0][1]), *seq[1:]],
                     [(199, seq[0][1]), *seq], [*seq[:-1], (300, seq[-1][1])]):
            with self.assertRaises(WireError):
                read(rows)

    def test_require_canonical_array_with_every_slot_in_physical_order(self):
        seq = group([item()])
        parent = seq[-1][1]
        buf, w = parent["raw_bits"], parent["bit_count"]
        for raw, width in ((b"\3\0" + buf[1:], w + 8), (b"\4" + buf[1:], w),
                           (buf, w - 1), (buf, w + 1), (buf[:-1] + bytes([buf[-1] | 128]), w)):
            with self.assertRaises(WireError):
                read([*seq[:-1], (seq[-1][0], parent | {"raw_bits": raw, "bit_count": width})])
        wrong = dict(reversed(list(item().items())))
        with self.assertRaises(WireError):
            read(group([wrong]))
        for h in (3, 4, 5, 6, 7, 8, 29, 30, 31, 32, 33, 34):
            reduced = item()
            del reduced[h]
            with self.assertRaises(WireError):
                read(group([reduced]))

    def test_numeric_and_tag_corruption_in_both_parent_and_leaves(self):
        for h, payload in ((3, struct.pack("<q", -1)), (3, bytes(4)), (5, (b"\2", 1)),
                           (6, (b"\1", 1)), (7, packed(45)), (8, packed(20)),
                           (9, tagged(10, 503, struct.pack("<f", float("nan")))),
                           (13, tagged(14, 99, bytes(24))), (17, tagged(3, 501, packed(20))),
                           (17, tagged(18, 501, b"\1\0")), (29, bytes(23)), (30, struct.pack("<ddd", 0., 0., float("inf"))),
                           (32, (b"\1\2", 9)), (33, struct.pack("<f", -1.)), (34, (b"\1", 3))):
            with self.subTest(handle=h), self.assertRaises(WireError):
                read(group([item() | {h: payload}]))
        for entry in (("Other", 0), ("FXC.EffectContext", 1)):
            d = declarations(BUILD)
            d[TAGS][501] = entry
            with self.assertRaises(WireError):
                read(group([item()]), declared=d)
        for h, changed in ((3, dict(value_i64=2)), (4, dict(value_str="0")), (5, dict(value_bool=True)),
                           (7, dict(value_i64=0)), (9, dict(value_str="[]")), (17, dict(value_str="bad")),
                           (30, dict(value_str="(1,1,1)")), (33, dict(value_f64=4.)), (34, dict(value_i64=0))):
            seq = group([item()])
            next(r for i, r in seq if r["handle"] == h).update(changed)
            with self.assertRaises(WireError):
                read(seq)

    def test_missing_slot_extra_leaf_and_both_sides_of_each_width(self):
        seq = group([item()])
        parent = seq[-1][1]
        partial = parent | {"raw_bits": b"\4" + parent["raw_bits"][1:]}
        with self.assertRaisesRegex(WireError, "effect_state_size"):
            read([*seq[:-1], (seq[-1][0], partial)])
        extra = [r for i, r in seq[:-1]] + [seq[-2][1], parent]
        with self.assertRaisesRegex(WireError, "effect_state_size"):
            read(list(enumerate(extra)))
        # Keep the child as a well-formed bool while giving it two bits in the parent.
        wrong = group([item() | {5: (b"\0", 2)}])
        with self.assertRaisesRegex(WireError, "effect_state_child"):
            read([*seq[:-1], wrong[-1]])

    def test_duplicate_nested_tag_and_absent_object_array(self):
        leaves = [(18, 16, packed(501)), (19, 8, packed(20))]
        repeat = array([(0, leaves), (1, leaves)])
        with self.assertRaisesRegex(WireError, "effect_state_tag"):
            read(group([item() | {17: repeat}]))
        record = item()
        del record[17]
        self.assertIsNone(read(group([record]))["items"][0]["objects"])
