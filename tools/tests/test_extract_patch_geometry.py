"""Real Parquet tables with synthetic component writes and fragment deltas."""
import json
import math
import struct
from unittest.mock import patch

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, read_parquet
from atomic_io import sha256_file
import extract_patch_geometry as report
import test_extract_ground_volumes as ground
from test_patch_components import CHILD, DEADEYE, MEMBERS, PIT, THORNE, row
from wire_fixtures import CHECKPOINT_FIELD_SCHEMA, FIELD_SCHEMA, packed


def lines(out, name):
    return [json.loads(s) for s in (out / (name + ".ndjson")).read_text(encoding="utf-8").splitlines()]


def component(count=1, empty=False):
    scale = 0 if empty else 565
    return [
        row(1, b"\x01", bit_count=1), row(2, packed(204)), row(4, CHILD),
        row(9, struct.pack("<ddd", scale, scale, scale)), row(14, b"\x01", bit_count=1),
        row(19, packed(207)), row(21, struct.pack("<i", count), time_ms=50, packet_id=8),
    ]


def delta(number=1, status=0, rid=1, code=7, active=False):
    data = {"bIsActive": active, "253": code, "Status": status, "X": 0, "Y": 0, "Floor": 15.,
            "Ceiling": 60., "ConvexHullCeilings": [60.] * 4, "ExteriorSegments": [],
            "ConvexHullPoints": [[0., 0., 15.], [160., 0., 15.], [160., 160., 15.], [0., 160., 15.]],
            "ConvexHullTravelDistances": [0., 1., math.sqrt(2), 1.],
            "TravelDistance": (math.sqrt(2) + 2) / 4}
    raw, count = ground.window([(rid, ground.item_bits(data))], keys=(number, number - 1))
    return row(0xFFFFFFFF, raw, field_name="__vrfkit_unresolved_class_net_cache_payload__",
               bit_count=count, time_ms=50, packet_id=8)


def export(tmp, writes, *, owner=DEADEYE, cp=(), extra=(), decl=MEMBERS, wake_from=None):
    groups = ground.manifest_groups({**ground.DECL, **decl})
    objects = [(202, "PatchVolume", 200), (204, "SceneRoot", 200), (207, "CapsuleComponent_0", 202)]
    guids = [dict(net_guid=q, path=p, outer_net_guid=o) for q, p, o in [*objects, *extra]]
    source = ground.make_export(tmp, [], build="13.05", groups=groups, net_guids=guids)
    actor = dict(actor_net_guid=200, event="open", class_path=owner, time_ms=20,
                 packet_id=3, channel_index=9, spawn_x=0., spawn_y=0., spawn_z=10., spawn_yaw=0.)
    lifecycle = [actor]
    if wake_from is not None:  # opened on another channel, dormant, then woken onto channel 9
        first = dict(actor, channel_index=wake_from, packet_id=1, time_ms=10)
        lifecycle = [first, dict(first, event="dormant", packet_id=2, time_ms=15), actor]
    pq.write_table(pa.Table.from_pylist(lifecycle), source / "actors.parquet")
    fields = [row(1, b"\x01", group_path="Other", bit_count=1), *writes]
    pq.write_table(pa.Table.from_pylist(fields, schema=FIELD_SCHEMA), source / "fields.parquet", row_group_size=2)
    pq.write_table(pa.Table.from_pylist(list(cp), schema=CHECKPOINT_FIELD_SCHEMA),
                   source / "checkpoint_fields.parquet")
    return source


class ReportTests(TempDirTestCase):
    def test_malformed_manifest_is_rejected(self):
        self.assert_rejects_bad_manifest(report.extract, export(self.tmp(), []))

    def run_report(self, writes, **kw):
        tmp = self.tmp()
        source = export(tmp, writes, **kw)
        out = tmp / "report"
        return report.extract(source, out), out

    def test_every_prefix_and_cell_has_a_source_and_the_hashes_cover_both_reports(self):
        receipt, out = self.run_report([*component(), delta()])
        n = receipt["counts"]
        self.assertEqual((n["rejected"], n["components"], n["prefix_rows"], n["cell_writes"]), (0, 1, 7, 1))
        self.assertEqual((n["network_items"], n["pairs"], n["step_counts"], n["origin_paths"]), (1, 0, 4, 4))
        self.assertEqual(n["status_01_agree"], 1)
        self.assertEqual((n["point_means"], n["point_means_match"]), (1, 1))
        self.assertEqual(receipt["input_sha256_before"], receipt["input_sha256_after"])
        self.assertEqual(set(receipt["input_sha256_before"]), set(ground.gv.INPUTS))
        self.assertEqual(receipt["ground_receipt_sha256"], sha256_file(out / "ground" / "receipt.json"))
        self.assertEqual(receipt["output_sha256"], {
            k + ".ndjson": sha256_file(out / (k + ".ndjson")) for k in ("components", "prefix", "fragments")})
        prefix = lines(out, "prefix")
        self.assertEqual([r["physical_row_ordinal"] for r in prefix], list(range(1, 8)))
        self.assertTrue(all(r["status"] == "decoded" for r in prefix))
        self.assertEqual(prefix[2]["raw_bits_hex"], CHILD.hex())
        p, = lines(out, "components")
        self.assertEqual(p["patch_net_guid"], 200)
        self.assertEqual(p["component_net_guid"], 202)
        self.assertEqual(p["prefix"]["RelativeScale3D"]["value"], [565.] * 3)
        self.assertTrue(p["child_matches_shape"])
        self.assertEqual(p["frame"]["spacing"], 160)
        self.assertTrue(p["final"]["matches_network_items"])
        self.assertTrue(p["final"]["immediately_before_last_window"])
        self.assertEqual(p["final"]["items_before_write"], 0)
        v, = lines(out, "fragments")
        self.assertEqual(v["physical_row_ordinal"], 8)
        self.assertEqual(v["fragment_id"], 7)
        self.assertEqual(v["vertices"][2]["path"]["step_counts"], [0, 1])
        self.assertFalse(v["circle"]["outer_evidence"])
        self.assertEqual(lines(out / "ground", "windows")[0]["physical_row_ordinal"], 8)

    def test_a_patch_woken_from_dormancy_is_read_on_its_new_channel(self):
        receipt, out = self.run_report([*component(), delta()], wake_from=7)
        n = receipt["counts"]
        self.assertEqual((n["rejected"], n["components"], n["prefix_decoded"], n["actor_wakes"]), (0, 1, 7, 1))
        self.assertEqual(lines(out, "components")[0]["open"]["channel_index"], 7)

    def test_count_after_cells_reports_a_disagreement_instead_of_erasing_them(self):
        writes = component(count=7)
        writes[-1].update(packet_id=11, time_ms=80)
        receipt, out = self.run_report([*writes[:-1], delta(), writes[-1]])
        self.assertEqual(receipt["counts"]["rejected"], 0)
        final = lines(out, "components")[0]["final"]
        self.assertFalse(final["matches_network_items"])
        self.assertFalse(final["immediately_before_last_window"])
        self.assertTrue(final["later_packet"])
        self.assertEqual(final["items_before_write"], 1)
        self.assertEqual(len(lines(out, "fragments")), 1)

    def test_zero_final_count_prefix_only_and_unobserved_are_distinct(self):
        for owner, writes, status, value in [
                (DEADEYE, component(0, True), "decoded", 0),
                (THORNE, [component()[i] for i in (1, 4, 5)], "decoded", None),
                (PIT, [], "unobserved", None)]:
            receipt, out = self.run_report(writes, owner=owner)
            p, = lines(out, "components")
            self.assertEqual(receipt["counts"]["rejected"], 0)
            self.assertEqual(p["status"], status)
            self.assertEqual(p["final"] and p["final"]["value"], value)
            self.assertIsNone(p["frame"])
            self.assertFalse(lines(out, "fragments"))

    def test_empty_hull_points_are_rejected_before_a_frame(self):
        data = {"bIsActive": False, "253": 7, "Status": 0, "X": 0, "Y": 0, "Floor": 15.,
                "Ceiling": 60., "ConvexHullCeilings": [], "ExteriorSegments": [],
                "ConvexHullPoints": [], "ConvexHullTravelDistances": [], "TravelDistance": 0.}
        raw, count = ground.window([(1, ground.item_bits(data))], keys=(1, 0))
        bad = row(0xFFFFFFFF, raw, field_name="__vrfkit_unresolved_class_net_cache_payload__",
                  bit_count=count, time_ms=50, packet_id=8)
        receipt, out = self.run_report([*component(), bad])
        self.assertEqual(receipt["rejection_reasons"], {"patch_cell_shape": 1})
        self.assertEqual(receipt["counts"]["rejected"], 1)
        self.assertFalse(lines(out, "fragments"))
        self.assertEqual(lines(out, "components")[0]["status"], "patch_cell_shape")

    def test_damaged_prefix_retains_raw_bits_and_prevents_a_partial_summary(self):
        writes = component()
        writes[1].update(raw_bits=packed(204) + bytes(1), bit_count=24)
        receipt, out = self.run_report([*writes, delta()])
        self.assertGreater(receipt["counts"]["rejected"], 0)
        r = lines(out, "prefix")[1]
        self.assertNotEqual(r["status"], "decoded")
        self.assertEqual(r["raw_bits_hex"], writes[1]["raw_bits"].hex())
        self.assertIsNone(r["value"])
        p, = lines(out, "components")
        self.assertIsNone(p["history"])
        self.assertIsNone(p["frame"])
        self.assertEqual(len(lines(out / "ground", "items")), 1)
        self.assertFalse(lines(out, "fragments"))

    def test_checkpoint_prefix_is_kept_raw_and_cannot_enter_main_history(self):
        bad = dict(component()[0], checkpoint_index=5, checkpoint_id="checkpoint")
        receipt, out = self.run_report([*component(), delta()], cp=[bad])
        r = lines(out, "prefix")[-1]
        self.assertEqual(r["population"], "checkpoint_fields")
        self.assertEqual(r["checkpoint_index"], 5)
        self.assertEqual(r["raw_bits_hex"], "01")
        self.assertEqual(r["status"], "unvalidated_checkpoint_route")
        self.assertEqual(receipt["counts"]["rejected"], 1)
        self.assertEqual(len(lines(out, "fragments")), 1)

    def test_partial_or_conflicting_prefix_cannot_anchor_a_volume(self):
        cases = (
            lambda w: w.pop(0), lambda w: w.insert(2, w[1]), lambda w: w[5].update(raw_bits=packed(209)),
            lambda w: w[3].update(raw_bits=struct.pack("<ddd", 565., 415., 565.)),
            lambda w: w[3].update(channel_index=8), lambda w: w[0].update(time_ms=19),
            lambda w: w[2].update(object_net_guid=204), lambda w: w.append(w.pop(3)),
        )
        for damage in cases:
            writes = [*component(), delta()]
            damage(writes)
            receipt, out = self.run_report(writes, extra=[(209, "CapsuleComponent_0", 202)])
            self.assertGreater(receipt["counts"]["rejected"], 0)
            self.assertFalse(lines(out, "fragments"))

    def test_failed_window_and_unpaired_status_3_leave_the_ground_records_intact(self):
        for bad in (delta(status=3), {**delta(), "raw_bits": b"\x00", "bit_count": 1}):
            receipt, out = self.run_report([*component(), bad])
            self.assertGreater(receipt["counts"]["rejected"], 0)
            self.assertFalse(lines(out, "fragments"))
            self.assertEqual(lines(out / "ground", "windows")[0]["raw_bits_hex"], bad["raw_bits"].hex())
            expected = "component_ground_window" if bad["bit_count"] == 1 else "fragment_pair_missing"
            self.assertEqual(lines(out, "components")[0]["status"], expected)
            self.assertEqual(receipt["counts"]["rejected"], 1)

    def test_two_surviving_cells_at_one_xy_do_not_reduce_the_final_network_count(self):
        first = delta()
        first.update(time_ms=30, packet_id=5)
        writes = component(count=2)
        receipt, out = self.run_report([*writes[:-1], first, writes[-1], delta(2, rid=2, code=8)])
        self.assertEqual(receipt["counts"]["rejected"], 0)
        p, = lines(out, "components")
        self.assertTrue(p["final"]["matches_network_items"])
        self.assertFalse(p["final"]["matches_distinct_xy"])
        self.assertEqual(p["final"]["items_before_write"], 1)
        self.assertEqual(p["history"]["fragment_ids"], 2)

    def test_close_packet_is_inclusive_but_a_later_packet_cannot_borrow_the_closed_actor(self):
        for packet, rejected in ((8, 0), (9, 1)):
            root = self.tmp()
            src = export(root, [*component(), dict(delta(), packet_id=packet)])
            path = src / "actors.parquet"
            start, = read_parquet(path).to_pylist()
            close = dict(start, event="close", time_ms=50, packet_id=8)
            pq.write_table(pa.Table.from_pylist([start, close]), path)
            receipt = report.extract(src, root / "out")
            with self.subTest(packet=packet):
                self.assertEqual(receipt["counts"]["rejected"], rejected)
                self.assertEqual(receipt["counts"]["components"], 1 - rejected)

    def test_wrong_channel_or_too_early_window_cannot_be_used(self):
        for bad in [dict(channel_index=8), dict(packet_id=1)]:
            receipt, out = self.run_report([*component(), {**delta(), **bad}])
            self.assertEqual(receipt["rejection_reasons"], {"component_window_channel": 1})
            self.assertFalse(lines(out, "fragments"))

    def test_unknown_actor_has_a_counted_prefix_and_window_rejection(self):
        receipt, out = self.run_report([component()[0], delta()], owner="Other")
        self.assertEqual(receipt["rejection_reasons"], {"component_actor": 1, "unassigned_window": 1})
        self.assertEqual(receipt["unassigned_window_ordinals"], [2])
        self.assertEqual(lines(out, "prefix")[0]["raw_bits_hex"], "01")
        self.assertFalse(lines(out, "fragments"))

    def test_cli_refuses_reuse_and_returns_nonzero_on_a_counted_rejection(self):
        root = self.tmp()
        source = export(root, [*component(), delta(status=3)])
        args = ["geometry", "--export-dir", str(source), "--out-dir", str(root / "out")]
        with patch("sys.argv", args):
            self.assertEqual(report.main(), 1)
            self.assertTrue((root / "out" / "receipt.json").exists())
            self.assertEqual(report.main(), 1)

    def test_two_stream_scan_reuse_and_separate_cap_fallback(self):
        bad = dict(component()[0], checkpoint_index=5, checkpoint_id="checkpoint")
        cases = [([*component(), delta()], [], (2, 1)), ([*component(), delta()], [bad], (2, 2)),
                 ([delta()], [bad], (1, 2))]
        for writes, cp, expected in cases:
            with self.subTest(expected=expected):
                root = self.tmp()
                source = export(root, writes, cp=cp)
                _, normal = self.assert_fields_passes_and_fallback(
                    report.extract, source, (1, 1), expected, limit="extract_patch_geometry.PENDING_LIMIT")
                if cp:
                    last = lines(normal, "prefix")[-1]
                    self.assertEqual((last["population"], last["checkpoint_index"]), ("checkpoint_fields", 5))

    def test_missing_column_errors_close_readers_and_yield_to_ground(self):
        for missing in ("value_bool", "value_i64", "value_f64", "value_str", "handle"):
            with self.subTest(column=missing):
                root = self.tmp()
                source = export(root, component() if missing == "handle" else [*component(), delta()])
                pq.write_table(read_parquet(source / "fields.parquet").drop([missing]), source / "fields.parquet")
                with self.assert_parquet_error(KeyError, f"^'{missing}'$"):
                    report.extract(source, root / "report")
                self.assertFalse((root / "report").exists())
        root = self.tmp()
        source = export(root, [*component(), delta()])
        pq.write_table(read_parquet(source / "fields.parquet").drop(["value_i64"]), source / "fields.parquet")
        (source / "actors.parquet").write_bytes(b"not parquet")
        with self.assert_parquet_error(pa.ArrowInvalid):
            report.extract(source, root / "report")
        self.assertFalse((root / "report").exists())

    def test_legacy_omitted_columns_keep_old_omissions(self):
        bad = dict(component()[0], checkpoint_index=5, checkpoint_id="checkpoint")
        base, cp = [*component(), delta()], [bad, dict(delta(), checkpoint_index=5, checkpoint_id="checkpoint")]
        values = ("value_bool", "value_i64", "value_f64", "value_str")
        cases = [("fields", [delta()], [], values, (1, 1, 0)),
                 ("checkpoint_fields", [], [bad], values, (1, 2, 1)),
                 ("checkpoint_fields", base, cp, ("checkpoint_id",), (1, 1, 8)),
                 ("checkpoint_fields", base, cp, ("checkpoint_index",), (1, 2, 8))]
        for stream, writes, cp_rows, gone, counts in cases:
            with self.subTest(gone=gone):
                root = self.tmp()
                source = export(root, writes, cp=cp_rows)
                path = source / f"{stream}.parquet"
                pq.write_table(read_parquet(path).drop(list(gone)), path)
                receipt, fields, checkpoint = self.counted_field_scans(report.extract, source, root / "report")
                self.assertEqual((fields, checkpoint, receipt["counts"]["prefix_rows"]), counts)
                self.assertFalse(any(set(gone).intersection(w["identity"])
                                     for w in lines(root / "report" / "ground", "windows")))
