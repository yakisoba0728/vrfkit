"""The aim report under independent registries, scopes and rejected inputs."""
from __future__ import annotations

import hashlib
import json

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, expected_source_hashes, read_parquet, run_cli
from test_aim_targets import BODY, BUILD, GUIDS, declarations, expanded, fields, opens
from wire_fixtures import FIELD_SCHEMA, CHECKPOINT_FIELD_SCHEMA, field_row, packed
import extract_aim_targets as tool


def rows():
    return [r for _, r in fields(BODY) + fields(code=1)]


def write(src, name, data, schema=None):
    pq.write_table(pa.Table.from_pylist(data, schema=schema), src / (name + ".parquet"), row_group_size=2)


def guids(cp=None):
    return [dict(net_guid=k, path=v, outer_net_guid=a) for k, (v, a) in GUIDS.items() if cp is None or a == 200]


def fixture(root, main=None, build=BUILD):
    src = root / "export"
    src.mkdir()
    groups = [dict(path=k, fields=[dict(handle=i, name=n, compatible_checksum=c) for i, (n, c) in v.items()])
              for k, v in declarations().items()]
    (src / "manifest.json").write_text(json.dumps(dict(replay_build=build, net_field_export_groups=groups)),
                                       encoding="utf-8")
    gap = field_row(field_name="Unrelated")
    write(src, "fields", [gap, gap, *(main if main is not None else rows())], FIELD_SCHEMA)
    write(src, "actors", opens())
    write(src, "net_guids", guids())
    return src


def set_quality(src, quality):
    path = src / "manifest.json"
    manifest = json.loads(path.read_bytes())
    manifest["quality"] = quality
    path.write_text(json.dumps(manifest), encoding="utf-8")


def checkpoints(src, broken=None):
    # Repeat the text ID and registry numbers, and use independent packets,
    # channels and declaration orders. Physical offsets are global.
    data = {n: [] for n in ("fields", "actors", "net_guids", "export_groups", "export_fields")}
    for cp in (0, 1):
        scope = dict(checkpoint_index=cp, checkpoint_id="checkpoint")
        data["fields"].extend(dict(r, channel_index=70, packet_id=1, time_ms=420) for _, r in fields(BODY, scope=cp))
        data["actors"].append(dict(opens()[0], **scope, channel_index=70, packet_id=1, time_ms=420))
        data["net_guids"].extend(dict(x, **scope) for x in guids(cp))
        data["export_groups"].append(dict(scope, ordinal=2, path_name_index=10 + cp, group_path=BODY, declared_slots=30))
        for h, (n, crc) in declarations()[BODY].items():
            data["export_fields"].append(dict(scope, group_ordinal=2, path_name_index=10 + cp,
                                              handle=h, rendered_name=n, compatible_checksum=crc))
    if broken == "missing_seeker":
        del data["fields"][3:]
        data["net_guids"][2]["path"] = "AimToolingSkeletalTarget"
    elif broken == "missing":
        del data["fields"][3:]
    elif broken == "wrong":
        data["fields"][-1]["raw_bits"] = b"\1"
    elif broken:
        k, changes = broken
        data[k][-1].update(changes)
    for name, values in data.items():
        write(src, "checkpoint_" + name, values, CHECKPOINT_FIELD_SCHEMA if name == "fields" else None)


def load(folder, name):
    return [json.loads(line) for line in (folder / (name + ".ndjson")).read_bytes().splitlines()]


class ToolTests(TempDirTestCase):
    def run_tool(self, path, cp=False, expected=0):
        out = path.parent / "result"
        code, report, errors = run_cli(tool.main, "--export-dir", path, "--out-dir", out,
                                        *(["--with-checkpoints"] if cp else []))
        self.assertEqual((code, errors), (expected, ""))
        doc = json.loads((out / "receipt.json").read_bytes())
        self.assertEqual([doc["counts"], doc["rejection_reasons"]], list(map(json.loads, report.splitlines())))
        self.assertEqual(doc["with_checkpoints"], cp)
        self.assertEqual(doc["source_sha256"], expected_source_hashes(tool.__file__))
        self.assertEqual(set(doc["input_sha256_before"]), set(tool.INPUTS + (tool.CHECKPOINTS if cp else ())))
        self.assertEqual(doc["input_sha256_before"], doc["input_sha256_after"])
        self.assertEqual(set(doc["output_sha256"]), {s + ".ndjson" for s in tool.OUTPUTS})
        c = doc["counts"]
        for file, digest in doc["output_sha256"].items():
            raw = (out / file).read_bytes()
            self.assertEqual(len(raw.splitlines()), c[file[:-7]])
            self.assertEqual(hashlib.sha256(raw).hexdigest(), digest)
        return out, c

    def test_declared_attachment_count_forbids_missing_or_extra_projections(self):
        for expanded_row, total in ((False, 1), (True, 0), (True, True), (True, 2), (True, None)):
            data = [r for _, r in expanded()] if expanded_row else rows()[3:]
            root = self.tmp()
            src = fixture(root, rows()[:3] + data)
            set_quality(src, {"sink": {"route_children_attach_children": total}})
            with self.subTest(expanded=expanded_row, total=total), self.assertRaisesRegex(ValueError, "aim_child_count"):
                tool.extract(src, root / "report")
            self.assertFalse((root / "report").exists())
        for quality in (None, {"sink": []}):
            root = self.tmp()
            src = fixture(root)
            set_quality(src, quality)
            with self.assertRaisesRegex(ValueError, "aim_child_count"):
                tool.extract(src, root / "report")

    def test_expanded_child_and_parent_have_distinct_ordinals(self):
        data = [r for _, r in expanded()]
        src = fixture(self.tmp(), rows()[:3] + data)
        set_quality(src, {"sink": {"route_children_attach_children": 1}})
        out, c = self.run_tool(src)
        self.assertEqual((c["main_rows"], c["points"], c["matches"]), (8, 1, 1))
        record = load(out, "registrations")[1]
        self.assertEqual(record["registration"]["point_net_guid"], 306)
        self.assertEqual([(r["handle"], r["physical_row_ordinal"]) for r in record["windows"]],
                         [(2, 5), (5, 6), (4, 7), (14, 8), (19, 9)])
        data[1]["value_i64"] = 310
        out, c = self.run_tool(fixture(self.tmp(), rows()[:3] + data), expected=1)
        self.assertEqual((c["main_rows"], c["rejected"], c["allocations"]), (8, 1, 0))
        self.assertIsNone(load(out, "registrations")[1]["registration"])

    def test_main_crosses_row_groups_and_checkpoints_are_opt_in(self):
        out, c = self.run_tool(fixture(self.tmp()))
        self.assertEqual((c["registrations"], c["allocations"], c["main_rows"]), (2, 2, 7))
        self.assertEqual((c["skeletal"], c["points"], c["matches"], c["rejected"]), (1, 1, 2, 0))
        self.assertEqual((c["arrival_mod_256_match"], c["without_skips_match"], c["skipped"]), (2, 2, 0))
        self.assertEqual([(r["first_row_ordinal"], r["last_row_ordinal"]) for r in load(out, "registrations")],
                         [(2, 4), (5, 8)])
        self.assertEqual(load(out, "snapshots"), [])
        allocation = load(out, "allocations")
        self.assertEqual([r["target_id"] for r in allocation], [0, 1])

    def test_same_time_permutation_and_missing_id_are_separate(self):
        pairs = fields(BODY, 1) + fields(code=0)
        out, c = self.run_tool(fixture(self.tmp(), [r for _, r in pairs]))
        self.assertEqual((c["ticks"], c["multi_ticks"], c["matching_ticks"], c["permuted_ticks"]), (1, 1, 1, 1))
        self.assertEqual((c["matching_tick_registrations"], c["unresolved_ticks"], c["different_ticks"]), (2, 0, 0))
        tick, = load(out, "ticks")
        self.assertEqual((tick["first_row_ordinals"], tick["target_ids"], tick["predicted"]),
                         ([2, 5], [1, 0], [0, 1]))
        out, c = self.run_tool(fixture(self.tmp(), [r for _, r in fields(BODY, 3) + fields(code=0)]))
        self.assertEqual((c["matching_ticks"], c["different_ticks"], c["permuted_ticks"]), (0, 1, 0))
        self.assertEqual(load(out, "ticks")[0]["missing"], [1])

    def test_unexpected_order_or_values_do_not_change_the_wire(self):
        v = rows()
        v[-1]["raw_bits"] = b"\6"
        out, c = self.run_tool(fixture(self.tmp(), v[3:] + v[:3]))
        self.assertEqual((c["matches"], c["reordered"], c["without_skips_match"], c["arrival_mod_256_match"]),
                         (1, 2, 1, 0))
        first, second = load(out, "allocations")
        self.assertEqual((first["target_id"], second["target_id"], second["predicted"]), (0, 6, 1))
        self.assertEqual(load(out, "registrations")[0]["windows"][-1]["raw_bits_hex"], "06")

    def test_complete_byte_range_then_reuse_after_close(self):
        samples, actors, registry = [], [], []
        for i in range(256):
            a, t = 400 + 6 * i, 10 * i
            coordinates = dict(time_ms=t, packet_id=i * 2, actor_net_guid=a, channel_index=300 + i)
            actors.append(dict(opens()[0], **coordinates))
            if i == 1:
                actors.append(dict(actors[-1], time_ms=t + 1, packet_id=i * 2 + 1, event="close"))
            for j, name in ((2, "PMAimToolingTarget"), (4, "CollisionCylinder")):
                registry.append(dict(net_guid=a + j, outer_net_guid=a, path=name))
            for _, row in fields(BODY, i if i < 255 else 1):
                if row["handle"] == 2:
                    row.update(value_i64=a + 4, raw_bits=packed(a + 4))
                samples.append(dict(row, **coordinates, object_net_guid=a + 2))
        src = fixture(self.tmp())
        write(src, "actors", actors)
        write(src, "net_guids", registry)
        pq.write_table(pa.Table.from_pylist(samples, schema=FIELD_SCHEMA), src / "fields.parquet")
        out, c = self.run_tool(src)
        self.assertEqual((c["allocations"], c["matches"], c["without_skips_match"]), (256, 256, 255))
        self.assertEqual((c["skipped"], c["reuses"], c["closed_before_reuse"]), (1, 1, 1))
        last = load(out, "allocations")[-1]
        self.assertEqual(last["skipped"][0]["actor_net_guid"], 400)
        self.assertEqual(last["previous_use"]["close_ordinal"], 2)
        self.assertEqual((last["target_id"], last["predicted"]), (1, 1))

    def test_repeat_checkpoint_ids_do_not_mix_positions_or_declarations(self):
        src = fixture(self.tmp())
        checkpoints(src)
        out, c = self.run_tool(src, cp=True)
        self.assertEqual((c["snapshots"], c["checkpoint_rows"], c["linked_snapshots"], c["matching_snapshots"]),
                         (2, 6, 2, 2))
        a, b = load(out, "snapshots")
        self.assertEqual((a["checkpoint_index"], b["checkpoint_index"]), (0, 1))
        self.assertEqual((a["registration"]["actor_open_ordinal"], b["registration"]["actor_open_ordinal"]), (0, 1))
        self.assertEqual((a["first_row_ordinal"], b["first_row_ordinal"]), (0, 3))
        self.assertEqual(a["main"], b["main"])
        self.assertEqual(b["main"]["first_row_ordinal"], 2)
        src = fixture(self.tmp())
        checkpoints(src, "wrong")
        out, c = self.run_tool(src, cp=True)
        self.assertEqual((c["rejected"], c["matching_snapshots"], c["linked_snapshots"]), (0, 1, 2))
        self.assertFalse(load(out, "snapshots")[1]["main"]["target_id_agrees"])

    def test_invalid_snapshot_disables_only_its_own_join(self):
        for defect in ("missing", "missing_seeker", ("export_fields", {"path_name_index": 10}),
                       ("net_guids", {"outer_net_guid": 300}), ("actors", {"packet_id": 0}),
                       ("fields", {"field_name": "Wrong"}), ("export_groups", {"group_path": "Other"})):
            with self.subTest(defect=defect):
                src = fixture(self.tmp())
                checkpoints(src, defect)
                out, c = self.run_tool(src, cp=True, expected=1)
                self.assertEqual((c["rejected"], c["allocations"], c["matching_snapshots"]), (1, 2, 1))
                self.assertEqual(c["missing"], int(defect in ("missing", "missing_seeker")))
                good, bad = load(out, "snapshots")
                self.assertTrue(good["main"]["target_id_agrees"])
                self.assertIsNone(bad["main"])
                self.assertNotEqual(bad["status"], "decoded")

    def test_unroutable_checksum_or_name_still_reaches_a_rejection(self):
        for changes in (dict(compatible_checksum=2097128563), dict(field_name="TargetID")):
            other = field_row(group_path="/Game/Test.PlayerState_C", actor_net_guid=10, handle=20,
                              object_net_guid=None, raw_bits=b"private", bit_count=56, **changes)
            out, c = self.run_tool(fixture(self.tmp(), [*rows(), other]), expected=1)
            self.assertEqual((c["rejected"], c["main_rows"], c["allocations"]), (1, 8, 0))
            rejected = load(out, "registrations")[-1]
            self.assertEqual(rejected["status"], "aim_scope")
            self.assertTrue(rejected["windows"][0]["redacted"])
            self.assertNotIn(b"private".hex().encode(), (out / "registrations.ndjson").read_bytes())

    def test_missing_time_ms_closes_the_input(self):
        root = self.tmp()
        src = fixture(root)
        path = src / "fields.parquet"
        pq.write_table(read_parquet(path).drop(["time_ms"]), path)
        with self.assert_parquet_error(KeyError, "time_ms"):
            tool.extract(src, root / "report")

    def test_missing_component_unknown_build_and_bad_paths(self):
        _, c = self.run_tool(fixture(self.tmp(), []), expected=1)
        self.assertEqual((c["rejected"], c["missing"], c["allocations"]), (2, 2, 0))
        src = fixture(self.tmp(), build="future")
        out = src.parent / "result"
        for path in (out, src / "nested"):
            code, stdout, stderr = run_cli(tool.main, "--export-dir", src, "--out-dir", path)
            self.assertEqual((code, stdout), (1, ""))
            self.assertIn("ValueError", stderr)
            self.assertFalse(path.exists())


if __name__ == "__main__":
    import unittest
    unittest.main()
