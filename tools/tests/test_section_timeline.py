import random
import unittest
from collections import Counter
from pathlib import Path
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, retained_parquet_readers
import section_timeline as tool


def observation(ordinal, time, value=80.0, obj=2, ref=9, route="MulticastNotifyHeal", tokens=None,
                packet=None):
    return {"route": route, "identity": {"time_ms": time, "packet_id": time if packet is None else packet,
        "channel_index": 1, "actor_net_guid": 1, "object_net_guid": obj},
        "source_rows": [{"physical_row_ordinal": ordinal}], "schema_errors": [],
        "ambiguity_reasons": [], "raw_lifecycle_tokens": tokens or {},
        "section_state": {"status": "validated_array", "sections": [{"index": 0,
            "changed_component_ref": ref, "changed_component_path": None,
            "life_result": value, "delta_life": 5.0, "alive_after_change": True}],
            "relation": {"matches": True}, "eligible_for_state_comparison": True}}


def event(ordinal, time, kind="open", actor=1, channel=1, packet=None):
    return (ordinal, {"time_ms": time, "packet_id": time if packet is None else packet,
        "channel_index": channel, "actor_net_guid": actor, "event": kind})


def run(observations, actors=None):
    return tool.build({"observations": observations}, [event(0, 0)] if actors is None else actors)


def token(value, role="VictimRespawnNumber", ordinal=1):
    return {role: [{"physical_row_ordinal": ordinal, "bit_count": 32,
                   "raw_bits_hex": value.to_bytes(4, "little").hex()}]}


class TimelineTests(TempDirTestCase):
    def test_build_keeps_input_intact_and_physical_ties_stable(self):
        rows = [observation(2, 3), observation(1, 1), observation(1, 2)]
        raw = {"observations": rows.copy()}
        for _ in range(2):
            result = tool.build(raw, [event(0, 0)])
            self.assertEqual([n["origin"]["coordinate"]["time_ms"] for n in result["nodes"]],
                             [1, 2, 3])
            self.assertEqual(raw["observations"], rows)

    def test_positive_adjacency_retains_source_and_unproved_life(self):
        node = run([observation(1, 1, 75.0), observation(2, 2)])["nodes"][-1]
        self.assertTrue(node["continuity"]["eligible"])
        self.assertEqual(node["previous_node_id"], [1, 0])
        self.assertEqual(node["observed_before_after_difference"], 5.0)
        self.assertTrue(node["route_arithmetic"]["matches"])
        self.assertEqual(node["continuity"]["game_life"], "unproved")
        view = node["packet_view"]
        self.assertEqual((view["game_life"], view["component_life"]), ("unproved", "unproved"))

    def test_route_arithmetic_compares_f32_bits_not_float_equality(self):
        first = observation(1, 1, 0.0)
        second = observation(2, 2, -0.0)
        second["section_state"]["sections"][0]["delta_life"] = -0.0
        node = run([first, second])["nodes"][-1]
        self.assertFalse(node["route_arithmetic"]["matches"])

    def test_different_actor_takes_channel(self):
        node = run([observation(1, 1), observation(2, 3)],
                   [event(0, 0), event(1, 2, actor=4)])["nodes"][-1]
        self.assertFalse(node["continuity"]["eligible"])
        for lifecycle in (node["actor_lifecycle"], node["packet_view"]["actor_lifecycle"]):
            self.assertEqual(lifecycle["channel_status"], "reopen_without_close")
            self.assertEqual(lifecycle["status"], "unresolved")

    def test_close_reopen_changes_both_endpoint_instance(self):
        node = run([observation(1, 1), observation(2, 5)],
                   [event(0, 0), event(1, 2, "close"), event(2, 3)])["nodes"][-1]
        self.assertIn("actor_channel_instance_changed", node["continuity"]["reasons"])
        self.assertIn("packet_actor_channel_instance_changed", node["packet_view"]["reasons"])
        self.assertFalse(node["continuity"]["eligible"])

    def test_prior_lifecycle_boundary_cannot_seed_verified_link(self):
        node = run([observation(1, 0), observation(2, 2)])["nodes"][-1]
        self.assertIn("prior_lifecycle_unresolved", node["continuity"]["reasons"])

    def test_advancing_actor_time_cannot_hide_a_packet_reversal(self):
        rows = [event(0, 1, packet=4), event(1, 2, "close", packet=3)]
        entry, status = tool.active_at(rows, observation(2, 5)["identity"])
        self.assertIsNone(entry)
        self.assertEqual(status, "lifecycle_clock_duplicate_or_regression")

    def test_a_different_actor_or_channel_cannot_supply_the_dormancy_for_a_wake(self):
        for identity, scope in (({"actor": 4}, "channel_status"), ({"channel": 2}, "actor_status")):
            with self.subTest(identity=identity):
                rows = [event(0, 0), event(1, 2, "dormant", **identity), event(2, 4)]
                node = run([observation(1, 1), observation(2, 5)], rows)["nodes"][-1]
                for view in (node, node["packet_view"]):
                    self.assertEqual(view["actor_lifecycle"][scope], "dormant_identity_mismatch")
                self.assertFalse(node["continuity"]["eligible"])

    def test_lifecycle_future_regression_is_not_sorted_away(self):
        node = run([observation(1, 1), observation(2, 2)],
                   [event(0, 0), event(1, 9, "close"), event(2, 8)])["nodes"][-1]
        self.assertEqual(node["actor_lifecycle"]["actor_status"], "lifecycle_clock_duplicate_or_regression")
        self.assertFalse(node["continuity"]["eligible"])

    def test_future_trace_reopen_defect_rejected_globally(self):
        node = run([observation(1, 1)], [event(0, 0), event(5, 5)])["nodes"][0]
        self.assertEqual(node["packet_view"]["actor_lifecycle"]["actor_status"], "reopen_without_close")

    def test_duplicate_lifecycle_position_is_unresolved(self):
        node = run([observation(1, 1)], [event(0, 0), event(1, 0)])["nodes"][0]
        self.assertEqual(node["actor_lifecycle"]["status"], "unresolved")

    def test_dormancy_is_not_destruction(self):
        node = run([observation(1, 1), observation(2, 3)],
                   [event(0, 0), event(1, 2, "dormant")])["nodes"][-1]
        self.assertTrue(node["continuity"]["eligible"])

    def test_a_wake_up_open_after_dormancy_keeps_the_lifetime_active(self):
        rows = [event(0, 0), event(1, 2, "dormant"), event(2, 4)]
        result = run([observation(1, 1), observation(2, 3), observation(3, 5)], rows)
        self.assertTrue(result["nodes"][-1]["continuity"]["eligible"])
        self.assertEqual(result["nodes"][-1]["actor_lifecycle"]["status"], "active")

    def test_a_wake_up_on_another_channel_updates_the_active_open(self):
        rows = [event(0, 0), event(1, 2, "dormant"), event(2, 4, channel=2)]
        after = observation(2, 5)
        after["identity"]["channel_index"] = 2
        result = run([observation(1, 1), after], rows)
        node = result["nodes"][-1]
        self.assertEqual(node["actor_lifecycle"]["actor_open"]["channel_index"], 2)
        self.assertIn("channel_changed", node["continuity"]["reasons"])

    def test_a_different_actor_after_dormancy_starts_a_new_channel_occupancy(self):
        rows = [event(0, 0), event(1, 2, "dormant"), event(2, 4, actor=4)]
        after = observation(2, 5)
        after["identity"]["actor_net_guid"] = 4
        result = run([observation(1, 1), after], rows)
        self.assertNotEqual(result["nodes"][0]["packet_view"]["actor_lifecycle"]["actor_status"],
                            "reopen_without_close")
        self.assertEqual(result["nodes"][-1]["actor_lifecycle"]["status"], "active")

    def test_actor_object_return_even_with_other_section(self):
        node = run([observation(1, 1), observation(2, 2, obj=3, ref=10),
                    observation(3, 3)])["nodes"][-1]
        self.assertIn("persistent_barrier_epoch", node["continuity"]["reasons"])
        self.assertFalse(node["continuity"]["eligible"])

    def test_persistent_parentless_barrier_reaches_reappearing_section(self):
        gap = observation(2, 2, ref=10)
        gap["section_state"].update(status="parentless_rpc", sections=[])
        result = run([observation(1, 1), gap, observation(3, 3, ref=11), observation(4, 4)])
        self.assertEqual(len(result["barriers"]), 1)
        self.assertIn("persistent_barrier_epoch", result["nodes"][-1]["continuity"]["reasons"])

    def test_schema_error_is_barrier_even_with_valid_array(self):
        gap = observation(2, 2); gap["schema_errors"] = ["wrong scoped declaration"]
        result = run([observation(1, 1), gap, observation(3, 3)])
        self.assertEqual(len(result["barriers"]), 1)
        self.assertEqual(result["barriers"][0]["kind"], "schema_invalid")
        self.assertEqual(result["counts"]["nodes"], 2)
        self.assertFalse(result["nodes"][-1]["continuity"]["eligible"])

    def test_invalid_damage_array_preserves_wire_error_and_blocks_both_views(self):
        gap = observation(2, 2, route="MulticastNotifyDamage_Base")
        gap["section_state"].update(status="invalid", error="unexpected nested handle 10")
        result = run([observation(1, 1), gap, observation(3, 3)])
        self.assertEqual(result["barriers"][0]["array_error"], "unexpected nested handle 10")
        self.assertEqual(result["counts"]["nodes"], 2)
        for view in ("continuity", "packet_view"):
            self.assertIn("persistent_barrier_epoch", result["nodes"][-1][view]["reasons"])

    def test_disjoint_raw_group_retains_values_but_censors_both_edges(self):
        invalid = observation(1, 1)
        invalid["source_rows"].append({"physical_row_ordinal": 3})
        invalid["schema_errors"] = ["invalid parent"]
        interleaved = run([invalid, observation(2, 2), observation(4, 4), observation(5, 5)])["nodes"]
        for view in ("continuity", "packet_view"):
            self.assertIn("persistent_barrier_epoch", interleaved[1][view]["reasons"])
            self.assertTrue(interleaved[2][view]["eligible"])
        item = observation(2, 2); item["ambiguity_reasons"] = ["disjoint_physical_segments"]
        nodes = run([observation(1, 1), item, observation(3, 3)])["nodes"]
        self.assertEqual(len(nodes), 3)
        self.assertIn("raw_observation_ambiguous", nodes[1]["continuity"]["reasons"])
        self.assertIn("prior_raw_observation_ambiguous", nodes[2]["continuity"]["reasons"])

    def test_disjoint_valid_array_censors_edges_crossing_its_final_member(self):
        gap = observation(1, 1, ref=88)
        gap["ambiguity_reasons"] = ["disjoint_physical_segments"]
        gap["source_rows"].append({"physical_row_ordinal": 3})
        nodes = run([gap, observation(2, 2), observation(4, 4), observation(5, 5)])["nodes"]
        for view in ("continuity", "packet_view"):
            self.assertIn("persistent_barrier_epoch", nodes[2][view]["reasons"])
            self.assertTrue(nodes[3][view]["eligible"])

    def test_a_disjoint_group_on_another_object_still_interrupts_this_actor(self):
        for invalid in (True, False):
            gap = observation(1, 1, ref=88, obj=3)
            gap["source_rows"].append({"physical_row_ordinal": 3})
            gap["ambiguity_reasons"] = ["disjoint_physical_segments"]
            if invalid:
                gap["schema_errors"] = ["wrong declaration"]
            nodes = run([gap, observation(2, 2), observation(4, 4), observation(5, 5)])["nodes"]
            for view in ("continuity", "packet_view"):
                with self.subTest(invalid=invalid, view=view):
                    self.assertIn("persistent_barrier_epoch", nodes[-2][view]["reasons"])
                    self.assertTrue(nodes[-1][view]["eligible"])

    def test_the_other_clock_can_disprove_an_apparent_active_lifetime(self):
        rows = [observation(1, 10, packet=10), observation(2, 20, packet=20)]
        for actors, view in (([event(0, 1, packet=25)], "continuity"),
                             ([event(0, 25, packet=1)], "packet_view"),
                             ([event(0, 0), event(1, 25, "close", packet=5)], "continuity"),
                             ([event(0, 0), event(1, 5, "close", packet=25)], "packet_view")):
            with self.subTest(actors=actors, view=view):
                node = run(rows, actors)["nodes"][-1]
                self.assertFalse(node[view]["eligible"])
                life = node["actor_lifecycle"] if view == "continuity" else node["packet_view"]["actor_lifecycle"]
                self.assertEqual(life["actor_status"], "lifecycle_clock_conflict")
                self.assertEqual(life["channel_status"], "lifecycle_clock_conflict")

    def test_a_later_lifecycle_boundary_on_the_same_packet_is_not_a_reversal(self):
        node = run([observation(1, 10), observation(2, 20)], [event(0, 1), event(1, 25, "close", packet=20)])["nodes"][-1]
        self.assertTrue(node["continuity"]["eligible"])
        self.assertFalse(node["packet_view"]["eligible"])

    def test_a_null_reference_names_no_shared_component(self):
        node = run([observation(1, 1, ref=0), observation(2, 2, ref=0)])["nodes"][-1]
        self.assertIsNone(node["previous_node_id"])
        self.assertIsNone(node["observed_before_after_difference"])
        for view in ("continuity", "packet_view"):
            self.assertFalse(node[view]["eligible"])

    def test_missing_clock_in_a_preserved_group_is_a_barrier(self):
        for key in ("time_ms", "packet_id"):
            gap = observation(2, 2)
            gap["identity"][key] = None
            gap["schema_errors"] = ["invalid coordinate"]
            with self.subTest(key=key):
                doc = run([observation(1, 1), gap, observation(3, 3)])
                self.assertEqual(doc["counts"]["barriers"], 1)
                self.assertFalse(doc["nodes"][-1]["continuity"]["eligible"])

    def test_incomplete_or_aliased_tokens_cannot_prove_identity(self):
        for change in ({"bit_count": 32.}, {"bit_count": 33}, {"raw_bits_hex": "zzzzzzzz"},
                       {"bit_count": 0, "raw_bits_hex": ""}, {"bit_count": 1, "raw_bits_hex": "fc"}):
            tokens = token(5)
            tokens["VictimRespawnNumber"][0].update(change)
            nodes = run([observation(i, i, tokens=tokens) for i in (1, 2)])["nodes"]
            with self.subTest(change=change):
                self.assertIsNone(nodes[1]["raw_token_comparisons"][0]["raw_equal"])
                self.assertIn("opaque_token_gap", nodes[1]["packet_view"]["reasons"])

    def test_actor_scan_cannot_match_an_equal_float_to_an_integer_key(self):
        path = self.tmp() / "actors.parquet"
        source = dict(event(0, 10)[1], class_path="Test")
        for name in ("actor_net_guid", "channel_index", "packet_id", "time_ms"):
            pq.write_table(pa.Table.from_pylist([dict(source, **{name: float(source[name])})]), path)
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, name):
                list(tool.actor_rows(path))

    def test_wake_with_conflicting_class_cannot_continue_a_section(self):
        actors = [event(0, 0), event(1, 2, "dormant"), event(2, 4)]
        actors[0][1]["class_path"] = "A"
        actors[2][1]["class_path"] = "B"
        node = run([observation(1, 1), observation(2, 5)], actors)["nodes"][-1]
        self.assertFalse(node["continuity"]["eligible"])
        self.assertFalse(node["packet_view"]["eligible"])

    def test_all_same_time_nodes_and_next_predecessor_are_marked(self):
        nodes = run([observation(1, 1), observation(2, 1, 20.0), observation(3, 2)])["nodes"]
        self.assertTrue(nodes[0]["same_time_tie"])
        self.assertTrue(nodes[1]["same_time_tie"])
        self.assertIn("prior_tie_censor", nodes[2]["continuity"]["reasons"])

    def test_reset_has_no_incoming_delta_edge_but_absolute_state_survives(self):
        nodes = run([observation(1, 1), observation(2, 2, 100.0, route=tool.RESET),
                     observation(3, 3, 105.0)])["nodes"]
        self.assertFalse(nodes[1]["continuity"]["eligible"])
        self.assertIsNone(nodes[1]["route_arithmetic"]["matches"])
        self.assertTrue(nodes[2]["continuity"]["eligible"])
        self.assertEqual(nodes[2]["previous_node_id"], [2, 0])

    def test_regressed_node_and_outgoing_link_are_censored(self):
        nodes = run([observation(1, 3), observation(2, 2), observation(3, 4)])["nodes"]
        self.assertFalse(nodes[1]["continuity"]["eligible"])
        self.assertIn("prior_clock_regression", nodes[2]["continuity"]["reasons"])

    def test_tokens_preserve_roles_gap_and_source_ids(self):
        nodes = run([observation(1, 1, tokens=token(1)),
                     observation(2, 2, tokens=token(1, role="RespawnNumber", ordinal=2))])["nodes"]
        self.assertIn("opaque_token_gap", nodes[-1]["continuity"]["reasons"])
        # A strict barrier packet order cannot resolve stays in the packet view.
        self.assertIn("opaque_token_gap", nodes[-1]["packet_view"]["reasons"])
        self.assertEqual(nodes[-1]["raw_token_comparisons"][1]["previous"][0]["physical_row_ordinal"], 1)

    def test_equal_raw_token_does_not_prove_game_life(self):
        nodes = run([observation(1, 1, tokens=token(1)), observation(2, 2, tokens=token(1, ordinal=2))])["nodes"]
        self.assertTrue(nodes[-1]["continuity"]["eligible"])
        self.assertEqual(nodes[-1]["continuity"]["game_life"], "unproved")

    def test_changed_token_is_an_explicit_boundary(self):
        node = run([observation(1, 1, tokens=token(1)), observation(2, 2, tokens=token(2))])["nodes"][-1]
        self.assertIn("opaque_token_changed", node["continuity"]["reasons"])

    def test_cross_route_equal_words_do_not_prove_same_token_domain(self):
        node = run([observation(1, 1, tokens=token(1)),
                    observation(2, 2, tokens=token(1), route="MulticastNotifyDamage_Point")])["nodes"][-1]
        self.assertIn("opaque_token_gap", node["continuity"]["reasons"])
        self.assertIsNone(node["raw_token_comparisons"][0]["raw_equal"])

    def test_scalar_warning_preserves_zero_and_over_100_states(self):
        item = observation(2, 2, 150.0); item["section_state"]["relation"] = {"matches": False}
        item["section_state"]["eligible_for_state_comparison"] = False
        result = run([observation(1, 1, 0.0), item])
        self.assertEqual([n["life_result"] for n in result["nodes"]], [0.0, 150.0])
        self.assertTrue(result["nodes"][-1]["continuity"]["eligible"])
        self.assertEqual(result["counts"]["scalar_warnings"], 1)

    def test_arithmetic_retains_false_and_overflow_separately(self):
        result = run([observation(1, 1, 75.0), observation(2, 2, 81.0)])
        self.assertFalse(result["nodes"][-1]["route_arithmetic"]["matches"])
        self.assertEqual(result["packet_counts"]["packet_view_arithmetic_false"], 1)
        self.assertEqual(result["packet_counts"]["packet_view_eligible_arithmetic_false"], 1)
        huge = observation(2, 2, 3.4e38); huge["section_state"]["sections"][0]["delta_life"] = 3.4e38
        node = run([observation(1, 1, 3.4e38), huge])["nodes"][-1]
        self.assertEqual(node["route_arithmetic"]["status"], "f32_prediction_overflow")
        self.assertIsNone(node["route_arithmetic"]["predicted_result"])

    def test_zero_inclusive_counters_present(self):
        result = run([observation(1, 1, 75.0), observation(2, 2, 80.0)])
        self.assertEqual(result["packet_counts"]["packet_view_eligible_arithmetic_true"], 1)
        self.assertEqual(result["packet_counts"]["packet_view_eligible_arithmetic_false"], 0)
        self.assertEqual(result["strict_counts_retained"]["continuity_eligible_arithmetic_unknown"], 0)

    def test_distinct_increasing_packets_resolve_same_ms(self):
        result = run([observation(1, 10, 75.0, packet=1), observation(2, 10, packet=2)])
        node = result["nodes"][-1]
        self.assertFalse(node["continuity"]["eligible"])
        self.assertTrue(node["packet_view"]["eligible"])
        self.assertEqual(result["packet_counts"]["resolved_from_strict_ineligible"], 1)

    def test_packet_view_ties_follow_each_component_across_a_schema_barrier(self):
        invalid = observation(3, 10, packet=2)
        invalid["schema_errors"] = [{"error": "unknown member"}]
        result = run([observation(1, 10, packet=2), observation(2, 10, packet=2, ref=8),
                      invalid, observation(4, 10, packet=4), observation(5, 11, packet=4),
                      observation(6, 12, packet=5)])
        first, other, current, tied, after = [n["packet_view"] for n in result["nodes"]]
        self.assertEqual(first["same_time_group"], {"group_size": 2, "same_packet": False,
                                                     "packets": [2, 4]})
        self.assertEqual(other["same_time_group"]["packets"], [2])
        self.assertFalse(first["same_packet_tie"])
        self.assertTrue(current["same_packet_tie"])
        self.assertTrue(tied["same_packet_tie"])
        self.assertEqual(current["predecessor_same_time_group"], first["same_time_group"])
        self.assertIn("persistent_barrier_epoch", current["reasons"])
        self.assertIn("prior_packet_tie_censor", after["reasons"])
        self.assertEqual(result["packet_counts"]["ineligible"], 5)
        self.assertEqual(result["counts"]["barriers"], 1)

    def test_same_packet_states_remain_unresolved(self):
        nodes = run([observation(1, 10, 75.0, packet=2), observation(2, 11, packet=2)])["nodes"]
        self.assertTrue(all("same_packet_tie" in n["packet_view"]["reasons"] for n in nodes))

    def test_prior_packet_tie_censors_next(self):
        nodes = run([observation(1, 10, packet=2), observation(2, 10, packet=2),
                     observation(3, 11, packet=3)])["nodes"]
        self.assertIn("prior_packet_tie_censor", nodes[-1]["packet_view"]["reasons"])

    def test_same_packet_actor_boundary_unresolved(self):
        node = run([observation(1, 10, packet=2)], [event(0, 0), event(2, 10, "close", packet=2)])["nodes"][0]
        self.assertEqual(node["packet_view"]["actor_lifecycle"]["actor_status"], "same_packet_boundary")

    def test_lifecycle_same_ms_different_packet_resolves(self):
        node = run([observation(2, 10, packet=2)], [event(0, 10, packet=1)])["nodes"][0]
        self.assertEqual(node["packet_view"]["actor_lifecycle"]["status"], "active")

    def test_packet_regression_duplicate_and_close_owner_conflict_rejected(self):
        coordinate = {"packet_id": 3, "actor_net_guid": 1, "channel_index": 1}
        for rows, status in (([event(0, 0, packet=2), event(1, 1, "close", packet=1)],
                              "packet_clock_duplicate_or_regression"),
                             ([event(0, 0, packet=1), event(1, 1, "close", packet=1)],
                              "packet_clock_duplicate_or_regression"),
                             ([event(0, 0), event(1, 1, "close", actor=4)], "close_identity_mismatch")):
            with self.subTest(rows=rows):
                self.assertEqual(tool.active_at_packet(rows, coordinate)[1], status)

    def test_actor_filter_preserves_ordinals_across_batches(self):
        folder = self.tmp()
        path = folder / "actors.parquet"
        count = 65538
        kinds = ["other"] * count
        kinds[1], kinds[-1] = "open", "close"
        pq.write_table(pa.table({
            "time_ms": pa.array(range(count), pa.int64()),
            "packet_id": pa.array(range(count), pa.int64()),
            "channel_index": pa.array([1] * count, pa.int64()),
            "actor_net_guid": pa.array([1] * count, pa.int64()),
            "event": kinds,
            "class_path": ["x"] * count,
        }), path)
        with retained_parquet_readers() as readers:
            actual = list(tool.actor_rows(path))
            self.assertTrue(readers)
            self.assertTrue(all(reader.closed for reader in readers))
        self.assertEqual([i for i, _ in actual], [1, 65537])

    def test_actor_rows_keep_dormant_events(self):
        path = self.tmp() / "actors.parquet"
        pq.write_table(pa.Table.from_pylist([
            {**event(i, i + 1, kind)[1], "class_path": "x"}
            for i, kind in enumerate(("open", "dormant", "open", "close"))]), path)
        self.assertEqual([i for i, _ in tool.actor_rows(path)], [0, 1, 2, 3])

    def test_actor_scan_closes_input_when_filter_raises(self):
        # Given: a real actor input and a failing row filter.
        path = self.tmp() / "actors.parquet"
        pq.write_table(pa.Table.from_pylist([
            {**event(0, 0)[1], "class_path": "x"}]), path)
        failure = ValueError("filter failed")
        with retained_parquet_readers() as readers:
            # When: the filter raises while the input is being scanned.
            with mock.patch("domain_lifetimes.text_mask", side_effect=failure):
                with self.assertRaises(ValueError) as raised:
                    list(tool.actor_rows(path))
            # Then: the same exception survives, without a retained open input.
            self.assertIs(raised.exception, failure)
            self.assertTrue(readers)
            self.assertTrue(all(reader.closed for reader in readers))

    def test_actor_scan_closes_input_when_consumer_closes_early(self):
        # Given: an actor input whose iterator is not exhausted.
        path = self.tmp() / "actors.parquet"
        pq.write_table(pa.Table.from_pylist([
            {**event(0, 0)[1], "class_path": "x"},
            {**event(1, 1, "close")[1], "class_path": "x"}]), path)
        with retained_parquet_readers() as readers:
            rows = tool.actor_rows(path)
            self.addCleanup(rows.close)
            self.assertEqual(next(rows)[0], 0)
            self.assertTrue(readers)
            self.assertTrue(all(not reader.closed for reader in readers))
            # When: the caller explicitly closes its partially consumed iterator.
            rows.close()
            # Then: the underlying input is closed before cleanup or GC.
            self.assertTrue(all(reader.closed for reader in readers))


def _linear_active_at(history, coordinate):
    """The per-coordinate whole-history scan, kept as the oracle."""
    clocks = [(r.get("time_ms"), r.get("packet_id")) for _, r in history]
    if any(t is None or p is None for t, p in clocks):
        return None, "missing_lifecycle_clock"
    if any(b <= a or b[1] < a[1] for a, b in zip(clocks, clocks[1:])):
        return None, "lifecycle_clock_duplicate_or_regression"
    if any(t == coordinate["time_ms"] for t, _ in clocks):
        return None, "lifecycle_boundary_same_time"
    active, dormant = None, False
    for ordinal, row in history:
        if row["time_ms"] > coordinate["time_ms"]:
            break
        if row["event"] == "open":
            if active is not None:
                if not dormant:
                    return None, "reopen_without_close"
                if (row["actor_net_guid"] != active["actor_net_guid"]
                        or row["channel_index"] != active["channel_index"]):
                    active = {**row, "physical_row_ordinal": ordinal}
                dormant = False
            else:
                active = {**row, "physical_row_ordinal": ordinal}
                dormant = False
        elif row["event"] == "close":
            if active is None:
                return None, "close_without_open"
            if any(active[k] != row[k] for k in ("actor_net_guid", "channel_index")):
                return None, "close_identity_mismatch"
            active = None
            dormant = False
        elif row["event"] == "dormant":
            if active is not None:
                if any(active[k] != row[k] for k in ("actor_net_guid", "channel_index")):
                    return None, "dormant_identity_mismatch"
                dormant = True
    if active is None:
        return None, "no_active_actor"
    if any(active[k] != coordinate[k] for k in ("actor_net_guid", "channel_index")):
        return None, "active_identity_mismatch"
    return active, "active"


def _linear_active_at_packet(history, coordinate):
    last = reason = None
    active, dormant, states = None, False, [None]
    for ordinal, row in history:
        packet = row.get("packet_id")
        if packet is None:
            return None, "missing_packet_clock"
        if last is not None and packet <= last:
            return None, "packet_clock_duplicate_or_regression"
        last = packet
        if packet == coordinate["packet_id"]:
            reason = "same_packet_boundary"
        if row["event"] == "open":
            if active is not None:
                if not dormant:
                    return None, "reopen_without_close"
                if (row["actor_net_guid"] != active["actor_net_guid"]
                        or row["channel_index"] != active["channel_index"]):
                    active = {**row, "physical_row_ordinal": ordinal}
                dormant = False
            else:
                active = {**row, "physical_row_ordinal": ordinal}
                dormant = False
        elif row["event"] == "close":
            if active is None:
                return None, "close_without_open"
            if any(active[k] != row[k] for k in ("actor_net_guid", "channel_index")):
                return None, "close_identity_mismatch"
            active = None
            dormant = False
        elif row["event"] == "dormant":
            if active is not None:
                if any(active[k] != row[k] for k in ("actor_net_guid", "channel_index")):
                    return None, "dormant_identity_mismatch"
                dormant = True
        states.append(active)
    if reason:
        return None, reason
    active = states[sum(r["packet_id"] < coordinate["packet_id"] for _, r in history)]
    if active is None:
        return None, "no_active_actor"
    if any(active[k] != coordinate[k] for k in ("actor_net_guid", "channel_index")):
        return None, "active_identity_mismatch"
    return active, "active"


class IndexedLifetimeTests(unittest.TestCase):
    """The bisect lookups answer exactly what the linear scans did."""

    def histories(self):
        rng = random.Random(20260101)
        for _ in range(400):
            rows, time, packet = [], 0, 0
            for ordinal in range(rng.randint(0, 7)):
                time += rng.choice((1, 1, 2, 3, 0, -1))
                packet += rng.choice((1, 1, 2, 0, -1))
                kind = rng.choice(("open", "close", "open", "close", "dormant"))
                actor, channel = rng.choice((1, 1, 1, 4)), rng.choice((1, 1, 1, 5))
                row = event(ordinal, time, kind, actor, channel, packet)
                if rng.random() < 0.05:
                    row[1][rng.choice(("time_ms", "packet_id"))] = None
                rows.append(row)
            yield rows

    def test_indexed_lookups_equal_linear_scans(self):
        checked = Counter()
        for rows in self.histories():
            history = tool._History(rows)
            with self.subTest(rows=rows):
                for time in range(-1, 12):
                    for actor, channel in ((1, 1), (4, 1), (1, 5)):
                        coordinate = {"time_ms": time, "packet_id": time, "actor_net_guid": actor,
                                      "channel_index": channel}
                        for fast, slow in ((tool.active_at, _linear_active_at),
                                           (tool.active_at_packet, _linear_active_at_packet)):
                            try:
                                expected = slow(rows, coordinate)
                            except TypeError:
                                continue  # a None clock past the replay point: the scan raised
                            self.assertEqual(fast(history, coordinate), expected,
                                             (fast.__name__, coordinate))
                            self.assertEqual(fast(rows, coordinate), expected,
                                             ("plain-list", fast.__name__, coordinate))
                            checked[expected[1]] += 1
        # The sweep must reach every outcome, or equality proves nothing.
        for status in ("active", "no_active_actor", "active_identity_mismatch", "reopen_without_close",
                       "close_without_open", "close_identity_mismatch", "dormant_identity_mismatch",
                       "same_packet_boundary",
                       "lifecycle_boundary_same_time", "packet_clock_duplicate_or_regression",
                       "lifecycle_clock_duplicate_or_regression", "missing_lifecycle_clock",
                       "missing_packet_clock"):
            self.assertGreater(checked[status], 0, status)

    def test_returned_record_is_a_copy(self):
        history = tool._History([event(0, 0)])
        coordinate = {"time_ms": 5, "packet_id": 5, "actor_net_guid": 1, "channel_index": 1}
        first = tool.active_at(history, coordinate)[0]
        first["actor_net_guid"] = 99
        self.assertEqual(tool.active_at(history, coordinate)[0]["actor_net_guid"], 1)

    def test_index_follows_appended_rows(self):
        history = tool._History([event(0, 0)])
        coordinate = {"time_ms": 5, "packet_id": 5, "actor_net_guid": 1, "channel_index": 1}
        for active in (tool.active_at, tool.active_at_packet):
            self.assertEqual(active(history, coordinate)[1], "active")
        history.append(event(1, 3, "close"))
        for active in (tool.active_at, tool.active_at_packet):
            self.assertEqual(active(history, coordinate)[1], "no_active_actor")

    def test_clock_and_packet_precedence(self):
        coordinate = {"time_ms": 5, "packet_id": 5, "actor_net_guid": 1, "channel_index": 1}
        duplicate_time = [event(0, 5, packet=1), event(1, 5, "dormant", packet=2)]
        self.assertEqual(tool.active_at(duplicate_time, coordinate)[1], "lifecycle_boundary_same_time")
        self.assertEqual(tool.active_at(duplicate_time, {**coordinate, "time_ms": 6})[1], "active")
        duplicate_clock = [event(0, 5, packet=1), event(1, 5, "dormant", packet=1)]
        self.assertEqual(tool.active_at(duplicate_clock, coordinate)[1],
                         "lifecycle_clock_duplicate_or_regression")
        regressed_missing = [event(0, 2, packet=2), event(1, 1, packet=1),
                             event(2, 3, packet=3)]
        regressed_missing[2][1]["time_ms"] = None
        self.assertEqual(tool.active_at(regressed_missing, coordinate)[1], "missing_lifecycle_clock")

    def test_packet_error_precedes_same_row_and_follows_earlier_replay(self):
        coordinate = {"time_ms": 9, "packet_id": 9, "actor_net_guid": 1, "channel_index": 1}
        same_row = [event(0, 0, packet=1), event(1, 1, packet=1)]
        self.assertEqual(tool.active_at_packet(same_row, coordinate)[1],
                         "packet_clock_duplicate_or_regression")
        replay_earlier = [event(0, 0, packet=1), event(1, 1, packet=2),
                          event(2, 2, "dormant", packet=1)]
        self.assertEqual(tool.active_at_packet(replay_earlier, coordinate)[1], "reopen_without_close")
        packet_earlier = [event(0, 0, packet=2), event(1, 1, "dormant", packet=1),
                          event(2, 2, "close", actor=4, packet=3)]
        self.assertEqual(tool.active_at_packet(packet_earlier, coordinate)[1],
                         "packet_clock_duplicate_or_regression")

    def test_boundaries_yield_to_global_errors(self):
        coordinate = {"time_ms": 1, "packet_id": 1, "actor_net_guid": 1, "channel_index": 1}
        rows = [event(0, 1, packet=1), event(1, 2, packet=2)]
        self.assertEqual(tool.active_at(rows, coordinate)[1], "lifecycle_boundary_same_time")
        self.assertEqual(tool.active_at(rows, {**coordinate, "time_ms": 3})[1], "reopen_without_close")
        self.assertEqual(tool.active_at_packet(rows, coordinate)[1], "reopen_without_close")
        packet_duplicate = [event(0, 1, packet=1), event(1, 2, "dormant", packet=1)]
        self.assertEqual(tool.active_at_packet(packet_duplicate, coordinate)[1],
                         "packet_clock_duplicate_or_regression")

    def test_empty_and_plain_tuple_inputs(self):
        coordinate = {"time_ms": 5, "packet_id": 5, "actor_net_guid": 1, "channel_index": 1}
        for empty in ([], ()):
            for active in (tool.active_at, tool.active_at_packet):
                self.assertEqual(active(empty, coordinate), (None, "no_active_actor"))
        rows = (event(0, 0), event(1, 2, "close"))
        history = tool._History(rows)
        for time in (1, 3):
            coordinate = {**coordinate, "time_ms": time, "packet_id": time}
            self.assertEqual(tool.active_at(rows, coordinate), tool.active_at(history, coordinate))
            self.assertEqual(tool.active_at_packet(rows, coordinate),
                             tool.active_at_packet(history, coordinate))


class HashingTests(unittest.TestCase):
    def test_each_input_is_hashed_once_before_and_once_after(self):
        calls = []
        with mock.patch.object(tool.extract_section_observations, "extract",
                               side_effect=lambda export, **kw: calls.append(kw) or
                               {"observations": [], "counts": {}, "provenance": {"replay_build": "x"}}), \
             mock.patch.object(tool, "actor_rows", return_value=iter(())), \
             mock.patch.object(tool, "sha", side_effect=lambda p: "h") as sha:
            tool.extract(Path("e"))
        self.assertEqual(calls, [{"hash_inputs": False, "timeline_only": True}])
        hashed = [c.args[0].name for c in sha.call_args_list]
        self.assertEqual(sorted(hashed), sorted(
            [*tool.INPUT_NAMES, *tool.INPUT_NAMES, *(p.name for p in tool.SOURCES)]))

    def test_changed_input_still_rejected(self):
        digests = iter("abcdefghijklmnopqrstuvwxyz")
        with mock.patch.object(tool.extract_section_observations, "extract",
                               return_value={"observations": [], "counts": {},
                                             "provenance": {"replay_build": "x"}}), \
             mock.patch.object(tool, "actor_rows", return_value=iter(())), \
             mock.patch.object(tool, "sha", side_effect=lambda p: next(digests)):
            with self.assertRaisesRegex(ValueError, "input changed"):
                tool.extract(Path("e"))
