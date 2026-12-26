"""Voice component calls, optional fields and the character halo marker."""
from __future__ import annotations

import struct
import unittest

import test_continuous_effects as fx
from movement_evidence import Actors
from wire_bits import WireError
from wire_fixtures import array, field_row, packed, rpc_key_aliases
import communication_calls as wire

ROOT = "/Game/Audio/VOComponent/"
GROUP = ROOT + "BaseVOComponent.BaseVOComponent_C:"
SOUND = ROOT + "TestVOComponent.TestVOComponent_C_ClassNetCache"
PC = fx.PC + "_ClassNetCache"
HALO_GROUP = "/Game/Characters/_Core/BasePlayerCharacter.BasePlayerCharacter_C:UpdateHalosEvent"
MAGE = "/Game/Characters/Mage/Mage_PC.Mage_PC_C"
TEAM, ALL, HALO = "TriggerVOLineToTeam", "TriggerVOLineToAll", "UpdateHalosEvent"
OLD, MID, NEW = (fx.PREFIX + n for n in ("11.06", "12.05", "13.11"))
NAME = "Play_VO_Test_BubbleDown"
PATH = "/Game/WwiseAudio/Events/VO/Characters/" + NAME
REG = {30: ("TestVOComponent", 20), 32: ("OtherVOComponent", 24),
       41: (NAME, 43), 43: (PATH, None)}
GROUP_NAME = "Group_4_2284C73E48C4CFE92376BB9EBCB23D16"
STATE_NAME = "State_5_0CB1F7E342A29E59B5B9D880FA5BEB5A"


def declarations(build=NEW):
    base = {0: ("Event", 2578340958), 1: ("Priority", 2146801015 if build == NEW else 3577416193),
            2: ("ToSelf", 733345932), 3: ("ToAllies", 1572189330)}
    k = 7 if build == OLD else 8
    seed = {OLD: 12, MID: 13, NEW: 14}[build]
    base.update({k - 2: ("QueueTimeout", 2140361407), k + 1: (GROUP_NAME, 4015796765),
                 k + 2: (STATE_NAME, 90970890), seed: ("RandomSeed", 421145256)})
    if build == NEW:
        base[12] = ("InitialDelay", 591136853)
    team = base | {k - 1: ("MustBeInRangeToStart", 1715502639), k: ("AKSwitchArray", 529631908),
                   seed - 1: ("WaitsOnAnnouncer", 277614815), seed + 1: ("WaitOnCharacter", 1088825813)}
    if build != OLD:
        team.update({5: ("ToSpecificAllies", 2029735694), seed + 3: ("SpecificAllies", 2068114329),
                     seed + 4: ("SpecificAllies", 32891797)})
    all_players = base | {4: ("ToEnemies", 58381699), k - 1: ("Must Be in Range to Start", 1691631813),
                          k: ("AkSwitchArray", 529631908)}
    return {GROUP + TEAM: team, GROUP + ALL: all_players, SOUND: {2: (TEAM, 2373596187), 1: (ALL, 1677810941)},
            PC: {0: (HALO, 30883245)}, HALO_GROUP: {0: ("CommActionEnum", 2753932650)}}


def string(key):
    label = key.encode("ascii") + b"\0" if key else b""
    value = struct.pack("<i", len(label)) + label
    return len(value) * 8, value


def switches(head=9, pairs=(("VOBubbleDownMatchState", "Tied"), ("VOBubbleDownSide", "Attacker"))):
    raw, width = array([(i, [(head, *string(group)), (head + 1, *string(state))])
                        for i, (group, state) in enumerate(pairs)])
    return width, raw


def allies(h=18, group=(20, 24)):
    raw, width = array([(i, [(h, 8, packed(value))]) for i, value in enumerate(group)])
    return width, raw


def voice(build=NEW, fn=TEAM):
    defs = declarations(build)[GROUP + fn]
    ret = []
    for _, (key, crc) in sorted(defs.items()):
        if key in (GROUP_NAME, STATE_NAME) or crc == 32891797:
            continue
        if key == "Event":
            w, r = 8, packed(41)
        elif key == "Priority":
            w, r = 3, b"\x03"
        elif key in ("QueueTimeout", "InitialDelay") or key.startswith("Must"):
            w, r = 64, struct.pack("<d", 1.25)
        elif key.endswith("SwitchArray"):
            w, r = switches(8 if build == OLD else 9) if fn == TEAM else switches(
                8 if build == OLD else 9, (("", ""),))
        elif key == "RandomSeed":
            w, r = 32, struct.pack("<I", 1732312)
        elif key == "WaitOnCharacter":
            w, r = 8, packed(32)
        elif key == "SpecificAllies":
            w, r = allies(17 if build == MID else 18)
        else:
            w, r = 1, b"\x01"
        ret.append((100 + len(ret), field_row(actor_net_guid=20, object_net_guid=30, time_ms=100, packet_id=15,
                                             channel_index=3, group_path=SOUND, field_name=fn + "." + key,
                                             handle=2 if fn == TEAM else 1, compatible_checksum=crc,
                                             bit_count=w, raw_bits=r)))
    return ret


def mutate(rows, field, **kwargs):
    return [(i, r | kwargs if r["field_name"].endswith("." + field) else r) for i, r in rows]


def omit(rows, field):
    return list(enumerate((r for _, r in rows if not r["field_name"].endswith("." + field)), 100))


def halo(action=41):
    return [(80, field_row(actor_net_guid=20, time_ms=100, packet_id=15, channel_index=3, group_path=PC,
                           handle=0, field_name=HALO if action is None else HALO + ".CommActionEnum",
                           raw_bits=b"\0\0" if action is None else bytes([action]),
                           bit_count=9 if action is None else 7,
                           compatible_checksum=None if action is None else 2753932650))]


def decode(rows, build=NEW, declared=None, reg=REG, actors=None):
    return wire.Decoder(build, declarations(build) if declared is None else declared, reg,
                        Actors(fx.actors() if actors is None else actors)).decode(rows)


class VoiceTests(unittest.TestCase):
    def test_only_the_measured_bountyhunter_team_event_uses_the_default_package(self):
        event = "Play_VO_BountyHunter_MatchS_Chat_BountyHunterSmonk"
        base = "/Game/WwiseAudio/Events/Default_Work_Unit/"
        actor = "/Game/Characters/BountyHunter/BountyHunter_PC.BountyHunter_PC_C"

        def request(version="13.11", cls=actor, label="AudBountyHunterVOComponent", name=event,
                    package=base + event, fn=TEAM, outer=None):
            group = ROOT + label + "." + label + "_C_ClassNetCache"
            rows = [(i, {**r, "group_path": group}) for i, r in voice(fn=fn)]
            dec = declarations()
            dec[group] = dec.pop(SOUND)
            actors = fx.actors()
            actors[0]["class_path"] = cls
            reg = REG | {30: (label, 20), 41: (name, 43), 43: (package, outer)}
            return decode(rows, fx.PREFIX + version, declared=dec, reg=reg, actors=actors)

        for build in ("13.01", "13.02", "13.04", "13.05", "13.10", "13.11"):
            with self.subTest(build=build):
                got = request(build)
                self.assertEqual((got["event_name"], got["event_package"]), (event, base + event))
        for changes in (dict(version="13.06"), dict(cls=fx.PC), dict(label="OtherVOComponent"),
                        dict(name=NAME, package=base + NAME), dict(package=base + "Test/" + event),
                        dict(fn=ALL), dict(outer=45), dict(name=NAME)):
            with self.subTest(change=changes), self.assertRaisesRegex(WireError, "voice_event"):
                request(**changes)

    def test_three_slot_layouts_preserve_both_switches_and_recipient_links(self):
        for build in (OLD, MID, NEW):
            with self.subTest(build=build):
                cmd = decode(voice(build), build)
                self.assertEqual(cmd["function"], TEAM)
                self.assertEqual(cmd["event_net_guid"], 41)
                self.assertEqual(cmd["event_name"], NAME)
                self.assertEqual(cmd["event_package"], PATH)
                self.assertEqual(cmd["priority"], 3)
                self.assertEqual(cmd["random_seed"], 1732312)
                self.assertEqual(cmd["must_be_in_range_to_start"], 1.25)
                self.assertEqual(cmd["initial_delay"], 1.25 if build == NEW else None)
                self.assertEqual(cmd["queue_timeout"], 1.25)
                self.assertEqual(cmd["switches"], [["VOBubbleDownMatchState", "Tied"], ["VOBubbleDownSide", "Attacker"]])
                self.assertIsNone(cmd["to_enemies"])
                self.assertTrue(cmd["to_self"] and cmd["to_allies"] and cmd["waits_on_announcer"])
                self.assertEqual(cmd["wait_component_net_guid"], 32)
                self.assertEqual(cmd["wait_character_net_guid"], 24)
                self.assertEqual(cmd["specific_allies"], None if build == OLD else [20, 24])
                self.assertEqual(cmd["to_specific_allies"], None if build == OLD else True)
                self.assertEqual(cmd["component_net_guid"], 30)
                self.assertEqual(cmd["component_path"], "TestVOComponent")
                self.assertEqual(cmd["character_net_guid"], 20)
                self.assertEqual(cmd["character_open_ordinal"], 0)

    def test_every_voice_argument_requires_its_own_projection(self):
        flags = {"ToSelf", "ToAllies", "ToEnemies", "ToSpecificAllies", "WaitsOnAnnouncer"}
        for fn in (TEAM, ALL):
            rows = voice(fn=fn)
            for _, row in rows:
                key = row["field_name"].partition(".")[2]
                bad = {"value_str": ""} if key in flags else {"value_bool": False}
                with self.subTest(fn=fn, key=key), self.assertRaises(WireError):
                    decode(mutate(rows, key, **bad))
        for key, wrong in (("ToSelf", {"value_bool": 1}), ("Priority", {"value_i64": 3.0})):
            with self.subTest(key=key), self.assertRaises(WireError):
                decode(mutate(voice(), key, **wrong))
        typed = mutate(mutate(voice(), "Priority", value_i64=3), "ToAllies", value_bool=True)
        self.assertEqual(decode(typed), decode(voice()))

    def test_component_is_distinct_from_its_character(self):
        rows = [(i, r | {"object_net_guid": 20}) for i, r in voice()]
        with self.assertRaises(WireError):
            decode(rows, reg=REG | {20: ("TestVOComponent", 20)})
        with self.assertRaises(WireError):
            decode(mutate(voice(), "WaitOnCharacter", raw_bits=packed(24)), reg=REG | {24: REG[32]})

    def test_random_seed_keeps_unsigned_raw_and_validates_signed_overlay(self):
        cases = ((1732312, 1732312), (0x7FFFFFFF, 2147483647),
                 (0x80000000, -2147483648), (0xFFFFFFFF, -1))
        for build in (OLD, MID, NEW):
            for fn in (TEAM, ALL):
                for raw_value, signed in cases:
                    with self.subTest(build=build, fn=fn, raw=raw_value):
                        raw = struct.pack("<I", raw_value)
                        typed = decode(mutate(voice(build, fn), "RandomSeed", raw_bits=raw,
                                              value_i64=signed), build)
                        self.assertEqual(typed["random_seed"], raw_value)
                        bare = decode(mutate(voice(build, fn), "RandomSeed", raw_bits=raw), build)
                        self.assertEqual(bare["random_seed"], raw_value)
        for raw_value, typed in ((0xFFFFFFFF, 0xFFFFFFFF), (0xFFFFFFFF, -2),
                                 (0x80000000, -1), (1732312, -1732312),
                                 (1, True), (1, 1.0), (1732312, 1732312.0)):
            with self.subTest(raw=raw_value, typed=typed), self.assertRaisesRegex(
                    WireError, "effect_scalar_value"):
                decode(mutate(voice(), "RandomSeed", raw_bits=struct.pack("<I", raw_value), value_i64=typed))
        rows = mutate(voice(), "RandomSeed", raw_bits=struct.pack("<I", 0xFFFFFFFF), value_i64=-1)
        with self.assertRaises(WireError):
            decode(mutate(rows, "RandomSeed", raw_bits=struct.pack("<I", 0xFFFFFFFE)))
        for change in (dict(bit_count=31), dict(bit_count=33, raw_bits=b"\0" * 5),
                       dict(raw_bits=b"\0" * 3), dict(raw_bits=None),
                       dict(compatible_checksum=421145255, value_i64=-1,
                            raw_bits=struct.pack("<I", 0xFFFFFFFF))):
            with self.subTest(change=change), self.assertRaises(WireError):
                decode(mutate(voice(), "RandomSeed", **change))
        with self.assertRaises(WireError):
            decode(omit(voice(), "RandomSeed"))

    def test_seed_rejects_multiple_overlays(self):
        for col, value in (("value_str", "1"), ("value_bool", False), ("value_f64", 1.0)):
            for typed in (None, 1):
                with self.subTest(column=col, projection=typed), self.assertRaises(WireError):
                    decode(mutate(voice(), "RandomSeed", raw_bits=struct.pack("<i", 1),
                                  value_i64=typed, **{col: value}))

    def test_empty_pair_differs_from_absent_array_and_omitted_flags(self):
        for build in (OLD, MID, NEW):
            cmd = decode(voice(build, ALL), build)
            self.assertTrue(cmd["to_enemies"])
            self.assertEqual(cmd["switches"], [["", ""]])
        rows = voice()
        cmd = decode([rows[0], rows[1], (102, rows[-3][1])])
        self.assertIsNone(cmd["switches"])
        self.assertIsNone(cmd["to_self"])
        self.assertIsNone(cmd["wait_component_net_guid"])

    def test_declared_argument_pair_component_and_clock_controls(self):
        for key in (GROUP + TEAM, SOUND):
            for h in declarations()[key]:
                if key == SOUND and h == 1:
                    continue
                dec = declarations()
                name, crc = dec[key][h]
                dec[key][h] = name, crc ^ 1
                with self.subTest(key=key, h=h), self.assertRaises(WireError):
                    decode(voice(), declared=dec)
        for changes in (dict(handle=1), dict(group_path=PC), dict(compatible_checksum=0),
                        dict(channel_index=4), dict(packet_id=8), dict(object_net_guid=32), dict(time_ms=101)):
            with self.subTest(changes=changes), self.assertRaises(WireError):
                decode(mutate(voice(), "Priority", **changes))

    def test_class_outer_and_live_object_checks(self):
        for x in ({30: ("OtherVOComponent", 20)}, {30: ("TestVOComponent", 24)}, {41: (NAME, 44)},
                  {43: (PATH, 45)}, {43: (PATH + "1", None)}, {43: ("/Game/Other/" + NAME, None)},
                  {32: ("Weapon", 24)}, {32: ("OtherVOComponent", 60)}):
            with self.subTest(change=x), self.assertRaises(WireError):
                decode(voice(), reg=REG | x)
        with self.assertRaises(WireError):
            decode(voice(), actors=fx.actors() + [fx.actors()[0]])
        with self.assertRaises(WireError):
            decode(voice(), build="future", declared=declarations())
        with self.assertRaises(WireError):
            decode(voice(), build=MID)
        with self.assertRaises(WireError):
            decode([])

    def test_sparse_duplicate_unsorted_and_truncated(self):
        rows = voice()
        for sample in (rows[:-3], rows[1:], [rows[0], *rows[2:]], [*rows, rows[-1]],
                       [(i, v) for i, (_, v) in enumerate(reversed(rows))]):
            with self.assertRaises(WireError):
                decode(sample)
        for key, change in (("QueueTimeout", dict(raw_bits=struct.pack("<d", float("nan")))),
                            ("RandomSeed", dict(bit_count=31)), ("Priority", dict(raw_bits=b"\x83")),
                            ("Event", dict(raw_bits=b"\x53\0", bit_count=16)),
                            ("ToSelf", dict(raw_bits=b"\x00")), ("InitialDelay", dict(value_f64=1.5)),
                            ("WaitOnCharacter", dict(raw_bits=packed(30))),
                            ("ToAllies", dict(value_bool=False)), ("Priority", dict(value_i64=1))):
            with self.subTest(key=key), self.assertRaises(WireError):
                decode(mutate(rows, key, **change))

    def test_inner_layout_requires_order_width_text_and_reference_identity(self):
        val = switches()
        raw, bits = array([(0, [(9, 48, b"\2\0\0\0ab"), (10, *string(""))])])
        for n, r in (switches(8), switches(pairs=(("unknown", "Tied"),)),
                     switches(pairs=(("VOBubbleDownMatchState", "DoingGreat"), ("VOBubbleDownSide", "Both"))),
                     (val[0] + 8, val[1] + b"\0"), (val[0] - 1, val[1]), (bits, raw)):
            with self.subTest(width=n), self.assertRaises(WireError):
                decode(mutate(voice(), "AKSwitchArray", raw_bits=r, bit_count=n))
        for n, r in (allies(17), allies(group=(20, 20)), allies(group=(20, 60)), allies(group=(0, 20))):
            with self.assertRaises(WireError):
                decode(mutate(voice(), "SpecificAllies", raw_bits=r, bit_count=n))

    def test_switch_strings_are_bounded_terminated_and_identified(self):
        size, value = switches()
        old = value.index(b"Tied")
        empty_size, empty = switches(pairs=(("", ""),))
        for n, r in ((size, value.replace(b"Tied", b"Lost")), (size, value.replace(b"DownSide", b"DownElse")),
                     (size, value.replace(b"MatchState", b"MatchScore")), (size, value.replace(b"Tied\0", b"Tiedx")),
                     (size, value[:old - 4] + struct.pack("<I", 4) + value[old:]),
                     (size + 8, bytes([value[0] | 1, 0]) + value[1:]),
                     (empty_size, packed(2) + empty[1:])):
            with self.subTest(n=n), self.assertRaises(WireError):
                decode(mutate(voice(), "AKSwitchArray", raw_bits=r, bit_count=n))

    def test_allies_require_the_speaker_and_the_explicit_flag(self):
        third = fx.actors()
        third[-1]["class_path"] = fx.PC
        for size, value in (allies(group=(20, 24, 20)), allies(group=(24, 60))):
            with self.assertRaises(WireError):
                decode(mutate(voice(), "SpecificAllies", raw_bits=value, bit_count=size), actors=third)
        with self.assertRaises(WireError):
            decode(omit(voice(), "ToSpecificAllies"))
        with self.assertRaises(WireError):
            decode(omit(voice(fn=ALL), "ToEnemies"))
        self.assertIsNone(decode(omit(voice(), "SpecificAllies"))["specific_allies"])

    def test_event_and_origin_names_alone_cannot_establish_the_route(self):
        for item, more in ((40, {40: (NAME, 43)}), (41, {41: (NAME, 44), 44: (PATH, None)}),
                           (41, {41: ("Other", 43), 43: (PATH.replace(NAME, "Other"), None)})):
            with self.assertRaises(WireError):
                decode(mutate(voice(), "Event", raw_bits=packed(item)), reg=REG | more)
        with self.assertRaises(WireError):
            decode(voice(fn=ALL), reg=REG | {30: ("TestVOComponent", 24)})
        group = SOUND.replace(ROOT, "/Game/Other/")
        with self.assertRaises(WireError):
            decode([(i, r | {"group_path": group}) for i, r in voice()],
                   declared=declarations() | {group: declarations()[SOUND]})

    def test_paprika_uses_the_prototype_route(self):
        group = ("/Game/Characters/_Prototypes/SherryPrototypes/Paprika/"
                 "AudPaprikaVOComponent.AudPaprikaVOComponent_C_ClassNetCache")
        rows = [(i, r | {"group_path": group}) for i, r in voice()]
        dec, actors = declarations() | {group: declarations()[SOUND]}, fx.actors()
        reg = REG | {30: ("AudPaprikaVOComponent", 20)}
        with self.assertRaises(WireError):
            decode(rows, declared=dec, reg=reg)
        actors[0]["class_path"] = "/Game/Characters/Paprika/Paprika_PC.Paprika_PC_C"
        self.assertEqual(decode(rows, declared=dec, reg=reg, actors=actors)["event_name"], NAME)


class HaloTests(unittest.TestCase):
    def test_halo_preserves_omissions_and_validates_single_row_coordinates(self):
        for action in (None, 0, 41):
            i, row = halo(action)[0]
            self.assertEqual(decode([(i, row)])["action"], action)
            for key, rows in rpc_key_aliases([row]):
                with self.subTest(action=action, key=key), self.assertRaises(WireError):
                    decode([(i, rows[0])])
            for wrong in ({"value_bool": False}, {"value_i64": float(action or 0)}):
                with self.subTest(action=action, wrong=wrong), self.assertRaises(WireError):
                    decode([(i, row | wrong)])
        i, row = halo(None)[0]
        with self.assertRaises(WireError):
            decode([(i, row | {"value_i64": 0})])

    def test_code_omitted_and_adjacent_commands(self):
        self.assertEqual(decode(halo())["action"], 41)
        self.assertIsNone(decode(halo(None))["action"])
        calls = [*halo(), (81, halo(7)[0][1]), (82, halo(None)[0][1])]
        self.assertEqual([decode(v)["action"] for v in wire.grouped(calls)], [41, 7, None])
        self.assertEqual(len(list(wire.grouped(voice() + [(i + len(voice()), r) for i, r in voice()]))), 2)

    def test_wrong_mage_slot_clock_declaration_and_padding(self):
        dec, actors = declarations(), fx.actors()
        actors[0]["class_path"] = MAGE
        group = MAGE + "_ClassNetCache"
        dec[group] = {0: (HALO, 30883245), 1: (HALO, 30883245)}
        sample = [(80, halo()[0][1] | {"group_path": group, "handle": 1})]
        self.assertEqual(decode(sample, declared=dec, actors=actors)["action"], 41)
        with self.assertRaises(WireError):
            decode([(80, sample[0][1] | {"handle": 0})], declared=dec, actors=actors)
        for r in (halo()[0][1] | {"channel_index": 4}, halo(129)[0][1],
                  halo(None)[0][1] | {"bit_count": 8, "raw_bits": b"\0"},
                  halo(None)[0][1] | {"compatible_checksum": 0}, halo(None)[0][1] | {"raw_bits": b"\1\0"},
                  halo()[0][1] | {"object_net_guid": 30}):
            with self.assertRaises(WireError):
                decode([(90, r)])
        with self.assertRaises(WireError):
            decode(halo() + halo())
        with self.assertRaises(WireError):
            decode(halo(), declared=declarations() | {HALO_GROUP: {}})
        with self.assertRaises(WireError):
            decode([(80, halo()[0][1] | {"compatible_checksum": 1})])
        with self.assertRaises(WireError):
            decode([(80, halo()[0][1] | {"group_path": group})], declared=dec)
