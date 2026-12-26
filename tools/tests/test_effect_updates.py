"""Synthetic manager and locational updates, plus records without an EffectID."""
from __future__ import annotations

import copy
import struct
import unittest

import test_continuous_effects as fx
import test_effect_snapshots as states
from test_location_effects import JANUS, REPLAY
from movement_evidence import Actors
from wire_bits import WireError
from wire_fixtures import array, field_row, packed
import effect_updates as wire

UPDATE = "MulticastUpdateContinuousEffect"
RECORD = "ReplayRecordContinuousEffect"
BASE, CNC = fx.BASE, fx.CNC
LOC = "/Script/ShooterGame.LocationalEffectManagerComponent_ClassNetCache"
BOMB = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C"
SMOKE = ("/Game/Characters/Pandemic/S0/Ability_4/GameObject_Pandemic_4_SmokeZone."
         "GameObject_Pandemic_4_SmokeZone_C")
LABELS = {501: ("FXC.EffectContext", 0), 502: ("FXC.FinalLocation", 0), 504: ("FXC.Percentage", 0),
          505: ("Gameplay.HasBomb", 0), 506: ("Gameplay.NonVerbalComm", 0), 507: ("FXC.Rate", 0),
          508: ("FXC.StartLocation", 0), 509: ("248", 0), 510: ("FXC.Component", 0)}
REG = {22: ("EffectManager", 20), 32: ("EffectManager", 30), 12: ("LocationalEffectManager", 10),
       42: ("EffectManager", 40)}
for guid, package, name in (
        (51, "GameModes/Bomb", "FXC_Bomb_Ticking_Effects"),
        (55, "GameModes/Bomb", "FXC_Bomb_While_Defusing"),
        (59, "Characters/Pandemic/S0/Ability_4", "FXC_Pandemic_4_SmokeDome")):
    REG[guid] = name + "_C", guid + 2
    REG[guid + 2] = f"/Game/{package}/{name}", None


def declared(build=fx.BUILD):
    update = {i: fx.SLOTS[i + 26] for i in range(4)}
    if build == fx.FIRST:
        update[0], update[1] = update[1], update[0]
    update.update({i + 3: fx.SLOTS[i] for i in (1, 2, 3, 4, 6, 7, 8, 10, 11, 12)})
    record = {i: fx.SLOTS[i] for i in fx.SLOTS if i < 20}
    record.update({22: ("248", 598402184), 23: ("249", 2526428638), 25: ("bLocalOnly", 1684335163),
                   27: ("TimeStamp", 799335084), 28: ("AllianceFilter", 2270825073)})
    return {CNC: {3: (UPDATE, 946704760), 4: (RECORD, 3340554878)}, LOC: {8: (UPDATE, 946704760)},
            BASE + ":" + UPDATE: update, BASE + ":" + RECORD: record, fx.TAGS: LABELS.copy()}


def actors(build):
    controller = JANUS if build in (fx.FIRST, fx.MIDDLE) else REPLAY
    return [states.OPEN | {"actor_net_guid": guid, "class_path": kind, "channel_index": ch}
            for guid, kind, ch in ((10, controller, 1), (20, states.CHAR, 3), (30, BOMB, 4), (40, SMOKE, 7))]


def pairs(h, *data):
    return array([(i, [(h, len(packed(t)) * 8, packed(t)), (h + 1, len(val) * 8, val)])
                  for i, (t, val) in enumerate(data)])


def rows(kind, build=fx.BUILD, **extra):
    loc = kind == "location"
    smoke = kind == "smoke"
    record = kind in ("tick", "defuse", "smoke")
    name = RECORD if record else UPDATE
    actor, channel = (40, 7) if smoke else (30, 4) if record else (10, 1) if loc else (20, 3)
    group, h = (LOC, 8) if loc else (CNC, 4 if record else 3)
    fields = {"WaitOnReplicationActor": packed(0)}
    if record:
        container = {"tick": 51, "defuse": 55, "smoke": 59}[kind]
        fields.update(EffectContainer=packed(container), TimeStamp=struct.pack("<f", 17.25),
                      AllianceFilter=(b"\3", 3))
        fields["248"] = struct.pack("<ddd", 30., 31., 3.) if smoke else bytes(24)
        fields["249"] = b"\0", 3
        if smoke:
            fields.update(VectorValues=pairs(7, (502, struct.pack("<ddd", 0., 0., 65.))), bLocalOnly=(b"\1", 1))
        else:
            fields["ObjectValues"] = pairs(11, (501, packed(30 if kind == "tick" else 20)))
            if kind == "defuse":
                fields["FloatValues"] = pairs(3, (507, struct.pack("<f", 1.)))
    else:
        fields.update(EffectID=struct.pack("<q", 1024), SourceID=states.server() if build == fx.BUILD else states.ZERO,
                      bLocalEffect=(b"\0", 1), bTransient=(bytes([loc]), 1))
        if loc:
            fields["VectorValues"] = pairs(10, (508, struct.pack("<ddd", 4., 5., 6.)),
                                           (509, struct.pack("<ddd", 2., 1., 0.)))
        elif kind == "percentage":
            fields["FloatValues"] = pairs(6, (504, struct.pack("<f", .75)))
        elif kind == "halo":
            fields["FloatValues"] = pairs(6, (505, struct.pack("<f", 2.)), (506, struct.pack("<f", 1.)))
        elif kind == "beam":
            fields["VectorValues"] = pairs(10, (502, struct.pack("<ddd", 1., 2., 3.)))
            fields["ObjectValues"] = pairs(14, (510, packed(100)))
    fields.update(extra)
    result = []
    for _, (key, check) in sorted(declared(build)[BASE + ":" + name].items()):
        payload = fields.get(key)
        if payload is None:
            continue
        r, w = payload if isinstance(payload, tuple) else (payload, 8 * len(payload))
        result.append(field_row(field_name=name + "." + key, handle=h, compatible_checksum=check,
                                group_path=group, time_ms=17258, packet_id=8, channel_index=channel,
                                actor_net_guid=actor, object_net_guid=actor + 2, raw_bits=r, bit_count=w))
    return result


def decode(seq, build=fx.BUILD, *, decl=None, reg=REG, openings=None):
    decoder = wire.Decoder(build, declared(build) if decl is None else decl, reg,
                           Actors(actors(build) if openings is None else openings))
    return decoder.decode(list(enumerate(seq, 40)))


class UpdateTests(unittest.TestCase):
    def test_updates_on_each_source_layout_and_commands_without_value_writes(self):
        for build in (fx.FIRST, fx.MIDDLE, fx.BUILD):
            event = decode(rows("percentage", build), build)
            self.assertEqual(event["function"], UPDATE)
            self.assertEqual(event["manager_net_guid"], 22)
            self.assertEqual(event["effect_id"], 1024)
            self.assertEqual(event["source_id"], fx.SOURCE if build == fx.BUILD else "0")
            self.assertEqual(event["floats"], {"FXC.Percentage": .75})
            self.assertEqual(event["objects"], {})
            self.assertFalse(event["transient"])
            self.assertFalse(event["local"])
            empty = decode(rows("empty", build), build)
            self.assertEqual([empty[k] for k in ("floats", "vectors", "objects")], [{}, {}, {}])
        self.assertEqual(decode(rows("halo"))["floats"], {"Gameplay.HasBomb": 2., "Gameplay.NonVerbalComm": 1.})
        beam = decode(rows("beam"))
        self.assertEqual(beam["vectors"], {"FXC.FinalLocation": (1., 2., 3.)})
        self.assertEqual(beam["objects"], {"FXC.Component": 100})

    def test_locational_uses_inherited_argument_declarations_and_own_controller(self):
        for build in (fx.FIRST, fx.MIDDLE, fx.BUILD):
            event = decode(rows("location", build), build)
            self.assertEqual(event["target_net_guid"], 10)
            self.assertEqual(event["manager_net_guid"], 12)
            self.assertTrue(event["transient"])
            self.assertEqual(event["vectors"], {"FXC.StartLocation": (4., 5., 6.), "248": (2., 1., 0.)})
            with self.assertRaises(WireError):
                decode(rows("location", build), build, reg=REG | {12: ("ReplayEffect", 10)})
            with self.assertRaises(WireError):
                decode(rows("location", build), build, openings=actors(fx.FIRST if build == fx.BUILD else fx.BUILD))
        decl = declared()
        decl[LOC.removesuffix("_ClassNetCache") + ":" + UPDATE] = decl.pop(BASE + ":" + UPDATE)
        with self.assertRaises(WireError):
            decode(rows("location"), decl=decl)

    def test_records_have_a_timestamp_and_no_manufactured_id(self):
        for kind, number, context in (("tick", 51, 30), ("defuse", 55, 20), ("smoke", 59, None)):
            event = decode(rows(kind))
            self.assertEqual(event["function"], RECORD)
            self.assertNotIn("effect_id", event)
            self.assertEqual(event["container_net_guid"], number)
            self.assertEqual(event["objects"].get("FXC.EffectContext"), context)
            self.assertEqual(event["record_kind"], kind)
            self.assertEqual(event["time_stamp"], 17.25)
            self.assertEqual(event["alliance_filter"], 3)
            self.assertEqual(event["rotation"], (0., 0., 0.))
            self.assertEqual(event["position"], (30., 31., 3.) if kind == "smoke" else (0., 0., 0.))
            self.assertIs(event["local_only"], True if kind == "smoke" else None)
        self.assertEqual(decode(rows("defuse"))["floats"], {"FXC.Rate": 1.})
        self.assertEqual(decode(rows("smoke"))["vectors"], {"FXC.FinalLocation": (0., 0., 65.)})

    def test_foreign_columns_do_not_survive_update_or_record_validation(self):
        for kind in ("percentage", "location", "beam", "tick", "defuse", "smoke"):
            for i, row in enumerate(rows(kind)):
                data = rows(kind)
                key = row["field_name"].partition(".")[2]
                if key in ("bLocalOnly", "bLocalEffect", "bTransient"):
                    data[i]["value_str"] = ""
                else:
                    data[i]["value_bool"] = False
                with self.subTest(kind=kind, key=key), self.assertRaises(WireError):
                    decode(data)
        for key, wrong in (("EffectID", {"value_i64": 1024.0}), ("bTransient", {"value_bool": 0})):
            data = rows("percentage")
            next(r for r in data if r["field_name"].endswith("." + key)).update(wrong)
            with self.subTest(key=key), self.assertRaises(WireError):
                decode(data)

    def test_wrong_slot_checksum_signature_or_coordinates(self):
        for kind, group, handle in (("percentage", CNC, 3), ("location", LOC, 8), ("tick", CNC, 4)):
            seq = rows(kind)
            for h in (2, handle + 1):
                with self.assertRaises(WireError):
                    decode([r | {"handle": h} for r in seq])
            decl = declared()
            decl[group][handle] = decl[group][handle][0], 0
            with self.assertRaises(WireError):
                decode(seq, decl=decl)
            for kw in (dict(time_ms=3), dict(packet_id=1), dict(object_net_guid=150), dict(compatible_checksum=0)):
                copied = copy.deepcopy(seq)
                copied[-1].update(kw)
                with self.assertRaises(WireError):
                    decode(copied)
            with self.assertRaises(WireError):
                decode([r | {"group_path": "/Other"} for r in seq])
            with self.assertRaises(WireError):
                decode(seq, reg={})
        for seq in ([], rows("halo")[1:], rows("halo")[::-1], rows("tick")[:-1],
                    rows("location", fx.FIRST), rows("defuse") * 2):
            with self.assertRaises(WireError):
                decode(seq)
        with self.assertRaises(WireError):
            decode(rows("halo"), "unknown")

    def test_corrupt_nested_values_or_tag_without_an_exact_declaration(self):
        for kind, key, h in (("percentage", UPDATE, 7), ("location", UPDATE, 10), ("beam", UPDATE, 15),
                             ("tick", RECORD, 11), ("smoke", RECORD, 8), ("defuse", RECORD, 4)):
            decl = declared()
            del decl[BASE + ":" + key][h]
            with self.assertRaises(WireError):
                decode(rows(kind), decl=decl)
        for seq in (rows("halo", FloatValues=array([])),
                    rows("halo", FloatValues=pairs(3, (505, struct.pack("<f", 1.)))),
                    rows("percentage", FloatValues=pairs(6, (500, bytes(4)))),
                    rows("percentage", FloatValues=pairs(6, (504, struct.pack("<f", float("inf"))))),
                    rows("location", VectorValues=pairs(10, (509, bytes(24))))):
            with self.assertRaises(WireError):
                decode(seq)
        seq = rows("halo")
        seq[-1]["value_str"] = '[{"tag":505,"value":1},{"tag":506,"value":1}]'
        with self.assertRaises(WireError):
            decode(seq)

    def test_disallow_reinterpreting_an_update_on_the_other_manager(self):
        cases = (("halo", dict(EffectID=bytes(8))), ("halo", dict(SourceID=states.ZERO)),
                 ("empty", dict(WaitOnReplicationActor=packed(20))), ("location", dict(bLocalEffect=(b"\1", 1))),
                 ("empty", dict(bTransient=(b"\1", 1))), ("location", dict(bTransient=(b"\0", 1))),
                 ("location", dict(VectorValues=None)), ("percentage", dict(bTransient=None)))
        for kind, change in cases:
            with self.subTest(kind=kind, key=list(change)), self.assertRaises(WireError):
                decode(rows(kind, **change))
        seq = rows("location")
        with self.assertRaises(WireError):
            decode([r | {"group_path": CNC, "handle": 3} for r in seq])

    def test_record_specific_context_and_parameter_checks(self):
        cases = (("tick", dict(EffectContainer=packed(55))), ("tick", dict(ObjectValues=pairs(11, (501, packed(20))))),
                 ("tick", dict(WaitOnReplicationActor=packed(40))), ("tick", dict(TimeStamp=bytes(4))),
                 ("tick", dict(TimeStamp=struct.pack("<f", float("nan")))), ("tick", dict(AllianceFilter=(b"\2", 3))),
                 ("tick", {"248": struct.pack("<ddd", 1., 0., 0.)}), ("tick", {"249": (b"\1", 3)}),
                 ("tick", dict(bLocalOnly=(b"\1", 1))), ("defuse", dict(FloatValues=None)),
                 ("defuse", dict(ObjectValues=pairs(11, (501, packed(30))))),
                 ("defuse", dict(FloatValues=pairs(3, (507, struct.pack("<f", 2.))))),
                 ("smoke", dict(bLocalOnly=None)), ("smoke", dict(bLocalOnly=(b"\0", 1))),
                 ("smoke", dict(VectorValues=None)), ("smoke", dict(EffectContainer=packed(51))))
        for kind, change in cases:
            with self.subTest(kind=kind, key=list(change)), self.assertRaises(WireError):
                decode(rows(kind, **change))
        for kind in ("tick", "defuse", "smoke"):
            changed = [a | {"class_path": states.CHAR} for a in actors(fx.BUILD)]
            with self.assertRaises(WireError):
                decode(rows(kind), openings=changed)

    def test_order_and_category_of_update_values(self):
        f = struct.pack("<f", 1.)
        decl = declared()
        decl[fx.TAGS].update({601: ("FXC.State.Start", 0), 602: ("FXC.Duration", 0)})
        seq = rows("empty", FloatValues=pairs(6, (601, f), (602, f)), ObjectValues=pairs(14, (510, packed(100))))
        self.assertEqual(decode(seq, decl=decl)["objects"], {"FXC.Component": 100})
        for kind, change in (("halo", dict(FloatValues=pairs(6, (506, f), (505, f)))),
                             ("halo", dict(FloatValues=pairs(6, (505, f)))),
                             ("halo", dict(FloatValues=pairs(6, (505, bytes(4)), (506, f)))),
                             ("halo", dict(FloatValues=pairs(6, (505, f), (506, bytes(4))))),
                             ("empty", dict(ObjectValues=pairs(14, (510, packed(100))))),
                             ("beam", dict(FloatValues=pairs(6, (504, f)))),
                             ("beam", dict(ObjectValues=None)), ("beam", dict(ObjectValues=pairs(14, (501, packed(20))))),
                             ("location", dict(FloatValues=pairs(6, (504, f)))),
                             ("location", dict(ObjectValues=pairs(14, (510, packed(100)))))):
            with self.subTest(kind=kind, key=list(change)), self.assertRaises(WireError):
                decode(rows(kind, **change))

    def test_same_leaf_different_package_or_invalid_defuse_context(self):
        names = REG | {53: ("/Game/Other/FXC_Bomb_Ticking_Effects", None)}
        with self.assertRaisesRegex(WireError, "^effect_record$"):
            decode(rows("tick"), reg=names)
        with self.assertRaisesRegex(WireError, "^effect_record$"):
            decode(rows("tick", **{"249": (b"\3\0\0", 19)}))
        for code in (0, 43):
            with self.assertRaises(WireError):
                decode(rows("defuse", ObjectValues=pairs(11, (501, packed(code)))))
