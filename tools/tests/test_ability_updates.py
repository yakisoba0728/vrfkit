"""One synthetic cast, a location, one outcome and a target update."""
from __future__ import annotations

import json
import struct
import unittest
from collections import Counter
from types import SimpleNamespace

import support  # Puts tools/ on sys.path.
import pyarrow as pa
import pyarrow.parquet as pq
import ability_updates as casts
import extract_ability_stats as stats
from movement_evidence import Actors
from wire_bits import WireError, parse_array
from wire_fixtures import FIELD_SCHEMA, BitWriter, array, field_row, packed

GROUP = "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C"
COMPONENT = "Comp_AbilityStatisticsReplicator"
CHARACTER = "/Game/Characters/Vampire/Vampire_PC.Vampire_PC_C"
STATE = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
BUILD = "++Ares-Core+release-13.05"
EARLY = "++Ares-Core+release-12.02"
SHORT = "++Ares-Core+release-13.01"
SUBJECT = "-".join("d" * n for n in (8, 4, 4, 4, 12))
NAME = "AbilityCastsThisRound"
TABLE = "/Game/UI/InGame/CombatReport/AbilityEffects_Strings.AbilityEffects_Strings"
KEY = "HealingDone"


def declaration(build=BUILD, end=20):
    fields = {h: pair for h, pair in casts.DECLARED.items() if h <= end}
    if build == EARLY:
        fields[14] = "Statistic_2_0868666A4F6501815AB301BB615B2B5C", 2902927578
    return {GROUP: fields}


def actor(guid, cls=CHARACTER, packet=1, ch=7):
    return dict(event="open", class_path=cls, actor_net_guid=guid, time_ms=1, packet_id=packet, channel_index=ch)


def roster(build=BUILD, declared=None, obj=(COMPONENT, 40), events=None):
    def resolve(subject, row, i):
        if subject == SUBJECT:
            return {"player_state_net_guid": 88, "identity_row_ordinal": 3}
        return None

    return SimpleNamespace(build=build, declared=declaration(build) if declared is None else declared,
                           actors=Actors(events or [actor(40), actor(82, STATE, ch=9)]),
                           registry={46: obj}, resolve=resolve)


def localized(key=KEY, table=TABLE, *, flags=0, history=11, index=0, number=0, end=0, extra=False):
    bits = BitWriter().write(flags, 32).write(history, 8).write(index, 1)
    for s, sep in ((table, 0), (key, end)):
        bits.write(len(s) + 1, 32).raw(s.encode(), 8 * len(s)).write(sep, 8)
        if s == table:
            bits.write(number, 32)
    if extra:
        bits.write(0, 1)
    return bits.to_bytes()


def nest(handle, members, index=0):
    raw, width = array([(index, members)])
    return handle, width, raw


def fixture(*, target=True, effects=True, text=None, key=KEY, stat=9, stat_bits=7, subject=SUBJECT,
            where=0, player=82, raw_player=None, amount=12.5, loc_empty=False, slot=3, phase=4,
            reverse=False, target_empty=False, xyz=(9., -2., 0.), cast_time=2.25, round_number=2):
    out = []
    ids = dict(time_ms=200, packet_id=15, actor_net_guid=40, channel_index=7, object_net_guid=46, group_path=GROUP)
    first = f"{NAME}[{where}]."
    effect = first + "Effects[0]."
    recipient = effect + "AffectedTargetsArray[0]."

    def add(h, data, col=None, value=None, width=None, *, prefix=first, path=None):
        name = prefix + casts.DECLARED[h][0] if path is None else path
        cols = {} if col is None else {col: value}
        width = len(data) * 8 if width is None else width
        out.append(field_row(ids, handle=h, field_name=name, raw_bits=data, bit_count=width, **cols))
        return h, width, data

    player_text = struct.pack("<i", len(subject) + 1) + subject.encode() + b"\0"
    head = [add(3, player_text, "value_str", subject), add(4, bytes([slot]), "value_i64", slot),
            add(5, struct.pack("<i", round_number), "value_i64", round_number), add(6, bytes([phase]), "value_i64", phase),
            add(7, struct.pack("<f", cast_time), "value_f64", cast_time),
            add(8, struct.pack("<ddd", *xyz), "value_str", str(xyz))]
    path = first + casts.DECLARED[9][0]
    p = struct.pack("<ddd", 2., 3., 4.)
    if loc_empty:
        head.append(add(9, b"\x02\0\0"))
    else:
        _, w, b = nest(9, [(10, 192, p)])
        head.append(add(9, b, width=w))
        add(10, p, "value_str", "(2,3,4)", path=path + "[0]")
    head.append(add(12, bytes(4), "value_i64", 0))
    if effects:
        data, width = localized(key) if text is None else text
        effect_rows = [add(14, bytes([stat]), "value_i64", stat, stat_bits, prefix=effect),
                       add(15, data, "value_str", key, width, prefix=effect),
                       add(16, struct.pack("<f", amount), "value_f64", amount, prefix=effect),
                       add(17, struct.pack("<f", 1.5), "value_f64", 1.5, prefix=effect)]
        if target_empty:
            effect_rows.append((18, 24, b"\x02\0\0"))
        elif target:
            ref = packed(player) if raw_player is None else raw_player
            target_rows = [add(19, ref, "value_i64", player, prefix=recipient),
                           add(20, struct.pack("<f", amount), "value_f64", amount, prefix=recipient)]
            effect_rows.append(nest(18, target_rows))
        head.append(nest(13, effect_rows))
    if reverse:
        head[:2] = head[1::-1]
        out[:2] = out[1::-1]
    _, width, raw = nest(2, head, where)
    out.append(field_row(ids, field_name=NAME, handle=2, raw_bits=raw, bit_count=width, compatible_checksum=576266545))
    return out


def decode(rows, env=None, i=40):
    return casts.Decoder(env or roster()).decode(list(enumerate(rows, i)))


def parent(rows, raw, width=None):
    return [dict(rows[-1], raw_bits=raw, bit_count=len(raw) * 8 if width is None else width)]


class CastArrayTests(unittest.TestCase):
    def test_1302_short_prefix_is_checkpoint_only_and_members_still_need_a_declaration(self):
        build = "++Ares-Core+release-13.02"
        env = roster(build, declaration(build, 12))
        rows = [dict(r, checkpoint_index=3, checkpoint_id="same") for r in fixture(effects=False)]
        decoder = casts.Decoder(env, checkpoint_index=3, slots=25)
        self.assertEqual(decoder.decode(list(enumerate(rows))).size, 1)
        with self.assertRaisesRegex(WireError, "cast_layout"):
            decode(fixture(effects=False), env)
        for scope, slots in ((2, 25), (3, 24), (None, 25), (3, None)):
            with self.subTest(scope=scope, slots=slots), self.assertRaises(WireError):
                casts.Decoder(env, checkpoint_index=scope, slots=slots).decode(list(enumerate(rows)))
        full = [dict(r, checkpoint_index=3, checkpoint_id="same") for r in fixture()]
        with self.assertRaisesRegex(WireError, "cast_member"):
            decoder.decode(list(enumerate(full)))
        rows[0]["checkpoint_id"] = "changed"
        with self.assertRaisesRegex(WireError, "cast_position"):
            decoder.decode(list(enumerate(rows)))
        del env.declared[GROUP][7]
        self.assertFalse(casts.Decoder(env, checkpoint_index=3, slots=25).valid)
        self.assertFalse(casts.Decoder(roster(build, declaration(build, 17)), checkpoint_index=3, slots=25).valid)

    def test_four_levels_and_child_ordinals(self):
        rows = fixture(where=2)
        root = decode(rows)
        self.assertEqual(root.ordinal, 40 + len(rows) - 1)
        self.assertEqual((3, {2}), (root.size, root.items.keys()))
        item = root.items[2]
        self.assertEqual(item[3].value, {"player_state_net_guid": 88, "identity_row_ordinal": 3})
        self.assertNotIn(SUBJECT, repr(item))
        self.assertEqual([item[h].value for h in (4, 5, 6, 7, 8, 12)], [3, 2, 4, 2.25, (9., -2., 0.), 0])
        self.assertEqual((46, 47), (item[9].ordinal, item[9].items[0][10].ordinal))
        self.assertEqual(item[9].items[0][10].value, (2., 3., 4.))
        effect = item[13].items[0]
        self.assertEqual([effect[h].value for h in (14, 15, 16, 17)], [9, (TABLE, KEY), 12.5, 1.5])
        target = effect[18].items[0]
        self.assertEqual((82, 12.5), (target[19].value, target[20].value))
        self.assertEqual((53, 54), (target[19].ordinal, target[20].ordinal))
        self.assertIsNone(item[13].ordinal)
        self.assertFalse(effect[18].extra_zero)

    def test_unresolved_identity_has_no_account_or_placeholder(self):
        tree = decode(fixture(subject=SUBJECT.replace("d", "a")))
        self.assertIsNone(tree.items[0][3].value)

    def test_early_crc_and_both_measured_short_layouts(self):
        decode(fixture(), roster(EARLY))
        decode(fixture(), roster("++Ares-Core+release-12.03"))
        for top in (12, 17):
            env = roster(SHORT, declaration(SHORT, top))
            decode(fixture(effects=top == 17, target=False), env)
            with self.assertRaises(WireError):
                decode(fixture(), env)
            with self.assertRaises(WireError):
                decode(fixture(effects=top == 17, target=False), roster(BUILD, declaration(SHORT, top)))
        for env in (roster(BUILD, declaration(EARLY)), roster(EARLY, declaration()), roster("future")):
            with self.assertRaises(WireError):
                decode(fixture(), env)

    def test_spared_empty_windows_only_at_the_measured_depth(self):
        row = decode(fixture(loc_empty=True, target_empty=True)).items[0]
        for nested in (row[9], row[13].items[0][18]):
            self.assertEqual((1, {}, True), (nested.size, nested.items, nested.extra_zero))
        rows = fixture()
        for h, w, raw in [(13, 24, b"\x02\0\0"), (18, 16, b"\0\0"), (13, 24, b"\0\0\0"),
                          (9, 24, b"\x02\0\x02"), (13, 16, b"\x01\0")]:
            with self.assertRaises(WireError):
                decode(parent(rows, *array([(0, [(h, w, raw)])])))
        self.assertEqual({}, decode(parent(rows, b"\0\0")).items)

    def test_wrong_spared_trailer_with_an_exact_physical_window(self):
        rows = fixture(loc_empty=True)
        child = next(row for row in rows if row["handle"] == 9)
        for raw in (b"\x02\0\x01", b"\x02\x02\0", b"\x01\0\0"):
            bad = (9, 24, raw)
            with self.assertRaises(WireError):
                decode([dict(child, raw_bits=raw)] + parent(rows, *array([(0, [bad])])))
            effect = nest(13, [(18, 24, raw)])
            with self.assertRaises(WireError):
                decode(parent(rows, *array([(0, [effect])])))

    def test_wrong_level_and_undeclared_nested_container(self):
        rows = fixture()
        effect = nest(13, [(18, 16, b"\0\0")])
        empty = parent(rows, *array([(0, [effect])]))
        with self.assertRaises(WireError):
            decode(empty, roster(SHORT, declaration(SHORT, 17)))
        # No children are expected for the two nested size writes.
        self.assertEqual(0, decode(empty).items[0][13].items[0][18].size)
        for h in (18, 13):
            wrong = (h, 16, b"\0\0")
            if h == 13:
                wrong = nest(13, [wrong])
            with self.assertRaises(WireError):
                decode(parent(rows, *array([(0, [wrong])])))

    def test_source_must_be_open_matching_and_registered(self):
        for env in (roster(obj=("SomethingElse", 40)), roster(obj=(COMPONENT, 48)),
                    roster(events=[actor(40, packet=16)]), roster(events=[actor(40, STATE)]),
                    roster(events=[actor(40, ch=2)]), roster(events=[actor(40), actor(40)])):
            with self.assertRaises(WireError):
                decode(fixture(), env)
        for key, value in (("object_net_guid", 45), ("actor_net_guid", 41), ("object_net_guid", None),
                           ("object_net_guid", 40), ("group_path", "Unknown")):
            with self.assertRaises(WireError):
                decode([dict(row, **{key: value}) for row in fixture()])

    def test_malformed_parent_and_order(self):
        rows = fixture()
        raw, w = rows[-1]["raw_bits"], rows[-1]["bit_count"]
        for r in ([], rows[:-1], rows[1:], rows[:2] + rows[3:], [rows[0]] + rows, rows[:-1] + rows[-2:],
                  parent(rows, b"\0\0\0"), parent(rows, b"\x01\0\0"),
                  parent(rows, *array([(0, [])])), parent(rows, *array([(0, []), (0, [])])),
                  rows[:-1] + parent(rows, raw, w - 1), rows[:-1] + parent(rows, raw, w + 1),
                  rows[:-1] + parent(rows, raw[:-1] + b"\x80", w), fixture(reverse=True)):
            with self.assertRaises(WireError):
                decode(r)
        for key, value in (("handle", 12), ("compatible_checksum", 6), ("field_name", NAME + "2"),
                           ("value_i64", 0), ("value_str", "")):
            with self.assertRaises(WireError):
                decode(rows[:-1] + [dict(rows[-1], **{key: value})])
        numbered = list(enumerate(rows, 20))
        numbered[1] = (88, rows[1])
        with self.assertRaises(WireError):
            casts.Decoder(roster()).decode(numbered)

    def test_entire_layout_uses_declared_names_and_checksums(self):
        for h in declaration()[GROUP]:
            for what in ("name", "crc", "remove"):
                declared = declaration()
                name, crc = declared[GROUP].pop(h)
                if what == "name":
                    declared[GROUP][h] = name + "_1", crc
                elif what == "crc":
                    declared[GROUP][h] = name, crc ^ 128
                with self.subTest(handle=h, what=what), self.assertRaises(WireError):
                    decode(fixture(), roster(declared=declared))
        with self.assertRaises(WireError):
            decode(fixture(), roster(declared={GROUP: {**declaration()[GROUP], 38: ("Other", 1)}}))

    def test_child_identity_width_raw_and_typed_values(self):
        rows = fixture()
        for j, row in enumerate(rows[:-1]):
            bad = {"time_ms": 2, "packet_id": 14, "channel_index": 33, "actor_net_guid": 48, "object_net_guid": 44,
                   "group_path": "wrong", "handle": 12 if row["handle"] != 12 else 13,
                   "field_name": row["field_name"] + "2", "compatible_checksum": 77, "value_bool": False,
                   "bit_count": row["bit_count"] + 1, "raw_bits": bytes([row["raw_bits"][0] ^ 1]) + row["raw_bits"][1:]}
            for col, replacement in (("value_i64", -1), ("value_str", "bad"), ("value_f64", -1.)):
                if row[col] is not None:
                    bad[col] = replacement
            for col, replacement in bad.items():
                with self.subTest(handle=row["handle"], col=col), self.assertRaises(WireError):
                    decode(rows[:j] + [dict(row, **{col: replacement})] + rows[j + 1:])

    def test_corrupt_values_even_if_parent_and_child_match(self):
        for changes in (dict(subject=SUBJECT.upper()), dict(subject=SUBJECT + "0"), dict(stat_bits=8),
                        dict(raw_player=b"\xa5\0"), dict(amount=float("inf")), dict(xyz=(0., 1., float("inf"))),
                        dict(cast_time=float("-inf"))):
            with self.subTest(changes=list(changes)), self.assertRaises(WireError):
                decode(fixture(**changes))

    def test_ftext_framing_table_key_and_terminators(self):
        for change in (dict(flags=1), dict(history=10), dict(index=1), dict(number=2), dict(end=33),
                       dict(extra=True), dict(table="/Game/Other.Other"), dict(key=""), dict(key="Other"),
                       dict(key="A\0B"), dict(key="u" * 256)):
            with self.subTest(change=change), self.assertRaises(WireError):
                decode(fixture(text=localized(**change)))
        for key in ("A\0B", "", "u" * 256):
            with self.assertRaises(WireError):
                decode(fixture(key=key))


def subset(rows, selected):
    # A partial update still has a complete root window with matching rows.
    last = rows[-1]
    _, _, leaves = parse_array(last["raw_bits"], last["bit_count"])
    chosen = [(h, w, data) for _, h, w, data in leaves if h in selected]
    keep = {**{10: 9}, **dict.fromkeys(range(14, 21), 13)}
    children = [r for r in rows[:-1] if keep.get(r["handle"], r["handle"]) in selected]
    return children + parent(rows, *array([(0, chosen)]))


class CastReplacementTests(support.TempDirTestCase):
    def utility(self, following, first=None, crc_changed=False):
        root = self.tmp()
        fields = [{"handle": h, "name": name, "compatible_checksum": crc + (crc_changed and h == 7)}
                  for h, (name, crc) in declaration()[GROUP].items()]
        manifest = {"replay_build": BUILD, "net_field_export_groups": [{"path": GROUP, "fields": fields}],
                    "players": [{"actor_net_guid": 82, "subject": SUBJECT}]}
        (root / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        rows = list(first or fixture())
        rows.extend(dict(row, time_ms=40000, packet_id=80) for row in following)
        pq.write_table(pa.Table.from_pylist(rows, schema=FIELD_SCHEMA), root / "fields.parquet")
        return stats.build(root)["casts"]

    def test_full_write_in_a_reused_index_starts_with_no_effects(self):
        old, new = self.utility(fixture(round_number=3, slot=9, effects=False))
        self.assertEqual((2, 3), (old["round"], new["round"]))
        self.assertEqual(12.5, old["effects"][0]["affected_targets"][0]["value"])
        self.assertEqual([], new["effects"])
        self.assertEqual([{"x": 2., "y": 3., "z": 4.}], new["effect_locations"])

    def test_an_explicit_effect_without_a_target_array_clears_prior_targets(self):
        old, new = self.utility(fixture(round_number=3, slot=9, target=False, amount=6.0))
        self.assertEqual(old["effects"][0]["affected_targets"][0]["value"], 12.5)
        self.assertEqual(new["effects"][0]["value"], 6.0)
        self.assertEqual(new["effects"][0]["affected_targets"], [])

    def test_fresh_target_capacity_without_writes_does_not_restore_an_older_player(self):
        old, new = self.utility(fixture(round_number=3, slot=9, target_empty=True))
        self.assertEqual(old["effects"][0]["affected_targets"][0]["player_state_net_guid"], 82)
        self.assertEqual(new["effects"][0]["affected_targets"], [])

    def test_a_reused_location_capacity_keeps_points_only_on_sparse_cast_writes(self):
        new = fixture(round_number=3, slot=9, loc_empty=True)
        old, fresh = self.utility(new)
        self.assertEqual(old["effect_locations"], [{"x": 2., "y": 3., "z": 4.}])
        self.assertEqual(fresh["effect_locations"], [None])
        (continuation,) = self.utility(subset(new, {9}))
        self.assertEqual(continuation["effect_locations"], old["effect_locations"])

    def test_a_location_child_cannot_override_the_parent_with_an_older_point(self):
        new = fixture(round_number=3, slot=9, loc_empty=True)
        forged = [r for r in fixture(effects=False) if r["handle"] == 9]
        children = [r for r in new[:-1] if r["handle"] != 9]
        (old,) = self.utility([*children, *forged, new[-1]])
        self.assertEqual(old["round"], 2)

    def test_a_moved_cast_first_sees_the_destination_write_when_it_changes_slots(self):
        state, seen = stats.ActorState(), {}
        for index in (0, 1):
            state.cast(index).update(player=SUBJECT, round=2, slot=3, cast_time=2.5,
                                     locations=[(2., 3., 4.)], location_writers=[(10, index)])
        first = {"time_ms": 100, "packet_id": 2, "physical_row_ordinal": 10}
        moved = {"time_ms": 300, "packet_id": 5, "physical_row_ordinal": 18}
        state.last_ms = 100
        stats._snapshot(40, state, seen, Counter(), first)
        key = (40, SUBJECT, 2, 3, 2.5, None, 1)
        self.assertEqual(seen[key]["location_sources"], [first])
        state.cast(2).update(state.cast(0), location_writers=[(18, 2)])
        state.cast(0)["slot"] = 5
        state.last_ms = 300
        stats._snapshot(40, state, seen, Counter(), moved)
        self.assertEqual(seen[key]["location_sources"], [moved])
        (observation,) = seen[key]["location_history"].values()
        self.assertEqual(observation["first_source"], first)
        self.assertEqual(observation["last_source"], moved)

    def test_complete_initializer_without_a_location_window_clears_only_that_position(self):
        fields = {3, 4, 5, 6, 7, 8, 12}
        data = fixture(round_number=3, slot=5, amount=5.5)
        for extra in (set(), {13}):
            old, new = self.utility(subset(data, fields | extra))
            self.assertEqual(len(old["effect_locations"]), 1)
            self.assertEqual(new["effect_locations"], [])
            self.assertEqual([e["value"] for e in new["effects"]], [5.5] if extra else [])
        _, new = self.utility(subset(data, fields), crc_changed=True)
        self.assertEqual(len(new["effect_locations"]), 1)
        for omit in fields:
            old, new = self.utility(subset(data, fields - {omit}))
            self.assertEqual(new["effect_locations"], old["effect_locations"], omit)

    def test_sibling_location_does_not_prevent_a_reset(self):
        rows = fixture(effects=False)
        top = rows[-1]
        _, _, leaves = parse_array(top["raw_bits"], top["bit_count"])
        full = [(h, n, raw) for _, h, n, raw in leaves]
        for keep in (0, 1):
            state = stats.ActorState()
            for j in range(2):
                state.cast(j)["locations"].append((1., 2., 3.))
            point = next(r for r in rows if r["handle"] == 9)
            stats._apply_location_row(state, keep, point, {"location": 10}, Counter())
            raw = array([(j, [z for z in full if j == keep or z[0] != 9]) for j in range(2)])
            stats._apply_counts(state, *raw, {"initial": True, "effects": 13, "targets": 18, "locations": 9})
            self.assertEqual(state.casts[keep]["locations"], [(2., 3., 4.)])
            self.assertEqual(state.casts[1 - keep]["locations"], [])

    def test_sparse_replacements_still_rely_on_the_unwritten_fields(self):
        update = fixture(round_number=3, slot=9, effects=False)
        for omit in (3, 4, 5, 6, 7, 8, 12):
            selected = {3, 4, 5, 6, 7, 8, 9, 12} - {omit}
            old, new = self.utility(subset(update, selected))
            self.assertEqual(old["effects"], new["effects"])
        _, new = self.utility(update, crc_changed=True)
        self.assertEqual(new["effects"][0]["statistic"], 9)

    def test_new_item_after_an_old_item_does_not_clear_it(self):
        old, new = self.utility(fixture(round_number=3, slot=9, effects=False, where=1))
        self.assertEqual(old["effects"][0]["value"], 12.5)
        self.assertEqual(new["effects"], [])

    def test_reuse_is_local_to_each_complete_initializer_in_one_window(self):
        def combine(*writes):
            children, cells = [], []
            for rows in writes:
                children.extend(rows[:-1])
                _, _, leaves = parse_array(rows[-1]["raw_bits"], rows[-1]["bit_count"])
                cells.append((leaves[0][0], [(h, w, data) for _, h, w, data in leaves]))
            return children + parent(writes[0], *array(cells))

        first = combine(*(fixture(where=j, slot=j + 1) for j in range(4)))
        following = combine(subset(fixture(amount=7.25), {13}),
                            fixture(where=1, slot=2, round_number=3, effects=False),
                            fixture(where=2, slot=3, round_number=3, effects=False))
        casts = self.utility(following, first)
        results = {(z["round"], z["slot"]): [e["value"] for e in z["effects"]] for z in casts}
        self.assertEqual(results, {(2, 1): [7.25], (2, 2): [12.5], (2, 3): [12.5], (2, 4): [12.5],
                                   (3, 2): [], (3, 3): []})

    def test_scalar_members_from_two_positions_cannot_form_one_initializer(self):
        data = fixture(effects=False)
        _, _, leaves = parse_array(data[-1]["raw_bits"], data[-1]["bit_count"])
        parts = [(h, n, raw) for _, h, n, raw in leaves]
        state = stats.ActorState()
        for i in range(2):
            state.cast(i)["effects"].append({"value": 2.})
        stats._apply_counts(state, *array([(0, parts[:4]), (1, parts[4:])]),
                            {"initial": True, "effects": 13, "targets": 18})
        self.assertEqual([c["effects"] for c in state.casts], [[{"value": 2.}], [{"value": 2.}]])

    def test_malformed_sibling_does_not_apply_a_partial_reset(self):
        root = fixture(effects=False)[-1]
        _, _, leaves = parse_array(root["raw_bits"], root["bit_count"])
        complete = [(h, n, raw) for _, h, n, raw in leaves if h != 9]
        state = stats.ActorState()
        state.cast(0)["effects"].append({"value": 2.})
        state.cast(0)["locations"].append((4., 3., 2.))
        raw = array([(0, complete), (1, [(13, 8, bytes(1))])])
        with self.assertRaises(stats.InputError):
            stats._apply_counts(state, *raw, {"initial": True, "effects": 13, "targets": 18, "locations": 9})
        self.assertEqual(state.cast(0)["effects"], [{"value": 2.}])
        self.assertEqual(state.cast(0)["locations"], [(4., 3., 2.)])

    def test_one_short_window_cannot_trigger_the_reset(self):
        rows = subset(fixture(round_number=3, slot=9, effects=False), {3, 4, 5, 6, 7, 8, 12})
        raw = rows[-1]
        _, _, leaves = parse_array(raw["raw_bits"], raw["bit_count"])
        for handle in (3, 4, 5, 6, 7, 8, 12):
            changed = [(h, w - int(h == handle), data) for _, h, w, data in leaves]
            _, new = self.utility(rows[:-1] + parent(rows, *array([(0, changed)])))
            self.assertEqual(new["effects"][0]["value"], 12.5)
            self.assertEqual(new["effect_locations"], [{"x": 2., "y": 3., "z": 4.}])

    def test_the_new_initializer_can_supply_its_own_effects(self):
        old, new = self.utility(fixture(round_number=3, amount=7.25))
        self.assertEqual(old["effects"][0]["value"], 12.5)
        self.assertEqual(new["effects"][0]["value"], 7.25)
        self.assertEqual(new["effects"][0]["affected_targets"][0]["value"], 7.25)
