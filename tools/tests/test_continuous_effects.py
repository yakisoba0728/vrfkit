"""Synthetic effect commands. The same ID on a different manager must not close a play."""
from __future__ import annotations

import copy
import json
import struct
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, run_cli
from wire_bits import WireError
from wire_fixtures import BitWriter, FIELD_SCHEMA, array, field_row, malformed_windows, packed, rpc_key_aliases
import continuous_effects as wire
import continuous_values
import extract_continuous_effects as tool

BASE = "/Script/ShooterGame.EffectManagerComponent"
CNC = BASE + "_ClassNetCache"
PLAY = "MulticastPlayContinuousEffect"
STOP = "MulticastStopContinuousEffect"
CLIENT = PLAY + "FromClient"
ARGS = "/Script/ShooterGame.AresEquippable:" + CLIENT
TAGS = "NetworkGameplayTagNodeIndex"
GUN = "/Game/Equippables/Guns/Test/Test.Test_C"
GUN_CACHE = GUN + "_ClassNetCache"
PC = "/Game/Characters/Test/Test_PC.Test_PC_C"
BEAM = ("/Game/Characters/Sprinter/S0/Ability_X/Gun_Sprinter_X_HeavyLightningGun_Production."
        "Gun_Sprinter_X_HeavyLightningGun_Production_C")
PREFIX = "++Ares-Core+release-"
BUILD, FIRST, MIDDLE = (PREFIX + n for n in ("13.01", "12.04", "12.05"))
SOURCE = "DedicatedServerWorldSourceID"
REG = {
    22: ("EffectManager", 20), 26: ("EffectManager", 24),
    41: ("FXC_Test_Reload_C", 43), 43: ("/Game/Equippables/Guns/FXC_Test_Reload", None),
    45: ("FXC_Test_Equip_C", 47), 47: ("/Game/Equippables/Guns/FXC_Test_Equip", None),
    62: ("ReloadState", 60), 64: ("ReadyingState", 60),
}
SLOTS = {
    0: ("EffectContainer", 2464220081), 1: ("WaitOnReplicationActor", 320507500),
    2: ("FloatValues", 1776347100), 3: ("58", 2145146086), 4: ("Float", 3654548506),
    6: ("VectorValues", 303434240), 7: ("58", 359220249), 8: ("59", 364538706),
    10: ("ObjectValues", 2603685570), 11: ("58", 1012937640), 12: ("100", 2873024973),
    22: ("249", 747197698), 23: ("Translation", 2235276067), 24: ("Scale3D", 2983776962),
    25: ("AttachSocket", 3052996473), 26: ("EffectID", 2340855891), 27: ("SourceID", 3091751246),
    28: ("bLocalEffect", 3706366729), 29: ("bTransient", 2114604817),
    30: ("ClientControllerThatTriggered", 176186666), 31: ("StartMovementTime", 2613419017),
    32: ("AllianceFilter", 2270825073),
}


def declarations(build=BUILD):
    play = dict(SLOTS)
    if build == FIRST:
        play[26], play[27] = play[27], play[26]
    stop = {i: play[i + 26] for i in range(4)}
    stop.update({5: ("StopEffectType", 2591136279), 6: ("StopMovementTime", 244888268)})
    client = {i + 1: arg for i, arg in play.items() if i not in (6, 7, 8, 25)}
    client[0] = ("EffectManagerComponent", 1051633025)
    return {CNC: {0: (PLAY, 2600637629), 2: (STOP, 3464519559)}, BASE + ":" + PLAY: play,
            BASE + ":" + STOP: stop, GUN_CACHE: {1: (CLIENT, 77334205)}, ARGS: client,
            TAGS: {201: ("FXC.EffectContext", 0), 203: ("FXC.TimedStateDuration", 0),
                   207: ("FXC.FinalLocation", 0)}}


def fname(name):
    val = name.encode("ascii") + b"\0"
    return BitWriter().write(0, 1).write(len(val), 32).raw(val, len(val) * 8).write(0, 32).to_bytes()


def packed_pair(h, tag, value):
    return array([(0, [(h, 8 * len(packed(tag)), packed(tag)), (h + 1, 8 * len(value), value)])])


def actors():
    return [dict(actor_net_guid=a, event="open", class_path=path, channel_index=ch,
                 time_ms=10, packet_id=1) for a, ch, path in ((20, 3, PC), (24, 5, PC), (60, 4, GUN))]


def rows(fn=PLAY, build=BUILD, *, code=True, ident=9, tm=100, packet=10, actor=20, context=None):
    slot = {PLAY: 0, CLIENT: 1, STOP: 2}[fn]
    client = fn == CLIENT
    manager = actor + 2
    group = GUN_CACHE if client else CNC
    sig = declarations(build)[ARGS if client else BASE + ":" + fn]
    where = dict(time_ms=tm, packet_id=packet, channel_index=4 if client else 3 if actor == 20 else 5,
                 actor_net_guid=60 if client else actor, object_net_guid=None if client else manager,
                 group_path=group, handle=slot)
    values = {
        "EffectManagerComponent": packed(manager), "EffectContainer": packed(45 if client else 41),
        "WaitOnReplicationActor": packed(0), "FloatValues": packed_pair(4 if client else 3, 203, struct.pack("<f", .75)),
        "VectorValues": packed_pair(7, 207, struct.pack("<ddd", .25, -9., 11.5)),
        "ObjectValues": packed_pair(12 if client else 11, 201, packed(context or (64 if client else 62))),
        "249": bytes(24), "Translation": bytes(24), "Scale3D": struct.pack("<ddd", 1., 1., 1.),
        "AttachSocket": fname("Head"), "EffectID": struct.pack("<q", ident),
        "SourceID": (b"\x01\0", 9) if build in (MIDDLE, FIRST, PREFIX + "13.00") else fname(SOURCE),
        "bLocalEffect": (b"\0", 1), "bTransient": (b"\0", 1),
        "ClientControllerThatTriggered": packed(100), "StartMovementTime": struct.pack("<f", 1.),
        "StopEffectType": (b"\x01", 2), "StopMovementTime": struct.pack("<f", 1.75),
        "AllianceFilter": (b"\3", 3),
    }
    result = []
    for h, (name, crc) in sorted(sig.items()):
        if name not in values or (name == "StopEffectType" and not code):
            continue
        val = values[name]
        raw, width = val if isinstance(val, tuple) else (val, 8 * len(val))
        result.append(field_row(**where, field_name=fn + "." + name, compatible_checksum=crc,
                                bit_count=width, raw_bits=raw))
    return result


def item(source, key):
    return next(row for row in source if row["field_name"].endswith("." + key))


def decode(source=None, build=BUILD, *, registry=REG, events=None, decl=None):
    reader = wire.Decoder(build, declarations(build) if decl is None else decl, registry,
                          wire.Actors(actors() if events is None else events))
    return reader.decode(list(enumerate(rows(build=build) if source is None else source, 81)))


class CommandTests(unittest.TestCase):
    def test_typed_array_projection_must_be_text(self):
        for text in (b"[]", 0):
            with self.subTest(text=text), self.assertRaisesRegex(WireError, "effect_values_text"):
                continuous_values.pairs("FloatValues", packed(0) * 2, 16, text, head=3, limit=8, allow_empty=True)

    def test_projected_scalar_types_must_match_their_wire_readers(self):
        for fmt, name, typed in (("<f", "value_f64", 1), ("<d", "value_f64", True),
                                 ("<i", "value_i64", True), ("<q", "value_i64", 1.0)):
            raw = struct.pack(fmt, 1)
            row = field_row(raw_bits=raw, bit_count=8 * len(raw), **{name: typed})
            with self.subTest(fmt=fmt), self.assertRaisesRegex(WireError, "effect_scalar_value"):
                continuous_values.scalar(row, fmt, name)
        for name, value in (("value_i64", True), ("value_i64", 1.0), ("value_bool", 1), ("value_bool", 1.0)):
            row = field_row(raw_bits=b"\x01", bit_count=1, **{name: value})
            with self.subTest(name=name, kind=type(value)), self.assertRaisesRegex(WireError, "effect_small_value"):
                continuous_values.small(row, 1, name)
        for name, value in (("value_i64", 1), ("value_bool", True), ("value_bool", None)):
            row = field_row(raw_bits=b"\x01", bit_count=1, **{name: value})
            self.assertEqual(continuous_values.small(row, 1, name), 1)

    def test_numeric_coordinate_aliases_cannot_complete_an_rpc(self):
        for key, changed in rpc_key_aliases(rows()):
            with self.subTest(key=key), self.assertRaises(WireError):
                decode(changed)

    def test_array_cache_never_masks_a_malformed_window(self):
        reader = wire.Decoder(BUILD, declarations(), REG, wire.Actors(actors()))
        reader.decode(list(enumerate(rows())))
        for key in ("FloatValues", "VectorValues", "ObjectValues"):
            for malformed in malformed_windows(item(rows(), key)):
                source = rows()
                item(source, key).update(malformed)
                with self.subTest(key=key, malformed=malformed), self.assertRaises(WireError):
                    reader.decode(list(enumerate(source)))

    def test_only_the_declared_projection_can_accompany_a_parameter(self):
        for fn in (PLAY, CLIENT, STOP):
            for row in rows(fn):
                key = row["field_name"].partition(".")[2]
                source = rows(fn)
                column = "value_str" if key in ("bLocalEffect", "bTransient") else "value_bool"
                item(source, key)[column] = "" if column == "value_str" else False
                with self.subTest(fn=fn, key=key), self.assertRaises(WireError):
                    decode(source)

    def test_numerically_equal_types_and_bytearray_source_are_not_the_exported_types(self):
        for key, column, bad in (("EffectID", "value_i64", 9.0), ("bLocalEffect", "value_bool", 0),
                                 ("bTransient", "value_bool", 1), ("StartMovementTime", "value_f64", 1),
                                 ("AllianceFilter", "value_i64", 3.)):
            source = rows()
            item(source, key)[column] = bad
            with self.subTest(key=key), self.assertRaises(WireError):
                decode(source)
        row = item(rows(build=FIRST), "SourceID")
        with self.assertRaises(WireError):
            continuous_values.source(dict(row, raw_bits=bytearray(row["raw_bits"])), True)

    def test_scalar_requires_a_binary_window(self):
        for raw in (1, 1.5, "xxxx"):
            with self.subTest(raw=raw), self.assertRaisesRegex(WireError, "effect_scalar_width"):
                continuous_values.scalar({"bit_count": 32, "raw_bits": raw}, "<f", "value_f64")

    def test_vector_transform_and_source_require_exact_binary_windows(self):
        vector = field_row(raw_bits=struct.pack("<3d", 1, 2, 3), bit_count=192, value_str="(1,2,3)")
        self.assertEqual(continuous_values.transform(vector), (1., 2., 3.))
        for bad in malformed_windows(vector):
            with self.subTest(row=bad), self.assertRaisesRegex(WireError, "^effect_vector_width$"):
                continuous_values.transform(bad)
        source = field_row(raw_bits=bytes((1, 0)), bit_count=9, value_str="0")
        self.assertEqual(continuous_values.source(source, True), "0")
        for bad in malformed_windows(source):
            with self.subTest(row=bad), self.assertRaisesRegex(WireError, "^effect_source_index$"):
                continuous_values.source(bad, True)

    def test_id_order_and_source_encoding_change_at_different_builds(self):
        for build in (FIRST, MIDDLE, PREFIX + "13.00", BUILD):
            for fn in (PLAY, CLIENT, STOP):
                source = rows(fn, build)
                event = decode(source, build)
                self.assertEqual(event["effect_id"], 9)
                self.assertEqual(event["source_id"], SOURCE if build == BUILD else "0")
                self.assertEqual(event["manager_net_guid"], 22)
                self.assertEqual(event["target_net_guid"], 20)
                self.assertEqual(event["stop_effect_type"], 1 if fn == STOP else None)
                self.assertFalse(event["local"])
                self.assertFalse(event["transient"])
                self.assertEqual(event["movement_time"], 1.75 if fn == STOP else 1.)
                self.assertEqual(source[0]["field_name"].split(".")[-1],
                                 ("SourceID" if build == FIRST else "EffectID") if fn == STOP else
                                 ("EffectContainer" if fn == PLAY else "EffectManagerComponent"))
                for wrong in set((FIRST, MIDDLE, BUILD)) - {build}:
                    if build == PREFIX + "13.00" and wrong == MIDDLE:
                        continue
                    with self.assertRaises(WireError):
                        decode(source, wrong)
        with self.assertRaises(WireError):
            decode(rows(), PREFIX + "13.14")

    def test_absent_type_and_time_are_not_zero(self):
        bare = decode(rows(STOP, code=False)[:-1])
        self.assertIsNone(bare["stop_effect_type"])
        self.assertIsNone(bare["movement_time"])
        present = rows(STOP)
        item(present, "StopMovementTime").update(raw_bits=struct.pack("<f", -1.))
        self.assertEqual(decode(present)["movement_time"], -1.)

    def test_context_is_a_child_of_the_item(self):
        event = decode()
        self.assertEqual((event["context_net_guid"], event["context_path"], event["context_outer_net_guid"]),
                         (62, "ReloadState", 60))
        self.assertEqual(event["container_path"], "FXC_Test_Reload_C")
        self.assertEqual(event["container_net_guid"], 41)
        self.assertEqual(event["floats"], {"FXC.TimedStateDuration": .75})
        self.assertEqual(event["vectors"], {"FXC.FinalLocation": (.25, -9., 11.5)})
        self.assertEqual(event["objects"], {"FXC.EffectContext": 62})
        self.assertEqual(event["attach_socket"], "Head")
        client = decode(rows(CLIENT))
        self.assertEqual(client["context_path"], "ReadyingState")
        self.assertEqual(client["target_net_guid"], 20)
        self.assertEqual(client["context_outer_net_guid"], 60)
        self.assertEqual(client["manager_net_guid"], 22)

    def test_incomplete_or_mismatched_declarations(self):
        for fn, path, indices in [(PLAY, CNC, [0]), (CLIENT, GUN_CACHE, [1]), (STOP, CNC, [2]),
                                  (PLAY, BASE + ":" + PLAY, SLOTS), (CLIENT, ARGS, declarations()[ARGS]),
                                  (STOP, BASE + ":" + STOP, declarations()[BASE + ":" + STOP])]:
            source = rows(fn)
            for h in indices:
                decl = declarations()
                name, crc = decl[path][h]
                decl[path][h] = (name, crc ^ 1)
                with self.subTest(fn=fn, handle=h), self.assertRaises(WireError):
                    decode(source, decl=decl)
        decl = declarations()
        del decl[TAGS][201]
        with self.assertRaises(WireError):
            decode(decl=decl)

    def test_ammo_tag_is_a_float_outside_the_fxc_namespace(self):
        decl = declarations()
        decl[TAGS][203] = ("FiringState.AmmoRemaining", 0)
        source = rows(context=60)
        raw, width = packed_pair(3, 203, struct.pack("<f", 40.))
        item(source, "FloatValues").update(raw_bits=raw, bit_count=width)
        event = decode(source, decl=decl)
        self.assertEqual(event["floats"], {"FiringState.AmmoRemaining": 40.})
        self.assertEqual(event["context_net_guid"], 60)
        self.assertIsNone(event["context_outer_net_guid"])
        decl[TAGS][201] = ("FiringState.AmmoRemaining", 0)
        with self.assertRaises(WireError):
            decode(source, decl=decl)

    def test_spliced_duplicate_missing_reversed_or_wrong_function(self):
        for fn in (PLAY, CLIENT, STOP):
            source = rows(fn)
            missing = [r for r in source if not r["field_name"].endswith(".bTransient")]
            for bad in (source[1:], source + source[-1:], list(reversed(source)), missing):
                with self.subTest(fn=fn), self.assertRaises(WireError):
                    decode(bad)
            for key in ("time_ms", "packet_id", "channel_index", "actor_net_guid", "handle", "compatible_checksum"):
                bad = copy.deepcopy(source)
                bad[1][key] += 1
                with self.subTest(key=key), self.assertRaises(WireError):
                    decode(bad)
            for change in ({"object_net_guid": 44}, {"group_path": "Other"}, {"field_name": fn + ".Unknown"}):
                bad = copy.deepcopy(source)
                bad[-1].update(change)
                with self.assertRaises(WireError):
                    decode(bad)
        reader = wire.Decoder(BUILD, declarations(), REG, wire.Actors(actors()))
        source = list(enumerate(rows()))
        source[2] = (100, source[2][1])
        with self.assertRaises(WireError):
            reader.decode(source)

    def test_parameters_reason_and_short_circuit_order(self):
        for fn in (PLAY, CLIENT, STOP):
            for key in wire.COORDINATES:
                for index in (1, -1):
                    source = rows(fn)
                    source[index][key] = "changed"
                    with self.subTest(fn=fn, key=key, index=index):
                        with self.assertRaisesRegex(WireError, "^effect_parameter$"):
                            decode(source)
        late = rows()
        late[1]["time_ms"] += 1
        del late[1]["handle"]
        first = rows()
        first[0]["time_ms"] = float("nan")
        del first[0]["object_net_guid"]
        for source in (late, first):
            with self.assertRaisesRegex(WireError, "^effect_parameter$"):
                decode(source)

    def test_split_calls_boundaries_and_missing_names(self):
        head = PLAY + ".EffectContainer"
        source = [
            (0, {"field_name": PLAY + ".a"}), (1, {"field_name": PLAY + ".b"}),
            (2, {"field_name": head}), (3, {"field_name": PLAY + ".b"}),
            (4, {"field_name": STOP + ".a"}), (6, {"field_name": STOP + ".b"}),
            (7, {"field_name": None}), (8, {"field_name": ""}),
            (9, {"field_name": PLAY + ".c"}),
        ]
        self.assertEqual(list(wire.split_calls(source, {head})),
                         [source[:2], source[2:4], source[4:5], source[5:6], source[6:8], source[8:9]])
        heads = [(0, {"field_name": head}), (1, {"field_name": head}), (2, {"field_name": PLAY + ".x"})]
        self.assertEqual(list(wire.split_calls(heads, {head})), [heads[:1], heads[1:]])

    def test_nonminimal_wrong_tag_nonfinite_and_typed_array_disagreement(self):
        for key, change in (
            ("ObjectValues", dict(raw_bits=b"\3\0" + rows()[4]["raw_bits"][1:], bit_count=104)),
            ("ObjectValues", dict(value_str='[{"tag":201,"value":true}]')),
            ("ObjectValues", dict(value_str='[{"tag":201,"value":60}]')),
            ("FloatValues", dict(value_str='[{"tag":203,"value":0.5}]')),
            ("VectorValues", dict(value_str='[{"tag":207,"value":{"x":0.25,"y":-9.0,"z":11}}]')),
            ("Translation", dict(value_str="(0,0,1)")),
            ("EffectContainer", dict(value_i64=40)),
            ("EffectID", dict(value_i64=4)),
            ("bLocalEffect", dict(value_bool=True)),
            ("StartMovementTime", dict(value_f64=.5)),
        ):
            source = rows()
            item(source, key).update(change)
            with self.subTest(key=key), self.assertRaises(WireError):
                decode(source)
        for key, args in (("ObjectValues", (11, 202, packed(62))), ("ObjectValues", (12, 201, packed(62))),
                          ("FloatValues", (3, 203, struct.pack("<f", float("inf")))),
                          ("VectorValues", (7, 207, struct.pack("<ddd", 0., float("nan"), 0.)))):
            source = rows()
            raw, width = packed_pair(*args)
            item(source, key).update(raw_bits=raw, bit_count=width)
            with self.assertRaises(WireError):
                decode(source)

    def test_bad_windows_signed_id_padding_and_stop_code(self):
        for fn in (PLAY, CLIENT, STOP):
            source = rows(fn)
            for i in range(len(source)):
                bad = copy.deepcopy(source)
                bad[i]["bit_count"] -= 1
                with self.subTest(name=source[i]["field_name"]), self.assertRaises(WireError):
                    decode(bad)
                bad[i].update(bit_count=source[i]["bit_count"] + 8, raw_bits=source[i]["raw_bits"] + b"\0")
                with self.assertRaises(WireError):
                    decode(bad)
        for name, raw in (("bTransient", b"\x02"), ("StopEffectType", b"\x00"),
                          ("StopEffectType", b"\x02"), ("StopEffectType", b"\x05"),
                          ("EffectID", bytes(8)), ("EffectID", struct.pack("<q", -2)),
                          ("StopMovementTime", struct.pack("<f", float("nan")))):
            source = rows(STOP)
            item(source, name).update(raw_bits=raw)
            with self.assertRaises(WireError):
                decode(source)

    def test_source_name_length_nul_number_spelling_and_high_bits(self):
        original, width = fname(SOURCE)
        for i in (0, 1, 33, width - 33, width - 32, width - 1, width):
            raw = bytearray(original)
            raw[i // 8] ^= 1 << (i % 8)
            source = rows(STOP)
            item(source, "SourceID").update(raw_bits=bytes(raw))
            with self.assertRaises(WireError):
                decode(source)
        for raw in (b"\x03\0", b"\1\2", b"\0\0"):
            source = rows(STOP, FIRST)
            item(source, "SourceID").update(raw_bits=raw)
            with self.assertRaises(WireError):
                decode(source, FIRST)

    def test_indexed_socket_is_not_the_effect_id_source(self):
        source = rows()
        raw, width = BitWriter().write(1, 1).packed(101).to_bytes()
        socket = item(source, "AttachSocket")
        socket.update(raw_bits=raw, bit_count=width, value_str="101")
        self.assertEqual(decode(source)["attach_socket"], "101")
        socket.update(value_str="0")
        with self.assertRaises(WireError):
            decode(source)

    def test_effect_manager_cannot_alias_target_or_client_actor(self):
        for fn in (PLAY, STOP, CLIENT):
            for guid in ((20, 60) if fn == CLIENT else (20,)):
                source = rows(fn)
                if fn == CLIENT:
                    item(source, "EffectManagerComponent")["raw_bits"] = packed(guid)
                else:
                    source = [row | {"object_net_guid": guid} for row in source]
                with self.subTest(fn=fn, guid=guid), self.assertRaises(WireError):
                    decode(source, registry=REG | {guid: ("EffectManager", 20)})

    def test_actor_manager_and_asset_identity(self):
        for guid, replace in ((22, ("EffectManager", 24)), (22, ("Other", 20)),
                              (41, ("FXC_Unknown_C", 43)), (43, (REG[43][0], 24))):
            with self.assertRaises(WireError):
                decode(registry={**REG, guid: replace})
        for change in ({"packet_id": 11}, {"time_ms": 101}, {"channel_index": 4}):
            events = actors()
            events[0].update(change)
            with self.assertRaises(WireError):
                decode(events=events)
        with self.assertRaises(WireError):
            decode(rows(CLIENT), registry={**REG, 64: ("ReadyingState", 80)})
        with self.assertRaises(WireError):
            decode(rows(CLIENT), events=actors()[:2])
        with self.assertRaises(WireError):
            decode(rows(CLIENT), events=[*actors(), dict(actors()[2], event="close", packet_id=9)])


class SignedZeroTests(unittest.TestCase):
    @staticmethod
    def float_play(raw, token):
        source = rows()
        bits, count = packed_pair(3, 203, struct.pack("<f", raw))
        item(source, "FloatValues").update(
            raw_bits=bits, bit_count=count, value_str='[{"tag":203,"value":%s}]' % token)
        return source

    @staticmethod
    def vector_play(x, token):
        source = rows()
        bits, count = packed_pair(7, 207, struct.pack("<ddd", x, -9., 11.5))
        item(source, "VectorValues").update(
            raw_bits=bits, bit_count=count,
            value_str='[{"tag":207,"value":{"x":%s,"y":-9,"z":11.5}}]' % token)
        return source

    def test_json_negative_zero_keeps_the_raw_sign(self):
        for play in (self.float_play, self.vector_play):
            for raw, token in ((0., "-0"), (-0., "0")):
                with self.subTest(kind=play.__name__, raw=raw, token=token):
                    with self.assertRaisesRegex(WireError, "effect_values_text"):
                        decode(play(raw, token))
        scalar = decode(self.float_play(-0., "-0"))["floats"]["FXC.TimedStateDuration"]
        vector = decode(self.vector_play(-0., "-0"))["vectors"]["FXC.FinalLocation"]
        self.assertEqual(struct.pack("<2d", scalar, vector[0]), struct.pack("<2d", -0., -0.))

    def test_scalar_and_transform_text_reject_signed_zero_mismatch(self):
        for raw, typed in ((-0.0, 0.0), (0.0, -0.0)):
            with self.subTest(raw=raw, typed=typed), self.assertRaises(WireError):
                row = field_row(raw_bits=struct.pack("<f", raw), bit_count=32, value_f64=typed)
                continuous_values.scalar(row, "<f", "value_f64")
        for raw, typed in ((-0.0, -0.0), (-0.0, None)):
            with self.subTest(raw=raw, typed=typed):
                row = field_row(raw_bits=struct.pack("<f", raw), bit_count=32, value_f64=typed)
                self.assertEqual(struct.pack("<d", continuous_values.scalar(row, "<f", "value_f64")),
                                 struct.pack("<d", -0.0))
        with self.subTest("vector mismatch"), self.assertRaises(WireError):
            continuous_values.checked_vector(field_row(value_str="(-0,0,0)"), (0.0, 0.0, 0.0))
        row = field_row(value_str="(-0,0,0)")
        self.assertEqual(struct.pack("<d", continuous_values.checked_vector(row, (-0.0, 0.0, 0.0))[0]),
                         struct.pack("<d", -0.0))
        with self.subTest("vector arity"), self.assertRaises(WireError):
            continuous_values.checked_vector(field_row(value_str="(0,0)"), (0.0, 0.0, 0.0))
        self.assertEqual(continuous_values.checked_vector(field_row(), (0.0, 0.0, 0.0)),
                         (0.0, 0.0, 0.0))


INVENTORY = "/Script/ShooterGame.AresInventory"
MACHINE = "/Script/ShooterGame.EquippableStateMachineComponent"
AMMO = "/Script/ShooterGame.AmmoComponent"
EQUIPMENT = {
    INVENTORY: {21: ("NewCurrentEquippable", 3387035138)}, GUN: {11: ("Owner", 1022089157)},
    MACHINE: {2: ("CurrentState", 4056670932)}, AMMO: {2: ("AuthResourceAmount", 4065072363)},
}
MORE = {28: ("InventoryComponent", 20), 66: ("EquippableStateMachine", 60),
        68: ("IdleState", 60), 70: ("InactiveState", 60),
        72: ("MagazineAmmo", 60), 74: ("ReserveAmmo", 60)}


def put(group, value, tm=50, packet=5, *, obj=None):
    (handle, (name, crc)), = EQUIPMENT[group].items()
    raw = struct.pack("<i", value) if group == AMMO else packed(value)
    inventory = group == INVENTORY
    return field_row(group_path=group, field_name=name, handle=handle, compatible_checksum=crc,
                     time_ms=tm, packet_id=packet, channel_index=3 if inventory else 4,
                     actor_net_guid=20 if inventory else 60, object_net_guid=obj,
                     bit_count=len(raw) * 8, raw_bits=raw, value_i64=value)


def begin():
    return [put(GUN, 20), put(INVENTORY, 60, obj=28),
            put(AMMO, 2, obj=72), put(AMMO, 28, obj=74)]


def move_rounds(reserve=18):
    return [put(AMMO, 12, 500, 17, obj=72), put(AMMO, reserve, 500, 17, obj=74)]


def enter():
    return put(MACHINE, 62, 100, 12, obj=66)


def finish(state=68):
    return put(MACHINE, state, 850, 22, obj=66)


def stop(**kwargs):
    return rows(STOP, packet=20, tm=850, **kwargs)


def fixture(root, fields, *, declared=None, registry=None, events=None, deaths=()):
    src = root / "export"
    src.mkdir()
    if declared is None:
        declared = declarations() | EQUIPMENT
    groups = [dict(path=k, fields=[dict(handle=i, name=name, compatible_checksum=crc)
                                  for i, (name, crc) in v.items()]) for k, v in declared.items()]
    (src / "manifest.json").write_text(json.dumps(dict(replay_build=BUILD, net_field_export_groups=groups)),
                                      encoding="utf-8")
    pq.write_table(pa.Table.from_pylist(fields, schema=FIELD_SCHEMA), src / "fields.parquet")
    pq.write_table(pa.Table.from_pylist(events or actors()), src / "actors.parquet")
    event_schema = pa.schema([("group", pa.string()), ("time1", pa.uint32()),
                              ("word0", pa.uint32()), ("word1", pa.uint32())])
    pq.write_table(pa.Table.from_pylist(list(deaths), schema=event_schema), src / "events.parquet")
    ids = REG | MORE if registry is None else registry
    pq.write_table(pa.Table.from_pylist([dict(net_guid=i, path=s, outer_net_guid=o) for i, (s, o) in ids.items()]),
                   src / "net_guids.parquet")
    return src


def load(path, key):
    return [json.loads(line) for line in (path / (key + ".ndjson")).read_text(encoding="utf-8").splitlines()]


class ReportTests(TempDirTestCase):
    def test_selected_window_requires_binary_data(self):
        self.assert_rejects_nonbinary_window(tool.extract, fixture(self.tmp(), rows()))

    def report(self, fields, **kwargs):
        root = self.tmp()
        out = root / "report"
        result = tool.extract(fixture(root, fields, **kwargs), out)
        self.assertEqual(result["input_sha256_before"], result["input_sha256_after"])
        self.assertEqual(set(result["input_sha256_after"]),
                         {"actors.parquet", "manifest.json", "net_guids.parquet", "fields.parquet", "events.parquet"})
        return (result, *(load(out, key) for key in ("commands", "links", "writes", "reloads")))

    def test_exact_state_and_both_ammo_writes_precede_idle(self):
        play = rows()
        fields = [*begin(), *play, enter(), *move_rounds(), *stop(code=False), finish()]
        report, calls, (link,), writes, (reload,) = self.report(fields)
        self.assertEqual(report["counts"]["calls"], 2)
        self.assertEqual(report["counts"]["single_stop"], 1)
        self.assertEqual(report["counts"]["state_matches"], 1)
        self.assertEqual(report["counts"]["reload_transfers"], 1)
        self.assertEqual(report["counts"]["rejected"], 0)
        self.assertEqual(link["play_row_ordinal"], 4)
        self.assertEqual(link["stop_row_ordinals"], [7 + len(play)])
        self.assertEqual(link["observed_ms"], 750)
        self.assertEqual(link["movement_seconds"], .75)
        self.assertIsNotNone(link["state"])
        self.assertEqual(link["state"]["current_row_ordinal"], 4 + len(play))
        self.assertEqual(link["state"]["next_row_ordinal"], len(fields) - 1)
        self.assertEqual(link["state"]["next_path"], "IdleState")
        self.assertEqual(calls[0]["identity"]["actor_net_guid"], 20)
        self.assertEqual(calls[0]["event"]["effect_id"], 9)
        self.assertEqual(calls[0]["parameters"][1]["physical_row_ordinal"], 5)
        self.assertEqual(calls[0]["parameters"][1]["raw_bits_hex"], "00")
        self.assertEqual(len(writes), 8)
        self.assertEqual(writes[-1]["raw_bits_hex"], packed(68).hex())
        self.assertEqual(reload["item_net_guid"], 60)
        self.assertEqual(reload["actor_net_guid"], 20)
        self.assertEqual(reload["play_row_ordinal"], 4)
        self.assertIsNone(reload["stop_effect_type"])
        self.assertEqual(reload["end_basis"], "state_and_stop")
        self.assertEqual(reload["next_path"], "IdleState")
        self.assertEqual(reload["owner_row_ordinal"], 0)
        self.assertEqual(reload["equipment_row_ordinal"], 1)
        self.assertEqual(reload["equipment_change_row_ordinals"], [])
        self.assertEqual(reload["transfers"], [{"time_ms": 500, "rounds": 10,
                                               "magazine_rows": [2, 5 + len(play)],
                                               "reserve_rows": [3, 6 + len(play)]}])

    def test_explicit_stop_can_follow_an_ammo_transfer(self):
        fields = [*begin(), *rows(), enter(), *move_rounds(), *stop(),
                  put(INVENTORY, 80, 850, 21, obj=28), finish(70)]
        result, _, (link,), _, (reload,) = self.report(fields)
        self.assertEqual(result["counts"]["explicit_stop_type"], 1)
        self.assertEqual(link["state"]["next_path"], "InactiveState")
        self.assertEqual(reload["stop_effect_type"], 1)
        self.assertEqual(reload["equipment_change_row_ordinals"], [len(fields) - 2])
        self.assertEqual(reload["transfers"][0]["rounds"], 10)

    def test_direct_gun_context_compares_prior_ammo_even_on_a_refill(self):
        decl = declarations() | EQUIPMENT
        decl[TAGS][203] = ("FiringState.AmmoRemaining", 0)
        registry = REG | MORE | {76: ("FiringState", 60)}
        source = rows(context=60)
        raw, width = packed_pair(3, 203, struct.pack("<f", 2.))
        item(source, "FloatValues").update(raw_bits=raw, bit_count=width)
        for amount in (1, 39):
            fields = [*begin(), *source, put(MACHINE, 76, 100, 11, obj=66), put(AMMO, amount, 100, 11, obj=72)]
            _, _, (link,), _, _ = self.report(fields, declared=decl, registry=registry)
            self.assertIsNone(link["state"])
            ammo = link["magazine"]
            self.assertEqual(ammo["item_net_guid"], 60)
            self.assertEqual(ammo["prior_row_ordinal"], 2)
            self.assertEqual(ammo["prior_amount"], 2)
            self.assertTrue(ammo["matches_reported"])
            self.assertEqual(ammo["same_tick_row_ordinal"], len(fields) - 1)
            self.assertEqual(ammo["same_tick_amount"], amount)
            self.assertEqual(ammo["firing_state_row_ordinal"], len(fields) - 2)
        fields[-1]["time_ms"] += 1
        _, _, (link,), _, _ = self.report(fields, declared=decl, registry=registry)
        self.assertIsNone(link["magazine"]["same_tick_row_ordinal"])
        fields[1] = put(INVENTORY, 80, obj=28)
        _, _, (link,), _, _ = self.report(fields, declared=decl, registry=registry)
        self.assertIsNone(link["magazine"])

    def test_lightning_gun_tracks_initial_balance_increments_and_same_owner_deaths(self):
        root = self.tmp()
        out = root / "report"
        deaths = [dict(group="roundStarted", time1=991, word0=20, word1=24),
                  dict(group="characterDeath", time1=992, word0=24, word1=20),
                  dict(group="characterDeath", time1=993, word0=24, word1=60),
                  dict(group="characterDeath", time1=992, word0=20, word1=24),
                  dict(group="characterDeath", time1=1001, word0=20, word1=24)]
        events = actors()
        events[2]["class_path"] = BEAM
        decl = declarations() | EQUIPMENT | {BEAM: EQUIPMENT[GUN]}
        registry = REG | MORE | {76: ("FiringState", 60)}
        start = begin()
        start[0]["group_path"] = BEAM
        start[2] = put(AMMO, 40, obj=72)
        fields = [*start, put(AMMO, 38, 500, 10, obj=72), put(AMMO, 39, 550, 11, obj=72),
                  put(MACHINE, 76, 750, 12, obj=66), put(AMMO, 20, 950, 14, obj=72),
                  put(AMMO, 39, 1000, 15, obj=72)]
        src = fixture(root, fields, events=events, declared=decl, deaths=deaths, registry=registry)
        result = tool.extract(src, out)
        self.assertEqual(result["counts"]["beam_increases_over_one"], 1)
        first, _, gain, spent, jump = load(out, "beam")
        self.assertEqual(first["amount"], 40)
        self.assertIsNone(first["change"])
        self.assertEqual(gain["change"], 1)
        self.assertEqual(spent["change"], -19)
        self.assertEqual(jump["change"], 19)
        self.assertEqual(jump["prior_row_ordinal"], 7)
        self.assertEqual(jump["current_row_ordinal"], 8)
        self.assertEqual(jump["state_row_ordinal"], 6)
        self.assertEqual(jump["state_path"], "FiringState")
        self.assertEqual(jump["owner_net_guid"], 20)
        self.assertTrue(jump["equipped"])
        self.assertEqual(jump["kill_events"], [{"event_row_ordinal": 3, "victim_net_guid": 24,
                                                "time_ms": 992, "elapsed_ms": 8}])

    def test_state_and_stop_with_disagreeing_times_do_not_close_an_ammo_window(self):
        later = dict(finish(), time_ms=854)
        _, _, _, _, (entry,) = self.report([*begin(), *rows(), enter(), *move_rounds(), *stop(), later])
        self.assertEqual(entry["end_basis"], "different_ticks")
        self.assertIsNone(entry["through_time_ms"])
        self.assertIsNone(entry["transfers"])

    def test_client_route_joins_the_manager_even_when_the_gun_is_the_rpc_actor(self):
        src = rows(CLIENT)
        state = put(MACHINE, 64, 100, 12, obj=66)
        _, calls, (link,), _, reloads = self.report([*begin(), *src, state, *stop(code=False)])
        self.assertEqual(calls[0]["identity"]["actor_net_guid"], 60)
        self.assertEqual(calls[0]["event"]["target_net_guid"], 20)
        self.assertEqual(link["stop_row_ordinals"], [5 + len(src)])
        self.assertEqual(link["state"]["current_row_ordinal"], 4 + len(src))
        self.assertEqual(reloads, [])

    def test_wrong_manager_flags_before_play_and_other_id_do_not_close(self):
        transient = stop()
        item(transient, "bTransient").update(raw_bits=b"\1")
        for first, last in ((rows(), stop(actor=24)), (rows(), stop(ident=8)), (rows(), transient),
                            (stop(), rows()), (rows(), rows(STOP, tm=90)), (rows(), rows(STOP, packet=9))):
            result, _, links, _, _ = self.report(first + last)
            self.assertEqual(result["counts"]["unmatched_stops"], 1)
            self.assertEqual({r["status"] for r in links}, {"unmatched_stop", "unmatched_play"})
            self.assertTrue(all(r["observed_ms"] is None for r in links))

    def test_repeated_stops_and_reused_play_ids_are_preserved_without_an_end_time(self):
        source = rows() + stop() + stop()
        result, calls, (link,), _, _ = self.report(source)
        self.assertEqual(len(calls), 3)
        self.assertEqual(result["counts"]["repeated_stops"], 1)
        self.assertEqual(link["stop_row_ordinals"], [len(rows()), len(rows()) + len(stop())])
        self.assertIsNone(link["observed_ms"])
        self.assertIsNone(link["movement_seconds"])
        result, calls, links, _, _ = self.report(rows() + rows() + stop())
        self.assertEqual(result["counts"]["ambiguous_plays"], 2)
        self.assertEqual(result["counts"]["unmatched_stops"], 1)
        self.assertEqual(len(calls), 3)
        self.assertEqual(len(links), 3)
        self.assertTrue(all(r["observed_ms"] is None for r in links))

    def test_unmatched_state_and_stop_only_do_not_invent_the_other_boundary(self):
        _, _, _, _, (state_only,) = self.report([*begin(), enter(), *move_rounds(), finish()])
        self.assertIsNone(state_only["play_row_ordinal"])
        self.assertEqual(state_only["end_basis"], "state")
        self.assertIsNone(state_only["stop_effect_type"])
        _, _, _, _, (no_end,) = self.report([*begin(), enter(), *move_rounds()])
        self.assertEqual(no_end["end_basis"], "open")
        self.assertIsNone(no_end["transfers"])
        _, _, _, _, (fx,) = self.report([*begin(), *rows(), enter(), *stop()])
        self.assertEqual(fx["end_basis"], "stop")
        self.assertIsNone(fx["next_row_ordinal"])
        self.assertEqual(fx["stop_effect_type"], 1)

    def test_context_and_state_must_match_by_guid_time_owner_and_inventory(self):
        for start in (dict(value_i64=64, raw_bits=packed(64)), dict(time_ms=101),
                      dict(time_ms=99)):
            state = dict(enter(), **start)
            _, _, (link,), _, _ = self.report([*begin(), *rows(), state, *stop()])
            self.assertIsNone(link["state"])
        for extra in (put(GUN, 24), put(INVENTORY, 80, obj=28)):
            _, _, _, _, (reload,) = self.report([*begin(), extra, *rows(), enter(), *stop()])
            self.assertIsNone(reload["play_row_ordinal"])
        # A different owner can have a valid inventory write for that same item.
        other = dict(put(INVENTORY, 60, obj=30), actor_net_guid=24, channel_index=5)
        registry = REG | MORE | {30: ("InventoryComponent", 24)}
        fields = [*begin(), put(GUN, 24), other, *rows(), enter(), *stop()]
        _, _, (link,), _, (entry,) = self.report(fields, registry=registry)
        self.assertIsNone(link["state"])
        self.assertIsNone(entry["play_row_ordinal"])
        _, _, (link,), _, _ = self.report([*begin(), *rows(), enter(), enter(), *stop()])
        self.assertIsNone(link["state"])

    def test_transfer_requires_both_prior_amounts_and_equal_opposite_same_packet_changes(self):
        writes = move_rounds()
        for changes in (writes[:1], move_rounds(19),
                        [writes[0], dict(writes[1], packet_id=18)],
                        [writes[0], dict(writes[1], time_ms=501)],
                        [dict(writes[0], time_ms=860), dict(writes[1], time_ms=860)]):
            _, _, _, _, (event,) = self.report([*begin(), enter(), *changes, finish()])
            self.assertEqual(event["transfers"], [])
        _, _, _, _, (event,) = self.report([*begin()[:3], enter(), *writes, finish()])
        self.assertEqual(event["transfers"], [])

    def test_a_packet_before_the_reload_cannot_confirm_a_transfer(self):
        earlier = [dict(row, packet_id=11) for row in move_rounds()]
        _, _, _, _, (event,) = self.report([*begin(), enter(), *earlier, finish()])
        self.assertEqual(event["transfers"], [])

    def test_equipment_coordinates_reject_numeric_aliases_and_self_references(self):
        from reload_evidence import Equipment
        for record in (*begin(), enter()):
            for field, (bad,) in rpc_key_aliases([record]):
                with self.subTest(name=record["field_name"], field=field):
                    decoder = wire.Decoder(BUILD, EQUIPMENT, MORE, wire.Actors(actors()))
                    witness = Equipment(decoder).observe(8, bad)
                    self.assertNotEqual(witness["status"], "decoded")
                    self.assertIsNone(witness["value"])
            obj = record["object_net_guid"]
            if obj:
                actor = record["actor_net_guid"]
                decoder = wire.Decoder(BUILD, EQUIPMENT, MORE | {actor: MORE[obj]}, wire.Actors(actors()))
                with self.subTest(name=record["field_name"], obj=obj):
                    witness = Equipment(decoder).observe(8, record | {"object_net_guid": actor})
                    self.assertIsNone(witness["value"])

    def test_conflicting_equipment_projections_invalidate_the_preceding_observation(self):
        for i, write in enumerate(begin()):
            with self.subTest(i=i):
                bad = dict(write, value_bool=False)
                data = [*begin(), bad, *rows(), enter(), *move_rounds(), *stop(), finish()]
                summary, _, _, writes, (event,) = self.report(data)
                self.assertEqual(summary["counts"]["rejected_writes"], 1)
                self.assertIsNone(writes[4]["value"])
                if i < 2:
                    self.assertIsNone(event["play_row_ordinal"])
                else:
                    self.assertEqual(event["transfers"], [])

    def test_invalid_death_group_labels_cannot_hide_beam_evidence(self):
        for values in ([b"characterDeath"], []):
            root = self.tmp()
            source = fixture(root, begin())
            table = pa.table({"group": pa.array(values, pa.binary()), "time1": [100] * len(values),
                              "word0": [20] * len(values), "word1": [24] * len(values)})
            pq.write_table(table, source / "events.parquet")
            with self.subTest(values=values):
                with self.assertRaisesRegex(ValueError, "group"):
                    tool.extract(source, root / "out")
                self.assertFalse((root / "out").exists())

    def test_noninteger_death_keys_cannot_match_a_beam_owner(self):
        for key in ("time1", "word0", "word1"):
            root = self.tmp()
            source = fixture(root, begin())
            data = dict(group="characterDeath", time1=100, word0=20, word1=24)
            data[key] = float(data[key])
            pq.write_table(pa.Table.from_pylist([data]), source / "events.parquet")
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, key):
                tool.extract(source, root / "out")
            self.assertFalse((root / "out").exists())

    def test_bad_equipment_or_ammo_invalidates_evidence_and_keeps_raw(self):
        for i in range(4):
            bad = dict(begin()[i], bit_count=3, raw_bits=b"\x05")
            src = [*begin(), bad, *rows(), enter(), *move_rounds(), *stop(), finish()]
            summary, _, _, writes, (event,) = self.report(src)
            self.assertGreater(summary["counts"]["rejected_writes"], 0)
            self.assertEqual(writes[4]["raw_bits_hex"], "05")
            self.assertIsNone(writes[4]["value"])
            if i < 2:
                self.assertIsNone(event["play_row_ordinal"])
            else:
                self.assertEqual(event["transfers"], [])

    def test_failed_command_write_closes_the_reader(self):
        src = fixture(self.tmp(), rows() + stop())
        with self.assert_failed_write_closes_readers(tool, "commands.ndjson") as out:
            tool.extract(src, out)

    def test_only_differing_coordinates_are_repeated_in_parameter_windows(self):
        invalid = stop()
        invalid[1]["packet_id"] += 1
        _, (play, ending), *_ = self.report([*rows(), *invalid])
        self.assertEqual([play["status"], ending["status"]], ["decoded", "effect_parameter"])
        self.assertFalse(any(play["identity"].keys() & p.keys() for p in play["parameters"]))
        change = ending["parameters"][1]
        self.assertEqual(ending["identity"].keys() & change.keys(), {"packet_id"})
        self.assertEqual(change["packet_id"], invalid[1]["packet_id"])

    def test_bad_call_is_recorded_and_fails_the_cli(self):
        root = self.tmp()
        invalid = stop()
        item(invalid, "StopEffectType").update(raw_bits=b"\x02")
        export = fixture(root, [*rows(), *invalid])
        out = root / "out"
        rc, _, _ = run_cli(tool.main, "--export-dir", export, "--out-dir", out)
        self.assertEqual(rc, 1)
        play, ending = load(out, "commands")
        self.assertEqual(play["status"], "decoded")
        self.assertIsNone(ending["event"])
        self.assertEqual(ending["parameters"][4]["raw_bits_hex"], "02")
        self.assertEqual(load(out, "links")[0]["status"], "unmatched_play")
        self.assertFalse(any(root.glob(".continuous-*")))

    def test_malformed_manifest_is_rejected(self):
        self.assert_rejects_bad_manifest(tool.extract, fixture(self.tmp(), rows() + stop()))
