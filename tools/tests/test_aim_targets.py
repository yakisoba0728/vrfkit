"""Synthetic aim-target windows. No replay bytes or identifiers."""
from __future__ import annotations

import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from aim_targets import Decoder, grouped
from movement_evidence import Actors
from wire_bits import WireError
from wire_fixtures import array, field_row, packed

BUILD = "++Ares-Core+release-13.02"
BODY = "/Script/InputTooling.AimToolingSkeletalTargetComponent"
POINT = "/Script/InputTooling.AimToolingPointsTargetComponent"
SEEKER = "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C"
FIELDS = {2: ("AttachParent", 4168371630), 4: ("AttachChildren", 810359350), 5: ("AttachChildren", 204961225),
          14: ("bShouldBeAttached", 78135473), 19: ("TargetID", 2097128563)}
GUIDS = {202: ("PMAimToolingTarget", 200), 204: ("CollisionCylinder", 200),
         302: ("PMAimToolingPointsTarget", 300), 304: ("TheScene", 300), 306: ("PMAimToolingTargetPoint", 300)}


def declarations():
    return {POINT: FIELDS.copy(), BODY: {h: FIELDS[h] for h in (2, 14, 19)}}


def opens():
    return [dict(actor_net_guid=n, class_path=path, event="open", channel_index=n // 2, time_ms=90, packet_id=10)
            for n, path in ((200, "/Game/Test.Test_PC_C"), (300, "/Game/Test.Pawn_Moving_C"))]


def children(*values, handle=5):
    return array([(j, [(handle, len(packed(g)) * 8, packed(g))]) for j, g in enumerate(values)])


def fields(g=POINT, code=0, scope=None, first=20):
    actor = 300 if g == POINT else 200
    base = dict(actor_net_guid=actor, object_net_guid=actor + 2, channel_index=actor // 2,
                time_ms=90, packet_id=10, group_path=g)
    if scope is not None:
        base.update(checkpoint_index=scope, checkpoint_id="checkpoint")
    data = [(2, packed(actor + 4), 16, {"value_i64": actor + 4})]
    if g == POINT:
        data.append((4, *children(306), {}))
    data.extend([(14, b"\1", 1, {"value_bool": True}), (19, bytes([code]), 8, {})])
    result = []
    for h, payload, width, values in data:
        name, crc = FIELDS[h]
        result.append((first + len(result), field_row(base, handle=h, field_name=name, compatible_checksum=crc,
                                                     raw_bits=payload, bit_count=width, **values)))
    return result


def decode(rows, *, build=BUILD, members=None, registry=GUIDS, actors=None, scope=None):
    return Decoder(build, declarations() if members is None else members, registry,
                   Actors(opens() if actors is None else actors, include_static=True), scope).decode(rows)


def modify(j, **kw):
    rows = fields()
    rows[j][1].update(kw)
    return rows


def expanded(**changes):
    rows = [r for _, r in fields()]
    child = dict(rows[1], handle=5, field_name="AttachChildren[0].AttachChildren",
                 compatible_checksum=None, bit_count=16, raw_bits=packed(306), value_i64=306)
    rows.insert(1, child | changes)
    return list(enumerate(rows, 20))


class RegistrationTests(unittest.TestCase):
    def test_attachment_child_proves_one_parent_member(self):
        self.assertEqual(decode(expanded()), decode(fields()))
        for change in (dict(value_i64=None), dict(value_i64=302), dict(value_i64=306.),
                       dict(raw_bits=packed(308), value_i64=308), dict(bit_count=15),
                       dict(raw_bits=packed(310)), dict(raw_bits=None),
                       dict(field_name="AttachChildren[1].AttachChildren"),
                       dict(handle=6), dict(compatible_checksum=204961225),
                       dict(value_str="306"), dict(value_bool=True), dict(value_f64=306.),
                       dict(packet_id=11), dict(object_net_guid=222), dict(checkpoint_index=0)):
            with self.subTest(changed=change), self.assertRaises(WireError):
                decode(expanded(**change))
        for wrong in (dict(raw_bits=packed(304), bit_count=16), dict(value_i64=306)):
            bad = expanded()
            bad[2][1].update(wrong)
            with self.assertRaises(WireError):
                decode(bad)
        both = [r for _, r in expanded()]
        for rows in (both[:2] + both[1:], both[:1] + both[2:3] + both[1:2] + both[3:],
                     both[:2] + both[3:]):
            with self.assertRaises(WireError):
                decode(list(enumerate(rows)))

    def test_seeker_has_its_own_skeletal_component(self):
        actor = dict(opens()[0], class_path=SEEKER)
        name = "AimToolingSkeletalTarget"
        registry = {**GUIDS, 202: (name, 200)}
        for version in ("11.09", "12.00", "12.02"):
            item = decode(fields(BODY, 61), actors=[actor], registry=registry,
                          build="++Ares-Core+release-" + version)
            self.assertEqual((item["component_path"], item["target_id"], item["point_net_guid"]), (name, 61, None))
        for args in ({"registry": registry}, {"actors": [actor]},
                     {"actors": [actor], "registry": {**registry, 202: (name, 300)}},
                     {"actors": [dict(actor, class_path="/Other/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C")],
                      "registry": registry}):
            with self.assertRaisesRegex(WireError, "aim_component"):
                decode(fields(BODY), **args)
        with self.assertRaisesRegex(WireError, "aim_seeker_scope"):
            decode(fields(), actors=[dict(opens()[1], class_path=SEEKER)])
        with self.assertRaisesRegex(WireError, "aim_seeker_scope"):
            decode(fields(BODY, scope=0), actors=[actor], registry=registry, scope=0)
        with self.assertRaisesRegex(WireError, "aim_seeker_scope"):
            decode(fields(BODY), actors=[actor], registry=registry, build="++Ares-Core+release-11.06")

    def test_points_require_a_measured_build_and_population(self):
        for version in ("12.10", "12.11", "13.00"):
            build = "++Ares-Core+release-" + version
            self.assertEqual(decode(fields(BODY), build=build)["target_id"], 0)
            with self.assertRaisesRegex(WireError, "aim_point_scope"):
                decode(fields(), build=build)
        for cp in (0, 1):
            with self.assertRaisesRegex(WireError, "aim_point_scope"):
                decode(fields(scope=cp), scope=cp)

    def test_two_opening_layouts_preserve_zero_and_largest_measured_byte(self):
        pairs = fields(BODY) + fields(code=254, first=23)
        groups = list(grouped(iter(pairs)))
        self.assertEqual([len(rows) for rows in groups], [3, 4])
        body, point = [decode(g) for g in groups]
        self.assertEqual(body, dict(component_path="PMAimToolingTarget", actor_class="/Game/Test.Test_PC_C",
                                    actor_open_ordinal=0, parent_path="CollisionCylinder", parent_net_guid=204,
                                    point_net_guid=None, target_id=0, should_be_attached=True))
        self.assertEqual(point, dict(component_path="PMAimToolingPointsTarget", actor_class="/Game/Test.Pawn_Moving_C",
                                     actor_open_ordinal=1, parent_path="TheScene", parent_net_guid=304,
                                     point_net_guid=306, target_id=254, should_be_attached=True))
        self.assertEqual(decode(fields(BODY, 7, scope=0), scope=0)["target_id"], 7)
        self.assertEqual(decode(modify(-1, value_i64=0)), decode(fields()))

    def test_scope_and_cross_row_coordinates_are_not_interchangeable(self):
        rows = fields(BODY, 9, scope=4)
        self.assertEqual([len(g) for g in grouped(rows + fields(BODY, 9, scope=5))], [3, 3])
        for source, args in [(fields(), {"scope": 4}), (rows, {}), (rows, {"scope": 3}),
                             (fields(), {"build": "future"}), ([], {})]:
            with self.assertRaises(WireError):
                decode(source, **args)
        for key, v in (("time_ms", 91), ("packet_id", 11), ("channel_index", 7), ("actor_net_guid", 300),
                       ("object_net_guid", 3020), ("group_path", POINT), ("checkpoint_index", 5),
                       ("checkpoint_id", None), ("checkpoint_id", "other")):
            with self.subTest(key=key), self.assertRaises(WireError):
                source = fields(BODY, 9, scope=4)
                source[1][1][key] = v
                decode(source, scope=4)
        for _, r in rows:
            r["checkpoint_id"] = None
        with self.assertRaises(WireError):
            decode(rows, scope=4)

    def test_complete_run_requires_its_own_declaration_and_position(self):
        for h in FIELDS:
            for candidate in [None, ("Wrong", FIELDS[h][1]), (FIELDS[h][0], 0)]:
                with self.subTest(handle=h, pair=candidate), self.assertRaises(WireError):
                    decl = declarations()
                    decl[POINT][h] = candidate
                    decode(fields(), members=decl)
        src = fields()
        for j in range(4):
            for key, val in [("compatible_checksum", 0), ("field_name", "Wrong"), ("handle", 22)]:
                with self.assertRaises(WireError):
                    decode(modify(j, **{key: val}))
            with self.assertRaises(WireError):
                decode(src[:j] + src[j+1:])
            with self.assertRaises(WireError):
                decode(src[:j] + [(40, src[j][1])] + src[j+1:])
        for rows in (src[::-1], src + [src[-1]], src[:1] + src):
            with self.assertRaises(WireError):
                decode(rows)
        for _, r in src:
            r["group_path"] = "/Script/Other"
        with self.assertRaises(WireError):
            decode(src)

    def test_references_are_dynamic_distinct_and_under_the_opening_actor(self):
        for guid in (302, 304, 306):
            for pair in [(GUIDS[guid][0], 200), ("Other", 300), (None, None)]:
                with self.subTest(guid=guid, pair=pair), self.assertRaises(WireError):
                    decode(fields(), registry={**GUIDS, guid: pair})
        for wrong in (0, 301, 300):
            with self.assertRaises(WireError):
                rows = fields()
                for _, r in rows:
                    r["object_net_guid"] = wrong
                decode(rows, registry={**GUIDS, wrong: GUIDS[302]})
        odd = fields()
        for _, r in odd:
            r["actor_net_guid"] = 301
        with self.assertRaises(WireError):
            decode(odd, actors=[dict(opens()[1], actor_net_guid=301)],
                   registry={k: (name, 301) for k, (name, _) in GUIDS.items()})
        with self.assertRaises(WireError):
            decode(fields(BODY), registry={**GUIDS, 204: ("TheScene", 200)})
        for path in ("CollisionCylinder", "Collision", "SageWallCollision"):
            self.assertEqual(decode(fields(), registry={**GUIDS, 304: (path, 300)})["parent_path"], path)
        for kw in ({"time_ms": 80}, {"packet_id": 9}, {"channel_index": 6}, {"event": "close"}):
            with self.assertRaises(WireError):
                decode(fields(), actors=[dict(opens()[1], **kw)])
        with self.assertRaises(WireError):
            decode(fields(), actors=opens() * 2)

    def test_children_one_full_canonical_item(self):
        good, w = children(306)
        for payload, bits in (children(), children(306, 306), children(306, handle=6), children(307),
                              children(0), children(302), (good, w-1), (good + b"\0", w+8),
                              (b"\3\0" + good[1:], w+8), array([(0, [(5, 24, b"\x65\x05\0")])]),
                              array([(0, [])]), array([(1, [(5, 16, packed(306))])])):
            with self.subTest(width=bits), self.assertRaises(WireError):
                decode(modify(1, raw_bits=payload, bit_count=bits))
        with self.assertRaises(WireError):
            decode(modify(0, raw_bits=packed(304) + b"\0", bit_count=24))

    def test_literal_bytes_and_typed_columns_must_agree(self):
        for j, kw in [(0, dict(value_i64=0)), (0, dict(value_bool=True)), (1, dict(value_i64=306)),
                      (2, dict(value_bool=False)), (2, dict(value_bool=1)), (2, dict(value_f64=1.)),
                      (2, dict(value_bool=None, raw_bits=b"\0")), (2, dict(raw_bits=b"\x81")),
                      (3, dict(raw_bits=b"\xff")), (3, dict(value_str="0")), (3, dict(value_i64=1)),
                      (3, dict(value_i64=False))]:
            with self.subTest(j=j, kw=kw), self.assertRaises(WireError):
                decode(modify(j, **kw))
        for j in (2, 3):
            for kw in (dict(raw_bits=b""), dict(raw_bits=b"\1\0"), dict(raw_bits=None), dict(bit_count=7)):
                with self.assertRaises(WireError):
                    decode(modify(j, **kw))


if __name__ == "__main__":
    unittest.main()
