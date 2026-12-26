"""Invented static calls supported by door, actor and game-state observations."""
import json
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase
from check_checksum_types import compatible_checksum
import extract_recovered_rpcs as extractor
from level_objects import ObjectEvidence
from recovered_rpcs import Schema
from test_recovered_rpcs import body, calls, command, fixture, read, unresolved
from wire_bits import WireError
from wire_fixtures import BitWriter, field_row

PREFIX = "++Ares-Core+release-"
CNC = "_ClassNetCache"
POT = "/Game/VFX/Blueprint/BP_Pot_3.BP_Pot_3_C"
BASE = "/Game/VFX/Blueprint/BP_Destructible_BASE.BP_Destructible_BASE_C"
DOOR = "/Game/Interactable/TimedDoorEvac.TimedDoorEvac_C"
WALL = "/Game/Blueprint/SoundBarrier.SoundBarrier_C"
SOUND = "SoundBarrierMarker7"
DOOR_LEAF = "TimedDoorEvac5_0"
FN = "ClientOnGameplayActiveChanged"
ARG = WALL + ":" + FN
GAME = "/Game/GameModes/Bomb/BombGameState.BombGameState_C"
ACTOR_FIELDS = {3: ("216", 4109980037), 12: ("215", 1710918439)}
PROPS = {**ACTOR_FIELDS, 1: ("bHidden", 4123802426)}
DECL = {
    WALL: ACTOR_FIELDS, WALL + CNC: {0: (FN, 1168330605)}, ARG: {0: ("NewGameplayActive", 3205120279)},
    GAME + CNC: {25: ("MulticastSetPhase", 1520891497)},
    "/Script/ShooterGame.ShooterGameState:MulticastSetPhase": {0: ("NewPhase", 3954716686)},
    POT: PROPS, BASE: PROPS, POT + CNC: {0: ("Break", 814547396)}, BASE + CNC: {0: ("Break", 814547396)},
    DOOR: {**ACTOR_FIELDS, 17: ("DoorState", 1168757683), 18: ("Transition", 3431642597)},
    DOOR + CNC: {0: ("MulticastRoundBegin", 3153099415)},
}
SLOTS = {WALL: 16, WALL + CNC: 1, ARG: 2, POT: 15, POT + CNC: 1, BASE: 15, BASE + CNC: 1,
         DOOR: 22, DOOR + CNC: 1}
WORLDS = {"BP_Pot_29": "Duality_Art_Mid", "BP_Destructible_Snowman_B1": "Port_Art_AtkSpawn",
          DOOR_LEAF: "Foxtrot_Art_A_Tunnel", SOUND: "Infinity_Barriers"}


def sound(*args):
    return command(0, 1, body(*args))


def flag(value=1, width=1):
    return 0, BitWriter().write(value, width)


def wire(leaf, payload, build="12.03", declarations=DECL, slots=SLOTS):
    return read(leaf, payload, declarations, {p: {n} for p, n in slots.items()}, build=PREFIX + build)


class DoorAndBarrierTests(unittest.TestCase):
    def test_measured_bool_omission_is_a_separate_shape(self):
        self.assertEqual(compatible_checksum("NewGameplayActive", "bool"), 3205120279)
        self.assertEqual(compatible_checksum("bHidden", "uint8"), 4123802426)
        self.assertNotEqual(compatible_checksum("bHidden", "bool"), 4123802426)
        yes = wire(SOUND, sound(flag()))
        self.assertEqual((yes["function"], yes["body_bit_offset"], yes["body_bit_count"]), (FN, 9, 26))
        self.assertEqual(yes["parameters"], [{"name": "NewGameplayActive", "handle": 0,
                         "compatible_checksum": 3205120279, "bit_count": 1, "bit_offset": 26, "value": True}])
        empty = wire(SOUND, sound())
        self.assertEqual((empty["body_bit_count"], empty["parameters"]), (9, []))

    def test_false_bad_arg_width_truncation_and_variant(self):
        for payload in [command(0, 1), sound(flag(0)), sound(flag(1, 2)), sound(flag(), flag()),
                        command(1, 1, body()), command(0, 1, body(checksum=True)),
                        sound((1, BitWriter().write(1, 1))), sound().write(0, 1)]:
            with self.assertRaises(WireError):
                wire(SOUND, payload)
        with self.assertRaises(WireError):
            wire(SOUND, sound(), build="12.04")

    def test_control_declarations_and_bound_are_required_even_on_omission(self):
        for path in (ARG, WALL, WALL + CNC):
            with self.assertRaises(WireError):
                wire(SOUND, sound(), declarations={**DECL, path: {}})
            for slots in ({**SLOTS, path: 8}, {k: v for k, v in SLOTS.items() if k != path}):
                with self.assertRaises(WireError):
                    wire(SOUND, sound(), slots=slots)

    def test_same_empty_body_on_different_objects(self):
        for leaf, path, branch in [("BP_Pot_29", POT, "11.09"), ("BP_Destructible_Snowman_A2", BASE, "13.05"),
                                   ("BP_Destructible_BASE8_0", BASE, "13.01"), (DOOR_LEAF, DOOR, "11.06")]:
            call = wire(leaf, command(0, 1), build=branch)
            self.assertEqual((call["declaration_group"], call["body_bit_count"]), (path + CNC, 0))
            with self.assertRaises(WireError):
                wire(leaf, sound(), build=branch)
            with self.assertRaises(WireError):
                wire(leaf, command(0, 1), build=branch, declarations={**DECL, path: ACTOR_FIELDS})


def rows(leaf):
    def prop(h, n, v, t=200, p=9):
        return field_row(actor_net_guid=31, group_path=leaf, channel_index=26, packet_id=p,
                         time_ms=t, handle=h, bit_count=n, raw_bits=bytes([v]))

    def call(bits, time, packet):
        return unresolved(leaf, bits, None, actor_net_guid=31, time_ms=time, packet_id=packet)

    def phase(value, time, packet):
        return field_row(actor_net_guid=12, group_path=GAME + CNC, field_name="MulticastSetPhase.NewPhase",
                         channel_index=14, packet_id=packet, time_ms=time, handle=25, bit_count=8,
                         compatible_checksum=3954716686, raw_bits=bytes([value]), value_i64=value)

    result = [prop(3, 3, 1), prop(12, 3, 3)]
    if leaf == SOUND:
        result.extend([phase(4, 500, 25), call(sound(flag()), 820, 32),
                       phase(3, 1200, 36), call(sound(), 1340, 43)])
    elif leaf == DOOR_LEAF:
        result.extend([prop(17, 3, 0), prop(18, 2, 0), call(command(0, 1), 200, 10)])
    else:
        result.extend([call(command(0, 1), 200, 10), prop(1, 1, 1, 1195, 213)])
    return result


def source(root, leaf, data, *, package=None, start=9):
    src = fixture(root, data, declarations=DECL)
    world = WORLDS[leaf]
    path = package or f"/Game/Maps/{world.split('_')[0]}/{world}"
    manifest = src / "manifest.json"
    m = json.loads(manifest.read_text(encoding="utf-8"))
    m["replay_build"] = PREFIX + ("12.03" if leaf == SOUND else "11.06" if leaf == DOOR_LEAF else "13.01")
    manifest.write_text(json.dumps(m), encoding="utf-8")

    def write(name, items):
        pq.write_table(pa.Table.from_pylist(items), src / (name + ".parquet"))

    write("actors", [dict(actor_net_guid=31, channel_index=26, event="open", packet_id=start,
                          time_ms=200, class_path=None),
                     dict(actor_net_guid=12, channel_index=14, event="open", packet_id=0,
                          time_ms=0, class_path=GAME)])
    write("net_guids", [dict(net_guid=i, path=p, outer_net_guid=k) for i, p, k in (
        (31, leaf, 33), (33, "PersistentLevel", 35), (35, world, 37), (37, path, None))])
    write("checkpoint_export_groups", [dict(group_path=p, declared_slots=n) for p, n in SLOTS.items()])
    write("events", [dict(group="roundStarted", time1=199)])
    return src


class StaticEvidenceTests(TempDirTestCase):
    def run_case(self, leaf, *, edit=None, **kwargs):
        fs = rows(leaf)
        if edit:
            edit(fs)
        root = self.tmp()
        src = source(root, leaf, fs, **kwargs)
        out = root / "calls"
        r = extractor.extract(src, out)
        records = calls(out)
        self.assertEqual(r["counts"]["windows"], len(records))
        self.assertEqual([z["raw_bits_hex"] for z in records],
                         [q["raw_bits"].hex() for q in fs if q["handle"] == 0xffffffff])
        return records

    def test_hidden_and_opening_writes_cannot_move_across_objects_or_ordinals(self):
        a, b, row, hidden = rows("BP_Pot_29")
        evidence = ObjectEvidence()
        level = {"world_net_guid": 75, "path": "Duality_Art_Mid", "open": {"packet_id": 9, "time_ms": 200}}
        registry = {75: ("Duality_Art_Mid", 77), 77: ("/Game/Maps/Duality/Duality_Art_Mid", None)}

        def join(*, prefix=((1, a), (2, b)), last=(9, hidden), call=row, index=5):
            evidence.properties[31] = [*prefix, last]
            return evidence.check(call, index, {}, level, None, registry, {})

        self.assertEqual(join()["hidden"]["delay_ms"], 995)
        for change in [dict(group_path="BP_Destructible_Snowman_B1"), dict(channel_index=44),
                       dict(field_name="bHidden"), dict(compatible_checksum=4123802426),
                       dict(handle=12), dict(time_ms=217), dict(bit_count=2)]:
            with self.subTest(change=change), self.assertRaises(WireError):
                join(prefix=((1, {**a, **change}), (2, b)))
        for change in [dict(prefix=((0, a), (2, b))), dict(index=2), dict(last=(4, hidden)),
                       dict(last=(9, {**hidden, "packet_id": 10})), dict(call={**row, "time_ms": 225}),
                       dict(call={**row, "packet_id": 11})]:
            with self.subTest(keys=list(change)), self.assertRaises(WireError):
                join(**change)

    def test_phase_actor_time_and_both_declarations(self):
        a, b, phase, row, *_ = rows(SOUND)
        evidence = ObjectEvidence()
        evidence.properties[31] = [(0, a), (1, b)]
        level = {"world_net_guid": 81, "path": "Infinity_Barriers", "open": {"packet_id": 9, "time_ms": 200}}
        registry = {81: ("Infinity_Barriers", 83), 83: ("/Game/Maps/Infinity/Infinity_Barriers", None)}

        def check(phases, declarations=DECL, path=GAME):
            evidence.phases = phases
            return evidence.check(row, 4, {"parameters": [{"value": True}]}, level,
                                  Schema(PREFIX + "12.03", declarations, {}), registry, {12: path})

        self.assertEqual(check([(2, phase)])["phase"]["value"], 4)
        for key, value in [("object_net_guid", 16), ("bit_count", 4), ("raw_bits", bytes([3])),
                           ("compatible_checksum", 2), ("group_path", DOOR + CNC), ("handle", 26),
                           ("packet_id", 43), ("time_ms", 320 - 1), ("time_ms", 820), ("value_i64", 3)]:
            with self.subTest(key=key), self.assertRaises(WireError):
                check([(2, {**phase, key: value})])
        for group in (GAME + CNC, "/Script/ShooterGame.ShooterGameState:MulticastSetPhase"):
            with self.assertRaises(WireError):
                check([(2, phase)], {**DECL, group: {}})
        with self.assertRaises(WireError):
            check([(2, phase), (3, phase)])
        with self.assertRaises(WireError):
            check([(5, phase)])
        with self.assertRaises(WireError):
            check([(2, {**phase, "group_path": POT + CNC})], {**DECL, POT + CNC: DECL[GAME + CNC]}, POT)

    def test_break_open_and_hidden_writes_are_three_distinct_observations(self):
        for leaf in ("BP_Pot_29", "BP_Destructible_Snowman_B1"):
            z, = self.run_case(leaf)
            self.assertEqual(z["call"]["function"], "Break")
            self.assertEqual(z["level"]["opening_rows"], [0, 1])
            self.assertEqual(z["level"]["hidden"], {"physical_row_ordinal": 3, "packet_id": 213,
                                                    "time_ms": 1195, "delay_ms": 995})
            self.assertEqual(z["physical_row_ordinal"], 2)

    def test_pot_may_have_opened_earlier_in_the_replay(self):
        def early(data):
            data[2].update(time_ms=15000, packet_id=333)
            data[3].update(time_ms=15992, packet_id=828)

        z, = self.run_case("BP_Pot_29", edit=early)
        self.assertEqual(z["status"], "decoded")
        self.assertEqual(z["level"]["hidden"]["delay_ms"], 992)
        z, = self.run_case("BP_Destructible_Snowman_B1", edit=early)
        self.assertIsNone(z["call"])

    def test_absent_hidden_wrong_coordinates_spoofed_game_package(self):
        for edit in (lambda x: x.pop(), lambda x: x[0].update(raw_bits=b"\x03"),
                     lambda x: x[1].update(packet_id=8), lambda x: x[-1].update(time_ms=453),
                     lambda x: x[-1].update(object_net_guid=82), lambda x: x[-1].update(raw_bits=b"\x03"),
                     lambda x: x[-1].update(handle=3), lambda x: x.append(x[-1])):
            z, = self.run_case("BP_Pot_29", edit=edit)
            self.assertIsNone(z["call"])
        for opts in (dict(package="/Game/Other"), dict(start=10)):
            z, = self.run_case("BP_Pot_29", **opts)
            self.assertIsNone(z["call"])

    def test_door_round_event_and_initial_pair(self):
        z, = self.run_case(DOOR_LEAF)
        self.assertEqual(z["call"]["function"], "MulticastRoundBegin")
        self.assertEqual(z["level"]["round_start"]["time1"], 199)
        self.assertEqual(z["level"]["opening_rows"], [0, 1, 2, 3])
        for edit in (lambda x: x.pop(3), lambda x: x[3].update(bit_count=3),
                     lambda x: x[0].update(value_bool=False),
                     lambda x: x[-1].update(time_ms=205)):
            z, = self.run_case(DOOR_LEAF, edit=edit)
            self.assertIsNone(z["call"])

    def test_preceding_phase_corroborates_explicit_and_omitted_forms(self):
        yes, omitted = self.run_case(SOUND)
        self.assertEqual((yes["status"], omitted["status"]), ("decoded", "decoded"))
        self.assertEqual([z["level"]["phase"]["value"] for z in (yes, omitted)], [4, 3])
        self.assertEqual([z["level"]["phase"]["delay_ms"] for z in (yes, omitted)], [320, 140])
        self.assertEqual(omitted["call"]["parameters"], [])
        for change in (dict(raw_bits=b"\x03"), dict(time_ms=200), dict(value_i64=3), dict(value_str=""),
                       dict(handle=2), dict(packet_id=32), dict(channel_index=None, actor_net_guid=44),
                       dict(group_path=DOOR + CNC), dict(compatible_checksum=0)):
            bad, good = self.run_case(SOUND, edit=lambda x: x[2].update(change))
            self.assertIsNone(bad["call"])
            self.assertEqual(good["status"], "decoded")


if __name__ == "__main__":
    unittest.main()
