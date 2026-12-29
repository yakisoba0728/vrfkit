"""Optional code descriptions use only verified declarations and supplied evidence."""
import struct
import unittest

import support
from reflection_labels import (
    CompletionCounts, CompletionEvidence, ControllerEvidence, Metric, ReadyingEvidence, RequestCounts,
    WinnerWrites, analytics, controller_status, readying_speed,
)
from reflection_arrays import array_bindings
from reflection_schema import BUILDS, RELEASE_PREFIX, bindings, measured, rows
from test_reflection_arrays import CURRENT, EARLY, binding, fixture
from test_reflection_methods import fixture as rpc_fixture, frame, pick, read
from wire_bits import WireError
from wire_fixtures import BitWriter, actor_row, array, packed

PLUMMET = RELEASE_PREFIX + "13.05"
COMPLETION = 1086860633
REQUEST = 2305320373
PURCHASE = 2048697847
REWARDS = 976048801
WORDS = (580216021, 2586379184, 2291969118, 807455547, 2918708098,
         357274855, 134101769, 3208797292, 3877719098)


def direct(crc, raw, build=CURRENT, saved=False):
    spec = next(bindings("analytics", build, crc, saved=saved))
    row, d = fixture(spec, (bytes([raw]), int(spec.kind[4:])))
    value, = analytics(row, build, d, saved=saved)
    return value


def leaf(handle, payload):
    data, width = payload
    return handle, width, data


def name(text, suffix=0):
    encoded = text.encode("ascii") + b"\0"
    return (BitWriter().write(0, 1).write(len(encoded), 32).raw(encoded, len(encoded) * 8)
            .write(suffix, 32).to_bytes())


class DirectTests(unittest.TestCase):
    def test_all_measured_receivers_verify_raw_bits_slots_owner_and_projection(self):
        seen = set()
        for crc, *_, mask in rows("analytics"):
            for saved in (False, True):
                build = next((b for b in BUILDS if measured(mask, b, saved)), None)
                if build is None:
                    continue
                for b in bindings("analytics", build, int(crc), saved=saved):
                    if (b, saved) in seen:
                        continue
                    seen.add((b, saved))
                    width = int(b.kind[4:])
                    value = (1 << width) - 1
                    row, d = fixture(b, (bytes([value]), width))
                    v, = analytics(dict(row, value_i64=value), build, d, saved=saved)
                    self.assertEqual((v.raw, v.bit_count, v.bit_offset, v.indices, v.label),
                                     (value, width, 0, (), None))
                    for change in (dict(value_i64=value - 1), dict(bit_count=width + 1), dict(value_bool=True),
                                   dict(object_net_guid=4), dict(field_name=b.name + "_"), dict(handle=b.handle + 1)):
                        with self.assertRaises(WireError):
                            analytics(dict(row, **change), build, d, saved=saved)
                    d.slots[b.receiver] += 1
                    with self.assertRaises(WireError):
                        analytics(row, build, d, saved=saved)
        self.assertEqual(len({b for b, _ in seen}), 236)

    def test_joint_completion_requires_a_measured_code_and_independent_end_evidence(self):
        counts = CompletionCounts()
        normal = CompletionEvidence(WinnerWrites.BOTH_AGREE, 12, 12, 12, True, False, False, False)
        surrender = normal._replace(played_rounds=11, deciding_win=False, surrender_awards=True)
        draw = normal._replace(winners=WinnerWrites.NEITHER, checkpoints=13, deciding_win=False,
                               tied=True, draw_vote_passed=True)
        for raw, facts, expected in [(1, normal, "played_round_win"), (5, surrender, "surrender_awards"),
                                     (6, draw, "voted_draw")]:
            value = direct(COMPLETION, raw, PLUMMET)
            self.assertIsNone(value.label)
            observed = counts.observe(value, facts)
            self.assertEqual(observed, value._replace(label=expected))
            for other in (facts._replace(checkpoints=10), facts._replace(played_rounds=None),
                          facts._replace(surrender_awards=None), facts._replace(winners=WinnerWrites.STATE_ONLY),
                          facts._replace(winners=WinnerWrites.CLIENT_ONLY), facts._replace(winners=WinnerWrites.BOTH_DISAGREE)):
                self.assertIsNone(counts.observe(value, other).label)
        self.assertEqual(sum(counts.observations.values()), 21)
        self.assertEqual(counts.observations[6, WinnerWrites.NEITHER, True], 4)
        for other in (draw._replace(tied=False), draw._replace(draw_vote_passed=False)):
            self.assertIsNone(counts.observe(direct(COMPLETION, 6, PLUMMET), other).label)
        self.assertIsNone(counts.observe(direct(COMPLETION, 6), draw).label)
        self.assertIsNone(counts.observe(direct(COMPLETION, 0), normal).label)
        self.assertIsNone(counts.observe(direct(PURCHASE, 2), normal))

    def test_request_calls_keep_distinct_methods_omission_and_checkpoint_property(self):
        counts = RequestCounts()
        for action, code, gun, payer in [("Cancel", 0, 0, None), ("Make", 1, 9, None), ("Fulfill", 1, 9, 8)]:
            m = pick("NetMulticast" + action + "GunRequest")
            d, source, _ = rpc_fixture(m)
            source[0].update(raw_bits=packed(gun), bit_count=8)
            source[1].update(raw_bits=bytes([code]), bit_count=2)
            if payer:
                source[2].update(raw_bits=packed(payer), bit_count=8)
            raw, = analytics(source[1], CURRENT, d, saved=False)
            self.assertEqual((raw.metric, raw.raw, raw.label), (Metric.REQUEST_STATE, code, None))
            self.assertIsNone(analytics(dict(source[1], compatible_checksum=324659959), CURRENT, d, saved=True))
            call = read(d, source, frame(source, m.handles))
            expected = "requested_gun_present" if gun else "requested_gun_cleared"
            self.assertEqual(counts.observe(call), (action.lower(), code, expected))
            self.assertEqual(counts.observations[action.lower(), code, bool(gun), bool(payer)], 1)
            cases = [(gun, raw, payer) for raw in (1 - code, 2, 3)]
            cases.append((0 if gun else 9, code, payer))
            if payer is not None:
                cases.append((gun, code, 0))
            for asset, raw, buyer in cases:
                source[0].update(raw_bits=packed(asset))
                source[1].update(raw_bits=bytes([raw]))
                if buyer is not None:
                    source[2].update(raw_bits=packed(buyer))
                other = read(d, source, frame(source, m.handles))
                self.assertEqual(counts.observe(other), (action.lower(), raw, None))
                self.assertEqual(counts.observations[action.lower(), raw, bool(asset), bool(buyer)], 1)
            with self.assertRaises(WireError):
                read(d, source, frame(source, m.handles).write(0, 1))
        self.assertEqual(sum(counts.observations.values()), 16)

    def test_source_two_only_on_matched_main_builds(self):
        self.assertEqual(direct(PURCHASE, 2).label, "fulfilled_gun_request")
        for code in (0, 12, 14, 31):
            self.assertIsNone(direct(PURCHASE, code).label)
        self.assertIsNone(direct(PURCHASE, 2, saved=True).label)
        self.assertIsNone(direct(PURCHASE, 2, RELEASE_PREFIX + "12.10").label)

    def test_ping_descriptions_require_uniform_effect_links_in_the_build(self):
        for version, code, expected in (
            ("11.06", 35, "need_support_ping"), ("11.06", 36, "enemy_here_ping"),
            ("13.05", 41, "base_ping"), ("13.05", 42, "countdown_ping"),
            ("13.05", 35, None), ("13.05", 36, None), ("13.11", 39, None),
            ("13.11", 7, None), ("china-13.11", 41, "base_ping"), ("china-13.11", 42, None),
        ):
            item = direct(2753932650, code, RELEASE_PREFIX + version)
            self.assertEqual((item.metric, item.raw, item.label), (Metric.COMM_ACTION_ENUM, code, expected))

    def test_equip_and_movement_codes_do_not_borrow_other_fields(self):
        for crc, metric, values in (
            (107481604, Metric.EQUIP_SOURCE, (0, 1, 5, 6, 9)),
            (3151779304, Metric.AUTH_EQUIP_SPEED, (0, 3, 4, 5, 6, 7)),
            (2666583754, Metric.REPLICATED_MOVEMENT_MODE, (0, 1, 2, 3, 255)),
        ):
            for version in (EARLY, CURRENT):
                for saved in (False, True):
                    for code in values:
                        item = direct(crc, code, version, saved)
                        self.assertEqual((item.metric, item.raw, item.label), (metric, code, None))
        spec = next(bindings("analytics", CURRENT, 3151779304, saved=False))
        row, d = fixture(spec, (b"\1", 3))
        for other in (2657460252, 3720275287, 678560378):
            self.assertIsNone(analytics(dict(row, compatible_checksum=other), CURRENT, d, saved=False))

    def test_equip_descriptions_require_main_stream_and_build(self):
        for version, crc, code, label in (
            ("11.06", 107481604, 2, "item_owner_assigned"),
            ("13.01", 107481604, 2, None),
            ("13.11", 107481604, 2, "item_owner_assigned"),
            ("13.06", 107481604, 4, "previous_item_relinquished"),
            ("13.05", 107481604, 4, None),
            ("13.11", 3151779304, 1, None),
            ("china-13.11", 3151779304, 2, None),
            ("13.01", 3151779304, 1, None),
            ("13.10", 3151779304, 2, None),
        ):
            item = direct(crc, code, RELEASE_PREFIX + version)
            self.assertEqual((item.raw, item.label), (code, label))
            self.assertIsNone(direct(crc, code, RELEASE_PREFIX + version, saved=True).label)

    def test_speed_labels_require_a_live_gun_and_disjoint_paired_times(self):
        spec = next(bindings("analytics", CURRENT, 3151779304, saved=False))
        row, d = fixture(spec, (b"\1", 3))
        row.update(time_ms=100, channel_index=3, packet_id=2)
        registry = {6: ("ReadyingState", 4)}
        opened = actor_row(4, "/Game/Equippables/Guns/Test.Test_C", 3)
        slow = ReadyingEvidence(opened, 6, 100, 100, 800, False, 700, 350)
        fast = slow._replace(idle_ms=450)

        def label(e, code=1, build=CURRENT, saved=False):
            source = dict(row, raw_bits=bytes([code]))
            value, = readying_speed(source, build, d, registry, e, saved=saved)
            self.assertEqual(value.raw, code)
            return value.label

        self.assertEqual(label(slow), "longer_readying")
        self.assertEqual(label(fast, 2, RELEASE_PREFIX + "china-13.11"), "shorter_readying")
        self.assertIsNone(label(slow, 1, RELEASE_PREFIX + "13.01"))
        self.assertIsNone(label(fast, 2, RELEASE_PREFIX + "13.10"))
        self.assertIsNone(label(slow, saved=True))
        for code in (0, 2, 3, 7):
            self.assertIsNone(label(slow, code))
        for change in (dict(event="close"), dict(packet_id=3), dict(time_ms=101),
                       dict(channel_index=8), dict(actor_net_guid=10),
                       dict(class_path="/Game/Equippables/Melee/Test.Test_C")):
            self.assertIsNone(label(slow._replace(live_open=dict(opened, **change))))
        for change in (dict(idle_ms=450), dict(shortest_one_ms=350), dict(longest_two_ms=0),
                       dict(readying_ms=99), dict(hand_ms=101), dict(idle_ms=99),
                       dict(readying_net_guid=8), dict(overridden=True)):
            self.assertIsNone(label(slow._replace(**change)))
        with self.assertRaisesRegex(WireError, "readying_evidence"):
            label(slow._replace(readying_net_guid=True))
        self.assertNotIn(opened["class_path"], repr(slow))
        registry[6] = ("ReadyingState", 8)
        self.assertIsNone(label(slow))


class MemberTests(unittest.TestCase):
    def test_report_assists_preserve_three_indices_and_never_borrow_rpc_tags(self):
        for build, saved in [(CURRENT, False), (CURRENT, True), (PLUMMET, True), (EARLY, False)]:
            b = binding(3363157907, build, saved)
            h = b.field_handle
            interactions = array((i, [(h + 21, 5, bytes([code]))])
                                 for i, code in [(0, 0), (2, 1), (7, 3), (10, 4), (12, 31)])
            reports = array([(5, [leaf(h + 8, interactions)])])
            children = [(2, "Reports", 385022507), (8, "Interactions", 1722537436),
                        (21, "AssistType", 1378464178)]
            row, d = fixture(b, array([(11, [leaf(h + 2, reports)])]), children)
            values = analytics(row, build, d, saved=saved)
            self.assertEqual([v.indices for v in values], [(11, 5, i) for i in (0, 2, 7, 10, 12)])
            self.assertEqual([v.raw for v in values], [0, 1, 3, 4, 31])
            self.assertTrue(all(v.metric == Metric.ASSIST_TYPE and v.bit_count == 5 for v in values))
            labels = ("Assist.Heal", "Assist.CombatBuff") if build == CURRENT else (None, None)
            self.assertEqual([v.label for v in values], [None, "prior_damage", *labels, None])
            self.assertIsNone(analytics(dict(row, compatible_checksum=785905880), build, d, saved=saved))
            d.members[b.field_group][h + 21] = "AssistType", 3629164937
            with self.assertRaises(WireError):
                analytics(row, build, d, saved=saved)

    def test_reward_static_slots_zero_high_bit_and_same_edit_gate(self):
        b = binding(REWARDS)
        h = b.field_handle
        children = [(i, "Rewards", c) for i, c in enumerate(WORDS, 1)] + [
            (10, "RewardName", 1337472711), (13, "RewardGrantStrategy", 3589631714), (14, "Source", 1118571008)]
        kill = [0, 0, 0, 0, 1, 1, 0, 0, 0]
        point = [0, 0, 0, 0, 0, 1, 0, 0, 0]
        credits = [0, 200, 0, 0, 0, 0, 0, 0, 0]
        plant = [0, 300, 0, 0, 0, 1, 0, 0, 0]
        team = [0, 300, 0, 0, 0, 0, 0, 0, 0]
        unknown = [0, 200, 2, 3, 4, 1, 6, 0x80000000, 0xFFFFFFFF]

        def reward(text, source, strategy, words, suffix=0):
            fields = [(h + i, 32, struct.pack("<I", v)) for i, v in enumerate(words, 1)]
            if text is not None:
                fields.append(leaf(h + 10, name(text, suffix)))
            fields.extend([(h + 13, 2, bytes([strategy])), (h + 14, 3, bytes([source]))])
            return fields

        payload = array([(0, reward("Kill", 1, 0, unknown)), (1, reward("Kill", 1, 0, kill)),
                         (2, reward("Kill", 0, 1, credits)), (3, reward("Death", 2, 0, point)),
                         (4, reward("BombDefused", 3, 0, point)), (5, reward("SP1-K3 Inititated", 3, 0, plant)),
                         (6, reward("SP1-K3 Inititated", 3, 0, team)), (7, reward("Kill", 1, 0, kill, suffix=1)),
                         (8, reward("Kill", 2, 0, kill)), (9, reward(None, 1, 0, kill)),
                         (10, reward("Kill", 1, 0, [])), (11, reward("Death", 7, 3, point)),
                         (12, reward("Kill", 1, 0, kill[:8])), (13, reward("SP1-K3 Inititated", 3, 0, credits))])
        row, d = fixture(b, payload, children)
        values = analytics(row, CURRENT, d, saved=False)
        self.assertEqual([(v.indices, v.raw) for v in values[:9]], [((0, i), v) for i, v in enumerate(unknown)])
        self.assertEqual([(v.indices, v.label) for v in values if v.metric == Metric.REWARD_WORD and v.label],
                         [((1, 5), "point_component"), ((2, 1), "credit_component"),
                          ((3, 5), "point_component"), ((4, 5), "point_component"),
                          ((5, 1), "credit_component"), ((5, 5), "point_component"), ((6, 1), "credit_component")])
        self.assertEqual([v.label for v in values if v.metric == Metric.REWARD_SOURCE],
                         [None, "kill", None, "death"] + ["spike_objective"] * 3 + [None] * 7)
        self.assertEqual([v.label for v in values if v.metric == Metric.REWARD_GRANT_STRATEGY],
                         [None, "immediate_grant", "round_end_credit_pool"] + ["immediate_grant"] * 4 + [None] * 7)
        d.members[b.field_group][h + 8] = "Rewards", WORDS[8]
        with self.assertRaises(WireError):
            analytics(row, CURRENT, d, saved=False)

    def test_every_complete_reward_shape_obeys_its_build_and_stream_mask(self):
        children = [(i, "Rewards", c) for i, c in enumerate(WORDS, 1)] + [
            (10, "RewardName", 1337472711), (13, "RewardGrantStrategy", 3589631714), (14, "Source", 1118571008)]
        for key, src, grant, one, four, five, mask in rows("reward_shapes"):
            src, grant, one, four, five = map(int, (src, grant, one, four, five))
            observed = False
            for build in BUILDS:
                for saved in (False, True):
                    enabled = measured(mask, build, saved)
                    b = next(array_bindings(build, REWARDS, saved=saved), None)
                    if b is None:
                        self.assertFalse(enabled)
                        continue
                    observed |= enabled
                    h = b.field_handle
                    words = (0, one, 0, 0, four, five, 0, 0, 0)
                    fields = [(h + i, 32, struct.pack("<I", v)) for i, v in enumerate(words, 1)]
                    fields.extend([leaf(h + 10, name(key)), (h + 13, 2, bytes([grant])), (h + 14, 3, bytes([src]))])
                    row, d = fixture(b, array([(0, fields)]), children)
                    values = analytics(row, build, d, saved=saved)
                    expected = {9}
                    if one:
                        expected.add(1)
                    if five:
                        expected.add(5)
                    if src:
                        expected.add(10)
                    self.assertEqual({i for i, v in enumerate(values) if v.label}, expected if enabled else set())
            self.assertTrue(observed)

    def test_type_names_require_a_populated_slot_and_all_companions(self):
        b = binding(1374206702)
        h = b.field_handle
        children = [(1, "AbilityTuningTag", 469025759), (2, "Type", 1038463158), (3, "BoolValue", 2934329932),
                    (4, "IntValue", 1796445795), (5, "FloatValue", 2892091147), (6, "ClassValue", 542250176)]
        cases = [(0, 1, 0, 0., 0), (1, 0, 7, 0., 0), (2, 0, 0, 0.125, 0), (3, 1, 0, 0., 129),
                 (0, 0, 0, 0., 0), (2, 0, 0, -0., 0), (3, 1, 0, 0., 130), (1, 0, 1, 0.5, 0)]
        edits = []
        for i, (code, flag, integer, number, guid) in enumerate(cases):
            fields = [(h + 1, 8, packed(i)), (h + 2, 3, bytes([code])), (h + 3, 1, bytes([flag])),
                      (h + 4, 32, struct.pack("<i", integer)), (h + 5, 32, struct.pack("<f", number)),
                      (h + 6, len(packed(guid)) * 8, packed(guid))]
            edits.append((i, fields))
        edits.append((9, [(h + 2, 3, b"\1")]))
        row, d = fixture(b, array(edits), children)
        values = analytics(row, CURRENT, d, saved=False)
        self.assertEqual([v.label for v in values], ["BoolValue", "IntValue", "FloatValue", "ClassValue"] + [None] * 5)
        self.assertEqual([v.raw for v in values], [0, 1, 2, 3, 0, 2, 3, 1, 1])

    def test_configuration_and_connection_codes_stay_raw_and_sparse(self):
        for root, rel, name_, crc, width in ((2281685007, 1, "GameRuleBoolValues", 3120757323, 8),
                                              (1274837508, 1, "GameFeatureToggleValues", 3457469092, 8),
                                              (1349268968, 3, "ConnectionStatus", 2394924769, 3)):
            b = binding(root)
            members = [(rel, name_, crc)]
            payload = array((5 + 2 * i, [(b.field_handle + rel, width, bytes([i]))]) for i in range(5))
            row, d = fixture(b, payload, members)
            values = analytics(row, CURRENT, d, saved=False)
            self.assertEqual([(v.indices, v.raw, v.label) for v in values],
                             [((5 + 2 * i,), i, None) for i in range(5)])
            clear, d = fixture(b)
            self.assertEqual(analytics(clear, CURRENT, d, saved=False), ())

    def test_controller_assignment_requires_fresh_status_in_the_owning_view(self):
        evidence = ControllerEvidence(100, 100, 4, 2, 1, 0)
        receivers = 0
        for saved in (False, True):
            for b in array_bindings(CURRENT, 1349268968, saved=saved):
                receivers += 1
                owner = b.receiver == "/Script/ShooterGame.OwnerExclusivePlayerInfo"
                members = [(3, "ConnectionStatus", 2394924769)]
                for code in (1, 2, 3, 4, 7):
                    raw = array([(0, [(b.field_handle + 3, 3, bytes([4]))]),
                                 (2, [(b.field_handle + 3, 3, bytes([code]))])])
                    row, d = fixture(b, raw, members)
                    row["time_ms"] = 100
                    before = analytics(row, CURRENT, d, saved=saved)
                    other, status = controller_status(row, CURRENT, d, evidence, saved=saved)
                    self.assertEqual(before[0], other)
                    expected = "controller_assignment" if owner and not saved and code == 4 else None
                    self.assertEqual(status, before[1]._replace(label=expected))
                    for change in (dict(slot=1), dict(assignment_ms=99), dict(view_owner_write_ms=99),
                                   dict(view_actor_net_guid=6),
                                   dict(matching_nonzero_views=0), dict(matching_nonzero_views=2),
                                   dict(prior_matches=1)):
                        result = controller_status(row, CURRENT, d, evidence._replace(**change), saved=saved)
                        self.assertEqual(result, before)
                    with self.assertRaises(WireError):
                        controller_status(row, CURRENT, d, evidence._replace(slot=True), saved=saved)
        self.assertEqual(receivers, 4)
