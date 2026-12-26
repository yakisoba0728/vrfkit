"""Hand-written parameter slots and nested arrays for both damage notifications."""
from __future__ import annotations

import copy
import math
import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from movement_evidence import Actors
from wire_bits import WireError
from wire_fixtures import BitWriter, array, field_row, packed, rpc_key_aliases
import damage_calls as wire

BASE = "/Script/ShooterGame.DamageableComponent"
CNC = BASE + "_ClassNetCache"
POINT = "MulticastNotifyDamage_Point"
DIRECT = "MulticastNotifyDamage_Base"
PREFIX = "++Ares-Core+release-"
OLD, INSTANCE, CLASS, TAGGED, BUILD, LATE = (PREFIX + v for v in (
    "11.06", "12.03", "12.04", "12.08", "13.01", "13.11"))
TAGS = "NetworkGameplayTagNodeIndex"
PS = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
PC = "/Game/Characters/Test/Test_PC.Test_PC_C"
POST = "/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C"
GUN = "/Game/Equippables/Guns/Test/Test.Test_C"
ROOT = "/Game/Characters/Test/Smoke"
REG = {82: ("DamageHandlerComponent", 80), 84: ("HealthDamageSection", 80),
       86: ("ShieldDamageSection", 80), 109: ("Smoke_C", 111), 111: (ROOT, None)}
FIELDS = (
    ("DamageTaken", 373546733, 2316259323), ("DamageDealt", 2411199848, 335244414),
    ("bDamageKilledTarget", 1627280815, 1228896670), ("bAliveAfterDamage", 3523006155, 1964615831),
    ("EventInstigator", 3181839897, 1154088297), ("DamageCauser", 3250755477, 2455349017),
    ("DamageOrigin", 3533997598, 1801693496), ("EquippableUsed", 3290343956, 3217918666),
    ("DamageIconOverride", 3769672885, 434003909), ("DamageType", 4169273793, 2026678879),
    ("LifeChangeEvents", 314962236, 771135212), ("ChangedComponent", 1435614478, 1477578271),
    ("LifeResult", 3234979, 1537455328), ("DeltaLife", 3709621854, 4098809706),
    ("bAliveAfterChange", 3155865075, 3883502598), None,
    ("EventInstigatorPawn", 2473927862, 3295323353), ("DamagerPlayerState", 2682914242, 2156436059),
    ("KillCreditPlayerState", 2211868506, 2653195176), ("RegionalDamage", 4009348978, 1857516780),
    ("Character", 3039481810, 1975676705), ("NetTimestamp", 2428555334, 3459000585),
    ("RespawnNumber", 3039845814, 2991234449), ("LifeChangeEventIndex", 3084601965, 3814972267),
    ("VictimRespawnNumber", 3358662469, 564281702), ("bEquippableUsedZoomed", 1364725577, 105352998),
    ("bEquippableUsedInFocusMode", 2201769827, 4176443325),
)
POINT_FIELDS = (
    ("DamagedComponent", 187630108), ("DamagedBone", 2979173670), ("bIsWallPenetration", 269137466),
    ("FalloffMultiplier", 4122399917), ("DamageDirection", 1928409662), ("DamageImpactLocation", 1759610743),
    ("DamageImpactNormal", 3521208826), ("DamageImpactBoneRelativeLocation", 602636452),
)
ASSIST = (("AssistsList", 785905880), ("AssistType", 3629164937), ("Assister", 2565130596),
          ("AssistingEquippableClass", 3029460868), ("AssistTag", 2025165489))
TAIL = (("KillsForKiller", 2119060437), ("KillsForVictim", 2146627669),
        ("DeathAnimMontage", 106995534), ("DeathMontageEffectOverride", 1712763745),
        ("DeathMontageEffectOverrideContext", 2397897524), ("DeathMontageEffectOverrideIsQueued", 2973509700))


def decl(build=BUILD):
    groups = {CNC: {0: (DIRECT, 3601293819), 1: (POINT, 457657198)}, TAGS: {287: ("Assist.Smoke", 0)}}
    for fn in (POINT, DIRECT):
        omitted = set()
        if build != LATE:
            omitted.add("DamageIconOverride")
        if build not in (BUILD, LATE):
            omitted.add("KillCreditPlayerState")
        parts = [(f[0], f[1 if fn == POINT else 2]) if f else None for f in FIELDS if not f or f[0] not in omitted]
        if fn == POINT:
            parts.extend(POINT_FIELDS)
        if build == INSTANCE:
            parts.extend((*ASSIST[:3], ("AssistingEquippable", 1085356819)))
        else:
            parts.extend(ASSIST[:3 if build == OLD else 4 if build == CLASS else 5])
        parts.extend((None, *TAIL))
        groups[BASE + ":" + fn] = {h: member for h, member in enumerate(parts) if member}
    return groups


def opening(i, channel, path):
    return dict(actor_net_guid=i, event="open", class_path=path, channel_index=channel, time_ms=1, packet_id=1)


def actors():
    return [opening(20, 3, PC), opening(30, 4, PS), opening(60, 5, GUN), opening(80, 6, PC),
            opening(90, 8, PS), opening(200, 9, PS), opening(202, 10, PS), opening(204, 11, ROOT + ".Smoke_C")]


def ref(h, value):
    v = packed(value)
    return h, len(v) * 8, v


def assists(parent=34, build=BUILD, players=(200, 202)):
    parts = []
    for i, who in enumerate(players):
        code = 1 if i == 0 else 14
        item = [(parent + 1, 5, bytes([code])), ref(parent + 2, who)]
        if build != OLD:
            item.append(ref(parent + 3, (204 if build == INSTANCE else 109) if i else 0))
        if build in (TAGGED, BUILD, LATE):
            item.append(ref(parent + 4, 287 if i else 65535))
        parts.append((i, item))
    return array(parts)


def qvec(x, y, z, width=16, scaled=True):
    return BitWriter().write(width, 6).write(scaled, 1).write(x, width).write(y, width).write(z, width).to_bytes()


def fname(base, number=0):
    data = base.encode() + b"\0"
    return BitWriter().write(0, 1).write(len(data), 32).raw(data, len(data) * 8).write(number, 32).to_bytes()


def normal(x, y, z):
    return struct.pack("<HHH", *(v + 32768 for v in (x, y, z)))


def rows(build=BUILD, fn=POINT, players=(200, 202), life=True):
    ids = dict(time_ms=100, packet_id=11, channel_index=6, actor_net_guid=80,
               object_net_guid=82, group_path=CNC, handle=int(fn == POINT))
    data = {
        "DamageTaken": struct.pack("<f", 80.), "DamageDealt": struct.pack("<f", 150.),
        "bDamageKilledTarget": (b"\1", 1), "bAliveAfterDamage": (b"\0", 1),
        "EventInstigator": packed(0), "DamageCauser": packed(80), "DamageOrigin": qvec(1125, -1550, 7600),
        "EquippableUsed": packed(60), "DamageIconOverride": packed(0), "DamageType": packed(115),
        "EventInstigatorPawn": packed(20), "DamagerPlayerState": packed(30), "KillCreditPlayerState": packed(30),
        "RegionalDamage": b"\1", "Character": packed(80), "NetTimestamp": struct.pack("<f", .25),
        "RespawnNumber": struct.pack("<i", 2), "LifeChangeEventIndex": struct.pack("<i", 4),
        "VictimRespawnNumber": struct.pack("<i", 3), "bEquippableUsedZoomed": (b"\0", 1),
        "bEquippableUsedInFocusMode": (b"\0", 1), "DamagedComponent": packed(208),
        "DamagedBone": fname("Spine", 3), "bIsWallPenetration": (b"\1", 1),
        "FalloffMultiplier": struct.pack("<f", .625), "DamageDirection": normal(32767, 0, 0),
        "DamageImpactLocation": qvec(2051, -15, 76), "DamageImpactNormal": normal(-32767, 0, 0),
        "DamageImpactBoneRelativeLocation": qvec(5, -2, -3, 4), "KillsForKiller": struct.pack("<i", 9),
        "KillsForVictim": struct.pack("<i", 3), "DeathAnimMontage": packed(117),
        "DeathMontageEffectOverride": packed(0), "DeathMontageEffectOverrideContext": packed(0),
        "DeathMontageEffectOverrideIsQueued": (b"\0", 1),
    }
    result = []
    for h, (key, checksum) in decl(build)[BASE + ":" + fn].items():
        if key == "AssistsList" and players:
            data[key] = assists(h, build, players)
        if key == "LifeChangeEvents" and life:
            elements = []
            for ix, (section, delta) in enumerate(((84, -65.), (86, -15.))):
                item = [ref(h + 1, section), (h + 2, 32, struct.pack("<f", 0.)),
                        (h + 3, 32, struct.pack("<f", delta)), (h + 4, 1, b"\0")]
                for (_, w, b), (suffix, column, value) in zip(item, (
                        ("ChangedComponent", "value_i64", section), ("LifeResult", "value_f64", 0.),
                        ("DeltaLife", "value_f64", delta), ("bAliveAfterChange", "value_bool", False))):
                    result.append(field_row(ids, field_name=f"{fn}.LifeChangeEvents[{ix}].{suffix}",
                                            raw_bits=b, bit_count=w, **{column: value}))
                elements.append((ix, item))
            data[key] = array(elements)
        if key in data:
            v = data[key]
            raw, width = v if isinstance(v, tuple) else (v, len(v) * 8)
            result.append(field_row(ids, field_name=fn + "." + key,
                                    compatible_checksum=checksum, raw_bits=raw, bit_count=width))
    return result


def get(src, key):
    return next(row for row in src if row["field_name"].partition(".")[2] == key)


def put(src, key, pair):
    data, width = pair
    get(src, key).update(raw_bits=data, bit_count=width)
    return src


def decode(src=None, build=BUILD, *, declarations=None, registry=REG, events=None):
    decoder = wire.Decoder(build, decl(build) if declarations is None else declarations,
                           registry, Actors(actors() if events is None else events, include_static=True))
    return decoder.decode(list(enumerate(rows(build) if src is None else src, 100)))


SMOKE = "/Game/Characters/Mage/S0/Ability_E/GameObject_Mage_E_WorldSmoke.GameObject_Mage_E_WorldSmoke_C"
MORTAR = "/Game/Characters/Cashew/S0/Ability_E/DmgType_Cashew_E_Missile"
GRENADE = "/Game/Characters/Cashew/S0/Ability_Q/DmgType_Cashew_Q_ShellShockGrenade"
STICKY = "/Game/Characters/Grenadier/S0/Ability_Q/DmgType_Grenadier_StickyGrenade"


def smoke_registry(package):
    return {**REG, 115: (package.rsplit("/", 1)[-1] + "_C", 117), 117: (package, None)}


def smoke_hit(x=-900, y=-1170):
    src = rows(players=())
    put(src, "DamageOrigin", qvec(x, y, 305))
    put(src, "DamageDirection", (normal(32767 if x > 0 else -32768, 32767 if y > 0 else -32768, 32767), 48))
    for key in ("DamageImpactLocation", "DamageImpactBoneRelativeLocation"):
        put(src, key, qvec(0, 0, 0))
    put(src, "DamageImpactNormal", (normal(0, 0, 0), 48))
    for key in ("DamagedComponent", "Character"):
        put(src, key, (packed(0), 8))
    put(src, "RegionalDamage", (b"\5", 8))
    put(src, "DamagedBone", (b"\1\0", 9))
    put(src, "bIsWallPenetration", (b"\0", 1))
    return src


class DamageTests(unittest.TestCase):
    def test_numeric_coordinate_aliases_cannot_complete_an_rpc(self):
        for key, changed in rpc_key_aliases(rows()):
            with self.subTest(key=key), self.assertRaises(WireError):
                decode(changed)

    def test_all_positive_saturation_requires_matching_origin_and_call(self):
        def read(src, package=STICKY, path=SMOKE):
            opens = [dict(z, class_path=path) if z["actor_net_guid"] == 80 else z for z in actors()]
            return decode(src, PREFIX + "13.02", registry=smoke_registry(package), declarations=decl(), events=opens)

        self.assertEqual(read(smoke_hit(750, 950))["DamageDirection"], (1., 1., 1.))
        for key, value in (("DamageOrigin", qvec(750, -950, 305)),
                           ("DamageOrigin", qvec(750, 0, 305)),
                           ("DamageOrigin", qvec(75, 95, 305)),
                           ("DamageImpactLocation", qvec(1, 1, 1)),
                           ("DamageImpactNormal", (normal(32767, 32767, 32767), 48))):
            with self.subTest(key=key), self.assertRaises(WireError):
                read(put(smoke_hit(750, 950), key, value))
        for kw in (dict(path=PC), dict(package=GRENADE)):
            with self.assertRaises(WireError):
                read(smoke_hit(750, 950), **kw)
        with self.assertRaises(WireError):
            read(put(smoke_hit(750, 950), "DamageDirection", (normal(32767, 32767, -32768), 48)))
        # A rounded unit diagonal in the same octant is a regular ray.
        diagonal = normal(18918, 18918, 18918)
        self.assertEqual(decode(put(rows(), "DamageDirection", (diagonal, 48)))["DamageDirection"],
                         (18918 / 32767,) * 3)

    def test_saturated_smoke_direction_is_distinct_from_missing_or_unit_direction(self):
        def read(src, package=MORTAR, version="13.01", path=SMOKE):
            opens = [dict(z, class_path=path) if z["actor_net_guid"] == 80 else z for z in actors()]
            return decode(src, PREFIX + version, registry=smoke_registry(package), declarations=decl(), events=opens)

        low = -32768 / 32767
        for x, package, version in ((-900, MORTAR, "13.01"), (-800, GRENADE, "13.01"),
                                    (200, STICKY, "13.02"), (340, MORTAR, "13.02")):
            src = smoke_hit(x)
            expected = (1. if x > 0 else low, low, 1.)
            get(src, "DamageDirection")["value_str"] = "(" + ",".join(map(str, expected)) + ")"
            got = read(src, package, version)
            self.assertEqual(got["DamageDirection"], expected)
            self.assertEqual(got["DamageImpactNormal"], (0., 0., 0.))
            self.assertGreater(math.hypot(*got["DamageDirection"]), 1.7)
            get(src, "DamageDirection")["value_str"] = "(1,-1,1)"
            with self.assertRaises(WireError):
                read(src, package, version)
        for kw in (dict(path=PC), dict(version="13.05"), dict(package=STICKY),
                   dict(package=ROOT + "/DmgType_Cashew_E_Missile")):
            with self.assertRaises(WireError):
                read(smoke_hit(), **kw)
        for key, value in (("Character", (packed(80), 8)), ("DamagedComponent", (packed(64), 8)),
                           ("DamageImpactNormal", (normal(-32768, -32768, 32767), 48)),
                           ("DamageImpactNormal", (normal(-1, 0, 0), 48)),
                           ("DamageImpactLocation", qvec(0, 1, 0)),
                           ("DamageImpactBoneRelativeLocation", qvec(0, 0, 1)),
                           ("DamageDirection", (normal(-32768, 0, 32767), 48)),
                           ("DamageDirection", (normal(-32768, -32768, 32766), 48)),
                           ("DamageOrigin", qvec(-1, -500, 500)), ("DamageOrigin", qvec(500, -500, 500)),
                           ("RegionalDamage", (b"\4", 8)), ("bIsWallPenetration", (b"\1", 1)),
                           ("DamagedBone", fname("Head"))):
            with self.subTest(key=key), self.assertRaises(WireError):
                read(put(smoke_hit(), key, value))
        with self.assertRaises(WireError):
            decode(put(rows(), "DamageDirection", (normal(0, -32768, 0), 48)))

    def test_complete_damage_calls_separate_explicit_null_and_missing(self):
        for build in (OLD, INSTANCE, CLASS, TAGGED, BUILD, LATE):
            for fn in (DIRECT, POINT):
                result = decode(rows(build, fn), build)
                self.assertEqual(result["DamageTaken"], 80.)
                self.assertEqual(result["DamageDealt"], 150.)
                self.assertEqual(result["DamageOrigin"], (11.25, -15.5, 76.))
                self.assertEqual(result["LifeChangeEventIndex"], 4)
                self.assertEqual(result["KillsForVictim"], 3)
                self.assertEqual(result["DamagerPlayerState"], 30)
                self.assertEqual(result.get("KillCreditPlayerState"), 30 if build in (BUILD, LATE) else None)
                self.assertEqual(result.get("DamageIconOverride"), 0 if build == LATE else None)
                self.assertIs(result["bAliveAfterDamage"], False)
                self.assertIs(result["bDamageKilledTarget"], True)
                health, shield = result["LifeChangeEvents"]
                self.assertEqual(health["ChangedComponent"], 84)
                self.assertEqual(health["LifeResult"], 0.)
                self.assertEqual(shield["DeltaLife"], -15.)
                self.assertFalse(shield["bAliveAfterChange"])
                left, right = result["AssistsList"]
                self.assertEqual((left["AssistType"], right["AssistType"]), (1, 14))
                self.assertEqual((left["Assister"], right["Assister"]), (200, 202))
                if build == INSTANCE:
                    self.assertEqual((left["AssistingEquippable"], right["AssistingEquippable"]), (0, 204))
                    self.assertNotIn("AssistingEquippableClass", right)
                elif build != OLD:
                    self.assertEqual((left["AssistingEquippableClass"], right["AssistingEquippableClass"]), (0, 109))
                    self.assertEqual(right["equippable_path"], "Smoke_C")
                    self.assertNotIn("AssistingEquippable", right)
                else:
                    self.assertNotIn("AssistingEquippableClass", left)
                    self.assertNotIn("AssistingEquippable", left)
                if build in (TAGGED, BUILD, LATE):
                    self.assertEqual(left["AssistTag"], 65535)
                    self.assertIsNone(left["tag_name"])
                    self.assertEqual((right["AssistTag"], right["tag_name"]), (287, "Assist.Smoke"))
                else:
                    self.assertNotIn("AssistTag", right)

    def test_normal_vectors_and_numbered_fname(self):
        v = decode()
        self.assertEqual(v["DamagedBone"], "Spine_2")
        self.assertEqual(v["DamageDirection"], (1., 0., 0.))
        reversed_x = put(rows(), "DamageDirection", (normal(-32767, 0, 0), 48))
        self.assertEqual(decode(reversed_x)["DamageDirection"], (-1., 0., 0.))
        self.assertEqual(v["DamageImpactNormal"], (-1., 0., 0.))
        self.assertEqual(v["DamageImpactLocation"], (2051, -15, 76))
        self.assertEqual(v["DamageImpactBoneRelativeLocation"], (5, -2, -3))
        self.assertTrue(v["bIsWallPenetration"])
        self.assertEqual(v["FalloffMultiplier"], .625)
        self.assertNotIn("DamageDirection", decode(rows(fn=DIRECT)))
        self.assertEqual(decode(put(rows(), "DamagedBone", (b"\1\0", 9)))["DamagedBone"], "0")
        self.assertEqual(decode(put(rows(), "DamagedBone", fname("Head")))["DamagedBone"], "Head")
        alt = struct.pack("<HHH", 1, 32768, 32769)
        self.assertEqual(decode(put(rows(), "DamageImpactNormal", (alt, 48)))["DamageImpactNormal"],
                         (-1., 0., 1 / 32767))

    def test_two_calls_can_share_all_coordinates_while_arrays_are_optional(self):
        src = rows() + rows(players=()) + rows(fn=DIRECT, players=())
        reader = wire.Decoder(BUILD, decl(), REG, Actors(actors()))
        groups = list(wire.grouped(list(enumerate(src))))
        self.assertEqual(len(groups), 3)
        a, b, c = [reader.decode(group) for group in groups]
        self.assertEqual(len(a["AssistsList"]), 2)
        self.assertNotIn("AssistsList", b)
        self.assertIn("LifeChangeEvents", c)
        self.assertNotIn("AssistsList", c)
        self.assertEqual(c["DamageOrigin"], a["DamageOrigin"])
        with self.assertRaises(WireError):
            reader.decode(groups[0][:-1] + groups[1])

    def test_post_death_actor_can_receive_zero_without_a_life_array(self):
        events = actors()
        events[3]["class_path"] = POST
        for fn in (DIRECT, POINT):
            src = rows(fn=fn, life=False, players=())
            if fn == POINT:
                put(src, "bDamageKilledTarget", (b"\0", 1))
                put(src, "bAliveAfterDamage", (b"\1", 1))
            else:
                put(src, "DamageDealt", (bytes(4), 32))
            with self.assertRaises(WireError):
                decode(src, events=events)
            put(src, "DamageTaken", (bytes(4), 32))
            result = decode(src, events=events)
            self.assertNotIn("LifeChangeEvents", result)
            self.assertEqual(result["DamageTaken"], 0.)
            self.assertEqual(result["DamageDealt"], 150. if fn == POINT else 0.)
            with self.assertRaises(WireError):
                decode(src)
            put(src, "Character", (packed(0), 8))
            with self.assertRaises(WireError):
                decode(src, events=events)

    def test_typed_geometry_and_child_values_must_agree(self):
        for name, column, value in (
            ("LifeChangeEvents[0].LifeResult", "value_f64", 1.),
            ("LifeChangeEvents[0].ChangedComponent", "value_i64", 86),
            ("LifeChangeEvents[1].bAliveAfterChange", "value_bool", True),
            ("DamagedBone", "value_str", "Spine"), ("DamageDirection", "value_str", "(1,0,0.1)"),
            ("DamageImpactLocation", "value_str", "(2051,-15.5,76)"),
            ("DamageOrigin", "value_str", "(1125,-1550,7600)"), ("RegionalDamage", "value_i64", 2),
            ("AssistsList", "value_str", "[]"), ("DamageTaken", "value_i64", 80),
            ("DamageTaken", "value_f64", 81.), ("DamageType", "value_i64", 117),
            ("bDamageKilledTarget", "value_bool", False), ("KillsForVictim", "value_i64", 0),
        ):
            bad = rows()
            get(bad, name)[column] = value
            with self.subTest(name=name), self.assertRaises(WireError):
                decode(bad)

    def test_contiguous_order_and_component_identity(self):
        for name, value in (("actor_net_guid", 20), ("object_net_guid", 86), ("packet_id", 12),
                            ("channel_index", 7), ("time_ms", 101), ("group_path", BASE),
                            ("handle", 0), ("compatible_checksum", 123), ("field_name", POINT + ".DamageTaken")):
            src = rows()
            get(src, "DamageCauser")[name] = value
            with self.subTest(name=name), self.assertRaises(WireError):
                decode(src)
        for name, value in (("actor_net_guid", 20), ("object_net_guid", 87),
                            ("channel_index", 8), ("group_path", BASE), ("handle", 0)):
            with self.subTest(name=name), self.assertRaises(WireError):
                decode([{**r, name: value} for r in rows()])
        for key in ("DamageDealt", "DeathMontageEffectOverrideContext",
                    "KillCreditPlayerState", "DamagedBone", "LifeChangeEvents", "LifeChangeEvents[1].LifeResult"):
            src = rows()
            src.remove(get(src, key))
            with self.subTest(key=key), self.assertRaises(WireError):
                decode(src)
        src = rows()
        src[0], src[1] = src[1], src[0]
        with self.assertRaises(WireError):
            decode(src)
        with self.assertRaises(WireError):
            decode([], BUILD)
        decoder = wire.Decoder(BUILD, decl(), REG, Actors(actors()))
        with self.assertRaises(WireError):
            decoder.decode([(i + int(i >= 5), r) for i, r in enumerate(rows())])

    def test_bounded_scalar_and_vector_windows(self):
        for name, pair in (
            ("DamageTaken", (struct.pack("<f", math.nan), 32)),
            ("FalloffMultiplier", (struct.pack("<f", math.inf), 32)),
            ("DamagedComponent", (b"\1\0", 16)),
            ("bDamageKilledTarget", (b"\x81", 1)), ("RegionalDamage", (b"\1", 4)),
            ("DamageImpactLocation", qvec(1, 2, 3, scaled=False)),
            ("DamageOrigin", qvec(0, 0, 0, width=0)),
            ("DamageOrigin", qvec(1, 2, 3, width=33)),
            ("DamageOrigin", (b"\x51" + bytes(6), 55)),
            ("DamageImpactNormal", (bytes(6), 48)),
            ("DamageDirection", (normal(1, 2, 3), 47)),
            ("DamageIconOverride", (packed(1), 8)),
            ("DamagedBone", fname("Spine", -1)),
            ("DamagedBone", (b"\3\0\0", 17)),
        ):
            with self.subTest(name=name, width=pair[1]), self.assertRaises(WireError):
                decode(put(rows(LATE), name, pair), LATE)
        for name in ("DamageTaken", "DamagedBone", "DamageDirection", "DamageOrigin", "LifeChangeEvents",
                     "AssistsList", "NetTimestamp", "DamageType", "bDamageKilledTarget", "KillsForKiller"):
            src = rows()
            q = get(src, name)
            q["bit_count"] += 1
            if q["bit_count"] % 8 == 1:
                q["raw_bits"] += b"\0"
            with self.subTest(key=name), self.assertRaises(WireError):
                decode(src)

    def test_wrong_life_children_are_never_partially_returned(self):
        for column, value in (("field_name", POINT + ".LifeChangeEvents[2].DeltaLife"),
                              ("compatible_checksum", 1), ("value_f64", None),
                              ("bit_count", 31), ("value_str", "ok")):
            src = rows()
            get(src, "LifeChangeEvents[1].DeltaLife")[column] = value
            with self.subTest(column=column), self.assertRaises(WireError):
                decode(src)
        src = rows()
        get(src, "LifeChangeEvents[1].DeltaLife").update(raw_bits=struct.pack("<f", -7.), value_f64=-7.)
        with self.assertRaises(WireError):
            decode(src)
        for key in ("LifeChangeEvents", "AssistsList"):
            for k in (0, 1, 2, 3, -1):
                src = rows()
                leaf = get(src, key)
                payload = bytearray(leaf["raw_bits"])
                payload[k] ^= 128 if k == -1 else 2
                leaf["raw_bits"] = bytes(payload)
                with self.subTest(key=key, index=k), self.assertRaises(WireError):
                    decode(src)
            src = rows()
            leaf = get(src, key)
            raw = leaf["raw_bits"]
            leaf.update(raw_bits=bytes([raw[0] | 1, 0]) + raw[1:], bit_count=leaf["bit_count"] + 8)
            with self.assertRaises(WireError):
                decode(src)

    def test_only_present_declarations_enable_array_children(self):
        for build in (BUILD, LATE, OLD, INSTANCE):
            for fn in (POINT, DIRECT):
                key = BASE + ":" + fn
                for group in (key, CNC):
                    for h, (name, crc) in decl(build)[group].items():
                        if group == CNC and name != fn:
                            continue
                        changed = decl(build)
                        changed[group][h] = name, crc ^ 1
                        with self.subTest(build=build, fn=fn, name=name), self.assertRaises(WireError):
                            decode(rows(build, fn), build, declarations=changed)
        partial = decl()
        del partial[BASE + ":" + POINT][36]
        self.assertNotIn("AssistsList", decode(rows(players=()), declarations=partial))
        for version in ("11.05", "13.00", "13.07", "13.12"):
            with self.assertRaises(WireError):
                decode(rows(), PREFIX + version)
        with self.assertRaises(WireError):
            decode(rows(CLASS, DIRECT), PREFIX + "12.05", declarations=decl(CLASS))

    def test_assist_reference_role_and_tag_scope(self):
        for who in ((200, 200), (0, 202), (199,), (20,), (90, 200, 202, 30, 20)):
            with self.subTest(who=who), self.assertRaises(WireError):
                decode(rows(players=who))
        for override in ({109: ("Smoke", 111)}, {111: (ROOT, 113)}, {111: ("/Game/X", None)}, {}):
            with self.subTest(override=override), self.assertRaises(WireError):
                decode(registry=(REG | override) if override else {})
        for idx, declaration in ((287, ("Wrong", 0)), (287, ("Assist.Smoke", 1)),
                                 (65535, ("Assist.Damage", 0))):
            groups = decl()
            groups[TAGS][idx] = declaration
            with self.assertRaises(WireError):
                decode(declarations=groups)
        with self.assertRaises(WireError):
            decode(build=INSTANCE, events=actors()[:-1])
        for n, width, payload, ident, tag in ((0, 5, packed(109), 200, 287), (16, 5, packed(109), 200, 287),
                                              (1, 4, packed(109), 200, 287), (1, 5, packed(204), 200, 287),
                                              (1, 5, packed(109), 200, 0), (1, 5, b"\1\0", 200, 287)):
            data = array([(0, [(35, width, bytes([n])), ref(36, ident),
                               (37, 8 * len(payload), payload), ref(38, tag)])])
            with self.assertRaises(WireError):
                decode(put(rows(), "AssistsList", data))

    def test_wrong_slice_alignment_order_and_reference_roles(self):
        cases = []
        src = rows()
        cases.append(src + [copy.copy(get(src, "LifeChangeEvents[1].LifeResult"))])
        src = rows()
        row = get(src, "LifeChangeEvents[0].DeltaLife")
        src.insert(src.index(row), copy.copy(row))
        cases.append(src)
        src = rows()
        row = get(src, "LifeChangeEvents[1].bAliveAfterChange")
        src.insert(src.index(row), copy.copy(row))
        cases.append(src)
        src = rows()
        row = get(src, "DamageType")
        src.remove(row)
        src.insert(src.index(get(src, "LifeChangeEvents")), row)
        cases.append(src)
        src = rows()
        row = get(src, "DamageOrigin")
        row["raw_bits"] = row["raw_bits"][:-1] + bytes([row["raw_bits"][-1] | 128])
        cases.append(src)
        src = rows()
        row = get(src, "DamageOrigin")
        row["bit_count"] += 1
        cases.append(src)
        for i, case in enumerate(cases):
            with self.subTest(index=i), self.assertRaises(WireError):
                decode(case)
        src = rows()
        extra = []
        for ix in range(2):
            item = []
            for h, key in enumerate(("ChangedComponent", "LifeResult", "DeltaLife", "bAliveAfterChange"), 10):
                row = get(src, f"LifeChangeEvents[{ix}].{key}")
                item.append((h, row["bit_count"] - int(h == 11), row["raw_bits"]))
            extra.append((ix, item))
        with self.assertRaises(WireError):
            decode(put(src, "LifeChangeEvents", array(extra)))
        for obj in (("DamageHandlerComponent", 78), ("HealthDamageSection", 80)):
            with self.assertRaises(WireError):
                decode(registry={**REG, 82: obj})
        with self.assertRaises(WireError):
            decode([{**r, "object_net_guid": 83} for r in rows()], registry={**REG, 83: REG[82]})
        alternate = decl()
        alternate[CNC][4] = alternate[CNC][1]
        with self.assertRaises(WireError):
            decode([{**r, "handle": 4} for r in rows()], declarations=alternate)
        with self.assertRaises(WireError):
            decode(events=actors()[:3] + [opening(80, 6, PC) | {"time_ms": 101}] + actors()[4:])
        with self.assertRaises(WireError):
            decode(rows(TAGGED), PREFIX + "12.10", declarations=decl(TAGGED))
        with self.assertRaises(WireError):
            decode(rows(TAGGED), PREFIX + "13.07", declarations=decl(TAGGED))
        events = actors() + [opening(206, 11, PS), opening(208, 12, PS), opening(210, 13, PS)]
        with self.assertRaises(WireError):
            decode(rows(players=(200, 202, 206, 208, 210)), events=events)
        src = rows()
        self.assertEqual(decode(src, registry={**REG, 82: ("Damageable", 80)})["Character"], 80)
        src = [{**r, "actor_net_guid": 81, "object_net_guid": 83} for r in src]
        actual = decode(src, registry={**REG, 83: ("DamageHandlerComponent", 81)},
                        events=actors() + [opening(81, 6, None)])
        self.assertEqual(actual["DamageDealt"], 150.)
