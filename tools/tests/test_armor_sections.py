"""Independent damage windows for the armor history."""
import struct
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import armor_sections as sections
from test_armor_wire import (BASIC, BUILD, DECL, HEAVY, NATIVE, PLASMA, PREFIX, REGISTRY,
                             SLOTS, decoder, opening, source)
from wire_bits import WireError
from wire_fixtures import array, packed, rpc_key_aliases

BASE = "/Script/ShooterGame.DamageableComponent"
CACHE = BASE + "_ClassNetCache"
POINT = "MulticastNotifyDamage_Point"
DIRECT = "MulticastNotifyDamage_Base"
RESET = "MulticastSectionLifeChange"
PRE = PREFIX + "12.00"
LATE = PREFIX + "13.10"
PAWN = "/Game/Characters/Example.Example_C"
LIVE = [opening(PLASMA), {**opening(PAWN, 26), "channel_index": 12}]
PROPS = {POINT: {
    0: ("DamageTaken", 373546733), 9: ("LifeChangeEvents", 314962236),
    10: ("ChangedComponent", 1435614478), 11: ("LifeResult", 3234979),
    12: ("DeltaLife", 3709621854), 13: ("bAliveAfterChange", 3155865075),
    22: ("LifeChangeEventIndex", 3084601965)},
    DIRECT: {
    0: ("DamageTaken", 2316259323), 9: ("LifeChangeEvents", 771135212),
    10: ("ChangedComponent", 1477578271), 11: ("LifeResult", 1537455328),
    12: ("DeltaLife", 4098809706), 13: ("bAliveAfterChange", 3883502598),
    22: ("LifeChangeEventIndex", 3814972267)},
    RESET: {
    0: ("LifeChangeEvents", 785272984), 1: ("ChangedComponent", 1916404200),
    2: ("LifeResult", 2548634715), 3: ("DeltaLife", 1295195562),
    4: ("bAliveAfterChange", 68895389), 10: ("LifeChangeEventIndex", 4106646596)},
}
CACHE_DECL = {0: (DIRECT, 3601293819), 1: (POINT, 457657198), 8: (RESET, 1280092974)}


def scope(build=BUILD):
    old = build == PRE
    delta = 1 if build == LATE else -1 if old else 0
    slots = {**SLOTS, CACHE: 6 if old else 9}
    decl = {**DECL, CACHE: {h - 3 if old and h == 8 else h: value for h, value in CACHE_DECL.items()}}
    for fn, props in PROPS.items():
        path = BASE + ":" + fn
        decl[path] = {h + (delta if h == 22 else int(build == LATE and h > 0 and fn != RESET)): member
                      for h, member in props.items()}
        slots[path] = 12 if fn == RESET else (47 if fn == POINT else 39) + (-3 if old else delta)
    return decl, slots


def environment(build=BUILD, **changes):
    groups, slots = scope(build)
    return decoder(**{"declarations": groups, "slots": slots, "build": build, "opens": LIVE, **changes})


def element(ref, life, delta, first=10, live=True):
    blob = packed(ref)
    return [(first, len(blob) * 8, blob),
            (first + 1, 32, struct.pack("<f", life)),
            (first + 2, 32, struct.pack("<f", delta)),
            (first + 3, 1, bytes([live]))]


def call(fn=POINT, build=BUILD, *, entries=None, index=11, amount=15.25):
    h = (0 if fn == DIRECT else 1 if fn == POINT else 5 if build == PRE else 8)
    first = 1 if fn == RESET else 11 if build == LATE else 10
    if entries is None:
        entries = [element(180, 94.75, -5.25, first), element(44, 15., -10., first)]
    params = {key: num for key, num in PROPS[fn].values()}

    def member(suffix, bits, **kwargs):
        return source(CACHE, h, fn + "." + suffix, params[suffix], bits, actor_net_guid=26,
                      object_net_guid=200, channel_index=12, **kwargs)

    rows = []
    if fn != RESET:
        rows.append((100, member("DamageTaken", struct.pack("<f", amount), value_f64=amount)))
    if entries:
        raw, width = array(list(enumerate(entries)))
        rows.append((111, member("LifeChangeEvents", raw, width=width)))
    rows.append((130, member("LifeChangeEventIndex", struct.pack("<i", index), value_i64=index)))
    return rows


def swap(rows, at=-2, **changes):
    result = list(rows)
    i, row = result[at]
    result[at] = (i, {**row, **changes})
    return result


class SectionTests(unittest.TestCase):
    def test_non_integer_ordinals_cannot_form_a_damage_projection(self):
        for position in range(3):
            rows = call()
            i, row = rows[position]
            rows[position] = (float(i), row)
            with self.subTest(position=position), self.assertRaises(WireError):
                sections.decode(environment(), rows)

    def test_coordinate_types_are_checked_before_a_section_join(self):
        indices, source = zip(*call())
        for key, changed in rpc_key_aliases(source):
            with self.subTest(key=key), self.assertRaises(WireError):
                sections.decode(environment(), list(zip(indices, changed, strict=True)))

    def test_full_windows_cover_all_three_calls_and_both_member_shifts(self):
        for fn in (POINT, DIRECT, RESET):
            for version in (PRE, BUILD, LATE):
                entries = [element(44, 24., 0., 1)] if fn == RESET else None
                rows = call(fn, version, entries=entries)
                d = sections.decode(environment(version), rows)
                self.assertEqual(d["function"], fn)
                self.assertEqual(d["event_index"], 11)
                self.assertEqual(d["array_row_ordinal"], 111)
                self.assertEqual(d["armor"]["item_net_guid"], 22)
                self.assertEqual(d["armor"]["section_net_guid"], 44)
                self.assertEqual(d["armor"]["actor_open_ordinal"], 0)
                self.assertEqual(d["character_open_ordinal"], 1)
                self.assertEqual(d["armor"]["alive_after"], True)
                self.assertEqual(d["armor"]["element_index"], int(fn != RESET))
                self.assertEqual(d["armor"]["life"], 24. if fn == RESET else 15.)
                self.assertEqual(d["armor"]["delta"], 0. if fn == RESET else -10.)
                self.assertEqual(d["damage_taken"], None if fn == RESET else 15.25)
                self.assertEqual(d["delta_sum"], 0 if fn == RESET else -15.25)
                self.assertEqual(d["damage_residual"], None if fn == RESET else 0.)
                for other in {PRE, BUILD, LATE} - {version}:
                    if (fn != RESET and LATE in (version, other)) or (fn == RESET and PRE in (version, other)):
                        with self.assertRaises(WireError):
                            sections.decode(environment(other), rows)

    def test_absence_is_distinct_from_other_sections_and_residuals_are_observations(self):
        env = environment()
        absent = sections.decode(env, call(DIRECT, entries=[]))
        self.assertIsNone(absent["array_row_ordinal"])
        self.assertIsNone(absent["armor"])
        self.assertIsNone(absent["delta_sum"])
        other = sections.decode(env, call(POINT, entries=[element(204, 0., -15.25)]))
        self.assertIsNone(other["armor"])
        self.assertEqual(other["element_count"], 1)
        self.assertEqual(other["delta_sum"], -15.25)
        conflict = sections.decode(env, call(POINT, amount=23.25))
        self.assertEqual(conflict["damage_residual"], 8.)
        self.assertEqual(conflict["unresolved_references"], 1)
        observed = sections.decode(env, call(DIRECT, entries=[element(44, 0., -1., live=False)]))
        self.assertIs(observed["armor"]["alive_after"], False)

    def test_coordinates_and_declared_positions_are_part_of_the_join(self):
        rows = call()
        for change in (dict(packet_id=53), dict(actor_net_guid=30), dict(channel_index=11),
                       dict(time_ms=101), dict(object_net_guid=202), dict(handle=0),
                       dict(compatible_checksum=0), dict(field_name=RESET + ".LifeChangeEvents"),
                       dict(group_path=NATIVE), dict(value_f64=3.)):
            with self.assertRaises(WireError):
                sections.decode(environment(), swap(rows, **change))
        for edits in (dict(value_f64=22), dict(bit_count=31), dict(compatible_checksum=0)):
            with self.assertRaises(WireError):
                sections.decode(environment(), swap(rows, 0, **edits))
        for edits in (dict(value_i64=12), dict(bit_count=31), dict(compatible_checksum=0)):
            with self.assertRaises(WireError):
                sections.decode(environment(), swap(rows, -1, **edits))
        for g, h in [(CACHE, 1), *((BASE + ":" + POINT, h) for h in PROPS[POINT])]:
            decl, slots = scope()
            decl[g][h] = ("wrong", decl[g][h][1])
            with self.assertRaises(WireError):
                sections.decode(environment(declarations=decl), rows)
        for group in (CACHE, BASE + ":" + POINT):
            slots = scope()[1]
            slots[group] += 1
            with self.assertRaises(WireError):
                sections.decode(environment(slots=slots), rows)
        for wrong in [rows[:2], [], rows[1:], [rows[0], rows[1], rows[1], rows[2]],
                      [rows[0], (100, rows[1][1]), rows[2]], list(reversed(rows))]:
            with self.assertRaises(WireError):
                sections.decode(environment(), wrong)

    def test_actor_and_component_are_independent_of_the_damage_amount(self):
        for changes in (dict(registry={**REGISTRY, 44: ("AttachedDamageSection", 52)}),
                        dict(registry={**REGISTRY, 200: ("DamageHandlerComponent", 24)}),
                        dict(registry={**REGISTRY, 200: ("Other", 26)}), dict(checkpoint=True),
                        dict(opens=LIVE[:1]), dict(opens=LIVE + LIVE),
                        dict(opens=[opening(BASIC), LIVE[1]]),
                        dict(opens=[LIVE[0], {**LIVE[1], "channel_index": 7}]),
                        dict(opens=[{**LIVE[0], "packet_id": 55}, LIVE[1]])):
            with self.assertRaises(WireError):
                sections.decode(environment(**changes), call())
        for v in (float("nan"), float("inf"), 26., -1.):
            with self.assertRaises(WireError):
                sections.decode(environment(), call(entries=[element(44, v, -1.)]))
        self.assertEqual(sections.decode(environment(opens=[opening(HEAVY), LIVE[1]]),
                                         call(entries=[element(44, 40., -10.)]))["armor"]["life"], 40.)

    def test_member_order_width_padding_and_outer_length_are_exact(self):
        good = element(44, 14., -1.)
        wrong = [good[:-1], list(reversed(good)), good + good[:1], good[:1] + [(11, 31, b"\0" * 4)] + good[2:],
                 [(10, 16, b"\1\0")] + good[1:], [(10, 8, b"\0")] + good[1:],
                 element(44, 14., float("nan")), element(44, 14., 1.), element(44, 14., -1., first=11)]
        for leaves in wrong:
            with self.assertRaises(WireError):
                sections.decode(environment(), call(entries=[leaves]))
        for entries in [[good] * 2, [element(ref, 10., -1.) for ref in (44, 66, 86, 70, 72)]]:
            with self.assertRaises(WireError):
                sections.decode(environment(), call(entries=entries))
        rows = call(entries=[good])
        raw, width = (rows[1][1][k] for k in ("raw_bits", "bit_count"))
        for data, size in [(raw[:-1] + b"\x80", width), (raw, width + 1), (raw, width - 1),
                           (raw[:-1], width), (b"\x03\0" + raw[1:], width + 8),
                           (b"\4" + raw[1:], width), (raw[:1] + b"\4" + raw[2:], width)]:
            with self.assertRaises(WireError):
                sections.decode(environment(), swap(rows, raw_bits=data, bit_count=size))

    def test_extended_leaves_and_nonzero_terminators_cannot_hide_in_the_parent(self):
        leaves = element(44, 7.5, -1.)
        for i in range(4):
            longer = list(leaves)
            h, width, raw = longer[i]
            longer[i] = (h, width + 1, raw + b"\0")
            with self.assertRaises(WireError):
                sections.decode(environment(), call(entries=[longer]))
        rows = call(entries=[leaves])
        raw, width = (rows[1][1][k] for k in ("raw_bits", "bit_count"))
        for offset in (width - 16, width - 8):
            body = bytearray(raw)
            byte, bit = divmod(offset + 1, 8)
            body[byte] |= 1 << bit
            with self.assertRaises(WireError):
                sections.decode(environment(), swap(rows, raw_bits=bytes(body)))
        same_item = environment(registry={**REGISTRY, 66: ("AttachedDamageSection", 22)})
        with self.assertRaises(WireError):
            sections.decode(same_item, call(entries=[leaves, element(66, 12., -1.)]))

    def test_final_null_reference_keeps_the_residual_without_assigning_it_to_armor(self):
        unknown = element(0, 0., -12.)
        zeros = [element(x, 0., 0.) for x in (180, 44, 192)]
        for fn in POINT, DIRECT:
            result = sections.decode(environment(), call(fn, entries=[*zeros, unknown], amount=12.))
            self.assertEqual(result["null_element"], {"element_index": 3, "life": 0., "delta": -12.,
                                                      "alive_after": True, "section_net_guid": 0})
            self.assertEqual(result["armor"]["delta"], 0.)
            self.assertEqual(result["unresolved_references"], 2)
            self.assertEqual(result["damage_residual"], 0.)
        short = sections.decode(environment(), call(POINT, entries=[zeros[0], zeros[2], unknown], amount=12.))
        self.assertEqual(short["null_element"]["element_index"], 2)
        self.assertIsNone(short["armor"])
        for wrong in [[unknown, *zeros], [*zeros, element(0, 1., -12.)], [*zeros, element(0, 0., 0.)],
                      [element(44, 15., -10.), zeros[0], unknown], [zeros[0], unknown],
                      [element(44, 0., -10.), zeros[0], unknown], [element(44, 1., 0.), zeros[0], unknown],
                      [*zeros[:2], unknown, zeros[2]],
                      [zeros[0], zeros[0], unknown]]:
            with self.assertRaises(WireError):
                sections.decode(environment(), call(POINT, entries=wrong))

    def test_depleted_plasma_can_precede_an_unassigned_final_change(self):
        version = PREFIX + "13.04"
        character = "/Game/Characters/Grenadier/Grenadier_PC.Grenadier_PC_C"
        actors = [LIVE[0], {**LIVE[1], "class_path": character}]
        refs = {**REGISTRY, 180: ("ShieldDamageSection", 26), 192: ("HealthDamageSection", 26)}
        values = [(44, 0., -20., False), (180, 0., 0., False), (192, 0., 0., False),
                  (0, 0., -100., False)]

        def parse(leaves=values, *, fn=DIRECT, release=version, opens=actors, registry=refs, amount=120.):
            env = environment(release, opens=opens, registry=registry)
            parts = [element(r, life, d, live=b) for r, life, d, b in leaves]
            return sections.decode(env, call(fn, release, entries=parts, amount=amount))

        result = parse()
        self.assertEqual(result["armor"]["element_index"], 0)
        self.assertEqual(result["armor"]["delta"], -20.)
        self.assertEqual(result["null_element"], {"section_net_guid": 0, "element_index": 3, "life": 0.,
                                                  "delta": -100., "alive_after": False})
        self.assertEqual(result["damage_residual"], 0.)
        self.assertEqual(result["unresolved_references"], 0)
        for change in (dict(fn=POINT), dict(release=BUILD), dict(opens=LIVE),
                       dict(opens=[opening(HEAVY), actors[1]]), dict(amount=100.), dict(registry=REGISTRY),
                       dict(registry={**refs, 180: ("ShieldDamageSection", 32)}),
                       dict(registry={**refs, 192: ("HealthDamageSection", 32)}),
                       dict(registry={**refs, 44: ("Other", 22)})):
            with self.assertRaisesRegex(WireError, "armor_damage_null"):
                parse(**change)
        for order in ((1, 0, 2, 3), (0, 2, 1, 3), (0, 2, 3), (0, 1, 3)):
            with self.assertRaisesRegex(WireError, "armor_damage_null"):
                parse([values[i] for i in order])
        for i in range(4):
            for j, value in ((1, 1.), (2, -30. if not i else -2.), (3, True)):
                if i == 3 and j == 2:
                    continue
                changed = [list(part) for part in values]
                changed[i][j] = value
                with self.assertRaisesRegex(WireError, "armor_damage_null"):
                    parse(changed, amount=-sum(z[2] for z in changed))
        for pos in (1, 2):
            malformed = [list(part) for part in values]
            old = malformed[pos][0]
            malformed[pos][0] = old + 1
            with self.assertRaisesRegex(WireError, "armor_damage_null"):
                parse(malformed, registry={**refs, old + 1: refs[old]})

    def test_wrong_scope_and_wrong_route_cannot_inherit_valid_parameter_declarations(self):
        reset = call(RESET, entries=[element(44, 22., 0., 1)])
        for seq in [reset[:1], [*reset, (140, reset[-1][1])], call(index=0),
                    call(RESET, entries=[element(44, 22., -1., 1)]),
                    [(i, {**row, "group_path": NATIVE}) for i, row in call()],
                    [(i, {**row, "handle": 0}) for i, row in call()],
                    [(i, {**row, "checkpoint_index": 0}) for i, row in call()]]:
            with self.assertRaises(WireError):
                sections.decode(environment(), seq)
        with self.assertRaises(WireError):
            sections.decode(environment(PREFIX + "13.99"), reset)
        with self.assertRaises(WireError):
            sections.decode(environment(PREFIX + "13.99"), call(RESET, entries=[element(204, 0., 0., 1)]))
        self.assertEqual(list(sections.grouped(reset + reset[-1:])), [reset, reset[-1:]])

    def test_grouping_separates_successive_same_packet_calls_and_retains_partials(self):
        groups = [call(), call(), call(DIRECT, entries=[]), call(RESET, entries=[element(44, 21., 0., 1)])]
        rows = [x for group in groups for x in group]
        self.assertEqual(list(sections.grouped(rows)), groups)
        self.assertEqual(list(sections.grouped(rows[:2] + rows[3:])), [groups[0][:2], *groups[1:]])
        self.assertEqual(list(sections.grouped(rows[:1])), [rows[:1]])


if __name__ == "__main__":
    unittest.main()
