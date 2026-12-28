"""Declaration drift, sparse writes and RPC arguments under the shared tables."""
from collections import Counter
import struct
import unittest

import support
from checksum_model import compatible_checksum, compatible_enum_checksum
import reflection_arrays as arrays
import reflection_schema as schema
from reflection_values import KINDS
from replication_schema import Declarations
from wire_bits import WireError
from wire_fixtures import BitWriter, array, field_row, packed

CURRENT = schema.RELEASE_PREFIX + "13.11"
EARLY = schema.RELEASE_PREFIX + "11.06"
CHINA = schema.RELEASE_PREFIX + "china-13.11"


def binding(crc, build=CURRENT, saved=False):
    return next(arrays.array_bindings(build, crc, saved=saved))


def fixture(spec, value=(b"\0\0", 16), children=()):
    raw, bits = value
    row = field_row(group_path=spec.receiver, field_name=spec.name, handle=spec.handle,
                    actor_net_guid=4, object_net_guid=6 if spec.component else None,
                    compatible_checksum=spec.checksum, raw_bits=raw, bit_count=bits)
    slots = {spec.receiver: spec.slots}
    if spec.argument is None:
        members = {spec.receiver: {spec.handle: (spec.name, spec.checksum)}}
    else:
        arg = spec.argument
        function, name = spec.name.split(".", 1)
        members = {spec.receiver: {spec.handle: (function, arg.function_checksum)},
                   arg.group: {arg.handle: (name, spec.checksum)}}
        slots[arg.group] = arg.slots
    for rel, label, crc in children:
        members[spec.field_group][spec.field_handle + rel] = label, crc
    return row, Declarations(members, slots)


class ArrayDeclarations(unittest.TestCase):
    def test_round_members_continue_distinct_struct_seeds_and_keep_sparse_indices(self):
        root = compatible_checksum("RoundResults", "TArray")
        first = compatible_checksum("RoundResults", "FAresRoundResult", parent=root)
        team = compatible_checksum("TeamResults", "TArray", parent=first)
        second = compatible_checksum("TeamResults", "FAresRoundTeamResult", parent=team)
        self.assertEqual((root, team), (1690573007, 2407415955))
        for seed, sig in [(first, arrays.WINNING_TEAM_MODE), (second, arrays.TEAM_OUTCOME)]:
            self.assertEqual(sig.parent, seed)
            self.assertEqual(compatible_enum_checksum(sig.name, sig.cpp_type, 3, seed), sig.checksum)
            self.assertNotEqual(compatible_enum_checksum(sig.name, sig.cpp_type, 4, seed), sig.checksum)
        children = [(1, "WinningTeamMode", 3386225255), (4, "TeamResults", team),
                    (6, "TeamNumber", 2649477442), (8, "TeamOutcome", 188413519),
                    (11, "EliminatedTeams", 2026293610), (12, "EliminatedTeams", 2200299280)]
        teams, nt = array([(0, [(87, 32, struct.pack("<i", 9))]), (3, [(89, 3, b"\2")])])
        gone, ng = array([(1, [(93, 8, b"\0")])])
        payload = array([(5, [(82, 3, b"\7"), (85, nt, teams), (92, ng, gone)])])
        for version in ("13.09", "13.10", "13.11", "china-13.11"):
            build = schema.RELEASE_PREFIX + version
            for saved in (False, True):
                b = binding(root, build, saved)
                row, decl = fixture(b, payload, children)
                r, = arrays.array(row, build, decl, saved=saved).round_results()
                self.assertEqual((r.index, r.winning_team_mode, r.winning_team, r.round_result),
                                 (5, 7, None, None))
                self.assertEqual(r.eliminated_teams(), ((1, 0),))
                a, z = r.teams()
                self.assertEqual((a.index, a.number, a.outcome), (0, 9, None))
                self.assertEqual((z.index, z.number, z.outcome), (3, None, 2))
                for h, label, crc in [(82, "WinningTeamMode", 188413519), (85, "TeamResults", team + 1),
                                      (89, "WinningTeamMode", 3386225255)]:
                    _, bad = fixture(b, payload, children)
                    bad.members[b.receiver][h] = label, crc
                    with self.assertRaises(WireError):
                        arrays.array(row, build, bad, saved=saved)
        older = schema.RELEASE_PREFIX + "13.08"
        old = binding(root, older)
        self.assertEqual(old.handle, 81)
        row, decl = fixture(old, payload, children)
        with self.assertRaises(WireError):
            arrays.array(row, older, decl, saved=False)
        legacy = array([(0, [(84, 4, b"\0")])])
        row, decl = fixture(old, legacy, [(3, "RoundResult", 933158172)])
        result, = arrays.array(row, older, decl, saved=False).round_results()
        self.assertEqual((result.round_result, result.winning_team_mode, result.teams(), result.eliminated_teams()),
                         (0, None, None, None))

    def test_cast_effects_pair_each_key_with_its_own_statistic_and_target(self):
        from ability_updates import DECLARED

        table = BitWriter().write(0, 32).write(11, 8).write(0, 1)
        table.write(5, 32).raw(b"Test\0", 40).write(0, 32).write(4, 32).raw(b"Key\0", 32)
        raw, bits = table.to_bytes()
        label = 15, bits, raw
        target, nb = array([(2, [(19, 8, b"\0"), (20, 32, struct.pack("<f", -1.5))])])
        zero = 14, 7, b"\0"
        effects, eb = array([(0, [label]), (3, [zero]),
                             (4, [zero, label, (16, 32, bytes(4)), (18, nb, target)])])
        source = array([(1, [(9, 16, bytes(2)), (13, eb, effects)])])
        for suffix, crc in (("12.02", 2902927578), ("12.03", 1046360960), ("china-13.11", 1046360960)):
            build = schema.RELEASE_PREFIX + suffix
            spec = binding(576266545, build)
            fields = [(h - 2, DECLARED[h][0], crc if h == 14 else DECLARED[h][1])
                      for h in (9, 13, 14, 15, 16, 18, 19, 20)]
            row, decl = fixture(spec, source, fields)
            cast, = arrays.array(row, build, decl, saved=False).casts()
            self.assertEqual((cast.index, cast.player_supplied, cast.slot), (1, False, None))
            self.assertEqual(cast.locations(), ())
            first, second, third = cast.effects()
            self.assertIsNone(first.statistic_key())
            self.assertIsNone(second.statistic_key())
            self.assertIsNone(first.targets())
            self.assertEqual((third.index, third.value), (4, 0.0))
            self.assertEqual(third.statistic_key(), (0, "Test", "Key"))
            self.assertEqual(third.targets(), ((2, 0, -1.5),))
            self.assertIsNone(third._replace(localized=dict(third.localized, flags=1)).statistic_key())
            decl.members[spec.receiver][14] = DECLARED[14][0], crc ^ 2902927578 ^ 1046360960
            with self.assertRaises(WireError):
                arrays.array(row, build, decl, saved=False)

    def test_sparse_tagged_writes_do_not_infer_names_or_drop_nulls(self):
        for crc, tag, label, child, raw, key, expected in (
            (1776347100, 2145146086, "Float", 3654548506, bytes(4), "effect_floats", 0.0),
            (2603685570, 1012937640, "100", 2873024973, bytes(1), "effect_objects", 0),
            (303434240, 359220249, "59", 364538706, bytes(24), "effect_vectors", (0.0, 0.0, 0.0)),
        ):
            b = binding(crc)
            children = [(1, "58", tag), (2, label, child)]
            value = array([(2, [(b.field_handle + 2, 8 * len(raw), raw)])])
            row, decl = fixture(b, value, children)
            result = arrays.array(row, CURRENT, decl, saved=False)
            self.assertEqual(getattr(result, key)(), ((2, None, expected),))
            self.assertIsNone(result.spotted_characters())
            decl.members[b.field_group][b.field_handle + 2] = label, child ^ 1
            with self.assertRaises(WireError):
                arrays.array(row, CURRENT, decl, saved=False)
        row, decl = fixture(binding(3592556648))
        result = arrays.array(row, CURRENT, decl, saved=False)
        self.assertEqual(result.spotted_characters(), ())
        self.assertIsNone(result.effect_floats())

    def test_every_signature_round_trips_with_its_own_live_slots(self):
        roots = set()
        paths = set()
        count = 0
        for crc, by_receiver in schema._index("arrays").items():
            roots.add(crc)
            for signatures in by_receiver.values():
                for b in signatures:
                    count += 1
                    i = next(i for i, s in enumerate(b.coverage) if s != "-")
                    build = schema.BUILDS[i]
                    saved = b.coverage[i] == "C"
                    row, decl = fixture(b)
                    result = arrays.array(row, build, decl, saved=saved)
                    self.assertEqual(result.binding, b)
                    self.assertEqual(result.delta.capacity, 0)
                    self.assertFalse(result.delta.edits)
                    if result.path():
                        paths.add(crc)
                    with self.assertRaises(WireError):
                        arrays.array(dict(row, object_net_guid=4), build, decl, saved=saved)
        self.assertEqual((len(roots), len(paths), count), (91, 7, 764))

    def test_member_coverage_and_all_repeated_recipes(self):
        repeated = set()
        nested = set()
        counts = Counter()
        for (_, parent, rel, crc), edges in arrays._edges().items():
            self.assertEqual(len(edges), 1)
            name, spelling, kind, cpp, width, mask = edges[0]
            counts[kind] += 1
            if kind == "array":
                nested.add(crc)
            self.assertIn(kind, KINDS | {"empty", "point", "array", "opaque"})
            self.assertEqual((len(mask), name.endswith("*")), (29, spelling is not None))
            if cpp != "-":
                self.assertEqual(rel, 1)
                value = (compatible_checksum(name, cpp, parent=parent) if width is None else
                         compatible_enum_checksum(name, cpp, width, parent))
                if spelling is None:
                    self.assertEqual(value, crc)
                else:
                    self.assertEqual((cpp, width), ("FVector", None))
                    self.assertIn(crc, (157437919, 3691946994))
                    self.assertNotEqual(value, crc)
                repeated.add(crc)
        self.assertEqual((len(arrays._edges()), len(repeated)), (471, 48))
        self.assertEqual((len(nested), counts["array"]), (18, 23))
        self.assertEqual(len(arrays._resizes()), 11)
        self.assertTrue(all(set(m) <= set("M-") for m in arrays._resizes().values()))

    def test_layout_drift_and_bounded_main_manifest(self):
        old = binding(2281685007, EARLY)
        current = binding(2281685007, CHINA, True)
        self.assertEqual((old.slots, current.slots), (51, 82))
        row, decl = fixture(old, array([(2, [(6, 8, b"\r")])]), [(1, old.name, 3120757323)])
        self.assertEqual(arrays.array(row, EARLY, decl, saved=False).match_rules(), ((2, "game_rule", 13),))
        with self.assertRaises(WireError):
            arrays.array(row, CHINA, decl, saved=True)
        self.assertIsNone(arrays.array(row, "11.06", decl, saved=False))
        decl.slots[old.receiver] = None
        self.assertIsNotNone(arrays.array(row, EARLY, decl, saved=False))
        with self.assertRaises(WireError):
            arrays.array(row, EARLY, decl, saved=True)
        decl.members[old.receiver][old.slots] = "Other", 1
        with self.assertRaises(WireError):
            arrays.array(row, EARLY, decl, saved=False)

    def test_negative_controls_do_not_coerce_numbers_or_trust_unsigned_bytes(self):
        spec = binding(2281685007)
        row, decl = fixture(spec, array([(0, [(6, 8, b"\1")])]), [(1, spec.name, 3120757323)])
        for patch in (dict(handle=5.0), dict(actor_net_guid=True), dict(object_net_guid=0),
                      dict(compatible_checksum=float(spec.checksum)), dict(raw_bits=None),
                      dict(group_path=spec.receiver.lower()), dict(value_bool=True)):
            with self.assertRaises(WireError):
                arrays.array(dict(row, **patch), CURRENT, decl, saved=False)
        for label, crc in [(spec.name, 3120757323.0), (spec.name, 3120757324), ("other", 3120757323)]:
            decl.members[spec.receiver][6] = label, crc
            with self.assertRaises(WireError):
                arrays.array(row, CURRENT, decl, saved=False)

    def test_inherited_argument_preserves_path_coordinates_and_refuses_ambiguity(self):
        b = binding(4144369403)
        self.assertEqual((b.handle, b.field_handle), (2, 0))
        point = (1.5, -3.0, 0.25)
        row, decl = fixture(b, array([(2, [(1, 192, struct.pack("<ddd", *point))])]),
                            [(1, "InitialPoints", 3821313957)])
        update = arrays.array(row, CURRENT, decl, saved=False)
        self.assertEqual(update.path(), "initial")
        self.assertEqual(update.points(), (arrays.Point(2, point),))
        for saved, handle in [(True, 2), (False, 0)]:
            with self.assertRaises(WireError):
                arrays.array(dict(row, handle=handle), CURRENT, decl, saved=saved)
        function = "MulticastInitializeFromPoints"
        decl.members[b.receiver][2] = function, b.argument.function_checksum + 1
        with self.assertRaises(WireError):
            arrays.array(row, CURRENT, decl, saved=False)
        decl.members[b.receiver][2] = function, b.argument.function_checksum
        decl.members["/Script/Test.Other:" + function] = dict(decl.members[b.field_group])
        with self.assertRaises(WireError):
            arrays.array(row, CURRENT, decl, saved=False)

    def test_main_only_resize_and_explicit_null_reference(self):
        b = binding(301884067, EARLY)
        row, decl = fixture(b, (packed(3, 0, 0), 24))
        self.assertTrue(arrays.array(row, EARLY, decl, saved=False).delta.resize_only())
        with self.assertRaises(WireError):
            arrays.array(row, EARLY, decl, saved=True)
        row, decl = fixture(b, array([(1, [(17, 8, packed(0))])]), [(1, b.name, 2556172603)])
        unrelated = dict(row, compatible_checksum=None)
        (i, update), = arrays.arrays([unrelated, row], EARLY, decl, saved=False)
        self.assertEqual(i, 1)
        self.assertEqual([(i, ref) for i, _, ref in update.references()], [(1, 0)])

    def test_sparse_round_balance_and_unverified_generated_suffix(self):
        b = binding(2783881932, CURRENT, True)
        row, decl = fixture(b, array([(1, [(b.handle + 4, 32, bytes(4))])]),
                            [(4, "EndOfRoundMoney", 37311277)])
        update = arrays.array(row, CURRENT, decl, saved=True)
        self.assertEqual(update.round_balances(), (arrays.RoundBalance(1, None, None, None, 0, None),))
        self.assertIsNone(update.slow_time())
        self.assertIsNone(update.projectile_path())
        self.assertIsNone(update.levitations())
        self.assertIsNone(update.level_statuses())
        b = binding(3189510968)
        row, decl = fixture(b, array([(0, [(b.handle + 1, 32, bytes(4))])]),
                            [(1, "TimeSlowGoal_3_" + "0" * 32, 3168352887)])
        with self.assertRaises(WireError):
            arrays.array(row, CURRENT, decl, saved=False)

    def test_particle_group_seeds_and_generated_name_controls(self):
        seeds = set()
        for root in (2128990497, 641767524, 1307891182, 3082188509, 1006746728):
            b = binding(root)
            sig = arrays.particle_time_dilation(root)
            self.assertTrue(sig.generated)
            variant = arrays.particle_variant(root)
            self.assertTrue(variant.generated)
            self.assertEqual((variant.parent, variant.width, variant.cpp_type),
                             (sig.parent, 3, "EAresParticleVariantColor"))
            seeds.add(sig.parent)
            row, decl = fixture(b)
            self.assertEqual(arrays.array(row, CURRENT, decl, saved=False).particles(), ())
            with self.assertRaises(WireError):
                arrays.array(row, EARLY, decl, saved=False)
            for h, cpp in [(1, "TSoftObjectPtr<UParticleSystem>"), (3, "FString"), (9, "int32"), (25, "float")]:
                crc = compatible_checksum("Synthetic", cpp, parent=sig.parent)
                self.assertTrue(arrays._particle_member(root, h, "Synthetic", crc))
                self.assertFalse(arrays._particle_member(root, h, "Changed", crc))
                self.assertFalse(arrays._particle_member(root, h, "Synthetic", crc ^ 1))
            for rel, desc in [(26, variant), (27, sig)]:
                label = desc.name + "_" + "01" * 16
                value = array([(0, [(b.handle + rel, desc.width, bytes(1))])])
                row, decl = fixture(b, value, [(rel, label, desc.checksum)])
                with self.assertRaises(WireError):
                    arrays.array(row, CURRENT, decl, saved=False)
        self.assertEqual(len(seeds), 5)
        self.assertIsNone(arrays.particle_time_dilation(0))
        self.assertIsNone(arrays.particle_time_dilation(2128990497.0))
        self.assertIsNone(arrays.particle_variant(0))
        self.assertIsNone(arrays.particle_variant(2128990497.0))

    def test_particle_view_preserves_omissions_and_empty_attachment_slot(self):
        from reflection_values import Delta, Edit, Field, Member
        b = binding(2128990497)
        members = (
            Member(Field(b.handle + 3, 1082532516), 0, 32, "string", ""),
            Member(Field(b.handle + 9, 3660196024), 0, 32, "i32", -1),
            Member(Field(b.handle + 26, 1865242507), 0, 3, "code3", 0),
            Member(Field(b.handle + 27, 3109464256), 0, 2, "code2", 1),
        )
        value = arrays.ArrayUpdate(b, Delta(4, (Edit(2, members),)))
        item, = value.particles()
        self.assertEqual((item.index, item.attachment_slot, item.sort_priority, item.time_dilation), (2, "", -1, 1))
        self.assertIsNone(item.first_person)
        self.assertEqual(item.variant, 0)

    def test_slot_modifier_component_inline_and_shifted_layouts(self):
        root = compatible_checksum("SlotModifiers", "TArray")
        seed = compatible_checksum("SlotModifiers", "FSlotModifier", parent=root)
        self.assertEqual((root, seed), (94312920, 3445281665))
        for prop, crc in [("TargetSlot", 117149320), ("AddedCompatibility", 615017706)]:
            self.assertEqual(compatible_enum_checksum(prop, "EAresItemSlot", 8, seed), crc)
        for version, h, slots in [("12.03", 25, 32), ("12.04", 25, 33), ("13.09", 26, 34)]:
            build = schema.RELEASE_PREFIX + version
            for saved in (False, True):
                b = binding(root, build, saved)
                self.assertEqual((b.handle, b.slots), (h, slots))
                if slots == 32:
                    members, fields = [(h + 1, 8, packed(6))], [(1, "SlotModifiers", 92768346)]
                    expected = (2, 6, None, None)
                else:
                    members, fields = [(h + 2, 8, bytes(1))], [(2, "AddedCompatibility", 615017706)]
                    expected = (2, None, None, 0)
                row, decl = fixture(b, array([(2, members)]), fields)
                item, = arrays.array(row, build, decl, saved=saved).slot_modifiers()
                self.assertEqual(item, expected)
                decl.members[b.receiver][members[0][0]] = "AddedCompatibility", 916064802
                with self.assertRaises(WireError):
                    arrays.array(row, build, decl, saved=saved)
