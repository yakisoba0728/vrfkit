"""Synthetic, independently encoded rope records and scoped force RPCs."""
from __future__ import annotations

from collections import Counter
import copy
import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from check_checksum_types import chain_checksum, compatible_checksum
from movement_evidence import Actors
from replication_schema import Declarations
from wire_bits import WireError
from wire_fixtures import array, field_row, packed, rpc_key_aliases

import force_modules as force
import force_tracks as tracks

BUILD = "++Ares-Core+release-13.05"
BASE = "/Script/ShooterGame.ForceModuleManagerComponent"
CNC = BASE + "_ClassNetCache"
APPLY = "NetMulticastApplyForceModule"
REMOVE = "NetMulticastRemoveForceModule"
CLEAN = "NetMulticastEnforceEndOfLifeCleanup"
ACTIVE = "AuthActivePredictedForceModules"
HANDLES = "ModulesCleanedUpByServer"
CLASS = "/Game/Characters/Test/Test_PC.Test_PC_C"
ROPE = "ForceModule_RopeAscender_C"
AUTO = "ForceModule_AutoZipline_C"
MODULE = "ForceModule_Clay_Q_KnockbackSelf_C"
REGISTRY = {
    22: ("ForceModuleManager", 20), 26: ("ForceModuleManager", 24),
    101: ("BP_RopeAscender4", 103), 103: ("PersistentLevel", 105),
    105: ("Bonsai_Gameplay", 107), 107: ("/Game/Maps/Bonsai/Bonsai_Gameplay", None),
    109: (ROPE, 111), 111: ("/Game/Blueprints/Environment/ForceModule_RopeAscender", None),
    113: (MODULE, 115), 115: ("/Game/Characters/Clay/S0/Ability_Q/ForceModule_Clay_Q_KnockbackSelf", None),
    117: ("BP_RopeAscender_Auto_3", 119), 119: ("PersistentLevel", 121),
    121: ("Canyon_Gameplay", 123), 123: ("/Game/Maps/Canyon/Canyon_Gameplay", None),
    125: (AUTO, 127), 127: ("/Game/Blueprints/Environment/ForceModule_AutoZipline", None),
}
ARGS = {
    0: ("HandleNumber", 3336285386), 1: ("ModuleType", 3263282135), 2: ("Source", 1966913909),
    3: ("SourceLocation", 2621006269), 4: ("Module", 739992589), 5: ("Duration", 1815021954),
    6: ("Character", 1346692128), 7: ("NetTimestamp", 259706372), 8: ("RespawnNumber", 3960441757),
    9: ("ContextActor", 2032464971),
}
MEMBERS = {
    BASE: {2: (ACTIVE, 888626701), 3: ("Source", 2427081626), 4: ("ModuleType", 2309649446),
           5: ("ModuleDuration", 154958707), 6: ("Character", 3957230133),
           7: ("NetTimestamp", 315767848), 8: ("RespawnNumber", 3044239005), 9: ("ContextActor", 2789513857)},
    CNC: {1: (APPLY, 2950689375), 2: (CLEAN, 2899835460), 3: (REMOVE, 482270440)},
    BASE + ":" + APPLY: ARGS, BASE + ":" + REMOVE: {0: ARGS[0], 1: ARGS[1]},
    BASE + ":" + CLEAN: {0: (HANDLES, 3644336026), 1: ("HandleNumber", 1457545067),
                         2: ("ModuleType", 2697682273)},
}


def actor_rows():
    return [dict(actor_net_guid=a, event="open", class_path=CLASS, channel_index=ch, packet_id=1, time_ms=10)
            for a, ch in ((20, 3), (24, 5))]


def common(actor=20, time=100, packet=11):
    return dict(time_ms=time, packet_id=packet, channel_index=3 if actor == 20 else 5,
                actor_net_guid=actor, object_net_guid=actor + 2)


def record(*, source=101, module=109, duration=0., character=20, stamp=1., life=0, context=0):
    raw = (packed(source), packed(module), struct.pack("<f", duration), packed(character),
           struct.pack("<f", stamp), struct.pack("<i", life), packed(context))
    return [(h, 8 * len(v), v) for h, v in enumerate(raw, 3)]


def predicted(items=None, **kwargs):
    data, width = array([(0, record())] if items is None else items)
    return field_row(**common(**kwargs), group_path=BASE, field_name=ACTIVE, handle=2,
                     compatible_checksum=888626701, bit_count=width, raw_bits=data)


def cleanup(handles=((5, 2),), **kwargs):
    payload = [(j, [(1, 32, struct.pack("<I", h)), (2, 3, bytes([t]))]) for j, (h, t) in enumerate(handles)]
    raw, width = array(payload)
    return field_row(**common(**kwargs), group_path=CNC, field_name=CLEAN + "." + HANDLES, handle=2,
                     compatible_checksum=3644336026, bit_count=width, raw_bits=raw)


def rpc(fn=APPLY, handle=5, kind=2, omit=(), **kwargs):
    coords = common(**kwargs)
    vals = (struct.pack("<I", handle), bytes([kind]), packed(200), struct.pack("<ddd", 1., 2., -3.),
            packed(113), struct.pack("<f", .6), packed(coords["actor_net_guid"]), struct.pack("<f", 1.1),
            struct.pack("<i", 2), packed(20))
    return [field_row(**coords, group_path=CNC, handle=1 if fn == APPLY else 3,
                      field_name=fn + "." + name, compatible_checksum=crc,
                      raw_bits=vals[i], bit_count=3 if i == 1 else 8 * len(vals[i]))
            for i, (name, crc) in MEMBERS[BASE + ":" + fn].items() if i not in omit]


def decode(rows, *, start=7, build=BUILD, members=MEMBERS, slots=None, registry=REGISTRY, actors=None):
    declared = Declarations(members, slots or dict.fromkeys(members))
    return force.decode(list(enumerate(rows, start)), build, declared, registry, Actors(actors or actor_rows()))


class ArrayTests(unittest.TestCase):
    def test_complete_declaration_chains_distinguish_class_and_enum(self):
        record_chain = ((ACTIVE, "TArray"), (ACTIVE, "FForceModuleRecord"))
        stamp = (("TimeStamp", "FNetworkedMovementTimestamp"),)
        handle = ((HANDLES, "TArray"), (HANDLES, "FForceModuleHandle"))
        self.assertEqual(chain_checksum(record_chain[:1]), 888626701)
        self.assertEqual(chain_checksum(record_chain), 990639645)
        self.assertEqual(chain_checksum(record_chain + stamp), 1220562248)
        self.assertEqual(chain_checksum(handle[:1]), 3644336026)
        self.assertEqual(chain_checksum(handle + (("HandleNumber", "uint32"),)), 1457545067)
        types = {3: "AActor*", 4: "TSubclassOf<UForceModule> ", 5: "float",
                 6: "TWeakObjectPtr<AShooterCharacter>", 7: "float", 8: "int32", 9: "AActor*"}
        for h, cpp in types.items():
            name, checksum = MEMBERS[BASE][h]
            path = record_chain + (stamp if 6 <= h <= 8 else ())
            self.assertEqual(chain_checksum(path + ((name, cpp),)), checksum)
        self.assertEqual(compatible_checksum("Module", types[4]), ARGS[4][1])
        self.assertNotEqual(compatible_checksum("Module", types[4].rstrip()), ARGS[4][1])
        self.assertNotEqual(chain_checksum(record_chain + (("ModuleType", "uint8"),)), MEMBERS[BASE][4][1])
        event = decode([predicted()])
        self.assertEqual(event["records"][0]["module_net_guid"], 109)

    def test_predicted_full_empty_and_automatic_zipline(self):
        empty = decode([predicted([])])
        self.assertEqual(empty["kind"], "predicted")
        self.assertEqual(empty["records"], [])
        event = decode([predicted()])
        entry, = event["records"]
        self.assertEqual(event["actor_open_ordinal"], 0)
        self.assertEqual(entry["source_net_guid"], 101)
        self.assertEqual(entry["module_net_guid"], 109)
        self.assertEqual(entry["module_path"], ROPE)
        self.assertEqual(entry["source_path"], "BP_RopeAscender4")
        self.assertEqual(entry["level"], "Bonsai_Gameplay")
        self.assertEqual(entry["character_net_guid"], 20)
        self.assertEqual(entry["net_timestamp"], 1.)
        self.assertEqual(entry["respawn_number"], 0)
        self.assertEqual(entry["context_actor_net_guid"], 0)
        self.assertEqual(entry["duration_seconds"], 0.)
        auto, = decode([predicted([(0, record(source=117, module=125))])])["records"]
        self.assertEqual(auto["module_path"], AUTO)
        self.assertEqual(auto["level"], "Canyon_Gameplay")
        self.assertEqual(auto["source_net_guid"], 117)

    def test_cleanup_three_bit_types_do_not_align_the_next_record(self):
        source = [(97, 0), (1203, 1), (1999, 2), (77, 3)]
        event = decode([cleanup(source)])
        self.assertEqual(event["kind"], "cleanup")
        self.assertEqual([(r["handle_number"], r["module_type"]) for r in event["records"]], source)
        self.assertEqual(cleanup(source)["bit_count"], 16 + 83 * len(source))

    def test_declaration_identity_row_scope_and_build_gate(self):
        for path, entries in MEMBERS.items():
            for h, (name, ck) in entries.items():
                choices = {APPLY: rpc(), REMOVE: rpc(REMOVE), CLEAN: [cleanup()]}
                rows = ([predicted()] if path == BASE else
                        choices[name if path == CNC else path.rsplit(":", 1)[1]])
                broken = copy.deepcopy(MEMBERS)
                broken[path][h] = (name, ck ^ 1)
                with self.subTest(path=path, h=h), self.assertRaises(WireError):
                    decode(rows, members=broken)
        for row in (predicted(), cleanup(), rpc(REMOVE)[0]):
            for key in ("handle", "compatible_checksum", "channel_index", "object_net_guid"):
                rows = [row] if row["handle"] == 2 else rpc(REMOVE)
                bad = [dict(rows[0], **{key: rows[0][key] + 1}), *rows[1:]]
                with self.subTest(key=key), self.assertRaises(WireError):
                    decode(bad)
        with self.assertRaises(WireError):
            decode([predicted()], build="++Ares-Core+release-13.14")
        with self.assertRaises(WireError):
            decode([dict(predicted(), checkpoint_index=0)], slots={BASE: 11})
        with self.assertRaises(WireError):
            decode([dict(cleanup(), checkpoint_index=0)], slots={CNC: 5, BASE + ":" + CLEAN: 5})

    def test_static_rope_ancestry_module_and_character_must_agree(self):
        for guid, replacement in ((101, ("BP_RopeAscender_Auto_3", 103)), (101, ("Other", 103)),
                                  (101, ("BP_RopeAscender99", 103)), (109, ("ForceModule_ropeAscender_C", 111)),
                                  (111, ("/Game/Fake/ForceModule_RopeAscender", None)),
                                  (103, ("Transient", 105)), (105, ("Plummet_Gameplay", 107)),
                                  (107, (REGISTRY[107][0], 20)), (109, (AUTO, 127)),
                                  (111, (REGISTRY[111][0] + "Extra", None)), (22, ("ForceModuleManager", 24))):
            with self.subTest(guid=guid), self.assertRaises(WireError):
                decode([predicted()], registry=REGISTRY | {guid: replacement})
        with self.assertRaises(WireError):
            decode(rpc(), registry=REGISTRY | {115: ("/Game/Characters/Other", None)})
        for options in (dict(duration=1.), dict(character=24), dict(context=24), dict(stamp=-1.),
                        dict(stamp=.1), dict(stamp=float("nan")), dict(life=-1),
                        dict(source=20), dict(module=113)):
            with self.subTest(values=options), self.assertRaises(WireError):
                decode([predicted([(0, record(**options))])])
        for events in (actor_rows()[1:], actor_rows() * 2, [*actor_rows(), dict(actor_rows()[0], event="close", packet_id=5)]):
            with self.assertRaises(WireError):
                decode([predicted()], actors=events)

    def test_incomplete_duplicate_and_reordered_elements(self):
        leaves = record()
        # The packed capacity stays one. Change only the index, then
        # change only a handle, preserving the value and leaf width.
        for row in (predicted(), cleanup()):
            for i in (1, 2):
                raw = bytearray(row["raw_bits"])
                raw[i] += 2
                with self.assertRaises(WireError):
                    decode([dict(row, raw_bits=bytes(raw))])
        for shape in ([(0, leaves[:-1])], [(0, leaves * 2)], [(1, leaves)], [(0, list(reversed(leaves)))],
                      [(0, leaves), (1, leaves)], [(0, [(3, 16, packed(229)), *leaves[1:]])]):
            with self.subTest(shape=len(shape)), self.assertRaises(WireError):
                decode([predicted(shape)])
        for keys in ([], [(1, 4)], [(0, 1)], [(1, 0), (1, 1)]):
            with self.assertRaises(WireError):
                decode([cleanup(keys)])

    def test_overlong_packed_prefixes_missing_end_markers_and_spare_bits(self):
        for row in (predicted([]), predicted(), cleanup()):
            source, w = row["raw_bits"], row["bit_count"]
            for change in (dict(raw_bits=bytes([source[0] | 1, 0]) + source[1:], bit_count=w + 8),
                           dict(raw_bits=source + bytes(1), bit_count=w + 8),
                           dict(raw_bits=source[:-1], bit_count=w - 8)):
                with self.assertRaises(WireError):
                    decode([dict(row, **change)])
        row = cleanup()
        with self.assertRaises(WireError):
            decode([dict(row, raw_bits=row["raw_bits"][:-1] + b"\x80")])
        for h in range(7):
            leaf = record()
            number, width, data = leaf[h]
            leaf[h] = (number, width - 1, data)
            with self.assertRaises(WireError):
                decode([predicted([(0, leaf)])])


class CallTests(unittest.TestCase):
    def test_numeric_coordinate_aliases_cannot_complete_an_rpc(self):
        for key, changed in rpc_key_aliases(rpc()):
            with self.subTest(key=key), self.assertRaises(WireError):
                decode(changed)

    def test_force_projection_must_be_exact_for_arrays_and_rpcs(self):
        for i, typed in ((0, {"value_i64": 5.}), (1, {"value_i64": 2.}), (2, {"value_f64": 200.}),
                         (3, {"value_bool": False}), (4, {"value_i64": 113, "value_bool": True}),
                         (5, {"value_str": ""}), (8, {"value_i64": 2.})):
            source = rpc()
            source[i].update(typed)
            with self.subTest(i=i), self.assertRaises(WireError):
                decode(source)
        for row in (predicted(), cleanup()):
            for name, value in (("value_bool", False), ("value_str", ""), ("value_i64", 0), ("value_f64", 0.)):
                with self.subTest(field=row["field_name"], name=name), self.assertRaises(WireError):
                    decode([dict(row, **{name: value})])

    def test_omitted_parameters_stay_absent_and_numeric_types_do_not_alias(self):
        data = decode(rpc())
        self.assertEqual(data["kind"], "apply")
        self.assertEqual(data["handle_number"], 5)
        self.assertEqual(data["module_type"], 2)
        self.assertEqual(data["source_location"], (1., 2., -3.))
        self.assertEqual(data["source_net_guid"], 200)
        self.assertEqual(data["context_actor_net_guid"], 20)
        self.assertEqual(data["character_net_guid"], 20)
        self.assertEqual(data["module_path"], MODULE)
        self.assertAlmostEqual(data["duration_seconds"], .6)
        self.assertAlmostEqual(data["net_timestamp"], 1.1)
        self.assertEqual(data["respawn_number"], 2)
        short = decode(rpc(omit=(2, 5, 9), kind=0), registry=REGISTRY | {
            113: ("DeathForceModule_C", 115), 115: ("/Game/Test/DeathForceModule", None)})
        for key in ("source_net_guid", "duration_seconds", "context_actor_net_guid"):
            self.assertIsNone(short[key])
        for number in (0, 1, 2):
            end = decode(rpc(REMOVE, kind=number))
            self.assertEqual(end["kind"], "remove")
            self.assertEqual(end["module_type"], number)
            self.assertEqual(end["handle_number"], 5)
        for bad in (rpc(kind=1), rpc(REMOVE, kind=4), rpc(REMOVE, handle=0),
                    rpc(omit=(3,)), rpc(omit=(4,)), rpc(omit=(7,))):
            with self.assertRaises(WireError):
                decode(bad)

    def test_bad_parameter_splicing_width_values_and_typed_disagreement(self):
        for i, changes in ((0, dict(value_i64=7)), (1, dict(raw_bits=b"\x82")), (1, dict(value_i64=1)),
                           (3, dict(raw_bits=struct.pack("<ddd", 0., 0., float("nan")))),
                           (3, dict(value_str="(1,2,3)")), (4, dict(raw_bits=packed(112))),
                           (5, dict(value_f64=1.)), (6, dict(raw_bits=packed(24))),
                           (7, dict(raw_bits=struct.pack("<f", float("inf")))),
                           (8, dict(raw_bits=struct.pack("<i", -1))), (9, dict(value_i64=40)),
                           (2, dict(packet_id=12)), (2, dict(compatible_checksum=1)),
                           (2, dict(group_path=BASE)), (4, dict(object_net_guid=99))):
            rows = rpc()
            rows[i].update(changes)
            with self.subTest(i=i, changes=changes), self.assertRaises(WireError):
                decode(rows)
        for i in range(len(ARGS)):
            rows = rpc()
            rows[i]["bit_count"] -= 1
            with self.subTest(handle=i), self.assertRaises(WireError):
                decode(rows)
        rows = rpc()
        for bad in (rows[:4] + rows[3:], rows[:3] + [rows[4], rows[3]] + rows[5:], rows[1:]):
            with self.assertRaises(WireError):
                decode(bad)
        seq = list(enumerate(rows))
        seq[-1] = (100, rows[-1])
        with self.assertRaises(WireError):
            force.decode(seq, BUILD, Declarations(MEMBERS), REGISTRY, Actors(actor_rows()))

    def test_grouping_does_not_merge_adjacent_calls_or_bridge_a_gap(self):
        rows = rpc() + rpc(handle=6) + [cleanup(), cleanup()] + rpc(REMOVE) + rpc(REMOVE, handle=6)
        grouped = list(force.grouped(enumerate(rows, 2)))
        self.assertEqual([len(q) for q in grouped], [10, 10, 1, 1, 2, 2])
        source = list(enumerate(rpc()))
        gap = source[:2] + [(i + 1, r) for i, r in source[2:]]
        self.assertEqual([len(q) for q in force.grouped(gap)], [2, 8])


def summaries(rows):
    history = tracks.History()
    counts = Counter()
    for call in force.grouped(enumerate(rows)):
        try:
            event = decode([r for _, r in call])
        except WireError:
            event = None
        history.observe(call, event)
    return list(history.handles(counts)), list(history.ropes(counts)), counts


class TrackTests(unittest.TestCase):
    def test_remove_and_multi_handle_cleanup_are_independent_endings(self):
        data = rpc() + rpc(handle=6) + rpc(handle=8)
        data += rpc(REMOVE, time=220, packet=14)
        data.append(cleanup(((6, 2), (8, 2), (9, 1)), time=700, packet=15))
        links, ropes, counts = summaries(data)
        self.assertEqual(ropes, [])
        self.assertEqual(counts["removed"], 1)
        self.assertEqual(counts["cleaned"], 2)
        self.assertEqual(counts["orphan_cleanup"], 1)
        self.assertEqual([w["status"] for w in links], ["removed", "cleaned", "cleaned", "orphan_cleanup"])
        self.assertEqual([w["end_index"] for w in links], [None, 0, 1, 2])
        self.assertEqual([w["observed_ms"] for w in links], [120, 600, 600, None])
        self.assertEqual([w["apply_row_ordinal"] for w in links], [0, 10, 20, None])
        self.assertEqual([w["end_row_ordinal"] for w in links], [30, 32, 32, 32])

    def test_numeric_handle_alone_cannot_close_a_module(self):
        for params in (dict(actor=24), dict(kind=0), dict(handle=9), dict(time=90), dict(packet=9)):
            links, _, _ = summaries(rpc() + rpc(REMOVE, **params))
            self.assertEqual([w["status"] for w in links], ["open", "orphan_remove"])
            self.assertTrue(all(w["observed_ms"] is None for w in links))
        links, _, _ = summaries(rpc(REMOVE) + rpc())
        self.assertEqual([w["status"] for w in links], ["orphan_remove", "open"])

    def test_duplicate_endings_or_reused_handles_leave_the_interval_unknown(self):
        for data in (rpc() * 2 + rpc(REMOVE), rpc() + rpc(REMOVE) * 2, rpc() + rpc(REMOVE) + [cleanup()]):
            links, _, counts = summaries(data)
            self.assertEqual(counts["ambiguous_handle"], 3)
            self.assertEqual(len(links), 3)
            self.assertTrue(all(w["status"] == "ambiguous_handle" and w["observed_ms"] is None for w in links))

    def test_a_rejected_array_interrupts_the_rope_without_borrowing_a_clear(self):
        start = predicted()
        clear = predicted([], time=300, packet=18)
        _, ropes, _ = summaries([start, predicted([], actor=24), clear, start])
        self.assertEqual([w["status"] for w in ropes], ["cleared", "orphan_clear", "open"])
        self.assertEqual(ropes[0]["observed_ms"], 200)
        self.assertEqual(ropes[0]["start_row_ordinal"], 0)
        self.assertEqual(ropes[0]["clear_row_ordinal"], 2)
        for bad in (dict(start, bit_count=5), start):
            _, ropes, _ = summaries([start, bad, clear])
            self.assertEqual(ropes[0]["status"], "interrupted")
            self.assertIsNone(ropes[0]["clear_row_ordinal"])
            self.assertIsNone(ropes[0]["observed_ms"])
        _, ropes, _ = summaries([start, dict(clear, packet_id=3)])
        self.assertEqual([w["status"] for w in ropes], ["interrupted", "orphan_clear"])
