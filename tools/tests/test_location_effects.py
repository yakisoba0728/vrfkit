"""Synthetic replay effect RPCs, distinct from effect-manager plays."""
from __future__ import annotations

import copy
import json
import math
import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import location_effects as loc
from movement_evidence import Actors
from wire_bits import WireError
from wire_fixtures import BitWriter, array, field_row, malformed_windows, packed

BASE = "/Script/ShooterGame.ReplayEffectComponent"
CNC = BASE + "_ClassNetCache"
PLAY = "ReplayPlayContinuousEffectAtLocation"
STOP = "ReplayStopContinuousEffectAtLocation"
TAGS = "NetworkGameplayTagNodeIndex"
SOURCE = "DedicatedServerWorldSourceID"
PREFIX = "++Ares-Core+release-"
FIRST, MIDDLE, LAST = (PREFIX + k for k in ("12.04", "12.05", "13.01"))
PC = "/Game/Characters/Breach/Breach_PC.Breach_PC_C"
PS = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
GUN = "/Game/Equippables/Guns/Rifles/AK/AssaultRifle_AK.AssaultRifle_AK_C"
REPLAY = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C"
JANUS = "/Game/Characters/_Core/BaseJanusController.BaseJanusController_C"
REGISTRY = {
    12: ("ReplayEffect", 10),
    41: ("FXC_Test_Fire_C", 43), 43: ("/Game/Equippables/Guns/FXC_Test_Fire", None),
    45: ("WrappedNoiseEventData", 47), 47: ("Default__FiringStateComponent", 49),
    49: ("/Script/ShooterGame", None), 62: ("FiringState", 60),
}
PARAMS = {
    0: ("EffectContainer", 2464220081), 1: ("EffectID", 2251343646), 2: ("SourceID", 3053323779),
    3: ("bLocalEffect", 2037285509), 4: ("bTransient", 2529322967), 5: ("WaitOnReplicationActor", 320507500),
    6: ("FloatValues", 1776347100), 7: ("58", 2145146086), 8: ("Float", 3654548506),
    10: ("VectorValues", 303434240), 11: ("58", 359220249), 12: ("59", 364538706),
    14: ("ObjectValues", 2603685570), 15: ("58", 1012937640), 16: ("100", 2873024973),
    26: ("248", 598402184), 27: ("249", 2526428638), 28: ("AllianceFilter", 2270825073),
    29: ("StartMovementTime", 2613419017),
}
END = {0: ("EffectID", 2340855891), 1: ("SourceID", 3091751246), 2: ("bLocalEffect", 3706366729),
       3: ("bTransient", 2114604817), 4: ("StopMovementTime", 244888268)}
TITLES = {
    200: "NumProjectiles", 201: "AmmoRemaining", 202: "RandomSeed", 203: "TracerOption",
    204: "YawSwitch", 205: "BurstShotNumber", 206: "FiringState", 207: "FiringPlayerState",
    **{210 + i: "AttackVector." + str(i) for i in range(1, 16)},
}


def declared(build=LAST):
    play, stop = PARAMS.copy(), END.copy()
    if build == FIRST or build == PREFIX + "11.11":
        play[1], play[2], stop[0], stop[1] = play[2], play[1], stop[1], stop[0]
    tags = {i: ("FiringState." + name, 0) for i, name in TITLES.items()}
    tags.update({300: ("FXC.EffectContext", 0), 301: ("Gameplay.PlayPingChatMsg", 0), 302: ("248", 0)})
    return {CNC: {0: (PLAY, 351127592), 2: (STOP, 22432644)}, BASE + ":" + PLAY: play,
            BASE + ":" + STOP: stop, TAGS: tags}


def actors(build=LAST):
    return [dict(actor_net_guid=a, event="open", class_path=path, channel_index=ch, time_ms=10, packet_id=1)
            for a, ch, path in ((10, 2, JANUS if build in (FIRST, MIDDLE, PREFIX + "11.11") else REPLAY),
                                (20, 3, PC), (30, 4, PS), (60, 5, GUN))]


def values(head, pairs):
    def encoded(value):
        if head == 7:
            return struct.pack("<f", value)
        if head == 11:
            return struct.pack("<ddd", *value)
        return packed(value)

    def leaf(h, data):
        return h, 8 * len(data), data

    return array([(i, [leaf(head, packed(k)), leaf(head + 1, encoded(v))]) for i, (k, v) in enumerate(pairs)])


def rotation(x=8192, y=49152, z=0):
    bits = BitWriter()
    for v in (x, y, z):
        bits.write(bool(v), 1)
        if v:
            bits.write(v, 16)
    return bits.to_bytes()


def rows(build=LAST, *, stop=False, noise=True, amount=3, count=1, fire=True, ident=87):
    fn = STOP if stop else PLAY
    origin = dict(time_ms=104 if stop else 100, packet_id=11 if stop else 10, channel_index=2,
                  actor_net_guid=10, object_net_guid=12, group_path=CNC, handle=2 if stop else 0)
    name = SOURCE.encode() + b"\0"
    source = BitWriter().write(0, 1).write(len(name), 32).raw(name, len(name) * 8).write(0, 32).to_bytes()
    objects = [(206, 62), (207, 30)] + ([(65535, 45)] if noise else []) if fire else []
    floats = [(200, count), (205, 4)] + ([(201, amount)] if amount is not None else [])
    payload = {
        "EffectContainer": packed(41), "EffectID": struct.pack("<q", ident),
        "SourceID": source if build == LAST else (b"\1\0", 9), "bLocalEffect": (b"\0", 1),
        "bTransient": (b"\1", 1), "WaitOnReplicationActor": packed(0),
        "FloatValues": values(7, floats + [(203, 1), (202, -16896), (204, 2)] if fire else [(301, 1)]),
        "ObjectValues": values(15, objects + [(300, 20)]), "248": struct.pack("<ddd", 11.25, -15.5, 76.),
        "249": rotation(), "AllianceFilter": (b"\3", 3), "StartMovementTime": struct.pack("<f", 1.25),
        "StopMovementTime": struct.pack("<f", -1.),
    }
    if fire:
        vectors = [(211, (1, 0, 0))] + [(211 + i, (math.cos(i), math.sin(i), 0)) for i in range(1, count)]
        payload["VectorValues"] = values(11, vectors)
    result = []
    for _, (key, crc) in sorted(declared(build)[BASE + ":" + fn].items()):
        if key in payload:
            v = payload[key]
            raw, n = v if isinstance(v, tuple) else (v, len(v) * 8)
            result.append(field_row(**origin, field_name=fn + "." + key, compatible_checksum=crc,
                                    bit_count=n, raw_bits=raw))
    return result


def get(source, key):
    return next(r for r in source if r["field_name"].endswith("." + key))


def put(source, key, pair):
    raw, n = pair
    get(source, key).update(raw_bits=raw, bit_count=n)
    return source


def decode(source=None, build=LAST, *, registry=REGISTRY, events=None, decl=None, inspect=False):
    reader = loc.Decoder(build, declared(build) if decl is None else decl, registry,
                         Actors(actors(build) if events is None else events))
    read = reader.inspect if inspect else reader.decode
    return read(list(enumerate(rows(build) if source is None else source, 11)))


class LocationTests(unittest.TestCase):
    def test_play_and_stop_support_is_independent_of_syntax_and_source_order(self):
        for version in ("11.11", "12.04", "12.09", "12.10", "12.11", "13.00", "13.01"):
            build = PREFIX + version
            for stop in (False, True):
                with self.subTest(version=version, stop=stop):
                    src = rows(build, stop=stop, noise=False)
                    event, profile, actors_status = decode(src, build, inspect=True)
                    self.assertEqual(event["function"], STOP if stop else PLAY)
                    if version == "13.00" or (stop and version in ("12.10", "12.11")):
                        self.assertEqual((profile, actors_status), ("location_unmeasured_build", None))
                        with self.assertRaisesRegex(WireError, profile):
                            decode(src, build)
                    else:
                        self.assertEqual((profile, actors_status), ("measured", "verified"))
        with self.assertRaisesRegex(WireError, "list_shape"):
            decode(build=PREFIX + "11.11")

    def test_stop_requires_minus_one_even_with_a_matching_projection(self):
        src = put(rows(stop=True), "StopMovementTime", (struct.pack("<f", -2), 32))
        get(src, "StopMovementTime")["value_f64"] = -2.
        event, profile, status = decode(src, inspect=True)
        self.assertEqual((event["movement_time"], profile, status), (-2., "location_stop_clock", None))
        with self.assertRaisesRegex(WireError, "location_stop_clock"):
            decode(src)

    def test_measured_firing_ranges_do_not_silently_drop_or_clamp_new_values(self):
        tags = {200: 1, 205: 99, 201: 99, 203: 1, 202: 1 << 31, 204: 31}
        for tag, changed in ((205, 100), (201, 100), (203, 2), (204, 32), (202, (1 << 31) + 256)):
            with self.subTest(tag=tag):
                src = put(rows(), "FloatValues", values(7, (tags | {tag: changed}).items()))
                event, profile, status = decode(src, inspect=True)
                self.assertEqual(event["floats"]["FiringState." + TITLES[tag]], changed)
                self.assertEqual((profile, status), ("location_firing_range", None))
                with self.assertRaisesRegex(WireError, profile):
                    decode(src)
        shot = decode(put(rows(), "FloatValues", values(7, tags.items())))["firing"]
        self.assertEqual((shot["burst_shot_number"], shot["ammo_remaining"]), (99, 99))
        self.assertEqual(len(loc.ABILITY_GUNS), 3)

    def test_wire_references_are_separate_from_live_class_and_ability_agent_evidence(self):
        for gun in loc.ABILITY_GUNS:
            lives = actors()
            lives[3]["class_path"] = gun
            event, profile, status = decode(events=lives, inspect=True)
            self.assertEqual((profile, status), ("measured", "location_weapon"))
            self.assertEqual(event["firing_references"]["weapon_net_guid"], 60)
            agent = "Deadeye" if "Deadeye" in gun else "Sprinter"
            lives[1]["class_path"] = f"/Game/Characters/{agent}/{agent}_PC.{agent}_PC_C"
            self.assertEqual(decode(events=lives)["firing"]["weapon_class"], gun)
        for k in (1, 3):
            lives = actors()
            lives[k]["class_path"] = (PC if k == 1 else GUN).replace(
                "Breach" if k == 1 else "AssaultRifle_AK", "Unlisted")
            with self.assertRaises(WireError):
                decode(events=lives)
        event, profile, status = decode(events=actors()[:-1], inspect=True)
        self.assertEqual((profile, status), ("measured", "location_firing_actor"))
        self.assertNotIn("firing", event)
        for outer in (10, 12, 20, 30, 62):
            with self.assertRaisesRegex(WireError, "location_firing_state"):
                decode(registry=REGISTRY | {62: ("FiringState", outer)})

    def test_non_firing_list_shapes_and_opaque_tags_require_separate_admission(self):
        for drop, accepted in ((("ObjectValues",), False), (("FloatValues", "ObjectValues"), True),
                               (("AllianceFilter", "ObjectValues"), True),
                               (("AllianceFilter", "FloatValues", "ObjectValues"), False)):
            src = rows(fire=False)
            for field in drop:
                src.remove(get(src, field))
            self.assertEqual(decode(src, inspect=True)[1] == "measured", accepted)
        for obj in (0, 1, 10, 12):
            with self.assertRaisesRegex(WireError, "location_object"):
                decode(put(rows(fire=False), "ObjectValues", values(15, [(300, obj)])))
        decl = declared()
        decl[TAGS][301] = ("FXC.Unmeasured", 0)
        event, status, _ = decode(rows(fire=False), decl=decl, inspect=True)
        self.assertEqual((status, event["floats"]["FXC.Unmeasured"]), ("location_unmeasured_tag", 1))

    def test_controller_cannot_double_as_its_component(self):
        for stop in (False, True):
            source = [row | {"object_net_guid": 10} for row in rows(stop=stop)]
            with self.subTest(stop=stop), self.assertRaises(WireError):
                decode(source, registry=REGISTRY | {10: ("ReplayEffect", 10)})

    def test_a_cached_value_must_still_have_a_valid_window(self):
        reader = loc.Decoder(LAST, declared(), REGISTRY, Actors(actors()))
        reader.decode(list(enumerate(rows())))
        for key in ("FloatValues", "VectorValues", "ObjectValues"):
            for malformed in malformed_windows(get(rows(), key)):
                source = rows()
                get(source, key).update(malformed)
                with self.subTest(key=key, malformed=malformed), self.assertRaises(WireError):
                    reader.decode(list(enumerate(source)))

    def test_foreign_projections_fail_on_both_play_and_stop(self):
        for stop in (False, True):
            for row in rows(stop=stop):
                key = row["field_name"].partition(".")[2]
                source = rows(stop=stop)
                column = "value_i64" if key in ("bLocalEffect", "bTransient") else "value_bool"
                get(source, key)[column] = 0 if column == "value_i64" else False
                with self.subTest(stop=stop, key=key), self.assertRaises(WireError):
                    decode(source)

    def test_two_distinct_id_layouts_and_source_encodings(self):
        for build in (FIRST, MIDDLE, LAST):
            for stop in (False, True):
                src = rows(build, stop=stop, noise=build == LAST)
                result = decode(src, build)
                self.assertEqual(result["function"], STOP if stop else PLAY)
                self.assertEqual(result["effect_id"], 87)
                self.assertFalse(result["local"])
                self.assertTrue(result["transient"])
                self.assertEqual(result["movement_time"], -1. if stop else 1.25)
                self.assertEqual(result["source_id"], SOURCE if build == LAST else "0")
                for other in {FIRST, MIDDLE, LAST} - {build}:
                    with self.assertRaises(WireError):
                        decode(src, other)
        with self.assertRaises(WireError):
            decode(rows(), PREFIX + "99.00", events=actors())

    def test_exact_firing_references_and_omitted_ammo(self):
        x = decode()
        self.assertEqual(x["position"], (11.25, -15.5, 76.))
        self.assertEqual(x["rotation"], (45., 270., 0.))
        self.assertEqual((x["controller_open_ordinal"], x["container_net_guid"]), (0, 41))
        self.assertEqual(x["floats"]["FiringState.RandomSeed"], -16896.)
        shot = x["firing"]
        self.assertEqual((shot["character_net_guid"], shot["weapon_net_guid"], shot["player_state_net_guid"],
                          shot["state_net_guid"], shot["noise_net_guid"]), (20, 60, 30, 62, 45))
        self.assertEqual((shot["character_open_ordinal"], shot["weapon_open_ordinal"],
                          shot["player_state_open_ordinal"]), (1, 3, 2))
        self.assertEqual(shot["weapon_class"], GUN)
        self.assertEqual(shot["state_path"], "FiringState")
        self.assertEqual(shot["projectile_count"], 1)
        self.assertEqual(shot["burst_shot_number"], 4)
        self.assertEqual(shot["ammo_remaining"], 3)
        short = decode(rows(noise=False, amount=None))["firing"]
        self.assertIsNone(short["ammo_remaining"])
        self.assertIsNone(short["noise_net_guid"])
        fifteen = decode(rows(count=15))["firing"]
        self.assertEqual(fifteen["projectile_count"], 15)
        self.assertEqual(fifteen["attack_vectors"][-1], (math.cos(14), math.sin(14), 0.))

    def test_no_classification_by_actor_name_or_presence_of_a_vector(self):
        src = rows(fire=False)
        self.assertIsNone(decode(src)["firing"])
        vec = copy.deepcopy(get(rows(), "VectorValues"))
        src.insert(src.index(get(src, "ObjectValues")), vec)
        put(src, "VectorValues", values(11, [(302, (88, 0, 0))]))
        self.assertEqual(decode(src)["vectors"], {"248": (88., 0., 0.)})
        self.assertIsNone(decode(src)["firing"])
        put(src, "VectorValues", values(11, [(211, (1, 0, 0))]))
        with self.assertRaises(WireError):
            decode(src)

    def test_unrelated_function_or_wrong_parameter_slot(self):
        for key, index in ((CNC, 0), (BASE + ":" + PLAY, 7), (BASE + ":" + PLAY, 8),
                           (BASE + ":" + PLAY, 15), (BASE + ":" + PLAY, 16),
                           (BASE + ":" + PLAY, 26), (BASE + ":" + PLAY, 27)):
            table = declared()
            del table[key][index]
            with self.subTest(key=key, index=index), self.assertRaises(WireError):
                decode(decl=table)
        for key, value in (("compatible_checksum", 1), ("field_name", PLAY + ".Unknown"),
                           ("actor_net_guid", 28), ("channel_index", 6), ("object_net_guid", 38),
                           ("time_ms", 101), ("packet_id", 11), ("handle", 1), ("group_path", "Other")):
            src = rows()
            get(src, "ObjectValues")[key] = value
            with self.subTest(key=key), self.assertRaises(WireError):
                decode(src)
        src = rows()
        src[3], src[4] = src[4], src[3]
        for bad in ([], src, rows() + [rows()[-1]], rows()[:-1], rows(stop=True)[:-1]):
            with self.assertRaises(WireError):
                decode(bad)

    def test_groups_split_adjacent_calls_but_never_bridge_a_gap(self):
        for build in (LAST, FIRST):
            one, end = rows(build), rows(build, stop=True)
            data = list(enumerate(one + one + end + end))
            parts = list(loc.grouped(data, build))
            self.assertEqual([len(part) for part in parts], [len(one), len(one), 5, 5])
            data.pop(3)
            self.assertEqual(len(list(loc.grouped(data, build))), 5)
            reader = loc.Decoder(build, declared(build), REGISTRY, Actors(actors(build)))
            with self.assertRaises(WireError):
                reader.decode(data[:len(one) - 1])


    def test_rejects_a_shifted_array_a_partial_object_and_duplicate_keys(self):
        for key, value in (
            ("FloatValues", values(7, [(200, 1), (200, 1), (202, -4)])),
            ("FloatValues", values(7, [(200, 1.5), (202, -4)])),
            ("FloatValues", values(7, [(200, 1), (201, 0), (202, -4)])),
            ("FloatValues", values(7, [(200, 1), (205, -1), (202, -4)])),
            ("FloatValues", values(7, [(200, 1)])),
            ("FloatValues", values(7, [(200, 1), (202, float("nan"))])),
            ("VectorValues", values(11, [(212, (1, 0, 0))])),
            ("VectorValues", values(11, [(211, (0, 0, .5))])),
            ("VectorValues", values(11, [(211, (math.inf, 0, 1))])),
            ("VectorValues", values(11, [(211, (1, 0, 0)), (212, (0, 1, 0))])),
            ("ObjectValues", values(15, [(206, 62), (300, 20)])),
            ("ObjectValues", values(15, [(207, 30), (206, 62), (300, 20)])),
            ("ObjectValues", values(15, [(206, 62), (207, 30), (65535, 41), (300, 20)])),
            ("ObjectValues", values(15, [(206, 62), (207, 30), (301, 45), (300, 20)])),
            ("ObjectValues", values(15, [(206, 62), (207, 30), (300, 30)])),
            ("ObjectValues", values(15, [(206, 62), (207, 0), (300, 20)])),
            ("ObjectValues", values(11, [(206, (1, 0, 0))])),
            ("ObjectValues", array([(1, [(15, 16, packed(206)), (16, 8, packed(62))])])),
            ("WaitOnReplicationActor", (packed(20), 8)), ("AllianceFilter", (b"\1", 3)),
            ("bLocalEffect", (b"\1", 1)), ("bTransient", (b"\0", 1)),
            ("EffectID", (bytes(8), 64)), ("StartMovementTime", (struct.pack("<f", -1.), 32)),
        ):
            with self.subTest(key=key, value=value), self.assertRaises(WireError):
                decode(put(rows(), key, value))
        for key in ("EffectContainer", "ObjectValues", "VectorValues", "FloatValues", "249", "248", "AllianceFilter"):
            source = rows()
            source.remove(get(source, key))
            with self.subTest(missing=key), self.assertRaises(WireError):
                decode(source)

    def test_actor_lifetime_controller_and_package_identity(self):
        for i, value in ((0, {"channel_index": 3}), (0, {"class_path": PC}),
                         (1, {"packet_id": 11}), (1, {"class_path": GUN}),
                         (2, {"class_path": GUN}), (3, {"time_ms": 101}), (3, {"class_path": PC})):
            events = actors()
            events[i].update(value)
            with self.subTest(event=i, value=value), self.assertRaises(WireError):
                decode(events=events)
        for guid, value in ((12, ("ReplayEffect", 22)), (12, ("Other", 10)),
                            (41, ("Fake_C", 43)), (43, ("/Game/FXC_Test_Fire", 99)),
                            (45, ("Other", 47)), (47, ("Other", 49)), (49, ("Other", None)),
                            (49, ("/Script/ShooterGame", 47)),
                            (62, ("ReadyingState", 60)), (62, ("FiringState", 58))):
            with self.subTest(guid=guid, value=value), self.assertRaises(WireError):
                decode(registry={**REGISTRY, guid: value})
        for tag, replacement in ((200, ("FiringState.NumProjectiles", 13)), (206, ("Other", 0)),
                                 (65535, ("FXC.Component", 0)), (300, ("FXC.Object", 0))):
            decl = declared()
            decl[TAGS][tag] = replacement
            with self.subTest(tag=tag), self.assertRaises(WireError):
                decode(decl=decl)

    def test_truncation_padding_and_residual_bits_in_every_parameter(self):
        for stop in (False, True):
            for i, row in enumerate(rows(stop=stop)):
                w, b = row["bit_count"], row["raw_bits"]
                with self.subTest(fn=row["field_name"], mutation="truncate"), self.assertRaises(WireError):
                    decode(put(rows(stop=stop), row["field_name"].partition(".")[2], (b[:(w + 6) // 8], w - 1)))
                with self.subTest(fn=row["field_name"], mutation="tail"), self.assertRaises(WireError):
                    src = rows(stop=stop)
                    src[i].update(bit_count=w + 1, raw_bits=b + (b"\0" if not w % 8 else b""))
                    decode(src)
                if w % 8:
                    with self.subTest(fn=row["field_name"], mutation="padding"), self.assertRaises(WireError):
                        src = rows(stop=stop)
                        src[i].update(raw_bits=b[:-1] + bytes([b[-1] | 128]))
                        decode(src)

    def test_typed_windows_are_independent_witnesses(self):
        source = rows()
        put(source, "249", rotation(1, 2))
        get(source, "249").update(value_str="rot(0.005493164,0.010986328,0)")
        get(source, "248").update(value_str="(11.25,-15.5,76)")
        values_text = json.dumps([{"tag": 211, "value": {"x": 1, "y": 0, "z": 0}}])
        get(source, "VectorValues").update(value_str=values_text)
        self.assertEqual(decode(source)["rotation"], (360 / 65536, 720 / 65536, 0.))
        for key, field, value in (("249", "value_str", "rot(0,0,0)"), ("248", "value_str", "(11.25,-15.5,75)"),
                                  ("SourceID", "value_str", "0"), ("EffectID", "value_i64", 88),
                                  ("ObjectValues", "value_str", "[]"), ("FloatValues", "value_str", "null"),
                                  ("VectorValues", "value_str", values_text.replace("211", "212")),
                                  ("StartMovementTime", "value_f64", 1.26), ("bTransient", "value_bool", False)):
            src = copy.deepcopy(source)
            get(src, key)[field] = value
            with self.subTest(key=key), self.assertRaises(WireError):
                decode(src)

    def test_a_noncanonical_rotation_is_rejected(self):
        with self.assertRaises(WireError):
            decode(put(rows(), "249", (b"\1\0\0", 19)))
        for pair, want in ((rotation(0, 0), (0., 0., 0.)), (rotation(0, 16384), (0., 90., 0.))):
            self.assertEqual(decode(put(rows(), "249", pair))["rotation"], want)

    def test_non_firing_play_can_transmit_all_three_axes(self):
        src = put(rows(fire=False), "249", rotation(8192, 32768, 4096))
        self.assertEqual(decode(src)["rotation"], (45., 180., 22.5))
