"""Synthetic tests for input_item_runs grouping."""
from __future__ import annotations

import copy
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from input_item_runs import runs
from wire_bits import WireError

CONTROLLER = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C_ClassNetCache"


def action(ordinal, *, tag=4, trailer=True, item=0, body=802, state=72,
           player_id=256, controller=20, channel=3, time_ms=100, packet_id=10,
           object_net_guid=None, group_path=CONTROLLER):
    event = {"tag": tag, "bit_length": 12, "kind": "equip" if tag == 4 else "other"}
    if tag == 4:
        event.update(item_net_guid=item, trailer=trailer)
    elif tag == 8:
        event.update(item_net_guid=item, kind="relinquish")
    return {
        "identity": {"time_ms": time_ms, "packet_id": packet_id,
                     "channel_index": channel, "actor_net_guid": controller,
                     "object_net_guid": object_net_guid, "group_path": group_path},
        "player_parameter": {"physical_row_ordinal": ordinal, "handle": 0,
                             "compatible_checksum": 2396673102, "bit_count": 32,
                             "raw_bits_hex": "00000000"},
        "data_parameter": {"physical_row_ordinal": ordinal + 1, "handle": 0,
                           "compatible_checksum": 2690731358, "bit_count": 16,
                           "raw_bits_hex": "0000"},
        "player_id": player_id,
        "association": {"status": "mapped", "state_net_guid": state,
                        "state_id_row_ordinal": 0, "character_net_guid": body,
                        "spawn_row_ordinal": 1},
        "input": event,
        "slot_observation": None,
        "status": "decoded",
    }


class GroupingTests(unittest.TestCase):
    def test_interleaved_bodies_keep_runs_and_complete_in_physical_order(self):
        a0 = action(0, item=0)
        b0 = action(2, body=804, item=666)
        a1 = action(4, item=0, packet_id=11)
        b1 = action(6, body=804, item=666, packet_id=12)
        a2 = action(8, item=128, packet_id=13)
        b2 = action(10, body=804, item=668, packet_id=13)
        a3 = action(12, item=128, packet_id=14)
        records = [a0, b0, a1, b1, a2, b2, a3]
        before = copy.deepcopy(records)
        result = list(runs(records))
        self.assertEqual(records, before)
        self.assertEqual(len(result), 4)
        self.assertTrue(all(set(entry) == {"calls", "following"} for entry in result))
        self.assertEqual(result[0]["calls"], [a0, a1])
        self.assertIs(result[0]["calls"][0], a0)
        self.assertIs(result[0]["following"], a2)
        self.assertEqual(result[1]["calls"], [b0, b1])
        self.assertIs(result[1]["following"], b2)
        self.assertEqual(result[2]["calls"], [a2, a3])
        self.assertIsNone(result[2]["following"])
        self.assertEqual(result[3]["calls"], [b2])
        self.assertIsNone(result[3]["following"])

    def test_every_non_matching_action_terminates_the_current_run(self):
        for terminator in (
                {"tag": 0, "trailer": False, "item": 0},
                {"tag": 1, "trailer": False, "item": 0},
                {"tag": 3, "trailer": False, "item": 0},
                {"tag": 8, "trailer": False, "item": 0},
                {"tag": 10, "trailer": False, "item": 0},
                {"tag": 4, "trailer": False, "item": 0},
                {"tag": 4, "trailer": True, "item": 128}):
            with self.subTest(terminator=terminator):
                first = action(0, item=0)
                second = action(2, item=0)
                stop = action(4, tag=terminator["tag"], trailer=terminator["trailer"],
                              item=terminator["item"])
                result = list(runs([first, second, stop]))
                self.assertEqual(result[0]["calls"], [first, second])
                self.assertIs(result[0]["following"], stop)
                if terminator["tag"] == 4 and terminator["trailer"]:
                    self.assertEqual(len(result), 2)
                    self.assertEqual(result[1]["calls"], [stop])
                    self.assertIsNone(result[1]["following"])
                else:
                    self.assertEqual(len(result), 1)

    def test_zero_item_and_repeated_time_across_packets_group_together(self):
        records = [action(0, item=0, time_ms=500, packet_id=1),
                   action(2, item=0, time_ms=500, packet_id=9),
                   action(4, item=0, time_ms=500, packet_id=20)]
        (entry,) = runs(records)
        self.assertEqual(entry["calls"], records)
        self.assertIsNone(entry["following"])

    def test_nonzero_even_item_groups_and_distinct_item_starts_next(self):
        records = [action(0, item=666), action(2, item=666), action(4, item=668),
                   action(6, item=668)]
        result = list(runs(records))
        self.assertEqual(result[0]["calls"], records[:2])
        self.assertIs(result[0]["following"], records[2])
        self.assertEqual(result[1]["calls"], records[2:])
        self.assertIsNone(result[1]["following"])

    def test_eof_flushes_pending_runs_by_first_physical_ordinal(self):
        late = action(2, body=802, item=0)
        early = action(0, body=804, item=666)
        late2 = action(6, body=802, item=0)
        early2 = action(4, body=804, item=666)
        result = list(runs([early, late, early2, late2]))
        self.assertEqual([entry["calls"] for entry in result],
                         [[early, early2], [late, late2]])
        self.assertTrue(all(entry["following"] is None for entry in result))

    def test_run_yields_when_terminator_arrives_before_stream_end(self):
        class Guarded:
            def __init__(self, items):
                self.items = iter(items)
                self.count = 0

            def __iter__(self):
                return self

            def __next__(self):
                item = next(self.items)
                self.count += 1
                return item

        first = action(0, item=0)
        second = action(2, item=0)
        stop = action(4, tag=0)
        tail = action(6, item=128)
        source = Guarded([first, second, stop, tail])
        result = runs(source)
        entry = next(result)
        self.assertEqual(entry["calls"], [first, second])
        self.assertIs(entry["following"], stop)
        self.assertEqual(source.count, 3)
        last = next(result)
        self.assertEqual(last["calls"], [tail])
        self.assertIsNone(last["following"])
        self.assertEqual(source.count, 4)

    def test_identity_continuity_is_checked_per_body_across_other_bodies(self):
        a0 = action(0, body=802, state=72, time_ms=200)
        b0 = action(2, body=804, state=74, player_id=260, controller=22,
                    channel=4, time_ms=50)
        a1 = action(4, body=802, state=72, time_ms=200)
        self.assertEqual(list(runs([a0, b0, a1]))[0]["calls"], [a0, a1])
        for change in ({"state": 76}, {"player_id": 260}, {"controller": 22},
                       {"channel": 4}, {"time_ms": 199}, {"packet_id": 9}):
            with self.subTest(change=change):
                bad = action(4, body=802, **{"time_ms": 200, **change})
                with self.assertRaises(WireError):
                    list(runs([a0, b0, bad]))


class RejectionTests(unittest.TestCase):
    def assert_rejected(self, record):
        with self.assertRaises(WireError):
            list(runs([record]))

    def test_status_and_association_must_be_decoded_and_mapped(self):
        self.assert_rejected(None)
        self.assert_rejected([])
        for status in ("missing_data", "player_id_disagreement", "input_width", None):
            record = action(0)
            record["status"] = status
            with self.subTest(status=status):
                self.assert_rejected(record)
        record = action(0)
        del record["status"]
        self.assert_rejected(record)
        for status in ("unknown_player_id", "ambiguous_player_id", "no_character_observed", "cleared", None):
            record = action(0)
            record["association"]["status"] = status
            with self.subTest(association=status):
                self.assert_rejected(record)
        for bad in (None, [], "mapped"):
            record = action(0)
            record["association"] = bad
            self.assert_rejected(record)

    def test_values_must_fit_the_wire_types_before_grouping(self):
        for key in ("controller", "body", "state", "channel", "time_ms", "packet_id"):
            with self.subTest(key=key):
                self.assert_rejected(action(0, **{key: 1 << 32}))
        for value in (-(1 << 31) - 1, 1 << 31):
            with self.subTest(player_id=value):
                self.assert_rejected(action(0, player_id=value))
        for value in (-(1 << 31), (1 << 31) - 1):
            (run,) = runs([action(0, player_id=value, controller=(1 << 32) - 2, time_ms=(1 << 32) - 1)])
            self.assertEqual(run["calls"][0]["player_id"], value)

    def test_body_and_state_ids_must_be_positive_even_integers(self):
        for field in ("character_net_guid", "state_net_guid"):
            for value in (0, -2, 1, 73, None, True, "802", 802.0):
                record = action(0)
                record["association"][field] = value
                with self.subTest(field=field, value=value):
                    self.assert_rejected(record)

    def test_coordinates_must_be_present_and_typed(self):
        record = action(0)
        del record["identity"]["group_path"]
        self.assert_rejected(record)
        for value in (None, "100", 100.0, True):
            record = action(0)
            record["identity"]["time_ms"] = value
            with self.subTest(time_ms=value):
                self.assert_rejected(record)
        for key in ("packet_id", "channel_index", "actor_net_guid"):
            for value in (None, -1, "3", 3.0, True):
                record = action(0)
                record["identity"][key] = value
                with self.subTest(key=key, value=value):
                    self.assert_rejected(record)
        record = action(0)
        record["identity"]["object_net_guid"] = "7"
        self.assert_rejected(record)
        record = action(0)
        record["identity"]["group_path"] = None
        self.assert_rejected(record)
        record = action(0)
        record["identity"] = None
        self.assert_rejected(record)
        for bad in (dict(object_net_guid=14), dict(controller=0), dict(controller=7),
                    dict(group_path="other"), dict(time_ms=-1)):
            with self.subTest(change=bad):
                self.assert_rejected(action(0, **bad))

    def test_player_id_must_be_an_integer(self):
        for value in (None, "256", 256.0, True):
            record = action(0)
            record["player_id"] = value
            with self.subTest(value=value):
                self.assert_rejected(record)

    def test_unknown_tag_and_malformed_tag_four_fields(self):
        for value in (2, 99, -1, None, "4", 4.0, True):
            record = action(0)
            record["input"]["tag"] = value
            with self.subTest(tag=value):
                self.assert_rejected(record)
        record = action(0)
        record["input"] = None
        self.assert_rejected(record)
        for value in (1, 0, None, "true", "false"):
            record = action(0)
            record["input"]["trailer"] = value
            with self.subTest(trailer=value):
                self.assert_rejected(record)
        record = action(0)
        del record["input"]["trailer"]
        self.assert_rejected(record)
        for value in (None, -2, 1, 2, 3, 126, 129, 1 << 21, 666.0, True, "666"):
            record = action(0)
            record["input"]["item_net_guid"] = value
            with self.subTest(item=value):
                self.assert_rejected(record)
        record = action(0)
        del record["input"]["item_net_guid"]
        self.assert_rejected(record)
        list(runs([action(0, item=0), action(2, item=666)]))

    def test_parameter_windows_must_be_adjacent_and_ordered(self):
        for key in ("player_parameter", "data_parameter"):
            for value in (None, {}, {"physical_row_ordinal": None},
                          {"physical_row_ordinal": -1}, {"physical_row_ordinal": True},
                          {"physical_row_ordinal": "0"}):
                record = action(0)
                record[key] = value
                with self.subTest(key=key, value=value):
                    self.assert_rejected(record)
        record = action(0)
        record["data_parameter"]["physical_row_ordinal"] = 2
        self.assert_rejected(record)
        first, second = action(0), action(2)
        second["data_parameter"]["physical_row_ordinal"] = 1
        with self.assertRaises(WireError):
            list(runs([first, second]))
        first, second = action(0), action(2)
        second["player_parameter"]["physical_row_ordinal"] = 1
        second["data_parameter"]["physical_row_ordinal"] = 2
        with self.assertRaises(WireError):
            list(runs([first, second]))
        first, second = action(4), action(0)
        with self.assertRaises(WireError):
            list(runs([first, second]))


if __name__ == "__main__":
    unittest.main()
