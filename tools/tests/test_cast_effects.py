"""Synthetic casts, map click RPCs and gameplay effects, no replay fixtures."""
import hashlib
import json
import math
import struct
import unittest
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, read_parquet
from wire_fixtures import field_row, packed
import effect_casts as links
import extract_cast_effects as tool
import extract_ability_stats as stats
import inventory_slots as slots
import player_identity as identity
import test_extract_ability_stats as ability
import test_extract_map_targeting as targeting
import test_gameplay_effects as effects
from wire_bits import WireError

ITEM, PAWN, CAUSER = 34000, 80, 300
SMOKE = targeting.SMOKE
CLICK = (10.125, -3.25, 1.0)
LOCATION = (10.125, -3.25, 66.0)
OTHER = (13.25, -16.5, 4.0)
OWNER = {"physical_row_ordinal": 2, "value": PAWN, "time_ms": 90, "packet_id": 1}


def cast(location=LOCATION, **changes):
    return {"component_actor_net_guid": PAWN, "slot": 5, "round": 1, "round_phase": 4, "cast_time": 0.5,
            "cast_x": 1.0, "cast_y": 2.0, "cast_z": 3.0, "first_seen_ms": 200, "last_seen_ms": 700,
            "effect_locations": [targeting.xyz(location)], **changes}


def click(points, **changes):
    return {"ability": SMOKE.split(".")[-1], "actor_net_guid": ITEM, "owner_net_guid": PAWN,
            "component_net_guid": 900, "time_ms": 200, "packet_id": 10, "source_row_ordinal": 7,
            "kind": "multi", "locations_source": "child rows and window agree", "round_number": 1,
            "locations": [targeting.xyz(p) for p in points], **changes}


def open_actor(guid, path, position=(0.0, 0.0, 0.0), **changes):
    return {"event": "open", "actor_net_guid": guid, "class_path": path, "packet_id": 1, "time_ms": 1,
            "spawn_x": position[0], "spawn_y": position[1], "spawn_z": position[2], **changes}


def spawn():
    # Compute the rounded coordinates independently. The Y axis is a negative half tie.
    return open_actor(CAUSER, "SmokeObject", struct.unpack("<3f", struct.pack("<3f", 10.1, -3.3, 66.0)),
                      time_ms=200, packet_id=10)


def spawned(value=7777):
    return field_row(time_ms=10, packet_id=1, actor_net_guid=999,
                     group_path=identity.PLAYER_STATE_GROUPS[0],
                     field_name="SpawnedCharacter", value_i64=value)


class MatchingTests(unittest.TestCase):
    def test_aliased_clocks_coordinates_and_actor_ids_never_bless_an_effect(self):
        index = links.CastIndex([cast()])
        for change in (dict(time_ms=201), dict(packet_id=11), dict(value=80.0)):
            index.click(0, click([CLICK]), dict(OWNER, **change))
            self.assertEqual(index.points[-1]["status"], "owner_unverified")
        for value in (False, True, "0", 2**1024):
            with self.subTest(value=value), self.assertRaisesRegex(WireError, "invalid_effect_location"):
                links.spawn_axis(value)
        for field in ("word0", "time1"):
            start = {"group": "roundStarted", "time1": 1, "word0": 1, field: True}
            with self.subTest(field=field), self.assertRaisesRegex(WireError, "round_boundary"):
                links.Timeline([], [start])
        for field in ("actor_net_guid", "packet_id", "time_ms"):
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, field):
                links.Timeline([dict(spawn(), **{field: float(spawn()[field])})], [])
        self.assertIsNone(links.Timeline([spawn()], []).actor(float(CAUSER)))

    def test_an_absent_channel_column_and_an_invalid_channel_are_distinct(self):
        row = {"actor_net_guid": CAUSER, "time_ms": 200, "packet_id": 10, "channel_index": 0}
        self.assertIsNotNone(links.Timeline([spawn()], []).on_channel(row))
        for invalid in (None, False, -1, 1 << 32, 0.0):
            with self.subTest(invalid=invalid):
                with self.assertRaisesRegex(ValueError, "channel_index"):
                    links.Timeline([dict(spawn(), channel_index=invalid)], [])
                self.assertIsNone(links.Timeline([spawn()], []).on_channel(dict(row, channel_index=invalid)))

    def test_context_word_checks_count_only_first_observations_in_the_linked_slot(self):
        index = links.CastIndex([
            cast(first_seen_ms=201), cast(first_seen_ms=199), cast(first_seen_ms=200),
            cast(first_seen_ms=200), cast(first_seen_ms=202), cast(first_seen_ms=184, round=2),
            cast(first_seen_ms=183, slot=4), cast(first_seen_ms=182, component_actor_net_guid=22),
        ])
        for word, flags in ((0, (True, False, False)), (2, (False, True, False)),
                            (3, (False, False, True)), (1, (False, False, False)),
                            (None, (None, None, None))):
            with self.subTest(word=word):
                result = index.word_checks(index.casts[1], 200, 201, word)
                self.assertEqual(result, {
                    "before_open": {"cast_indices": [1], "matches_count_minus_one": flags[0]},
                    "through_open": {"cast_indices": [1, 2, 3], "matches_count_minus_one": flags[1]},
                    "through_first_update": {"cast_indices": [0, 1, 2, 3], "matches_count_minus_one": flags[2]},
                })

    def test_empty_slot_at_open_has_no_index_even_when_the_word_is_zero(self):
        index = links.CastIndex([cast()])
        for word in (0, 1, None):
            result = index.word_checks(index.casts[0], 199, 200, word)
            for key in ("before_open", "through_open"):
                self.assertEqual(result[key], {"cast_indices": [], "matches_count_minus_one": None})
            flag = result["through_first_update"]["matches_count_minus_one"]
            self.assertIs(flag, None if word is None else word == 0)

    def test_opening_and_update_counts_are_independent_of_cast_order(self):
        index = links.CastIndex([cast(), cast(OTHER, first_seen_ms=210)])
        groups = [{"status": "ambiguous_item"}]
        for word, order_check in ((0, True), (1, False), (1, None), (None, None)):
            groups.append({"status": "linked", "word_matches_order": order_check, "extra_word": word,
                           "word_checks": index.word_checks(index.casts[0], 210, 220, word)})
        result = tool.word_summary(groups)
        self.assertEqual(result["before_open"], {"agrees": 1, "disagrees": 2, "no_word": 1,
                                               "no_observations": 0, "agrees_when_order_differs": 0})
        self.assertEqual(result["through_open"], {"agrees": 2, "disagrees": 1, "no_word": 1,
                                                "no_observations": 0, "agrees_when_order_differs": 1})
        self.assertEqual(result["through_first_update"], result["through_open"])

    def test_spawn_requires_the_exact_exported_binary32_and_rounds_half_away_from_zero(self):
        ci = links.CastIndex([cast()])
        self.assertEqual(ci.find(PAWN, spawn()), [(0, 0)])
        for change in (dict(spawn_x=10.1), dict(spawn_y=-3.2), dict(spawn_z=66.000001),
                       dict(spawn_y=None), dict(spawn_x=math.inf), dict(time_ms=20201)):
            self.assertEqual(ci.find(PAWN, {**spawn(), **change}), [])
        self.assertEqual(ci.find(PAWN + 2, spawn()), [])
        origin = links.CastIndex([cast((0.0, 0.0, 0.0))])
        self.assertFalse(origin.find(PAWN, open_actor(100, "Example")))
        with self.assertRaises(WireError):
            links.CastIndex([cast((1.0, 1.0, math.nan))])

    def test_click_link_needs_exact_position_offset_owner_slot_and_round(self):
        ci = links.CastIndex([cast(), cast(slot=4), cast(round=2), cast(component_actor_net_guid=22)])
        ci.click(0, click([CLICK]), OWNER)
        self.assertEqual(ci.points[0]["cast_index"], 0)
        for call, owner in (
                (click([(CLICK[0], CLICK[1], math.nextafter(1.01, 1.0))]), OWNER),
                (click([(CLICK[0], CLICK[1] + 1e-9, CLICK[2])]), OWNER),
                (click([CLICK], time_ms=3201), OWNER), (click([CLICK], round_number=4), OWNER),
                (click([CLICK], locations_source="child rows (window disagrees)"), OWNER),
                (click([CLICK]), None), (click([CLICK]), dict(OWNER, value=4)),
                (click([CLICK]), dict(OWNER, physical_row_ordinal=8))):
            ci.click(1, call, owner)
            self.assertIsNone(ci.points[-1]["cast_index"])
        ci.click(2, click([CLICK], ability="Unmeasured"), OWNER)
        self.assertEqual(len(ci.points), 9)

    def test_phase_precedes_clock_and_ties_require_a_bijection_with_one_multi_click(self):
        alternative = (OTHER[0], OTHER[1], OTHER[2] + 65.0)
        casts = [cast(alternative), cast(), cast((1, 2, 3), round_phase=3, cast_time=10.0)]
        ci = links.CastIndex(casts)
        ci.click(0, click([CLICK, OTHER]), OWNER)
        ci.order()
        self.assertEqual([u["slot_order"] for u in ci.casts], [2, 1, 0])
        self.assertEqual([u["order_evidence"] for u in ci.casts], ["multi_click", "multi_click", "phase_time"])
        for calls in ([], [click([CLICK, OTHER], kind="single")], [click([CLICK]), click([OTHER])],
                      [click([CLICK, OTHER]), click([CLICK, OTHER])], [click([CLICK, CLICK])]):
            ci = links.CastIndex(casts)
            for i, call in enumerate(calls):
                ci.click(i, call, OWNER)
            ci.order()
            self.assertEqual([u["slot_order"] for u in ci.casts], [None, None, 0])

    def test_a_wake_up_continues_the_lifetime_but_a_bare_second_open_does_not(self):
        first = open_actor(CAUSER, "SmokeObject")
        asleep = dict(first, event="dormant", time_ms=50)
        woke = dict(first, time_ms=90, packet_id=9)
        timeline = links.Timeline([first, asleep, woke, dict(first, event="close", time_ms=120, packet_id=12)], [])
        self.assertEqual(timeline.actor(CAUSER), {"physical_row_ordinal": 0, **first})
        self.assertTrue(timeline.at(CAUSER, {"time_ms": 100, "packet_id": 10}))
        self.assertFalse(timeline.at(CAUSER, {"time_ms": 121, "packet_id": 12}))
        for rows in ([first, woke], [first, asleep, dict(woke, class_path="Other")],
                     [first, asleep, woke, woke]):
            self.assertIsNone(links.Timeline(rows, []).actor(CAUSER))

    def test_repeated_location_or_open_is_never_disambiguated_by_a_word(self):
        ci = links.CastIndex([cast(), cast(cast_time=2)])
        ci.click(0, click([CLICK]), OWNER)
        ci.order()
        self.assertEqual(ci.points[0]["status"], "ambiguous")
        self.assertEqual(ci.find(PAWN, spawn()), [(0, 0), (1, 0)])
        actors = [open_actor(PAWN, "Character"), open_actor(ITEM, SMOKE), spawn()]
        event = {"time1": 1, "word0": 1, "group": "roundStarted"}
        context = {"source_net_guid": PAWN, "causer_net_guid": CAUSER, "associated_net_guid": ITEM,
                   "extra_word": 0, "updates": [{"physical_row_ordinal": 8, "time_ms": 201, "packet_id": 11}]}
        for current, expected in ((actors, "ambiguous_location"), (actors + [spawn()], "unresolved_actor"),
                                  (actors + [dict(spawn(), event="close")], "outside_actor_interval")):
            tl = links.Timeline(current, [event])
            self.assertEqual(links.associate(ci, tl, slots.InventoryState(), OWNER, dict(context)), expected)
        with self.assertRaises(WireError):
            links.Timeline(actors, [event, dict(event, word0=2)])


def synthetic(root, *, first_owner=PAWN, contents=ITEM, wrong_handle=False,
              later_round=False, bad_inventory=False, wrong_owner=False, build=effects.BUILD,
              statistic=1046360960, extra=(), locations=(LOCATION,)):
    def ref(guid, actor, obj, group, name, handle, checksum):
        return field_row(actor_net_guid=actor, object_net_guid=obj, packet_id=1, channel_index=12, time_ms=10,
                         group_path=group, field_name=name, handle=handle, compatible_checksum=checksum,
                         raw_bits=packed(guid), bit_count=len(packed(guid)) * 8, value_i64=guid)

    owner = ref(first_owner, ITEM, None, SMOKE, "Owner", 11, 1022089157)
    if wrong_owner:
        owner["value_i64"] = 10
    binding = ref(900, PAWN, 810, slots.INVENTORY, "ItemSlots", 7, 2408533797)
    value = ref(contents, PAWN, 900, slots.SINGLE, "Contents", 0, 914122246)
    rows = [owner, binding, value, *targeting.multi(200, 10, [CLICK], actor=ITEM),
            *ability.cast_rows(205, 11, PAWN, 0, slot=5),
            *ability.locations_rows(205, 11, PAWN, 0, *locations), *ability.element_rows(205, 11, PAWN, 0, *locations),
            ability.window(205, 11, PAWN, [(0, [])])]
    if bad_inventory:
        rows.append(dict(value, time_ms=206, packet_id=12, raw_bits=packed(54000)))
    rows.extend([effects.native(effects.body(), 210), dict(owner, packet_id=210, time_ms=210, value_i64=PAWN,
                                                        raw_bits=packed(PAWN), bit_count=8),
                 effects.native(effects.body(key=4, base=2), 230), *extra])
    src = effects.generate(root, rows, build=build)
    manifest = json.loads((src / "manifest.json").read_text(encoding="utf-8"))
    summary = {**stats.CAST_SIGNATURE, **stats.EFFECT_SIGNATURE, **tool.TARGET_SIGNATURE,
               14: ("Statistic", statistic)}
    if wrong_handle:
        summary[10] = ("EffectLocations", 0)
    for group, members in ((stats.GROUP, summary), (SMOKE, {11: ("Owner", 1022089157)}),
                           (slots.INVENTORY, {7: ("ItemSlots", 2408533797)}),
                           (slots.SINGLE, {0: ("Contents", 914122246)})):
        declared = [{"handle": h, "name": n, "compatible_checksum": c} for h, (n, c) in members.items()]
        manifest["net_field_export_groups"].append({"path": group, "fields": declared})
    manifest["players"] = [{"subject": ability.PLAYER_1, "actor_net_guid": 22}]
    (src / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
    actors = [open_actor(PAWN, "Character"), open_actor(ITEM, SMOKE), spawn(), open_actor(20, "Target")]
    pq.write_table(pa.Table.from_pylist(actors), src / "actors.parquet")
    events = [{"group": "roundStarted", "time1": 0, "word0": 1}]
    if later_round:
        events.append({"group": "roundStarted", "time1": 215, "word0": 2})
    pq.write_table(pa.Table.from_pylist(events), src / "events.parquet")
    return src


class IntegrationTests(TempDirTestCase):
    def test_a_confirmed_effect_link_retains_a_disagreeing_word_and_all_updates(self):
        root = self.tmp()
        src = synthetic(root)
        out = root / "report"
        receipt = tool.extract(src, out)
        child = (out / "effects" / "receipt.json").read_bytes()
        self.assertEqual(receipt["artifacts_sha256"]["effects/receipt.json"],
                         hashlib.sha256(child).hexdigest())
        counts = receipt["counts"]
        self.assertEqual(receipt["input_sha256_before"], receipt["input_sha256_after"])
        self.assertEqual((counts["rejected"], counts["contexts"], counts["linked_updates"]), (0, 1, 2))
        self.assertEqual((counts["word_agrees"], counts["word_differs"]), (0, 1))
        (context,) = effects.records(out, "contexts")
        self.assertEqual((context["status"], context["cast_index"], context["effect_location_index"]),
                         ("linked", 0, 0))
        self.assertEqual((context["extra_word"], context["slot_order"], context["word_matches_order"]),
                         (2, 0, False))
        checks = context["word_checks"]
        self.assertEqual(checks["through_open"]["cast_indices"], [])
        self.assertEqual(checks["through_first_update"], {"cast_indices": [0], "matches_count_minus_one": False})
        self.assertEqual(receipt["word_checks"]["before_open"]["no_observations"], 1)
        self.assertEqual(receipt["word_checks"]["through_first_update"]["disagrees"], 1)
        self.assertEqual(context["map_point_indices"], [0])
        self.assertEqual((counts["final_candidates"], counts["observed_before"],
                          counts["linked_observed_before"], counts["history_observed_before"]), (1, 1, 1, 1))
        self.assertEqual(context["final_candidate"]["effect_location_indices"], [0])
        self.assertEqual(context["history_candidate"]["location_history_indices"], [0])
        self.assertEqual(context["item_owner"]["physical_row_ordinal"], 0)
        self.assertEqual(context["inventory"]["slot_row_ordinal"], 1)
        self.assertEqual(context["inventory"]["contents_row_ordinal"], 2)
        self.assertEqual([x["time_ms"] for x in context["updates"]], [210, 230])
        self.assertEqual(len(effects.records(out / "effects", "windows")), 2)
        (point,) = effects.records(out, "map_points")
        self.assertEqual((point["cast_index"], point["source_row_ordinal"]), (0, 3))
        self.assertNotIn(ability.PLAYER_1, (out / "casts.ndjson").read_text(encoding="utf-8"))
        self.assertNotIn(ability.PLAYER_1, (out / "map_points.ndjson").read_text(encoding="utf-8"))

    def test_multiple_positions_on_one_cast_do_not_select_a_unique_link(self):
        root = self.tmp()
        export = synthetic(root, locations=(LOCATION, LOCATION))
        out = root / "report"
        counts = tool.extract(export, out)["counts"]
        (context,) = effects.records(out, "contexts")
        self.assertEqual(context["status"], "ambiguous_location")
        self.assertIsNone(context["cast_index"])
        self.assertEqual(context["final_candidate"]["effect_location_indices"], [0, 1])
        self.assertEqual(context["history_candidate"]["location_history_indices"], [0, 1])
        self.assertEqual((counts["linked_contexts"], counts["repeated_positions"],
                          counts["observed_before"], counts["linked_observed_before"]), (0, 1, 1, 0))

    def test_location_replacement_checks_both_clocks_and_the_parent_ordinal(self):
        for time, packet in ((240, 241), (210, 210), (209, 209)):
            with self.subTest(time=time, packet=packet):
                root = self.tmp()
                extra = [*ability.locations_rows(time, packet, PAWN, 0, LOCATION),
                         ability.window(time, packet, PAWN, [(0, [])])]
                out = root / "report"
                counts = tool.extract(synthetic(root, locations=(OTHER,), extra=extra), out)["counts"]
                (context,) = effects.records(out, "contexts")
                self.assertEqual(context["status"], "linked")
                self.assertTrue(context["final_candidate"]["cast_preceding"])
                self.assertFalse(context["final_candidate"]["location_preceding"])
                self.assertFalse(context["history_candidate"]["observed_before"])
                self.assertEqual((counts["observed_before"], counts["history_observed_before"]), (0, 0))
                (record,) = effects.records(out, "casts")
                self.assertGreater(record["location_sources"][0]["physical_row_ordinal"],
                                   context["updates"][0]["physical_row_ordinal"])
                self.assertEqual(context["history_candidate"]["location_history_indices"], [1])

    def test_a_replaced_position_remains_available_only_as_historical_evidence(self):
        root = self.tmp()
        extra = [*ability.locations_rows(240, 241, PAWN, 0, OTHER),
                 ability.window(240, 241, PAWN, [(0, [])])]
        out = root / "report"
        counts = tool.extract(synthetic(root, extra=extra), out)["counts"]
        (context,) = effects.records(out, "contexts")
        self.assertEqual(context["status"], "unmatched_location")
        self.assertIsNone(context["cast_index"])
        self.assertIsNone(context["final_candidate"])
        self.assertTrue(context["history_candidate"]["observed_before"])
        self.assertEqual((counts["history_only"], counts["final_candidates"], counts["linked_contexts"]), (1, 0, 0))

    def test_repeated_writes_that_round_to_one_point_keep_the_first_and_final_evidence(self):
        root = self.tmp()
        extra = [*ability.locations_rows(240, 241, PAWN, 0, (10.11, -3.27, 66.)),
                 ability.window(240, 241, PAWN, [(0, [])])]
        out = root / "report"
        counts = tool.extract(synthetic(root, extra=extra), out)["counts"]
        (context,) = effects.records(out, "contexts")
        self.assertFalse(context["final_candidate"]["observed_before"])
        self.assertTrue(context["history_candidate"]["observed_before"])
        self.assertEqual(counts["history_repeated_positions"], 0)
        self.assertEqual(context["history_candidate"]["location_history_indices"], [0])

    def test_a_replaced_competing_cast_remains_ambiguous_in_the_history(self):
        root = self.tmp()
        extra = [*ability.cast_rows(240, 241, PAWN, 1, slot=5, cast_time=3.5),
                 *ability.locations_rows(240, 241, PAWN, 1, LOCATION),
                 ability.window(240, 241, PAWN, [(1, [])]),
                 *ability.locations_rows(250, 251, PAWN, 1, OTHER),
                 ability.window(250, 251, PAWN, [(1, [])])]
        out = root / "report"
        counts = tool.extract(synthetic(root, extra=extra), out)["counts"]
        (context,) = effects.records(out, "contexts")
        self.assertEqual(context["status"], "linked")
        self.assertTrue(context["final_candidate"]["observed_before"])
        self.assertIsNone(context["history_candidate"])
        self.assertEqual((counts["final_only"], counts["history_candidates"]), (1, 0))

    def test_the_last_location_needs_its_parent_even_at_the_end_of_the_export(self):
        root = self.tmp()
        orphan = ability.locations_rows(240, 241, PAWN, 0, OTHER)
        with self.assertRaisesRegex(stats.InputError, "closing parent"):
            tool.extract(synthetic(root, extra=orphan), root / "report")
        self.assertFalse((root / "report").exists())

    def test_causer_updates_must_fall_inside_both_actor_clocks(self):
        for boundary, packet, status in (("open", 211, "outside_actor_interval"), ("open", 210, "linked"),
                                         ("close", 229, "outside_actor_interval"), ("close", 230, "linked")):
            with self.subTest(boundary=boundary, packet=packet):
                root = self.tmp()
                export = synthetic(root)
                path = export / "actors.parquet"
                data = read_parquet(path).to_pylist()
                if boundary == "open":
                    data[2].update(time_ms=210, packet_id=packet)
                else:
                    data.append(dict(data[2], event="close", time_ms=230, packet_id=packet))
                pq.write_table(pa.Table.from_pylist(data), path)
                out = root / "report"
                counts = tool.extract(export, out)["counts"]
                context, = effects.records(out, "contexts")
                self.assertEqual(context["status"], status)
                self.assertEqual(context["final_candidate"]["active_by_packet"], status == "linked")
                self.assertEqual(counts["outside_packet_interval"], int(status != "linked"))

    def test_state_writes_cannot_precede_an_actor_or_use_a_pre_wake_channel(self):
        for index, name in ((0, "inventory_actor"), (1, "item_owner_class")):
            for change in ("late", "foreign", "wake", "return"):
                with self.subTest(index=index, change=change):
                    root = self.tmp()
                    export = synthetic(root)
                    path = export / "actors.parquet"
                    actors = [dict(a, channel_index=12) for a in read_parquet(path).to_pylist()]
                    actor = actors[index]
                    if change == "late":
                        actor["packet_id"] = 2
                    elif change == "foreign":
                        actor["channel_index"] = 17
                    else:
                        actor.update(time_ms=0, packet_id=0, channel_index=17 if change == "return" else 12)
                        actors.extend([dict(actor, event="dormant"), dict(actor, time_ms=1, packet_id=1,
                                      channel_index=12 if change == "return" else 17)])
                    pq.write_table(pa.Table.from_pylist(actors), path)
                    out = root / "report"
                    receipt = tool.extract(export, out)
                    expected = change == "return"
                    self.assertEqual(receipt["counts"]["linked_contexts"], int(expected))
                    self.assertEqual(name in receipt["state_rejections"], not expected)
                    context, = effects.records(out, "contexts")
                    self.assertNotIn("channel_index", context["causer_spawn"])
                    self.assertEqual(context["causer_spawn"]["physical_row_ordinal"], 2)

    def test_owner_and_contents_must_precede_first_update_even_in_the_same_packet(self):
        for kw, reason in (({"first_owner": 0}, "owner_unverified"), ({"contents": 880}, "slot_disagreement"),
                           ({"later_round": True}, "round_disagreement"),
                           ({"bad_inventory": True}, "missing_contents"), ({"wrong_owner": True}, "owner_unverified")):
            root = self.tmp()
            out = root / "report"
            receipt = tool.extract(synthetic(root, **kw), out)
            self.assertEqual(receipt["context_statuses"], {reason: 1})
            self.assertEqual(receipt["counts"]["linked_contexts"], 0)
            self.assertEqual(receipt["counts"]["rejected"], int("bad_inventory" in kw or "wrong_owner" in kw))
            self.assertIsNone(effects.records(out, "contexts")[0]["cast_index"])

    def test_incompatible_inventory_or_owner_evidence_breaks_the_link(self):
        for index, key, bad in ((1, "value_bool", False), (2, "value_f64", 0.),
                                (0, "value_str", ""), (0, "time_ms", 211), (0, "packet_id", 211),
                                (1, "packet_id", 211), (2, "time_ms", 211)):
            root = self.tmp()
            src = synthetic(root)
            file = src / "fields.parquet"
            with pq.ParquetFile(file) as reader:
                table = reader.read()
            rows = table.to_pylist()
            rows[index][key] = bad
            pq.write_table(pa.Table.from_pylist(rows, schema=table.schema), file)
            with self.subTest(index=index, key=key):
                if key == "value_str":  # The map reader checks Owner before the inventory scan.
                    with self.assertRaisesRegex(WireError, "Owner"):
                        tool.extract(src, root / "report")
                    continue
                receipt = tool.extract(src, root / "report")
                self.assertEqual(receipt["counts"]["linked_contexts"], 0)
                if key.startswith("value_"):
                    self.assertGreaterEqual(receipt["counts"]["invalid_state_writes"], 1)

    def test_declaration_and_build_drift_refuse_publication(self):
        old = "++Ares-Core+release-11.06"
        for kw in ({"wrong_handle": True}, {"build": old}, {"statistic": 2902927578}):
            root = self.tmp()
            out = root / "report"
            with self.assertRaisesRegex(WireError, "cast_declaration"):
                tool.extract(synthetic(root, **kw), out)
            self.assertFalse(out.exists())
        root = self.tmp()
        receipt = tool.extract(synthetic(root, build=old, statistic=2902927578), root / "report")
        self.assertEqual(receipt["counts"]["linked_contexts"], 1)

    def test_failed_owner_state_write_closes_the_reader(self):
        src = synthetic(self.tmp())
        with self.assert_failed_write_closes_readers(
                tool, "state.ndjson", when=lambda record: record["field_name"] == "Owner") as out:
            tool.extract(src, out)

    def test_an_owner_write_for_another_class_cannot_link_a_cast(self):
        root = self.tmp()
        src = synthetic(root)
        path = src / "actors.parquet"
        with pq.ParquetFile(path) as source:
            actors = source.read().to_pylist()
        actors[1]["class_path"] = "/Other." + SMOKE.split(".")[-1]
        pq.write_table(pa.Table.from_pylist(actors), path)
        receipt = tool.extract(src, root / "report")
        self.assertEqual(receipt["state_rejections"], {"item_owner_class": 2})
        self.assertEqual(receipt["counts"]["linked_contexts"], 0)
        self.assertEqual(receipt["counts"]["linked_map_points"], 0)

    def test_malformed_manifest_is_rejected(self):
        self.assert_rejects_bad_manifest(tool.extract, synthetic(self.tmp()))

    def test_one_fields_scan_and_cap_fallback_match(self):
        self.assert_fields_passes_and_fallback(
            tool.extract, synthetic(self.tmp(), extra=[spawned()]), 2, 5,
            limit="extract_cast_effects.PENDING_LIMIT")

    def test_missing_secondary_column_keeps_plain_consumer_key_error(self):
        root = self.tmp()
        src = synthetic(root, extra=[spawned()])
        table = read_parquet(src / "fields.parquet")
        for name in ("object_net_guid", "handle"):
            with self.subTest(column=name):
                pq.write_table(table.drop([name]), src / "fields.parquet")
                out = root / f"report-{name}"
                with self.assert_parquet_error(KeyError, f"^'{name}'$"):
                    tool.extract(src, out)
                self.assertFalse(out.exists())
        (src / "events.parquet").write_bytes(b"not parquet")
        pq.write_table(table.drop(["compatible_checksum"]), src / "fields.parquet")
        with self.assert_parquet_error(pa.ArrowInvalid):
            tool.extract(src, root / "report-events")

    def test_nonmatching_rows_tolerate_missing_projected_columns(self):
        root = self.tmp()
        src = synthetic(root)
        table = read_parquet(src / "fields.parquet")
        for name, value in (("group_path", "/Game/Unrelated.Unrelated_C"), ("field_name", "Nothing")):
            table = table.set_column(table.schema.get_field_index(name), name, pa.array([value] * len(table)))
        for name in ("time_ms", "handle", "channel_index", "compatible_checksum"):
            with self.subTest(column=name):
                pq.write_table(table.drop([name]), src / "fields.parquet")
                self.assertEqual(tool.extract(src, root / f"report-{name}")["counts"]["casts"], 0)
        pq.write_table(table.drop(["object_net_guid"]), src / "fields.parquet")
        with self.assert_parquet_error(KeyError):
            tool.extract(src, root / "report-mask")
        pq.write_table(pa.table({"value_bool": [True]}), src / "fields.parquet")
        with self.assert_parquet_error(KeyError, "group_path"):
            tool.extract(src, root / "report-primary")

    def test_error_priority_holds_in_normal_and_fallback_scans(self):
        cases = (((), pa.ArrowInvalid, None),
                 ((spawned(value=-1),), ValueError, "SpawnedCharacter is not a u32 NetGUID: -1"))
        for extra, error, pattern in cases:
            for limit in (64 << 20, 1):
                with self.subTest(extra=bool(extra), limit=limit):
                    root = self.tmp()
                    src = synthetic(root, extra=extra)
                    (src / "events.parquet").write_bytes(b"not parquet")
                    out = root / "report"
                    with mock.patch.object(tool, "PENDING_LIMIT", limit), \
                            self.assert_parquet_error(error, pattern):
                        tool.extract(src, out)
                    self.assertFalse(out.exists())
