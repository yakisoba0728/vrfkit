"""Construct calls from the wire up, including each expanded section."""
from __future__ import annotations

import copy
import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import health_calls as wire
from movement_evidence import Actors
from wire_bits import WireError
from wire_fixtures import array, field_row, packed, rpc_key_aliases

ROOT = "/Script/ShooterGame.DamageableComponent"
CNC = ROOT + "_ClassNetCache"
HEAL, DECAY, RESET = "MulticastNotifyHeal", "MulticastNotifyOverhealDecay", "MulticastSectionLifeChange"
VERSION = "++Ares-Core+release-"
BUILD, OLD = VERSION + "13.02", VERSION + "11.11"
PC = "/Game/Characters/Example/Example_PC.Example_PC_C"
OPEN = dict(actor_net_guid=80, event="open", class_path=PC, time_ms=1, packet_id=1, channel_index=6)
REG = {82: ("DamageHandlerComponent", 80), 84: ("HealthDamageSection", 80),
       86: ("OverhealDamageSection", 80)}
OUTER = {6: (HEAL, 791426194), 7: (DECAY, 1072798296), 8: (RESET, 1280092974)}
INNER = {
    1: ("LifeChangeBySection", 163390906), 2: ("ChangedComponent", 432306714),
    3: ("LifeResult", 1180204994), 4: ("DeltaLife", 3211876783), 5: ("bAliveAfterChange", 2136162893),
    7: ("EventInstigator", 3087885251), 8: ("EventInstigatorPawn", 3901949544),
}
PARAMS = {
    HEAL: {**INNER, 0: ("HealTaken", 1894010429), 9: ("HealCauser", 546618027)},
    DECAY: {**INNER, 0: ("DecayApplied", 1863096949), 9: ("DecayCauser", 3648603088)},
    RESET: {0: ("LifeChangeEvents", 785272984), 1: ("ChangedComponent", 1916404200),
            2: ("LifeResult", 2548634715), 3: ("DeltaLife", 1295195562), 4: ("bAliveAfterChange", 68895389),
            6: ("bAliveOnServer", 4168057455), 7: ("Character", 3546095736), 8: ("NetTimestamp", 80663166),
            9: ("RespawnNumber", 3939115845), 10: ("LifeChangeEventIndex", 4106646596)},
}


def decl(build=BUILD):
    return {CNC: {i - 3 if build == OLD else i: pair for i, pair in OUTER.items()},
            **{ROOT + ":" + fn: p.copy() for fn, p in PARAMS.items()}}


def decoder(build=BUILD, groups=None, reg=REG, actors=(OPEN,)):
    return wire.Decoder(build, groups if groups is not None else decl(build), reg, Actors(actors, include_static=True))


def call(fn=HEAL, *, build=BUILD, start=100, packet=15, time=1000, changes=None, amount=0.5,
         target=80, cause=210, controller=400, pawn=80, character=80, number=2, serial=17):
    h, = (n for n, (k, _) in decl(build)[CNC].items() if k == fn)
    rows = []
    parent = 0 if fn == RESET else 1
    prefix = PARAMS[fn][parent][0]
    common = dict(packet_id=packet, time_ms=time, group_path=CNC, handle=h, channel_index=6,
                  actor_net_guid=target, object_net_guid=82)

    def put(slot, value, index=None):
        key, crc = PARAMS[fn][slot]
        if index is not None:
            key, crc = f"{prefix}[{index}].{key}", None
        if type(value) is bytes:
            data, n, typed = value, len(value) * 8, {}
        elif type(value) is bool:
            data, n, typed = bytes([value]), 1, {"value_bool": value}
        elif type(value) is float:
            data, n, typed = struct.pack("<f", value), 32, {"value_f64": value}
        elif type(value) is tuple:
            (data, n), typed = value, {}
        elif fn == RESET and index is None and slot >= 9:
            data, n, typed = struct.pack("<i", value), 32, {"value_i64": value}
        else:
            data = packed(value)
            n, typed = len(data) * 8, {"value_i64": value}
        rows.append((start + len(rows), field_row(common, field_name=fn + "." + key, compatible_checksum=crc,
                                                  raw_bits=data, bit_count=n, **typed)))
        return slot, n, data

    if fn != RESET:
        put(0, amount)
    if changes is None:
        changes = ([(84, 100., 6., True), (86, 0., 0., True)] if fn == RESET
                   else [(86, 0. if fn == DECAY else 11., 0.5, True)])
    items = []
    for i, fields in enumerate(changes):
        items.append((i, [put(j, v, i) for j, v in enumerate(fields, parent + 1)]))
    put(parent, array(items))
    if fn == RESET:
        for j, value in enumerate((True, character, 1.25, number, serial), 6):
            put(j, value)
    else:
        for j, value in enumerate((controller, pawn, cause), 7):
            put(j, value)
    return rows


def edit(rows, pos, **updates):
    rows = copy.deepcopy(rows)
    rows[pos][1].update(updates)
    return rows


class TestHealthCalls(unittest.TestCase):
    def test_coordinate_types_are_checked_before_a_section_join(self):
        indices, source = zip(*call())
        for key, changed in rpc_key_aliases(source):
            with self.subTest(key=key), self.assertRaises(WireError):
                decoder().decode(list(zip(indices, changed, strict=True)))

    def rejected(self, reader, rows):
        with self.assertRaises(WireError):
            reader.decode(rows)

    def test_positive_deltas_are_not_signed_changes(self):
        for build in (BUILD, OLD):
            for fn in (HEAL, DECAY):
                result = decoder(build).decode(call(fn, build=build))
                self.assertEqual(result["function"], fn)
                self.assertEqual(result["parameters"]["HealTaken" if fn == HEAL else "DecayApplied"], 0.5)
                self.assertEqual(result["parameters"]["HealCauser" if fn == HEAL else "DecayCauser"], 210)
                self.assertEqual(result["parameters"]["EventInstigatorPawn"], 80)
                self.assertEqual(result["parameters"]["EventInstigator"], 400)
                self.assertEqual(result["parameters"]["LifeChangeBySection"], [
                    {"ChangedComponent": 86, "LifeResult": 0. if fn == DECAY else 11.,
                     "DeltaLife": 0.5, "bAliveAfterChange": True}])
        # A transmitted null is still a value.
        result = decoder().decode(call(cause=0, pawn=0, controller=0))
        self.assertEqual(result["parameters"]["HealCauser"], 0)

    def test_section_call_and_back_to_back_heads(self):
        for build in (BUILD, OLD, VERSION + "12.11"):
            rows = call(RESET, build=build)
            result = decoder(build).decode(rows)
            self.assertEqual(result["function"], RESET)
            params = result["parameters"]
            self.assertEqual([m["ChangedComponent"] for m in params.pop("LifeChangeEvents")], [84, 86])
            self.assertEqual(params, dict(bAliveOnServer=True, Character=80, NetTimestamp=1.25,
                                          RespawnNumber=2, LifeChangeEventIndex=17))
        for fn in (HEAL, DECAY, RESET):
            first = call(fn)
            second = call(fn, start=100 + len(first))
            self.assertEqual(list(wire.grouped(first + second)), [first, second])
            self.rejected(decoder(), first + second)

    def test_scope_and_actor(self):
        for fn in (HEAL, DECAY, RESET):
            rows = call(fn)
            self.rejected(decoder(VERSION + "future"), rows)
            self.rejected(decoder(OLD), rows)
            self.rejected(decoder(actors=[]), rows)
            self.rejected(decoder(actors=[dict(OPEN, packet_id=16)]), rows)
            self.rejected(decoder(actors=[dict(OPEN, channel_index=12)]), rows)
            for entry in (("Other", 80), ("DamageHandlerComponent", 90)):
                self.rejected(decoder(reg={**REG, 82: entry}), rows)
            for field, value in (("handle", 999), ("group_path", ROOT), ("object_net_guid", 83),
                                 ("actor_net_guid", 81), ("channel_index", 13)):
                self.rejected(decoder(), [(i, dict(r, **{field: value})) for i, r in rows])
                self.rejected(decoder(), edit(rows, 2, **{field: value}))
            for i in range(len(rows)):
                self.rejected(decoder(), edit(rows, i, packet_id=16))
                self.rejected(decoder(), edit(rows, i, time_ms=200))
        self.rejected(decoder(), [])
        self.rejected(decoder(VERSION + "13.00"), call())
        self.rejected(decoder(VERSION + "11.10", decl(OLD)), call(DECAY, build=OLD))

    def test_every_slot_and_header_is_required(self):
        for fn in (HEAL, DECAY, RESET):
            rows = call(fn)
            for i in range(len(rows)):
                cut = rows[:i] + rows[i + 1:]
                self.rejected(decoder(), [(j, r) for j, (_, r) in enumerate(cut)])
                self.rejected(decoder(), edit(rows, i, compatible_checksum=17))
                self.rejected(decoder(), edit(rows, i, field_name=fn + ".Unknown"))
            missing = decl()
            missing[CNC].pop(rows[0][1]["handle"])
            self.rejected(decoder(groups=missing), rows)
            for h in PARAMS[fn]:
                changed = decl()
                changed[ROOT + ":" + fn][h] = (PARAMS[fn][h][0], 9)
                self.rejected(decoder(groups=changed), rows)
            gap = [(n + int(n > 102), r) for n, r in rows]
            self.rejected(decoder(), gap)
            self.rejected(decoder(), [*rows[:-2], (rows[-2][0], rows[-1][1]), (rows[-1][0], rows[-2][1])])

    def test_child_order_parent_padding_and_typed_disagreement(self):
        rows = call()
        for i, field, value in (
            (1, "value_i64", 0), (2, "value_f64", 1000.), (4, "value_bool", False),
            (1, "field_name", HEAL + ".LifeChangeBySection[1].ChangedComponent"),
            (0, "value_str", "0.5"), (-1, "value_i64", 6), (5, "value_bool", False),
            (5, "bit_count", rows[5][1]["bit_count"] - 1),
            (5, "bit_count", rows[5][1]["bit_count"] + 1),
        ):
            self.rejected(decoder(), edit(rows, i, **{field: value}))
        data = rows[5][1]["raw_bits"]
        self.rejected(decoder(), edit(rows, 5, raw_bits=data[:-1] + b"\x80"))
        self.rejected(decoder(), edit(rows, 2, raw_bits=struct.pack("<f", 0.), value_f64=0.))
        self.rejected(decoder(), edit(rows, -1, raw_bits=b"\x03\0", bit_count=16, value_i64=1))
        self.rejected(decoder(), edit(call(RESET), -2, value_i64=8))
        self.rejected(decoder(), edit(call(RESET), -3, value_f64=1.))
        self.rejected(decoder(), edit(call(RESET), -5, raw_bits=b"\x03"))
        self.rejected(decoder(), call(amount=float("inf")))
        self.rejected(decoder(), call(changes=[]))

    def test_preserve_serialized_disagreements(self):
        result = decoder().decode(call(amount=3.))
        self.assertEqual(result["parameters"]["HealTaken"], 3.)
        self.assertEqual(result["parameters"]["LifeChangeBySection"][0]["DeltaLife"], 0.5)

    def test_result_and_parameter_key_order(self):
        result = decoder().decode(call())
        self.assertEqual(list(result), ["function", "parameters"])
        self.assertEqual(list(result["parameters"]), ["HealTaken", "LifeChangeBySection",
                                                      "EventInstigator", "EventInstigatorPawn", "HealCauser"])
        result = decoder().decode(call(RESET))
        self.assertEqual(list(result["parameters"]), ["LifeChangeEvents", "bAliveOnServer", "Character",
                                                      "NetTimestamp", "RespawnNumber", "LifeChangeEventIndex"])

    def test_placed_heal_ends_at_parent_and_checks_the_entire_static_chain(self):
        level = "Ascent_Gameplay_Dynamic"
        reg = {81: ("WindowShieldA1", 91), 83: ("DamageHandlerComponent", 81),
               87: ("ChildRegionDamageSection", 81), 91: ("PersistentLevel", 93),
               93: (level, 95), 95: ("/Game/Maps/Ascent/" + level, None)}
        opening = dict(OPEN, actor_net_guid=81, class_path=None)
        rows = [(i, dict(row, object_net_guid=83))
                for i, row in call(target=81, changes=[(87, 100., 0.5, True)])]
        static = rows[:6]
        sparse = decl()
        sparse[ROOT + ":" + HEAL] = {h: pair for h, pair in INNER.items() if h < 7}
        sparse[ROOT + ":" + HEAL][0] = ("HealTaken", 1894010429)
        for schema in (sparse, decl()):
            check = decoder(groups=schema, reg=reg, actors=[opening])
            answer = check.decode(static)
            self.assertEqual(answer["placed_actor"], {"actor_path": "WindowShieldA1", "level_path": level,
                                                      "section_path": "ChildRegionDamageSection"})
            self.assertEqual(set(answer["parameters"]), {"HealTaken", "LifeChangeBySection"})
            self.rejected(check, rows)
        for key, replacement in ((81, ("WindowShieldA3", 91)), (91, ("Persistent", 93)),
                                 (93, (level, 93)), (95, ("/Game/Maps/Other/" + level, None)),
                                 (95, (reg[95][0], 97)), (87, ("ChildRegionDamageSection", 71)),
                                 (87, ("HealthDamageSection", 81)), (83, ("Damageable", 81))):
            self.rejected(decoder(reg={**reg, key: replacement}, actors=[opening]), static)
        self.rejected(decoder(reg=reg, actors=[dict(opening, class_path=PC)]), static)
        self.rejected(decoder(VERSION + "12.08", reg=reg, actors=[opening]), static)
        with_actor = {**reg, 81: ("RespawningWallPlate_2", 91), 87: ("HealthDamageSection", 81)}
        self.assertEqual(decoder(reg=with_actor, actors=[opening]).decode(static)["placed_actor"]["actor_path"],
                         "RespawningWallPlate_2")
        name = "RespawningPlummetShootable3_UAID_" + "A" * 18 + "_1234567890"
        plummet = {**with_actor, 81: (name, 91), 93: ("Plummet_Gameplay", 95),
                   95: ("/Game/Maps/Plummet/Plummet_Gameplay", None)}
        self.assertEqual(decoder(reg=plummet, actors=[opening]).decode(static)["placed_actor"]["actor_path"], name)
        self.rejected(decoder(reg={**plummet, 81: (name + "0", 91)}, actors=[opening]), static)

    def test_only_observed_actors_can_omit_a_heal_source(self):
        phoenix = "/Game/Characters/Phoenix/Phoenix_PC.Phoenix_PC_C"
        grenadier = "/Game/Characters/Grenadier/Grenadier_PC.Grenadier_PC_C"
        phoenix_rows = call(changes=[(84, 44., 1., True)], amount=1.)[:-1]
        revived = call(changes=[(84, 72., 72., True)], amount=72.)[:6]
        for path, rows, stop in ((phoenix, phoenix_rows, 9), (grenadier, revived, 7)):
            opened = [dict(OPEN, class_path=path)]
            sparse = decl()
            for i in range(stop, 10):
                sparse[ROOT + ":" + HEAL].pop(i)
            for schema in (decl(), sparse):
                read = decoder(groups=schema, actors=opened)
                args = read.decode(rows)["parameters"]
                self.assertNotIn("HealCauser", args)
                self.assertEqual("EventInstigatorPawn" in args, path == phoenix)
                self.rejected(read, call(DECAY)[:len(rows)])
                self.rejected(read, rows[:-1])
            self.rejected(decoder(), rows)
            self.rejected(decoder(actors=opened), call(changes=[(86, 1., 1., True)], amount=1.)[:len(rows)])
            self.rejected(decoder(actors=opened), edit(rows, 0, raw_bits=struct.pack("<f", 9.), value_f64=9.))
            self.rejected(decoder(actors=opened), rows + [call()[-1]] if path == grenadier else revived)
        self.rejected(decoder(actors=[dict(OPEN, class_path=phoenix)]),
                      call(pawn=78, changes=[(84, 44., 1., True)], amount=1.)[:-1])
        self.rejected(decoder(actors=[dict(OPEN, class_path=grenadier)]),
                      call(changes=[(84, 43., 42., True)], amount=42.)[:6])
        self.rejected(decoder(actors=[dict(OPEN, class_path=phoenix)]),
                      call(changes=[(84, 44., 2., True)], amount=2.)[:-1])
        self.rejected(decoder(actors=[dict(OPEN, class_path=phoenix)]),
                      call(changes=[(84, 44., 0.5, True)], amount=1.)[:-1])
        self.rejected(decoder(actors=[dict(OPEN, class_path=phoenix)]),
                      call(changes=[(84, 44., 1., False)], amount=1.)[:-1])
        self.rejected(decoder(actors=[dict(OPEN, class_path=grenadier)]),
                      call(changes=[(84, 101., 101., True)], amount=101.)[:6])
        self.rejected(decoder(actors=[dict(OPEN, class_path=grenadier)]), phoenix_rows)
        self.rejected(decoder(VERSION + "12.01", actors=[dict(OPEN, class_path=grenadier)]), revived)

    def test_children_cannot_precede_a_non_array_parameter(self):
        rows = call()
        mixed = [rows[1], rows[0], *rows[2:]]
        self.rejected(decoder(), [(i, row) for i, (_, row) in enumerate(mixed)])
