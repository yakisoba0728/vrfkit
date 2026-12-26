"""`extract_input_events.py`: the replay controller's input-event RPC, framed and tallied."""
from __future__ import annotations

import json
import struct

import pyarrow as pa
import pyarrow.parquet as pq

from support import ExportTestCase, read_parquet, replace_column_value, retained_parquet_readers, run_cli
from wire_fixtures import FIELD_SCHEMA, BitWriter, conflicting_integer_overlays, field_row
import extract_input_events as events

CONTROLLER = 7
GROUP = "/Script/ShooterGame.ReplayController"
SEQ_MASK = (1 << 36) - 1


def window(n, tag, flag, payload, *, remaining=None):
    """An InputEventData window: one-byte length n, then `remaining` bits (the framed
    ceil((n + 8) / 8) * 8 unless told otherwise) holding tag, flag and the payload."""
    remaining = -(-(n + 8) // 8) * 8 if remaining is None else remaining
    out = BitWriter().packed(n).write(tag, 4).write(flag, 1).write(payload, remaining - 5)
    return out.to_bytes()


def data_row(t, packet, win, actor=CONTROLLER):
    raw, count = win
    return field_row(time_ms=t, packet_id=packet, channel_index=3, actor_net_guid=actor, group_path=GROUP,
                     field_name=events.EVENT_DATA, bit_count=count, raw_bits=raw)


def pid_row(t, packet, value, actor=CONTROLLER, typed=True):
    kw = {"value_i64": value} if typed else {"raw_bits": struct.pack("<i", value)}
    return field_row(time_ms=t, packet_id=packet, channel_index=3, actor_net_guid=actor, group_path=GROUP,
                     field_name=events.PLAYER_ID, bit_count=32, **kw)


def call(t, packet, pid, win, actor=CONTROLLER):
    return [pid_row(t, packet, pid, actor), data_row(t, packet, win, actor)]


def seq_event(value, flag=0, n=41):
    return window(n, 0, flag, value)


class EventsFixture(ExportTestCase):
    def write(self, rows, build="++Ares-Core+release-test"):
        pq.write_table(pa.Table.from_pylist(sorted(rows, key=lambda r: (r["time_ms"], r["packet_id"])),
                                            schema=FIELD_SCHEMA), self.export / "fields.parquet")
        (self.export / "manifest.json").write_text(json.dumps({"replay_build": build}), encoding="utf-8")
        return self.export

    def build(self, *rows, **kw):
        flat = [r for part in rows for r in (part if isinstance(part, list) else [part])]
        include = kw.pop("include_events", False)
        return events.build(self.write(flat, **kw), include_events=include)

    def player(self, document, pid):
        return next(p for p in document["players"] if p["player_id"] == pid)


class FramingTests(EventsFixture):
    def test_every_one_byte_length_keeps_the_highest_bit_of_its_padded_payload(self):
        for n in range(5, 128):
            width = ((n + 15) // 8) * 8 - 5
            tag, flag = n % 16, n % 2
            payload = (1 << (width - 1)) | 5
            self.assertEqual(events.decode_window(*window(n, tag, flag, payload)),
                             (n, tag, flag, width, payload))

    def test_a_window_is_n_then_exactly_the_rounded_up_bit_count(self):
        for n, remaining in ((41, 56), (8, 16), (9, 24), (40, 48), (5, 16)):
            with self.subTest(n=n):
                self.assertEqual(remaining, -(-(n + 8) // 8) * 8)
                framed = events.decode_window(*window(n, 3, 1, 0b101))
                self.assertEqual(framed[:4], (n, 3, 1, remaining - 5))
                self.assertEqual(framed[4], 0b101)

    def test_the_payload_is_every_bit_after_the_tag_and_flag_read_lsb_first(self):
        payload = (1 << 50) | 0xABCDE
        n, tag, flag, width, value = events.decode_window(*window(41, 10, 1, payload))
        self.assertEqual((n, tag, flag, width, value), (41, 10, 1, 51, payload))

    def test_each_framing_failure_has_its_own_reason_and_is_never_decoded(self):
        short = (b"\x00", 4)
        two_byte_prefix = BitWriter().packed(200).write(0, 208).to_bytes()
        below_tag = BitWriter().packed(3).write(0, 8).to_bytes()
        wrong_length = window(41, 1, 0, 5, remaining=48)
        for name, win, reason in (
                ("short", short, "framing: window too short for the length prefix"),
                ("prefix", two_byte_prefix, "framing: length prefix is not one byte"),
                ("below", below_tag, "framing: bit length below the tag and flag bits"),
                ("length", wrong_length, "framing: remaining bits differ from ceil((n + 8) / 8) * 8")):
            with self.subTest(name):
                self.assertEqual(events.decode_window(*win), reason)
        document = self.build(call(1000, 1, 256, short), call(1100, 2, 256, two_byte_prefix),
                              call(1200, 3, 256, below_tag), call(1300, 4, 256, wrong_length),
                              call(1400, 5, 256, window(41, 1, 0, 5)))
        c = document["counts"]
        self.assertEqual(c["input events whose framing did not decode"], 4)
        for key in events.COUNT_KEYS:
            if key.startswith("framing: "):
                self.assertEqual(c[key], 1, key)
        self.assertEqual(self.player(document, 256)["unframed_events"], 4)
        self.assertEqual(document["summary"]["tag_distribution"], {"1": 1})

    def test_one_bit_too_many_or_too_few_fails_the_check(self):
        for remaining in (48, 64, 55, 57):
            with self.subTest(remaining=remaining):
                self.assertIn("remaining bits differ",
                              events.decode_window(*window(41, 1, 0, 0, remaining=remaining)))

    def test_a_multi_byte_prefix_is_not_misclassified_as_a_short_window(self):
        for raw in (b"\x01" * 5, b"\x01" * 4 + b"\xff"):
            with self.subTest(raw=raw):
                self.assertEqual(events.decode_window(raw, 40),
                                 "framing: length prefix is not one byte")

    def test_tiny_byte_fixtures_frame_exact_values_and_reason_order(self):
        self.assertEqual(events.decode_window(b"\x0a\xba\xaa", 24), (5, 10, 1, 11, 0x555))
        self.assertEqual(events.decode_window(b"\x52" + b"\x00" * 7, 64), (41, 0, 0, 51, 0))
        self.assertEqual(events.decode_window(b"\x08", 8),
                         "framing: bit length below the tag and flag bits")
        self.assertEqual(events.decode_window(b"\x0a", 8),
                         "framing: remaining bits differ from ceil((n + 8) / 8) * 8")

    def test_malformed_widths_and_types_return_the_short_or_prefix_reason(self):
        short = "framing: window too short for the length prefix"
        prefix = "framing: length prefix is not one byte"
        for raw, count in (
                (b"", 0), (b"\x00", 7), (b"\x01", 8), (b"\x01\x00", 15),
                (b"\x01\x01\x01\x01", 32), (b"\x01" * 5, 39),
                (b"\x00", 16), (b"\x01", 16), (None, 8), (True, 8),
                (bytearray(b"\x00\x00"), 16), (memoryview(b"\x00\x00"), 16),
                (b"\x00", True), (b"\x00", False), (b"\x00", -8), (b"\x00", 8.0),
                (b"\x00", None)):
            with self.subTest(raw=raw, count=count):
                self.assertEqual(events.decode_window(raw, count), short)
        for raw, count in (
                (b"\x01\x00", 16), (b"\x01\x01\x00", 24), (b"\x01\x01\x01\x00", 32),
                (b"\x01" * 4 + b"\x00", 40), (b"\x01" * 4 + b"\x1f", 40),
                (b"\x01" * 4 + b"\xff", 40), (b"\x01" * 5, 40)):
            with self.subTest(raw=raw, count=count):
                self.assertEqual(events.decode_window(raw, count), prefix)

    def test_an_unframed_event_is_kept_with_null_framing_fields(self):
        document = self.build(call(1000, 1, 256, window(41, 1, 0, 0, remaining=48)), include_events=True)
        event = document["events"][0]
        self.assertEqual((event["tag"], event["flag"], event["payload"], event["bit_length"], event["sequence"]),
                         (None, None, None, None, None))
        self.assertIn("remaining bits differ", event["framing_error"])


class SequenceTests(EventsFixture):
    def test_tag_zero_gives_a_36_bit_sequence(self):
        value = (1 << 35) | 12345
        document = self.build(call(1000, 1, 256, seq_event(value)), include_events=True)
        event = document["events"][0]
        self.assertEqual((event["tag"], event["bit_length"], event["sequence"]), (0, 41, value))
        self.assertEqual(document["counts"]["tag 0 payloads with bits above the 36-bit sequence"], 0)

    def test_bits_above_the_36_bit_field_are_counted_and_masked_off(self):
        high = (1 << 40) | 77
        document = self.build(call(1000, 1, 256, seq_event(high)), include_events=True)
        self.assertEqual(document["events"][0]["sequence"], 77)
        self.assertEqual(document["counts"]["tag 0 payloads with bits above the 36-bit sequence"], 1)

    def test_a_tag_zero_event_of_another_length_has_no_sequence_and_is_counted(self):
        document = self.build(call(1000, 1, 256, window(33, 0, 0, 9)), include_events=True)
        self.assertIsNone(document["events"][0]["sequence"])
        c = document["counts"]
        self.assertEqual((c["tag 0 events with a bit length other than 41"], c["sequence steps of one"]), (1, 0))
        self.assertEqual(self.player(document, 256)["sequence"]["events"], 0)

    def test_steps_repeats_jumps_and_decreases_are_tallied_per_player_and_in_total(self):
        values = [100, 101, 101, 5000, 4999, 5000]
        rows = [call(1000 + 100 * i, i + 1, 256, seq_event(v)) for i, v in enumerate(values)]
        rows.append(call(900, 20, 257, seq_event(1)))
        document = self.build(*rows)
        stats = self.player(document, 256)["sequence"]
        self.assertEqual({k: stats[k] for k in ("events", "first", "last", "min", "max", "repeats",
                                                "steps_of_one", "jumps_up", "decreases")},
                         {"events": 6, "first": 100, "last": 5000, "min": 100, "max": 5000, "repeats": 1,
                          "steps_of_one": 2, "jumps_up": 1, "decreases": 1})
        c = document["counts"]
        self.assertEqual((c["sequence repeats"], c["sequence steps of one"], c["sequence jumps up"],
                          c["sequence decreases"]), (1, 2, 1, 1))
        other = self.player(document, 257)["sequence"]
        self.assertEqual((other["events"], other["steps_of_one"], other["jumps_up"]), (1, 0, 0))

    def test_the_sequence_does_not_carry_over_between_players(self):
        document = self.build(call(1000, 1, 256, seq_event(10)), call(1100, 2, 257, seq_event(11)),
                              call(1200, 3, 256, seq_event(11)))
        c = document["counts"]
        self.assertEqual((c["sequence steps of one"], c["sequence jumps up"]), (1, 0))

    def test_other_tags_report_payload_distributions_and_never_a_sequence(self):
        rows = [call(1000 + 100 * i, i + 1, 256, window(41, 4, 1, p)) for i, p in enumerate((7, 7, 9))]
        document = self.build(*rows, include_events=True)
        self.assertTrue(all(e["sequence"] is None for e in document["events"]))
        (subtype,) = document["subtypes"]
        self.assertEqual((subtype["tag"], subtype["flag"], subtype["bit_length"], subtype["events"]), (4, 1, 41, 3))
        self.assertEqual((subtype["distinct_payloads"], subtype["top_payloads"]), (2, [[7, 2], [9, 1]]))
        self.assertEqual((subtype["payload_min"], subtype["payload_max"]), (7, 9))

    def test_the_sequence_subtype_reports_no_distinct_payload_count(self):
        document = self.build(call(1000, 1, 256, seq_event(5)))
        self.assertIsNone(document["subtypes"][0]["distinct_payloads"])
        self.assertEqual(document["subtypes"][0]["top_payloads"], [])


class PairingTests(EventsFixture):
    def test_legacy_probe_reads_a_late_match_and_closes_both_readers(self):
        pair = call(1000, 1, 256, seq_event(1))
        unrelated = dict(pair[0], field_name="Other")
        export = self.write([unrelated], build="++Ares-Core+release-11.06")
        with retained_parquet_readers() as readers:
            self.assertEqual(events.build(export)["summary"]["events"], 0)
            self.assertEqual(len(readers), 1)
            self.assertTrue(readers[0].closed)
        table = pa.Table.from_pylist([unrelated, *pair], schema=FIELD_SCHEMA)
        pq.write_table(table, export / "fields.parquet", row_group_size=1)
        with retained_parquet_readers() as readers:
            self.assertEqual(events.build(export)["summary"]["events"], 1)
            self.assertEqual(len(readers), 2)
            self.assertTrue(all(reader.closed for reader in readers))

    def test_filtered_gaps_and_foreign_routes_never_lend_a_player_id_to_a_capture(self):
        player, data = call(10, 9, 256, seq_event(1))
        for rows in ([player, dict(player, field_name="Unrelated"), data],
                     [data, dict(data, field_name=events.RPC + ".Other"), player],
                     [player, dict(data, group_path="foreign")],
                     [dict(player, handle=0), dict(data, handle=1)]):
            with self.subTest(rows=rows):
                doc = self.build(rows, include_events=True)
                self.assertIsNone(doc["events"][0]["player_id"])
                self.assertEqual(doc["counts"]["input events without a PlayerID"], 1)
                self.assertEqual(doc["counts"]["PlayerID rows without an input event"], 1)

    def test_legacy_columns_can_be_missing_but_do_not_hide_a_route_change(self):
        player, data = call(10, 9, 256, seq_event(1))
        path = self.write([player, dict(data, group_path="other")]) / "fields.parquet"
        table = read_parquet(path).drop(["handle"])
        for projected, expected in ((table, None), (table.drop(["group_path"]), 256)):
            pq.write_table(projected, path, row_group_size=1)
            result = events.build(self.export, include_events=True)
            self.assertEqual(result["events"][0]["player_id"], expected)

    def test_malformed_route_coordinates_cannot_pair_a_capture(self):
        for key, value in (("group_path", GROUP.encode()), ("handle", 0.0), ("handle", -1)):
            with self.subTest(key=key, value=value):
                path = self.write(call(10, 9, 256, seq_event(1))) / "fields.parquet"
                replace_column_value(path, key, value)
                with self.assertRaisesRegex(ValueError, key):
                    events.build(self.export)

    def test_no_capture_call_on_a_controller_that_is_its_own_component(self):
        pair = call(10, 9, 256, seq_event(1))
        with self.assertRaisesRegex(ValueError, "object_net_guid"):
            self.build([dict(r, object_net_guid=CONTROLLER) for r in pair])

    def test_equal_invalid_coordinates_cannot_pair_two_capture_rows(self):
        for key in ("time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid"):
            for value in (True, 3.0, -1, 1 << 32, None):
                with self.subTest(key=key, value=value):
                    path = self.write(call(10, 9, 256, seq_event(1))) / "fields.parquet"
                    replace_column_value(path, key, value)
                    if value is None and key == "object_net_guid":
                        self.assertEqual(events.build(self.export)["summary"]["events"], 1)
                    else:
                        with self.assertRaisesRegex(ValueError, key):
                            events.build(self.export)

    def test_binary_rpc_labels_cannot_silently_match_capture_names(self):
        path = self.write(call(10, 9, 256, seq_event(1))) / "fields.parquet"
        replace_column_value(path, "field_name", events.EVENT_DATA.encode("ascii"))
        with self.assertRaisesRegex(ValueError, "field_name"):
            events.build(self.export)

    def test_input_data_is_a_raw_window_even_with_a_false_or_zero_overlay(self):
        player, data = call(10, 9, 256, seq_event(1))
        for column, value in (("value_i64", 0), ("value_bool", False), ("value_str", ""), ("value_f64", 0.)):
            with self.subTest(column=column), self.assertRaisesRegex(ValueError, "InputEventData"):
                self.build(player, dict(data, **{column: value}))

    def test_a_player_id_and_its_data_pair_in_either_order(self):
        win = window(41, 1, 0, 3)
        data_first = [data_row(1000, 1, win), pid_row(1000, 1, 258)]
        document = self.build(data_first, call(1100, 2, 259, win))
        self.assertEqual(sorted(p["player_id"] for p in document["players"]), [258, 259])
        c = document["counts"]
        self.assertEqual((c["input event calls"], c["input events without a PlayerID"],
                          c["PlayerID rows without an input event"]), (2, 0, 0))

    def test_a_parameter_that_repeats_in_one_packet_opens_a_new_call(self):
        rows = [pid_row(1000, 1, 256), data_row(1000, 1, window(41, 1, 0, 1)),
                pid_row(1000, 1, 257), data_row(1000, 1, window(41, 1, 0, 2))]
        document = self.build(rows)
        self.assertEqual(sorted(p["player_id"] for p in document["players"]), [256, 257])
        c = document["counts"]
        self.assertEqual((c["input event calls"], c["input event calls sharing a packet"],
                          document["summary"]["events"]), (2, 1, 2))

    def test_two_data_rows_in_one_packet_never_overwrite_each_other(self):
        rows = [data_row(1000, 1, window(41, 1, 0, 1)), data_row(1000, 1, window(41, 1, 0, 2))]
        document = self.build(rows)
        self.assertEqual(document["summary"]["events"], 2)
        self.assertEqual(document["counts"]["input events without a PlayerID"], 2)
        self.assertEqual(document["counts"]["input event calls sharing a packet"], 1)
        self.assertEqual(self.player(document, None)["events"], 2)

    def test_data_without_a_player_id_is_counted_and_kept_under_null(self):
        document = self.build(data_row(1000, 1, window(41, 1, 0, 1)), include_events=True)
        self.assertEqual(document["counts"]["input events without a PlayerID"], 1)
        self.assertIsNone(document["events"][0]["player_id"])
        self.assertEqual(document["players"][0]["player_id"], None)

    def test_a_player_id_without_data_is_counted_and_makes_no_event(self):
        document = self.build(pid_row(1000, 1, 256), call(2000, 2, 257, window(41, 1, 0, 1)))
        c = document["counts"]
        self.assertEqual((c["PlayerID rows without an input event"], c["input event calls"]), (1, 2))
        self.assertEqual([p["player_id"] for p in document["players"]], [257])

    def test_a_player_id_in_another_packet_does_not_pair(self):
        document = self.build(pid_row(1000, 1, 256), data_row(1100, 2, window(41, 1, 0, 1)))
        c = document["counts"]
        self.assertEqual((c["PlayerID rows without an input event"], c["input events without a PlayerID"]), (1, 1))

    def test_a_player_id_and_data_of_two_different_controllers_never_pair(self):
        win = window(41, 1, 0, 1)
        document = self.build(pid_row(1000, 1, 256, actor=7), data_row(1000, 1, win, actor=8))
        c = document["counts"]
        self.assertEqual((c["PlayerID rows without an input event"], c["input events without a PlayerID"]), (1, 1))
        self.assertEqual([p["player_id"] for p in document["players"]], [None])

    def test_back_to_back_calls_of_two_controllers_in_one_packet_stay_apart(self):
        win = window(41, 1, 0, 1)
        document = self.build(call(1000, 1, 256, win, actor=7), call(1000, 1, 257, win, actor=8))
        self.assertEqual(sorted(p["player_id"] for p in document["players"]), [256, 257])
        self.assertEqual(document["counts"]["input events without a PlayerID"], 0)

    def test_a_player_id_without_a_typed_value_is_read_from_its_raw_bits_and_counted(self):
        document = self.build(pid_row(1000, 1, 259, typed=False), data_row(1000, 1, window(41, 1, 0, 1)))
        self.assertEqual(document["players"][0]["player_id"], 259)
        self.assertEqual(document["counts"]["PlayerID rows read from raw bits"], 1)

    def test_a_truncated_player_id_raw_window_is_unusable_not_a_crash(self):
        broken = pid_row(1000, 1, 0, typed=False)
        broken.update(raw_bits=b"\x01", bit_count=32)
        document = self.build(broken, data_row(1000, 1, window(41, 1, 0, 1)))
        self.assertEqual(document["counts"]["PlayerID rows without a usable value"], 1)
        self.assertEqual(document["players"][0]["player_id"], None)

    def test_calls_on_two_channels_with_the_same_packet_and_time_stay_apart(self):
        rows = []
        for channel, pid in ((1, 256), (2, 257)):
            for part in call(1000, 1, pid, window(41, 1, 0, 1)):
                rows.append({**part, "channel_index": channel})
        document = self.build(rows, include_events=True)
        self.assertEqual(sorted(p["player_id"] for p in document["players"]), [256, 257])
        self.assertEqual(document["counts"]["input event calls sharing a packet"], 0)
        self.assertEqual(sorted(e["channel_index"] for e in document["events"]), [1, 2])

    def test_a_negative_player_id_is_read_as_signed(self):
        document = self.build(pid_row(1000, 1, -3, typed=False), data_row(1000, 1, window(41, 1, 0, 1)))
        self.assertEqual(document["players"][0]["player_id"], -3)

    def test_a_typed_player_id_must_agree_with_its_signed_raw_bits(self):
        win = window(41, 1, 0, 1)
        rows = []
        for i, (typed, raw) in enumerate(((256, struct.pack("<i", 256)),
                                          (256, struct.pack("<i", 257)),
                                          (-3, struct.pack("<i", -3)),
                                          (-3, struct.pack("<i", 3)))):
            row = pid_row(1000 + i, i + 1, typed)
            row.update(raw_bits=raw, bit_count=32)
            rows += [row, data_row(1000 + i, i + 1, win)]
        document = self.build(rows, include_events=True)
        self.assertEqual([e["player_id"] for e in document["events"]], [256, None, -3, None])
        c = document["counts"]
        self.assertEqual((c["PlayerID rows without a usable value"],
                          c["PlayerID rows read from raw bits"]), (2, 0))

    def test_invalid_player_id_width_range_or_raw_length_leaves_a_null_identity(self):
        cases = [(256, b"\x00\x01", 16), (256, None, 16), (256, b"\x01", 32),
                 (2**31, None, 32), (-(2**31) - 1, None, 32)]
        for value, raw, width in cases:
            with self.subTest(value=value, raw=raw, width=width):
                row = dict(pid_row(1000, 1, value), raw_bits=raw, bit_count=width)
                document = self.build(row, data_row(1000, 1, window(41, 1, 0, 1)), include_events=True)
                self.assertIsNone(document["events"][0]["player_id"])
                self.assertEqual(self.player(document, None)["events"], 1)
                c = document["counts"]
                self.assertEqual((c["PlayerID rows without a usable value"],
                                  c["PlayerID rows read from raw bits"],
                                  c["input events without a PlayerID"]), (1, 0, 0))

    def test_typed_only_player_id_requires_an_integer_bit_count(self):
        player, data = call(1000, 1, 256, window(41, 1, 0, 1))
        export = self.write([player, data])
        replace_column_value(export / "fields.parquet", "bit_count", 32.)
        self.assertIsNone(events.build(export)["players"][0]["player_id"])

    def test_overlapping_typed_columns_make_player_id_unusable(self):
        player, data = call(1000, 1, 256, window(41, 1, 0, 1))
        player["raw_bits"] = struct.pack("<i", 256)
        pairs = [[row, data] for row in conflicting_integer_overlays(player)]
        document = self.build(*pairs, include_events=True)
        self.assertEqual([e["player_id"] for e in document["events"]], [None] * len(pairs))
        c = document["counts"]
        self.assertEqual((c["PlayerID rows without a usable value"],
                          c["PlayerID rows read from raw bits"]), (len(pairs), 0))

    def test_legacy_exports_still_check_each_present_value_column(self):
        player, data = call(1000, 1, 256, window(41, 1, 0, 1))
        player.update(raw_bits=struct.pack("<i", 256), value_str="256")
        path = self.write([player, data]) / "fields.parquet"
        partial = read_parquet(path).drop(["value_bool", "value_f64"])
        for table, expected in ((partial, None), (partial.drop(["value_str"]), 256)):
            with self.subTest(expected=expected):
                pq.write_table(table, path)
                result = events.build(self.export)
                self.assertEqual(result["players"][0]["player_id"], expected)
                self.assertEqual(result["counts"]["PlayerID rows without a usable value"], int(expected is None))

    def test_an_unusable_player_id_is_null_and_counted_not_zero(self):
        broken = pid_row(1000, 1, 0)
        broken.update(value_i64=None, raw_bits=None)
        document = self.build(broken, data_row(1000, 1, window(41, 1, 0, 1)))
        self.assertEqual(document["counts"]["PlayerID rows without a usable value"], 1)
        self.assertEqual(document["players"][0]["player_id"], None)

    def test_the_player_id_is_never_joined_to_a_manifest_guid(self):
        export = self.write([*call(1000, 1, 256, window(41, 1, 0, 1))])
        (export / "manifest.json").write_text(json.dumps({"replay_build": "x", "players": [
            {"actor_net_guid": 256, "subject": "someone", "character_net_guid": 256}]}), encoding="utf-8")
        document = events.build(export)
        self.assertEqual(set(document["players"][0]), {
            "player_id", "events", "first_time_ms", "last_time_ms", "unframed_events", "tags", "flags",
            "bit_lengths", "sequence"})

    def test_unrecognised_members_of_the_rpc_are_counted_and_skipped(self):
        stray = field_row(time_ms=1000, packet_id=1, actor_net_guid=CONTROLLER, channel_index=3,
                          field_name=f"{events.RPC}.Surprise", bit_count=8, raw_bits=b"\x01")
        other = field_row(time_ms=1000, packet_id=1, actor_net_guid=CONTROLLER, group_path=GROUP,
                          field_name="SomeOtherRPC.PlayerID", bit_count=32, value_i64=1)
        document = self.build(stray, other, call(2000, 2, 256, window(41, 1, 0, 1)))
        c = document["counts"]
        self.assertEqual((c["input event unrecognised members"], c["input event rows"]), (1, 3))
        self.assertEqual(document["summary"]["events"], 1)

    def test_rows_with_a_null_field_name_do_not_break_the_mask(self):
        unnamed = field_row(time_ms=1000, packet_id=1, actor_net_guid=CONTROLLER, group_path=GROUP,
                            field_name=None, bit_count=8, raw_bits=b"\x01")
        document = self.build(unnamed, call(2000, 2, 256, window(41, 1, 0, 1)))
        self.assertEqual(document["counts"]["input event rows"], 2)

    def test_a_packet_that_goes_backwards_is_counted(self):
        win = window(41, 1, 0, 1)
        rows = [*call(1000, 5, 256, win), *call(1100, 3, 256, win)]
        export = self.export
        pq.write_table(pa.Table.from_pylist(rows, schema=FIELD_SCHEMA), export / "fields.parquet")
        (export / "manifest.json").write_text(json.dumps({"replay_build": "x"}), encoding="utf-8")
        self.assertEqual(events.build(export)["counts"]["rows out of packet order"], 2)


class DistributionTests(EventsFixture):
    def test_per_player_and_total_distributions_agree(self):
        rows = [call(1000, 1, 256, window(41, 1, 0, 1)), call(1100, 2, 256, window(41, 3, 1, 1)),
                call(1200, 3, 257, window(41, 1, 1, 2)), call(1300, 4, 257, window(17, 8, 0, 4)),
                call(1400, 5, 257, window(41, 0, 0, 9))]
        document = self.build(*rows)
        s = document["summary"]
        self.assertEqual(s["events"], 5)
        self.assertEqual(s["players"], 2)
        self.assertEqual(s["tag_distribution"], {"0": 1, "1": 2, "3": 1, "8": 1})
        self.assertEqual(s["flag_distribution"], {"0": 3, "1": 2})
        self.assertEqual(s["bit_length_distribution"], {"17": 1, "41": 4})
        self.assertEqual(s["tag_flag_distribution"],
                         {"tag 0 flag 0": 1, "tag 1 flag 0": 1, "tag 1 flag 1": 1, "tag 3 flag 1": 1,
                          "tag 8 flag 0": 1})
        a = self.player(document, 256)
        self.assertEqual((a["events"], a["first_time_ms"], a["last_time_ms"], a["tags"], a["flags"]),
                         (2, 1000, 1100, {"1": 1, "3": 1}, {"0": 1, "1": 1}))
        self.assertEqual(sum(p["events"] for p in document["players"]), s["events"])
        self.assertEqual(sum(row["events"] for row in document["subtypes"]), s["events"])

    def test_subtypes_are_sorted_and_count_their_players(self):
        document = self.build(call(1000, 1, 257, window(41, 3, 0, 1)), call(1100, 2, 256, window(41, 3, 0, 1)),
                              call(1200, 3, 256, window(41, 1, 0, 1)))
        self.assertEqual([(r["tag"], r["events"], r["players"]) for r in document["subtypes"]],
                         [(1, 1, 1), (3, 2, 2)])

    def test_players_are_sorted_with_a_null_player_last(self):
        document = self.build(data_row(1000, 1, window(41, 1, 0, 1)), call(1100, 2, 258, window(41, 1, 0, 1)),
                              call(1200, 3, 256, window(41, 1, 0, 1)))
        self.assertEqual([p["player_id"] for p in document["players"]], [256, 258, None])

    def test_the_distinct_payload_cap_counts_the_overflow_instead_of_growing(self):
        original = events.PAYLOAD_CAP
        events.PAYLOAD_CAP = 2
        self.addCleanup(setattr, events, "PAYLOAD_CAP", original)
        rows = [call(1000 + 100 * i, i + 1, 256, window(41, 1, 0, p)) for i, p in enumerate((1, 2, 3, 1, 4))]
        document = self.build(*rows)
        self.assertEqual(document["counts"]["payloads past the distinct cap"], 2)
        subtype = document["subtypes"][0]
        self.assertEqual((subtype["events"], subtype["distinct_payloads"]), (5, 2))
        self.assertEqual(subtype["top_payloads"], [[1, 2], [2, 1]])
        self.assertEqual((subtype["payload_min"], subtype["payload_max"]), (1, 4))

    def test_every_counter_is_present_as_an_int_even_with_no_events(self):
        document = self.build()
        self.assertEqual(list(document["counts"]), list(events.COUNT_KEYS))
        self.assertTrue(all(type(v) is int and v == 0 for v in document["counts"].values()))
        self.assertEqual((document["players"], document["subtypes"], document["summary"]["events"]), ([], [], 0))


class IncludeEventsTests(EventsFixture):
    def test_the_default_document_has_no_event_list(self):
        document = self.build(call(1000, 1, 256, window(41, 1, 0, 1)))
        self.assertNotIn("events", document)
        self.assertIs(document["include_events"], False)

    def test_include_events_lists_every_event_in_wire_order(self):
        rows = [call(1000 + 100 * i, i + 1, 256, window(41, 4, 1, i)) for i in range(3)]
        document = self.build(*rows, include_events=True)
        self.assertIs(document["include_events"], True)
        self.assertEqual([(e["time_ms"], e["packet_id"], e["payload"]) for e in document["events"]],
                         [(1000, 1, 0), (1100, 2, 1), (1200, 3, 2)])
        self.assertEqual(set(document["events"][0]), {
            "time_ms", "packet_id", "channel_index", "player_id", "bit_length", "tag", "flag",
            "payload_bits", "payload", "sequence", "framing_error"})

    def test_the_events_do_not_change_the_counts(self):
        rows = [call(1000 + 100 * i, i + 1, 256, seq_event(i)) for i in range(4)]
        light = self.build(*rows)
        full = self.build(*rows, include_events=True)
        self.assertEqual({k: v for k, v in full.items() if k != "events"} | {"include_events": False}, light)


class CliTests(EventsFixture):
    def rows(self):
        return [*call(1000, 1, 256, seq_event(5)), *call(1100, 2, 256, seq_event(6)),
                *call(1200, 3, 257, window(41, 4, 1, 3))]

    def test_the_cli_writes_json_and_prints_every_count_including_zeros(self):
        self.write(self.rows())
        out = self.root / "input_events.json"
        document = self.assert_json_counts(
            events, out,
            "3 input event(s) from 2 PlayerID value(s)",
            "tag 0 sequence per player: 2 event(s), 1 step(s) of one")
        self.assertNotIn("events", document)

    def test_the_include_events_flag_adds_the_event_list_through_the_cli(self):
        self.write(self.rows())
        out = self.root / "input_events.json"
        code, _, _ = run_cli(events.main, "--export", self.export, "--out", out, "--include-events")
        self.assertEqual(code, 0)
        document = json.loads(out.read_text(encoding="utf-8"))
        self.assertEqual(len(document["events"]), 3)
        self.assertIs(document["include_events"], True)

    def test_cli_preserves_the_all_events_document_across_batches(self):
        self.write([row for i in range(127) for row in call(1000 + i, i + 1, 256, seq_event(i))])
        expected = events.build(self.export, include_events=True)
        self.assertEqual([row["sequence"] for row in expected["events"]], list(range(127)))
        out = self.root / "input_events.json"
        code, _, err = run_cli(events.main, "--export", self.export, "--out", out, "--include-events")
        self.assertEqual((code, err), (0, ""))
        self.assertEqual(out.read_bytes(), (json.dumps(expected) + "\n").encode())

    def test_a_missing_manifest_fails_loudly(self):
        self.write(self.rows())
        (self.export / "manifest.json").unlink()
        out = self.root / "input_events.json"
        code, stdout, _ = run_cli(events.main, "--export", self.export, "--out", out)
        self.assertNotEqual(code, 0)
        self.assertFalse(out.exists())

    def test_a_malformed_manifest_fails_without_publishing(self):
        self.write(self.rows())
        out = self.root / "input_events.json"
        for name, raw in (
                ("duplicate top-level key", b'{"replay_build": "a", "replay_build": "b"}'),
                ("duplicate nested key", b'{"replay_build": "a", "extra": {"k": 1, "k": 2}}'),
                ("ignored NaN", b'{"replay_build": "a", "extra": NaN}'),
                ("ignored 1e309", b'{"replay_build": "a", "extra": 1e309}'),
                ("top-level array", b"[]"),
                ("invalid UTF-8", b'{"replay_build": "\xff"}')):
            with self.subTest(name):
                (self.export / "manifest.json").write_bytes(raw)
                self.assert_export_refused(events.main, self.export, out, prior=b"existing\n")

    def test_the_output_may_not_overwrite_its_inputs_or_its_source(self):
        self.write(self.rows())
        self.assert_output_aliases_refused(events, "fields.parquet", "manifest.json")
