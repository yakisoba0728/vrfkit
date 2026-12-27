"""`extract_ability_stats.py`: casts replayed from AbilityCastsThisRound child rows and windows."""
from __future__ import annotations

import json
import struct
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import ExportTestCase, read_parquet, run_cli
from wire_bits import MAX_ELEMENTS
from wire_fixtures import FIELD_SCHEMA, array, field_row
import extract_ability_stats as ability

HANDLES = {"Effects": 13, "AffectedTargetsArray": 18}
LOCATIONS_ARRAY, LOCATIONS_ELEMENT = 9, 10
GUID = "0123456789ABCDEF0123456789ABCDEF"
PLAYER_1 = "11111111-1111-5111-8111-111111111111"
PLAYER_2 = "22222222-2222-5222-8222-222222222222"
#: component actor, then the player-state actors the targets point at
COMP_1, COMP_2 = 300, 301
PS = {10: "subject-a", 20: "subject-b"}


def child(index, member, effect=None, target=None):
    """The exported name of one changed member."""
    path = f"AbilityCastsThisRound[{index}]."
    if effect is not None:
        path += f"Effects[{effect}]."
    if target is not None:
        path += f"AffectedTargetsArray[{target}]."
    return f"{path}{member}_7_{GUID}"


def row(t, packet, actor, name, **kw):
    return field_row(time_ms=t, packet_id=packet, actor_net_guid=actor, group_path=ability.GROUP,
                     field_name=name, **kw)


def window(t, packet, actor, elements=(), count=None):
    """The raw AbilityCastsThisRound array: `elements` are (index, leaves)."""
    bits, bit_count = array(list(elements) if count is None else
                            [*elements, (count - 1, [])])
    return row(t, packet, actor, ability.ARRAY, handle=2, bit_count=bit_count, raw_bits=bits)


def effects_leaf(*effects):
    """An outer Effects leaf holding `effects`: [(index, [target counts per AffectedTargetsArray])]."""
    elements = []
    for index, targets in effects:
        leaves = []
        if targets is not None:
            bits, count = array([(i, []) for i in range(targets)])
            leaves.append((HANDLES["AffectedTargetsArray"], count, bits))
        elements.append((index, leaves))
    bits, count = array(elements)
    return HANDLES["Effects"], count, bits


def cast_rows(t, packet, actor, index, player=PLAYER_1, slot=3, rnd=1, phase=4, cast_time=2.5,
              location="(1.0,2.0,3.0)", destroyed=0):
    return [row(t, packet, actor, child(index, "Player"), value_str=player),
            row(t, packet, actor, child(index, "Slot"), value_i64=slot),
            row(t, packet, actor, child(index, "Round"), value_i64=rnd),
            row(t, packet, actor, child(index, "RoundPhase"), value_i64=phase),
            row(t, packet, actor, child(index, "CastTime"), value_f64=cast_time),
            row(t, packet, actor, child(index, "CastLocation"), value_str=location),
            row(t, packet, actor, child(index, "DestroyedCount"), value_i64=destroyed)]


def effect_rows(t, packet, actor, index, effect=0, stat=7, name="EnemiesBlocked", value=2.0, time=3.0):
    return [row(t, packet, actor, child(index, "Statistic", effect), value_i64=stat),
            row(t, packet, actor, child(index, "LocalizedStat", effect), value_str=name),
            row(t, packet, actor, child(index, "Value", effect), value_f64=value),
            row(t, packet, actor, child(index, "Time", effect), value_f64=time)]


def target_rows(t, packet, actor, index, effect, target, player_state, value):
    return [row(t, packet, actor, child(index, "AffectedPlayer", effect, target), value_i64=player_state),
            row(t, packet, actor, child(index, "Value", effect, target), value_f64=value)]


def locations_rows(t, packet, actor, index, *points, width=192):
    """The raw EffectLocations window of one cast."""
    leaves = [(i, [(LOCATIONS_ELEMENT, width, b"".join(struct.pack("<d", v) for v in p))])
              for i, p in enumerate(points)]
    bits, count = array(leaves)
    return [row(t, packet, actor, child(index, "EffectLocations"), handle=LOCATIONS_ARRAY,
                bit_count=count, raw_bits=bits)]


def element_rows(t, packet, actor, index, *points, shown=None):
    """The typed `EffectLocations[j]` child rows Rust emits after the window."""
    return [row(t, packet, actor, f"{child(index, 'EffectLocations')}[{j}]", handle=LOCATIONS_ELEMENT,
                bit_count=192, raw_bits=b"".join(struct.pack("<d", v) for v in p),
                value_str=shown if shown is not None else "(" + ",".join(repr(v) for v in p) + ")")
            for j, p in enumerate(points)]


class AbilityFixture(ExportTestCase):
    def write(self, rows, *, declared=True, players=None):
        ordered = sorted(rows, key=lambda r: (r["time_ms"], r["packet_id"]))
        pq.write_table(pa.Table.from_pylist(ordered, schema=FIELD_SCHEMA), self.export / "fields.parquet")
        fields = ([{"handle": h, "name": n, "compatible_checksum": 1} for n, h in HANDLES.items()]
                  + [{"handle": h, "name": "EffectLocations", "compatible_checksum": 1}
                     for h in (LOCATIONS_ARRAY, LOCATIONS_ELEMENT)]) if declared else []
        manifest = {"replay_build": "++Ares-Core+release-test",
                    "net_field_export_groups": [{"path": ability.GROUP, "fields": fields}],
                    "players": [{"actor_net_guid": guid, "subject": subject}
                                for guid, subject in (PS if players is None else players).items()]}
        (self.export / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        return self.export

    def build(self, rows, **kw):
        return ability.build(self.write(rows, **kw))


class CastTests(AbilityFixture):
    def full_cast(self, t=100, packet=1, actor=COMP_1, index=0, **kw):
        return [*cast_rows(t, packet, actor, index, **kw),
                *effect_rows(t, packet, actor, index),
                *target_rows(t, packet, actor, index, 0, 0, 10, 1.0),
                *target_rows(t, packet, actor, index, 0, 1, 20, 1.0),
                *locations_rows(t, packet, actor, index, (10.0, 20.0, 30.0), (11.5, 21.5, 31.5)),
                window(t, packet, actor, [(index, [effects_leaf((0, 2))])])]

    def test_a_cast_carries_its_effects_targets_and_locations(self):
        document = self.build(self.full_cast())
        (cast,) = document["casts"]
        self.assertEqual((cast["player_uuid"], cast["slot"], cast["round"], cast["round_phase"],
                          cast["cast_time"], cast["destroyed_count"]), (PLAYER_1, 3, 1, 4, 2.5, 0))
        self.assertEqual((cast["cast_x"], cast["cast_y"], cast["cast_z"]), (1.0, 2.0, 3.0))
        self.assertEqual(cast["effect_locations"], [{"x": 10.0, "y": 20.0, "z": 30.0},
                                                    {"x": 11.5, "y": 21.5, "z": 31.5}])
        (effect,) = cast["effects"]
        self.assertEqual((effect["statistic"], effect["localized_stat"], effect["value"], effect["time"]),
                         (7, "EnemiesBlocked", 2.0, 3.0))
        self.assertEqual([(t["player_state_net_guid"], t["subject"], t["value"])
                          for t in effect["affected_targets"]], [(10, "subject-a", 1.0), (20, "subject-b", 1.0)])
        self.assertEqual(document["summary"], {
            "casts": 1, "effects": 1, "affected_targets": 2, "effect_locations": 2, "players": 1,
            "effects_by_localized_stat": {"EnemiesBlocked": 1}})
        self.assertEqual(document["counts"]["array windows that did not parse"], 0)
        self.assertEqual(document["counts"]["EffectLocations windows"], 1)

    def test_a_target_the_manifest_cannot_name_has_no_subject_and_is_counted(self):
        document = self.build(self.full_cast(), players={10: "subject-a"})
        subjects = [t["subject"] for t in document["casts"][0]["effects"][0]["affected_targets"]]
        self.assertEqual(subjects, ["subject-a", None])
        self.assertEqual(document["counts"]["affected players without a subject"], 1)
        self.assertEqual(document["counts"]["player ids not in the manifest"], 1)

    def test_bad_roster_is_refused_before_publishing(self):
        self.assert_rejects_bad_roster(ability.main, self.write(self.full_cast()))

    def test_missing_subjects_and_null_player_references_stay_unassigned(self):
        rows = [*cast_rows(100, 1, COMP_1, 0), *effect_rows(100, 1, COMP_1, 0),
                *target_rows(100, 1, COMP_1, 0, 0, 0, 10, 1.0),
                *target_rows(100, 1, COMP_1, 0, 0, 1, 20, 1.0),
                *target_rows(100, 1, COMP_1, 0, 0, 2, None, 1.0),
                *target_rows(100, 1, COMP_1, 0, 0, 3, 0, 1.0),
                window(100, 1, COMP_1, [(0, [effects_leaf((0, 4))])])]
        document = self.build(rows, players={0: "ghost", 10: "real"})
        targets = document["casts"][0]["effects"][0]["affected_targets"]
        self.assertEqual([t["subject"] for t in targets], ["real", None, None, None])

        path = self.write(rows) / "manifest.json"
        manifest = json.loads(path.read_bytes())
        manifest["players"] = [{"actor_net_guid": 10}, {"actor_net_guid": 20, "subject": None},
                               {"actor_net_guid": None, "subject": "ghost"},
                               {"actor_net_guid": 0, "subject": "ghost"}]
        path.write_text(json.dumps(manifest), encoding="utf-8")
        document = ability.build(self.export)
        targets = document["casts"][0]["effects"][0]["affected_targets"]
        self.assertEqual([t["subject"] for t in targets], [None] * 4)
        self.assertEqual(document["counts"]["affected players without a subject"], 4)

    def test_a_later_state_of_the_same_cast_keeps_the_effects_added_after_it(self):
        rows = [*cast_rows(100, 1, COMP_1, 0), window(100, 1, COMP_1, [(0, [])]),
                *effect_rows(900, 2, COMP_1, 0, value=4.0),
                window(900, 2, COMP_1, [(0, [effects_leaf((0, None))])])]
        document = self.build(rows)
        (cast,) = document["casts"]
        self.assertEqual([e["value"] for e in cast["effects"]], [4.0])
        self.assertEqual((cast["first_seen_ms"], cast["last_seen_ms"]), (100, 900))

    def test_a_shrinking_array_drops_the_stale_nested_entries(self):
        """Targets are cut to the count the Effects window declares, then effects to its capacity."""
        rows = [*self.full_cast(100, 1),
                *effect_rows(500, 2, COMP_1, 0, effect=1, name="Kills", value=1.0),
                window(500, 2, COMP_1, [(0, [effects_leaf((0, 2), (1, None))])]),
                window(900, 3, COMP_1, [(0, [effects_leaf((0, 1))])])]
        document = self.build(rows)
        (cast,) = document["casts"]
        self.assertEqual(len(cast["effects"]), 1)
        self.assertEqual(len(cast["effects"][0]["affected_targets"]), 1)

    def test_the_final_state_of_a_cast_replaces_the_one_with_more_targets(self):
        rows = [*self.full_cast(100, 1), window(900, 3, COMP_1, [(0, [effects_leaf((0, 1))])])]
        (cast,) = self.build(rows)["casts"]
        self.assertEqual(len(cast["effects"][0]["affected_targets"]), 1)
        self.assertEqual(cast["last_seen_ms"], 900)

    def test_empty_target_delta_with_a_zero_trailer_still_truncates_both_arrays(self):
        for size in (1, 2, 3):
            bits, width = array([(0, [(18, 24, bytes([2 * size, 0, 0]))])])
            rows = [*self.full_cast(), *target_rows(100, 1, COMP_1, 0, 0, 2, 10, 3.0),
                    *effect_rows(100, 1, COMP_1, 0, effect=1),
                    window(500, 2, COMP_1, [(0, [(13, width, bits)])])]
            result = self.build(rows)
            self.assertEqual(result["counts"]["array windows that did not parse"], 0)
            self.assertEqual(result["counts"]["AffectedTargetsArray windows with a zero trailer"], 1)
            (effect,) = result["casts"][0]["effects"]
            self.assertEqual([t["value"] for t in effect["affected_targets"]], [1.0, 1.0, 3.0][:size])

    def test_zero_trailer_requires_the_nested_empty_shape_and_exact_width(self):
        for malformed in (bytes([2, 0, 2]), bytes([2, 0, 1]), bytes([2, 0, 0, 0]),
                          bytes([2, 2, 0, 0, 0]), bytes([3, 0, 0, 0])):
            bits, width = array([(0, [(18, len(malformed) * 8, malformed)])])
            rows = [*self.full_cast(), window(500, 2, COMP_1, [(0, [(13, width, bits)])])]
            result = self.build(rows)
            self.assertEqual(result["counts"]["array windows that did not parse"], 1)
            self.assertEqual(result["counts"]["AffectedTargetsArray windows with a zero trailer"], 0)
            self.assertEqual(len(result["casts"][0]["effects"][0]["affected_targets"]), 2)
        rows = [*self.full_cast(), window(500, 2, COMP_1, [(0, [(13, 24, bytes([2, 0, 0]))])])]
        self.assertEqual(self.build(rows)["counts"]["array windows that did not parse"], 1)

    def test_a_cleared_array_does_not_erase_casts_already_seen(self):
        rows = [*self.full_cast(100, 1), window(900, 2, COMP_1, [])]
        document = self.build(rows)
        self.assertEqual(len(document["casts"]), 1)

    def test_an_element_shifted_down_is_read_through_the_members_that_changed(self):
        """Index 0 is re-sent with a new slot and time only: the unchanged members stand."""
        rows = [*cast_rows(100, 1, COMP_1, 0), *cast_rows(100, 1, COMP_1, 1, slot=5, cast_time=1.0),
                window(100, 1, COMP_1, [(0, []), (1, [])]),
                row(900, 2, COMP_1, child(0, "Slot"), value_i64=5),
                row(900, 2, COMP_1, child(0, "CastTime"), value_f64=1.0),
                window(900, 2, COMP_1, [(0, [])])]
        document = self.build(rows)
        keys = sorted((c["slot"], c["cast_time"]) for c in document["casts"])
        self.assertEqual(keys, [(3, 2.5), (5, 1.0)])
        self.assertTrue(all(c["player_uuid"] == PLAYER_1 for c in document["casts"]))

    def test_two_components_with_the_same_indexes_stay_apart(self):
        rows = [*cast_rows(100, 1, COMP_1, 0, player=PLAYER_1), window(100, 1, COMP_1, [(0, [])]),
                *cast_rows(100, 2, COMP_2, 0, player=PLAYER_2, slot=4), window(100, 2, COMP_2, [(0, [])])]
        document = self.build(rows)
        self.assertEqual(sorted((c["component_actor_net_guid"], c["player_uuid"]) for c in document["casts"]),
                         [(COMP_1, PLAYER_1), (COMP_2, PLAYER_2)])

    def test_identical_casts_in_one_array_stay_two_casts(self):
        rows = [*cast_rows(100, 1, COMP_1, 0), *cast_rows(100, 1, COMP_1, 1),
                *effect_rows(100, 1, COMP_1, 0), window(100, 1, COMP_1, [(0, [effects_leaf((0, None))]), (1, [])])]
        document = self.build(rows)
        self.assertEqual(sorted(len(c["effects"]) for c in document["casts"]), [0, 1])
        self.assertEqual(document["counts"]["casts that share an identity with an older cast"], 1)

    def test_an_element_missing_its_identity_is_counted_and_not_emitted(self):
        rows = [row(100, 1, COMP_1, child(0, "Slot"), value_i64=3), window(100, 1, COMP_1, [(0, [])])]
        document = self.build(rows)
        self.assertEqual(document["casts"], [])
        self.assertEqual(document["counts"]["elements without an identity"], 1)

    def test_a_member_the_tool_does_not_know_is_counted_not_dropped_silently(self):
        rows = [*self.full_cast(), row(100, 1, COMP_1, child(0, "Mystery"), value_i64=1)]
        document = self.build(rows)
        self.assertEqual(document["counts"]["unrecognised member rows"], 1)
        self.assertEqual(len(document["casts"]), 1)

    def test_a_window_that_does_not_parse_is_counted(self):
        rows = [*cast_rows(100, 1, COMP_1, 0),
                row(100, 1, COMP_1, ability.ARRAY, handle=2, bit_count=3, raw_bits=b"\x07")]
        document = self.build(rows)
        self.assertEqual(document["counts"]["array windows that did not parse"], 1)

    def test_a_window_that_does_not_parse_drops_the_array_it_could_not_update(self):
        rows = [*cast_rows(100, 1, COMP_1, 0),
                row(200, 2, COMP_1, ability.ARRAY, handle=2, bit_count=3, raw_bits=b"\x07"),
                row(300, 3, COMP_1, child(0, "DestroyedCount"), value_i64=5)]
        document = self.build(rows)
        cast, = document["casts"]
        self.assertEqual((cast["destroyed_count"], cast["last_seen_ms"]), (0, 100))
        self.assertEqual(document["counts"]["elements without an identity"], 1)

    def test_malformed_indices_cannot_allocate_or_modify_any_array(self):
        for index in ("00", "\u0660", str(MAX_ELEMENTS)):
            for name in (child(index, "Round"), child(0, "Statistic", index),
                         child(0, "Value", 0, index), child(0, "EffectLocations") + f"[{index}]"):
                with self.subTest(name=name), self.assertRaisesRegex(ValueError, "index"):
                    self.build([row(100, 1, COMP_1, name)])
        with self.assertRaisesRegex(ValueError, "index"):
            self.build([row(100, 1, COMP_1, child("9" * 5000, "Round"))])

    def test_unreadable_location_shape_cuts_prior_points_and_preserves_other_casts(self):
        for raw in (b"", b"\2", b"\2\0\1", b"\3\0\0\0"):
            invalid = row(300, 3, COMP_1, child(0, "EffectLocations"), handle=LOCATIONS_ARRAY,
                          bit_count=len(raw) * 8, raw_bits=raw)
            rows = [*self.full_cast(), *self.full_cast(actor=COMP_2), invalid]
            result = self.build(rows)
            a, b = result["casts"]
            self.assertEqual(result["counts"]["EffectLocations windows that did not decode"], 1)
            self.assertEqual(a["effect_locations"], [])
            self.assertEqual(len(b["effect_locations"]), 2)
            self.assertEqual(a["effects"], b["effects"])

    def test_selected_coordinates_and_component_must_remain_consistent(self):
        for change in (dict(actor_net_guid=None), dict(actor_net_guid=0), dict(time_ms=None),
                       dict(packet_id=None), dict(object_net_guid=COMP_1), dict(object_net_guid=310)):
            rows = self.full_cast()
            selected = rows if "time_ms" in change or "packet_id" in change else rows[:1]
            for record in selected:
                record.update(change)
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, "fields|component"):
                self.build(rows)
        rows = [*self.full_cast(t=100, packet=3), row(200, 2, COMP_1, child(0, "Slot"), value_i64=2)]
        with self.assertRaisesRegex(ValueError, "order"):
            self.build(rows)

    def test_legacy_projection_without_optional_component_or_boolean(self):
        expected = self.build(self.full_cast())
        path = self.export / "fields.parquet"
        pq.write_table(read_parquet(path).drop(["object_net_guid", "value_bool"]), path)
        self.assertEqual(ability.build(self.export), expected)

    def test_only_the_full_member_path_can_update_the_cast(self):
        rows = [*self.full_cast(), row(200, 2, COMP_1, child(0, "Slot") + "\n", value_i64=7)]
        result = self.build(rows)
        self.assertEqual([c["slot"] for c in result["casts"]], [3])
        self.assertEqual(result["counts"]["unrecognised member rows"], 1)

    def test_a_conflicting_projection_does_not_supply_any_member_or_array(self):
        for i in range(len(self.full_cast())):
            rows = self.full_cast()
            rows[i]["value_bool"] = False
            with self.subTest(index=i), self.assertRaisesRegex(ValueError, "projection"):
                self.build(rows)

    def test_an_effect_location_that_is_not_a_vector_is_counted_not_decoded(self):
        rows = [*cast_rows(100, 1, COMP_1, 0),
                *locations_rows(100, 1, COMP_1, 0, (1.0, 2.0, 3.0), width=64),
                window(100, 1, COMP_1, [(0, [])])]
        document = self.build(rows)
        self.assertEqual(document["counts"]["EffectLocations windows that did not decode"], 1)
        self.assertEqual(document["casts"][0]["effect_locations"], [None])  # a visible absence

    def test_a_rejected_locations_delta_clears_only_its_changed_points(self):
        good = [(1., 2., 3.), (4., 5., 6.), (7., 8., 9.), (10., 11., 12.)]
        updates = [(0, [(LOCATIONS_ELEMENT, 192, struct.pack("<ddd", 90., 80., 70.))]),
                   (2, [(LOCATIONS_ELEMENT, 64, struct.pack("<d", 1.))])]
        for leaves in (updates, updates[::-1]):
            with self.subTest(first=leaves[0][0]):
                raw, width = array(leaves)
                document = self.build([
                    *cast_rows(100, 1, COMP_1, 0),
                    *locations_rows(100, 1, COMP_1, 0, *good),
                    window(100, 1, COMP_1, [(0, [])]),
                    row(500, 2, COMP_1, child(0, "EffectLocations"), handle=LOCATIONS_ARRAY,
                        bit_count=width, raw_bits=raw)])
                self.assertEqual(document["counts"]["EffectLocations windows"], 2)
                self.assertEqual(document["counts"]["EffectLocations windows that did not decode"], 1)
                self.assertEqual(document["casts"][0]["effect_locations"],
                                 [None, {"x": 4., "y": 5., "z": 6.}, None])

    def test_the_spared_empty_delta_trailer_decodes_as_an_empty_update(self):
        trailer = row(100, 1, COMP_1, child(0, "EffectLocations"), handle=LOCATIONS_ARRAY,
                      bit_count=24, raw_bits=bytes([2, 0, 0]))
        document = self.build([*cast_rows(100, 1, COMP_1, 0), trailer])
        counts = document["counts"]
        self.assertEqual(counts["EffectLocations windows with a spared empty trailer"], 1)
        self.assertEqual(counts["EffectLocations windows that did not decode"], 0)
        self.assertEqual(document["casts"][0]["effect_locations"], [None])

    def test_typed_effect_location_rows_are_checked_against_the_window_not_replayed(self):
        points = ((1.0, 2.0, 3.0), (4.5, -5.5, 6.5))
        rows = [*cast_rows(100, 1, COMP_1, 0), *locations_rows(100, 1, COMP_1, 0, *points),
                *element_rows(100, 1, COMP_1, 0, *points), window(100, 1, COMP_1, [(0, [])])]
        document = self.build(rows)
        counts = document["counts"]
        self.assertEqual(counts["EffectLocations element rows"], 2)
        self.assertEqual(counts["EffectLocations element rows that disagree with their window"], 0)
        self.assertEqual(counts["unrecognised member rows"], 0)
        self.assertEqual(counts["EffectLocations windows"], 1)
        self.assertEqual(document["casts"][0]["effect_locations"],
                         [{"x": 1.0, "y": 2.0, "z": 3.0}, {"x": 4.5, "y": -5.5, "z": 6.5}])
        # The same export without the typed rows reads identically.
        bare = self.build([*cast_rows(100, 1, COMP_1, 0), *locations_rows(100, 1, COMP_1, 0, *points),
                           window(100, 1, COMP_1, [(0, [])])])
        self.assertEqual(bare["casts"], document["casts"])

    def test_a_typed_effect_location_that_differs_from_its_window_is_counted(self):
        window_points = ((1.0, 2.0, 3.0), (4.0, 5.0, 6.0))
        for typed in (((1.0, 2.0, 3.5), (4.0, 5.0, 6.0)),  # another value
                      ((1.0, 2.0, 3.0), (4.0, 5.0, 6.0), (7.0, 8.0, 9.0))):  # an element the window lacks
            rows = [*cast_rows(100, 1, COMP_1, 0), *locations_rows(100, 1, COMP_1, 0, *window_points),
                    *element_rows(100, 1, COMP_1, 0, *typed), window(100, 1, COMP_1, [(0, [])])]
            counts = self.build(rows)["counts"]
            self.assertEqual(counts["EffectLocations element rows"], len(typed))
            self.assertEqual(counts["EffectLocations element rows that disagree with their window"], 1, typed)
        shown = element_rows(100, 1, COMP_1, 0, (1.0, 2.0, 3.0), shown="(1.0,2.0,3.5)")
        counts = self.build([*cast_rows(100, 1, COMP_1, 0), *locations_rows(100, 1, COMP_1, 0, (1.0, 2.0, 3.0)),
                             *shown, window(100, 1, COMP_1, [(0, [])])])["counts"]
        self.assertEqual(counts["EffectLocations element rows that disagree with their window"], 1)

    def test_effect_location_requires_the_same_bits_in_all_three_sources(self):
        point = (460.15667724609375, -0., 0.)
        for raw_y, shown, mismatches in (
            (-0., "(460.15667724609375,-0,0)", 0),
            (-0., "(460.156677246,-0,0)", 1),
            (-0., "(460.15667724609375,0,0)", 1),
            (0., "(460.15667724609375,0,0)", 1),
        ):
            with self.subTest(raw_y=raw_y, shown=shown):
                document = self.build([
                    *cast_rows(100, 1, COMP_1, 0),
                    *locations_rows(100, 1, COMP_1, 0, point),
                    *element_rows(100, 1, COMP_1, 0, (point[0], raw_y, 0.), shown=shown),
                    window(100, 1, COMP_1, [(0, [])]),
                ])
                counts = document["counts"]
                self.assertEqual(counts["EffectLocations element rows that disagree with their window"],
                                 mismatches)

    def test_disputed_cast_location_is_unusable(self):
        for raw_x, expected in ((1., (1., 2., 3.)), (1.0000000000000002, (None,) * 3)):
            with self.subTest(raw_x=raw_x):
                rows = cast_rows(100, 1, COMP_1, 0)
                location = next(r for r in rows if "CastLocation" in r["field_name"])
                location.update(bit_count=192, raw_bits=struct.pack("<3d", raw_x, 2., 3.))
                cast, = self.build([*rows, window(100, 1, COMP_1, [(0, [])])])["casts"]
                self.assertEqual(tuple(cast["cast_" + k] for k in "xyz"), expected)

    def test_non_finite_payloads_are_rejected_like_untyped_and_malformed_rows(self):
        for label, value in (("nan", float("nan")), ("inf", float("inf")),
                             ("-inf", float("-inf")), ("1e309", float("1e309"))):
            with self.subTest(value=label):
                document = self.build([*cast_rows(100, 1, COMP_1, 0, cast_time=value),
                                       window(100, 1, COMP_1, [(0, [])])])
                self.assertEqual(document["casts"], [])
                self.assertEqual(document["counts"]["elements without an identity"], 1)
                (cast,) = self.build([
                    *cast_rows(100, 1, COMP_1, 0, location=f"({label},0,0)"),
                    window(100, 1, COMP_1, [(0, [])])])["casts"]
                self.assertEqual((cast["cast_x"], cast["cast_y"], cast["cast_z"]),
                                 (None, None, None))
                leaves = [(0, [(LOCATIONS_ELEMENT, 192, struct.pack("<ddd", value, 0.0, 0.0))]),
                          (1, [(LOCATIONS_ELEMENT, 192, struct.pack("<ddd", 9.0, 8.0, 7.0))])]
                raw, width = array(leaves)
                rows = [*cast_rows(100, 1, COMP_1, 0),
                        *effect_rows(100, 1, COMP_1, 0, value=value, time=value),
                        *target_rows(100, 1, COMP_1, 0, 0, 0, 10, value),
                        *locations_rows(100, 1, COMP_1, 0, (1.0, 2.0, 3.0), (4.0, 5.0, 6.0)),
                        window(100, 1, COMP_1, [(0, [effects_leaf((0, 1))])]),
                        row(500, 2, COMP_1, child(0, "EffectLocations"), handle=LOCATIONS_ARRAY,
                            bit_count=width, raw_bits=raw)]
                document = self.build(rows)
                cast = document["casts"][0]
                self.assertEqual([(e["value"], e["time"]) for e in cast["effects"]],
                                 [(None, None)])
                self.assertEqual([t["value"] for t in cast["effects"][0]["affected_targets"]],
                                 [None])
                self.assertEqual(cast["effect_locations"], [None, None])
                self.assertEqual(document["counts"]["EffectLocations windows"], 2)
                self.assertEqual(
                    document["counts"]["EffectLocations windows that did not decode"], 1)
        zeros = self.build([
            *cast_rows(100, 1, COMP_1, 0, cast_time=0.0, location="(0.0,0.0,0.0)"),
            *effect_rows(100, 1, COMP_1, 0, value=0.0, time=0.0),
            *target_rows(100, 1, COMP_1, 0, 0, 0, 10, 0.0),
            *locations_rows(100, 1, COMP_1, 0, (0.0, 0.0, 0.0)),
            window(100, 1, COMP_1, [(0, [effects_leaf((0, 1))])])])
        cast = zeros["casts"][0]
        self.assertEqual((cast["cast_time"], cast["cast_x"], cast["cast_y"], cast["cast_z"]),
                         (0.0, 0.0, 0.0, 0.0))
        self.assertEqual((cast["effects"][0]["value"], cast["effects"][0]["time"],
                          cast["effects"][0]["affected_targets"][0]["value"]), (0.0, 0.0, 0.0))
        self.assertEqual(cast["effect_locations"], [{"x": 0.0, "y": 0.0, "z": 0.0}])

    def test_an_indexed_row_that_is_not_an_effect_location_stays_unrecognised(self):
        rows = [*self.full_cast(), row(100, 1, COMP_1, f"{child(0, 'Slot')}[0]", value_i64=1),
                row(100, 1, COMP_1, f"{child(0, 'EffectLocations', effect=0)}[0]", value_i64=1)]
        counts = self.build(rows)["counts"]
        self.assertEqual(counts["unrecognised member rows"], 2)
        self.assertEqual(counts["EffectLocations element rows"], 0)

    def test_a_build_without_the_component_gives_no_casts_and_says_so(self):
        document = self.build([], declared=False)
        self.assertEqual((document["casts"], document["summary"]["casts"]), ([], 0))
        missing = document["counts"]["exports whose build declares no ability statistics component"]
        self.assertIs(type(missing), int)
        self.assertEqual(missing, 1)

    def test_rows_without_a_declaration_fail_the_run(self):
        with self.assertRaisesRegex(ValueError, "declares no Comp_AbilityStatisticsReplicator_C group"):
            self.build(self.full_cast(), declared=False)

    def test_a_same_leaf_in_another_package_cannot_declare_cast_children(self):
        export = self.write(self.full_cast())
        path = export / "manifest.json"
        manifest = json.loads(path.read_bytes())
        manifest["net_field_export_groups"][0]["path"] = "/Game/Other.Comp_AbilityStatisticsReplicator_C"
        path.write_text(json.dumps(manifest), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "declares no Comp_AbilityStatisticsReplicator_C group"):
            ability.build(export)

    def test_missing_or_null_checksums_cannot_confirm_a_cast_layout(self):
        export = self.write(self.full_cast())
        path = export / "manifest.json"
        original = path.read_bytes()
        for absent in (True, False):
            manifest = json.loads(original)
            field = manifest["net_field_export_groups"][0]["fields"][0]
            if absent:
                del field["compatible_checksum"]
            else:
                field["compatible_checksum"] = None
            path.write_text(json.dumps(manifest), encoding="utf-8")
            with self.subTest(absent=absent), self.assertRaisesRegex(ValueError, "checksums"):
                ability.build(export)
        path.write_bytes(original)
        self.assertEqual(ability.build(export)["summary"]["casts"], 1)

    def test_a_partial_declaration_fails_the_run(self):
        export = self.write(self.full_cast())
        manifest = json.loads((export / "manifest.json").read_text(encoding="utf-8"))
        manifest["net_field_export_groups"][0]["fields"] = [
            f for f in manifest["net_field_export_groups"][0]["fields"] if f["name"] != "Effects"]
        (export / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "declares 0 Effects handles"):
            ability.build(export)

    def _short_export(self, *, effects=False, extra=(), corrupt=False):
        fields = [(2, "AbilityCastsThisRound", 576266545), (3, "Player", 1654862958),
                  (4, "Slot", 4228208913), (5, "Round", 2136933654), (6, "RoundPhase", 2267879547),
                  (7, "CastTime", 3411988874), (8, "CastLocation", 2086392256),
                  (9, "EffectLocations", 4177120669), (10, "EffectLocations", 157437919),
                  (12, "DestroyedCount", 3570241064)]
        rows = [*cast_rows(100, 1, COMP_1, 0), *locations_rows(100, 1, COMP_1, 0, (50, 80, 110))]
        leaves = []
        if effects:
            fields.extend([(13, "Effects", 4212215710), (14, "Statistic", 1046360960),
                           (15, "LocalizedStat", 1501442154), (16, "Value", 1381242086),
                           (17, "Time", 3277153980)])
            rows.extend(effect_rows(100, 1, COMP_1, 0))
            leaves.append(effects_leaf((0, None)))
        rows.extend([window(100, 1, COMP_1, [(0, leaves)]), *extra])
        export = self.write(rows)
        path = export / "manifest.json"
        manifest = json.loads(path.read_text(encoding="utf-8"))
        manifest["replay_build"] = "++Ares-Core+release-13.01"
        decl = [{"handle": h, "name": n, "compatible_checksum": c} for h, n, c in fields]
        if corrupt:
            decl[1]["compatible_checksum"] += 1
        manifest["net_field_export_groups"][0]["fields"] = decl
        path.write_text(json.dumps(manifest), encoding="utf-8")
        return export

    def test_two_observed_short_declarations_keep_casts_and_mark_absent_arrays(self):
        for effects in (False, True):
            doc = ability.build(self._short_export(effects=effects))
            (cast,) = doc["casts"]
            self.assertEqual(cast["effect_locations"], [{"x": 50.0, "y": 80.0, "z": 110.0}])
            self.assertEqual(len(cast["effects"]), int(effects))
            self.assertEqual(doc["undeclared_arrays"], ["AffectedTargetsArray"] if effects else
                             ["Effects", "AffectedTargetsArray"])
        with self.assertRaises(ValueError):
            ability.build(self._short_export(corrupt=True))

    def test_short_declarations_refuse_undeclared_nested_writes_in_children_and_raw_windows(self):
        for effects, extra in (
                (False, effect_rows(200, 2, COMP_1, 0)),
                (True, target_rows(200, 2, COMP_1, 0, 0, 0, 10, 1.0)),
                (False, [window(200, 2, COMP_1, [(0, [effects_leaf((0, None))])])]),
                (True, [window(200, 2, COMP_1, [(0, [effects_leaf((0, 1))])])])):
            with self.assertRaisesRegex(ValueError, "undeclared"):
                ability.build(self._short_export(effects=effects, extra=extra))

    def test_a_row_for_another_group_is_ignored(self):
        other = field_row(time_ms=100, packet_id=1, actor_net_guid=COMP_1, group_path="/Game/Other",
                          field_name=child(0, "Slot"), value_i64=9)
        document = self.build([*self.full_cast(), other])
        self.assertEqual([c["slot"] for c in document["casts"]], [3])


class CliTests(AbilityFixture):
    def test_the_cli_writes_json_and_prints_every_count_including_zeros(self):
        self.write([*cast_rows(100, 1, COMP_1, 0), window(100, 1, COMP_1, [(0, [])])])
        out = self.root / "ability_stats.json"
        self.assert_json_counts(
            ability, out,
            "1 cast(s) by 1 player(s): 0 effect(s)")

    def test_a_non_finite_document_is_never_published(self):
        self.write([*cast_rows(100, 1, COMP_1, 0), window(100, 1, COMP_1, [(0, [])])])
        out = self.root / "ability_stats.json"
        document = ability.build(self.export)
        document["casts"][0]["cast_time"] = float("nan")
        with mock.patch.object(ability, "build", return_value=document):
            code, stdout, stderr = run_cli(ability.main, "--export", self.export, "--out", out)
        self.assertEqual((code, stdout), (1, ""))
        self.assertIn("FAILED:", stderr)
        self.assertFalse(out.exists())

    def test_a_failing_build_exits_one_and_writes_nothing(self):
        self.write([*cast_rows(100, 1, COMP_1, 0)], declared=False)
        out = self.root / "ability_stats.json"
        code, stdout, stderr = run_cli(ability.main, "--export", self.export, "--out", out)
        self.assertEqual((code, stdout), (1, ""))
        self.assertIn("declares no Comp_AbilityStatisticsReplicator_C group", stderr)
        self.assertFalse(out.exists())

    def test_the_output_may_not_overwrite_its_inputs_or_its_source(self):
        self.write([*cast_rows(100, 1, COMP_1, 0)])
        self.assert_output_aliases_refused(ability, "fields.parquet")
