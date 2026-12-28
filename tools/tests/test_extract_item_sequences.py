"""Check the item sequence reader with entirely synthetic streams."""
from __future__ import annotations

import json
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, expected_source_hashes, run_cli
import extract_item_sequences as app
from atomic_io import sha256_file
from inventory_slots import INVENTORY
from test_input_actions import EARLY, call, generate, item, state, timed
from test_input_equipment import make_row, open_row
from test_life_events import death, round_start
from wire_bits import WireError

BODY, OBJ = 802, 206
ITEM, OTHER = 666, 668


def capture(guid, flag=1, time=100, packet=10):
    value = timed(0, True, 0.25) if guid is None else item(4, guid, flag)
    return [dict(row, time_ms=time, packet_id=packet) for row in call(value)]


def write(guid, time=100, packet=10):
    return make_row(guid, actor=BODY, obj=OBJ, time=time, packet=packet)


def fixture(root, rows, *, build=EARLY, events=None, declaration=True):
    export = generate(root, rows, build)
    manifest = export / "manifest.json"
    value = json.loads(manifest.read_bytes())
    if declaration:
        field = dict(name="NewCurrentEquippable", handle=21, compatible_checksum=3387035138)
        value["net_field_export_groups"].append(dict(path=INVENTORY, fields=[field]))
    manifest.write_text(json.dumps(value), encoding="utf-8")

    def table(name, records):
        pq.write_table(pa.Table.from_pylist(records), export / (name + ".parquet"), row_group_size=2)

    table("actors", [open_row(BODY), open_row(ITEM, channel=4)])
    table("net_guids", [dict(net_guid=OBJ, path="InventoryComponent", outer_net_guid=BODY)])
    table("events", [round_start(10, 0), death(20, 212, BODY)] if events is None else events)
    return export


def stream():
    return [*state(), write(OTHER), *capture(ITEM), *capture(ITEM, packet=11),
            write(ITEM, packet=12), *capture(ITEM, 0, 108, 13), *capture(None, 0, 108, 14),
            *capture(0, 1, 110, 15), *capture(ITEM, 0, 110, 16)]


class SequenceTests(TempDirTestCase):
    def extract(self, rows, **kwargs):
        root = self.tmp()
        export = fixture(root, rows, **kwargs)
        out = root / "report"
        result = app.extract(export, out)
        return result, [json.loads(line) for line in (out / "runs.ndjson").read_bytes().splitlines()]

    def test_complete_export_with_evidence_and_hashes(self):
        root = self.tmp()
        export = fixture(root, stream())
        out = root / "items"
        status, stdout, stderr = run_cli(app.main, "--export-dir", export, "--out-dir", out)
        self.assertEqual((status, stderr), (0, ""))
        receipt = json.loads((out / "receipt.json").read_bytes())
        self.assertEqual(receipt["replay_build"], EARLY)
        self.assertEqual(set(receipt["input_sha256_before"]), set(app.INPUTS))
        self.assertEqual(receipt["input_sha256_before"], receipt["input_sha256_after"])
        self.assertEqual(receipt["source_sha256"], expected_source_hashes(app.__file__))
        self.assertEqual(receipt["output_sha256"], {"runs.ndjson": sha256_file(out / "runs.ndjson")})
        self.assertEqual(receipt["counts"], dict(calls=6, tag4=5, writes=2, clears=0, trailer1=3, runs=2))
        self.assertEqual(json.loads(stdout), receipt["counts"])
        first, second = [json.loads(s) for s in (out / "runs.ndjson").read_bytes().splitlines()]
        self.assertEqual((first["player_id"], first["state_net_guid"], first["character_net_guid"]),
                         (256, 72, BODY))
        self.assertEqual(first["data_row_ordinals"], [4, 6])
        self.assertEqual((first["first"]["packet_id"], first["last"]["packet_id"]), (10, 11))
        self.assertEqual(first["raw_bits_hex"], item(4, ITEM, 1).hex())
        self.assertEqual(first["prior"]["item_net_guid"], OTHER)
        self.assertEqual(first["next"]["physical_row_ordinal"], 7)
        self.assertEqual(first["following"]["prior"], first["next"])
        self.assertEqual(first["following"]["data_row_ordinal"], 9)
        self.assertEqual(first["following"]["gap_ms"], 8)
        self.assertEqual(first["following"]["item_net_guid"], ITEM)
        self.assertFalse(first["following"]["trailer"])
        self.assertEqual(first["round_event_ordinal"], 0)
        self.assertEqual(first["death_event_ordinal"], 1)
        self.assertEqual(second["item_net_guid"], 0)
        self.assertEqual(second["data_row_ordinals"], [13])
        self.assertEqual(second["following"]["gap_ms"], 0)
        self.assertIsNone(second["next"])

    def test_one_fields_scan_and_cap_fallback_match(self):
        self.assert_fields_passes_and_fallback(app.extract, fixture(self.tmp(), stream()), 1, 2)

    def test_inventory_distinguishes_same_item_and_return_to_prior_item(self):
        result, _ = self.extract(stream())
        same, other = result["runs"]["item"], result["runs"]["null"]
        self.assertEqual((same["runs"], same["calls"], same["single_time"], same["single"]), (1, 2, 1, 0))
        self.assertEqual((same["same_item0"], same["item0_7_8"], same["same_item0_changed_between"]), (1, 1, 1))
        self.assertEqual((same["same_item0_prior_at_first"], same["same_item0_prior_at_follow"]), (0, 1))
        self.assertEqual((same["first_round_500"], same["first_death_500"]), (1, 1))
        self.assertEqual((other["item0"], other["same_item0"], other["different_item0_prior_matches"]), (1, 0, 1))
        self.assertEqual((other["item0_now"], other["different_item0_changed_between"]), (1, 0))
        a, b = result["calls"]["item_1"], result["calls"]["item_0"]
        self.assertEqual((a["same_time_next_repeat"], a["same_time_next_nonitem"]), (1, 0))
        self.assertEqual((a["same_time_next"], a["same_time_next_adjacent"]), (1, 1))
        self.assertEqual((b["same_time_next_repeat"], b["same_time_next_nonitem"]), (0, 1))
        self.assertEqual((a["next_equal_100"], a["next_equal_now"], a["prior_equal"]), (2, 2, 0))
        self.assertEqual((b["prior_equal"], b["next_equal_100"]), (2, 0))

    def test_null_write_missing_write_and_different_item(self):
        rows = [*state(), *capture(0), write(0), *capture(None), *capture(0, 0),
                *capture(ITEM), write(OTHER), *capture(OTHER, 0), *capture(ITEM)]
        result, groups = self.extract(rows)
        a, b, c = groups
        self.assertIsNone(a["prior"])
        self.assertEqual((a["next"]["item_net_guid"], a["following"]["tag"]), (0, 0))
        self.assertIsNone(a["following"]["trailer"])
        self.assertEqual(b["prior"]["item_net_guid"], 0)
        self.assertEqual(b["following"]["prior"]["item_net_guid"], OTHER)
        self.assertIsNone(c["following"])
        self.assertEqual((result["counts"]["clears"], result["runs"]["item"]["ended"]), (1, 1))
        self.assertEqual(result["runs"]["item"]["different_item0_changed_between"], 1)
        self.assertEqual(result["runs"]["item"]["different_item0_prior_matches"], 0)
        self.assertEqual(result["calls"]["null_1"]["prior_missing"], 1)
        self.assertEqual(result["calls"]["null_0"]["prior_equal"], 1)

    def test_different_trailer_references_and_null_are_distinct(self):
        rows = [*state(), *capture(ITEM), *capture(OTHER), *capture(0, 0)]
        result, groups = self.extract(rows)
        self.assertEqual(len(groups), 2)
        self.assertEqual(result["runs"]["item"]["item0"], 0)
        self.assertEqual(result["calls"]["item_1"]["same_time_next_repeat"], 0)
        self.assertEqual(result["calls"]["item_1"]["same_time_next_item0"], 0)

    def test_later_matching_write_and_no_write(self):
        for records, observed in (([], 0), ([write(OTHER)], 0), ([write(ITEM)], 1)):
            result, _ = self.extract([*state(), *capture(ITEM), *capture(ITEM, 0), *records])
            c = result["runs"]["item"]
            self.assertEqual((c["item0_new_after_follow"], c["item0_without_write"]), (observed, 1 - observed))
            self.assertEqual((c["same_item0_prior_at_follow"], c["same_item0_changed_between"]), (0, 0))
            calls = result["calls"]["item_1"]
            self.assertEqual((calls["same_time_next_same_item0"], calls["same_time_next_item0"]), (1, 1))

    def test_nonitem_breaks_same_item_and_end_of_stream_is_distinct(self):
        data, groups = self.extract([*state(), *capture(ITEM), *capture(None), *capture(ITEM)])
        self.assertEqual(len(groups), 2)
        self.assertEqual(groups[0]["following"]["tag"], 0)
        self.assertIsNone(groups[1]["following"])
        self.assertEqual(data["calls"]["item_1"]["same_time_next_nonitem"], 1)
        self.assertEqual(data["calls"]["item_1"]["same_time_next_packet"], 1)
        self.assertEqual(data["runs"]["item"]["item0"], 0)

    def test_time_boundary_controls_and_victim_identity(self):
        rows = [*state(), *capture(ITEM, time=1000)]
        for stamp in (499, 500, 1000, 1001, 2499, 2500, 3000, 3001):
            with self.subTest(time=stamp):
                events = [death(1000, BODY, 200), round_start(stamp, 0), death(stamp, 202, BODY)]
                result, (group,) = self.extract(rows, events=events)
                c = result["calls"]["item_1"]
                near, shifted = int(500 <= stamp <= 1000), int(2500 <= stamp <= 3000)
                self.assertEqual((c["round_500"], c["death_500"]), (near, near))
                self.assertEqual((c["round_shifted"], c["death_shifted"]), (shifted, shifted))
                self.assertEqual(group["round_event_ordinal"], 1 if near else None)
                self.assertEqual(group["death_event_ordinal"], 2 if near else None)

    def test_inventory_and_next_action_windows_use_different_origins(self):
        for gap in (0, 6, 7, 8, 9, 100, 101):
            with self.subTest(gap=gap):
                rows = [*state(), *capture(ITEM), *capture(ITEM, time=200), write(ITEM, 200 + gap),
                        *capture(ITEM, 0, 200 + gap)]
                result, (group,) = self.extract(rows)
                c = result["runs"]["item"]
                self.assertEqual((c["single"], c["single_time"]), (0, 0))
                self.assertEqual(group["following"]["gap_ms"], gap)
                self.assertEqual(c["first_next_equal_100"], int(gap == 0))
                self.assertEqual(c["last_next_equal_100"], int(gap <= 100))
                self.assertEqual(c["item0_100"], int(gap <= 100))
                self.assertEqual(c["item0_7_8"], int(gap in (7, 8)))
                self.assertEqual(c["item0_now"], int(gap == 0))
                self.assertEqual(c["same_item0_changed_between"], 1)

    def test_empty_run_list_keeps_controls(self):
        result, groups = self.extract([*state(), *capture(0, 0), *capture(ITEM, 0)])
        self.assertFalse(groups)
        self.assertEqual(result["counts"]["tag4"], 2)
        self.assertEqual(result["counts"]["trailer1"], 0)
        self.assertEqual(result["calls"]["null_0"]["neither"], 1)
        self.assertEqual(result["runs"]["null"]["runs"], 0)

    def test_malformed_selected_rows_abort_instead_of_shortening_runs(self):
        for index, bad in ((0, dict(handle=13)), (1, dict(raw_bits=b"\x05")),
                           (2, dict(compatible_checksum=1, field_name="bad")),
                           (2, dict(handle=1, field_name="bad")),
                           (2, dict(handle=1, compatible_checksum=1)),
                           (3, dict(value_i64=257)),
                           (4, dict(value_bool=False)), (4, dict(value_i64=1)), (5, dict(value_str="other")),
                           (6, dict(raw_bits=item(4, ITEM, 2))), (6, dict(field_name="omitted")),
                           (7, dict(time_ms=90)), (9, dict(packet_id=1))):
            rows = stream()
            rows[index].update(bad)
            with self.subTest(i=index, fields=tuple(bad)), self.assertRaises(WireError):
                self.extract(rows)
        rows = stream()
        rows[3]["field_name"] = rows[4]["field_name"] = "omitted"
        with self.assertRaises(WireError):
            self.extract(rows)
        for extra in (dict(stream()[4], group_path="other", field_name="bad", handle=3),
                      dict(state()[0], raw_bits=b"bad")):
            with self.assertRaises(WireError):
                self.extract([*stream(), extra])

    def test_bad_equipment_closes_the_write_stream(self):
        rows = stream()
        rows[2]["object_net_guid"] = 208
        with self.assert_parquet_error(WireError, "input_equipment_component"):
            self.extract(rows)

    def test_equipment_error_precedes_input_drain(self):
        for edits, expected in (
            ([(3, "value_i64", 257)], "status"),
            ([(7, "packet_id", 9)], "input_equipment_monotonic"),
            ([(3, "value_i64", 257), (7, "packet_id", 9)], "input_equipment_monotonic"),
        ):
            rows = stream()
            for index, key, value in edits:
                rows[index][key] = value
            root = self.tmp()
            export, out = fixture(root, rows), root / "report"
            with self.subTest(edits=edits):
                with self.assert_parquet_error(WireError, f"^{expected}$"):
                    app.extract(export, out)
                self.assertFalse(out.exists())
                self.assertEqual(list(root.iterdir()), [export])

    def test_inventory_order_is_checked_against_calls_in_both_directions(self):
        for before, after in (([write(ITEM, time=101)], []), ([write(ITEM, packet=11)], []),
                              ([], [write(ITEM, time=99)]), ([], [write(ITEM, packet=9)])):
            with self.assert_parquet_error(WireError, "item_inventory_order"):
                self.extract([*state(), *before, *capture(ITEM), *after])

    def test_following_nonitem_cannot_reorder_inventory_evidence(self):
        follow = capture(None, time=120, packet=12)
        for before, after in (([write(ITEM, time=121)], []), ([write(ITEM, packet=13)], []),
                              ([], [write(ITEM, time=119, packet=12)]), ([], [write(ITEM, time=120, packet=11)])):
            with self.subTest(before=bool(before)), self.assert_parquet_error(WireError, "item_inventory_order"):
                self.extract([*state(), *capture(ITEM), *before, *follow, *after])
        _, (run,) = self.extract([*state(), *capture(ITEM), write(ITEM, time=120, packet=12), *follow])
        self.assertEqual(run["following"]["prior"]["item_net_guid"], ITEM)

    def test_reject_incomplete_or_unmeasured_routes(self):
        for options in (dict(declaration=False), dict(build="13.05"), dict(build="++Ares-Core+release-12.07"),
                        dict(events=[death(10, 8, BODY)]), dict(events=[dict(round_start(10, 0), payload_tag=3)]),
                        dict(events=[round_start(10, 0), dict(death(20, 8, BODY), word1=20)])):
            with self.subTest(keys=tuple(options)), self.assertRaises(WireError):
                self.extract(stream(), **options)

    def test_build_and_rpc_declarations_even_when_no_calls(self):
        with self.assertRaises(WireError):
            self.extract(state(), build="++Ares-Core+release-12.07")
        root = self.tmp()
        export = fixture(root, state())
        path = export / "manifest.json"
        manifest = json.loads(path.read_bytes())
        manifest["net_field_export_groups"][0]["fields"][0]["compatible_checksum"] = 2
        path.write_text(json.dumps(manifest), encoding="utf-8")
        with self.assertRaises(WireError):
            app.extract(export, root / "report")

    def test_cli_failure_is_atomic_and_redacted(self):
        root = self.tmp()
        bad = stream()
        bad[-1]["raw_bits"] = b"synthetic-private"
        export = fixture(root, bad)
        out = root / "private-output"
        for destination in (out, export / "bad"):
            status, stdout, stderr = run_cli(app.main, "--export-dir", export, "--out-dir", destination)
            self.assertEqual((status, stdout), (1, ""))
            self.assertTrue(stderr)
            self.assertNotIn("private", stderr)
            self.assertNotIn(str(root), stderr)
            self.assertFalse(destination.exists())
        self.assertEqual(list(root.iterdir()), [export])


class FollowupEvidenceTests(TempDirTestCase):
    def sequence(self, rows):
        source = fixture(self.tmp(), rows)
        out = source.parent / "items"
        receipt = app.extract(source, out)
        groups = [json.loads(line) for line in (out / "runs.ndjson").read_bytes().splitlines()]
        return receipt["runs"]["item"], [r["following"]["confirmation"] for r in groups]

    def test_exclusive_body_evidence_prefers_between_then_same_time_then_unchanged(self):
        rows = [*state(), write(ITEM), *capture(ITEM), write(ITEM), *capture(ITEM, 0),
                *capture(ITEM), *capture(ITEM, 0), write(ITEM), *capture(ITEM), *capture(ITEM, 0)]
        counters, matches = self.sequence(rows)
        self.assertEqual([m["mode"] for m in matches], ["body_between", "body_same_ms", "body_unchanged"])
        self.assertEqual([m["equipment_row_ordinal"] for m in matches], [5, 12, 12])
        self.assertEqual(counters["same_item0"], 3)
        self.assertTrue(all(counters[m["mode"]] == 1 for m in matches))

    def test_later_same_item_is_only_a_control_and_other_trailers_are_out_of_scope(self):
        rows = [*state(), *capture(ITEM), *capture(ITEM, 0), write(ITEM, time=101, packet=11),
                *capture(ITEM, time=102, packet=12), *capture(OTHER, 0, time=103, packet=13),
                *capture(0, time=104, packet=14), *capture(ITEM, 0, time=105, packet=15)]
        counters, matches = self.sequence(rows)
        self.assertEqual(matches, [dict(mode="unconfirmed", equipment_row_ordinal=None), None, None])
        self.assertEqual(counters["unconfirmed"], 1)
        self.assertEqual(counters["item0_new_after_follow"], 1)

    def test_intervening_clear_precludes_unchanged_equipment(self):
        rows = [*state(), write(ITEM), *capture(ITEM), write(0), *capture(ITEM, 0)]
        counters, matches = self.sequence(rows)
        self.assertEqual(matches[0]["mode"], "unconfirmed")
        self.assertEqual(counters["body_unchanged"], 0)


if __name__ == "__main__":
    unittest.main()
