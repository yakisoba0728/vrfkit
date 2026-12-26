"""End-to-end patch, movement, one-shot and gameplay-effect comparisons."""
import json
from unittest.mock import patch

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, expected_source_hashes, run_cli
from atomic_io import sha256_file
from cellular_fixtures import BUILD, FOOT, OPEN, OPEN_PC, P, PAWN, REG, SCHEMA, footstep, grid, pulse, sample
import extract_cellular_patches as app
import test_gameplay_effects as gas
from wire_bits import WireError
from wire_fixtures import BitWriter, field_row

SLOW = "Default__Debuff_Thorne_SlowField_C"


def effect(*, identities=(5,), causer=200, t=875, packet=7, component=30):
    v = gas.fields()
    v[45] = BitWriter().write(3, 9).write(3, 7).packed(80).packed(causer).write(0, 2)
    body = gas.body(changes=[(i, v.items()) for i in identities])
    return gas.chained(body, t) | {"actor_net_guid": 100, "object_net_guid": component,
                                  "packet_id": packet, "channel_index": 17}


def export(root, rows, *, version="13.01", cp=(), definition=SLOW, actor=OPEN, body=OPEN_PC):
    src = gas.generate(root, rows, snapshots=cp, build=BUILD + version)
    manifest = json.loads((src / "manifest.json").read_bytes())
    for group, fields in SCHEMA.items():
        declared = [{"handle": h, "name": k, "compatible_checksum": v} for h, (k, v) in fields.items()]
        manifest["net_field_export_groups"].append({"path": group, "fields": declared})
    (src / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
    guids = {**REG, 30: ("AbilitiesAndBuffsComponent", 100), 321: (definition, 333), 333: ("Class", None)}
    names = [dict(net_guid=k, path=p, outer_net_guid=o) for k, (p, o) in guids.items()]
    moves = [sample(), sample(128, 11, 908, vel_z=0.)]
    for name, values in (("net_guids", names), ("actors", [actor, body]), ("movement", moves)):
        pq.write_table(pa.Table.from_pylist(values), src / (name + ".parquet"))
    return src


def calls(seq):
    return [v for _, v in seq]


def example():
    return [field_row(field_name="Other"), *calls(grid()), effect(identities=(5, 8)),
            *calls(footstep()), *calls(footstep()), pulse(), pulse(False, packet=12, ms=1000)]


def report(dest):
    return {k: [json.loads(line) for line in (dest / (k + ".ndjson")).read_bytes().splitlines()]
            for k in app.OUTPUTS}


class ReportTests(TempDirTestCase):
    def run_report(self, rows, **kw):
        root = self.tmp()
        src, dest = export(root, rows, **kw), root / "out"
        receipt = app.extract(src, dest)
        return receipt, report(dest)

    def test_effects_share_both_population_scans_and_keep_every_output_on_fallback(self):
        cp = [dict(effect(), checkpoint_index=0, checkpoint_id="repeat")]
        receipt, _ = self.assert_fields_passes_and_fallback(
            app.extract, export(self.tmp(), example(), cp=cp), (2, 1), (3, 2),
            limit="extract_cellular_patches.PENDING_LIMIT")
        self.assertEqual(receipt["counts"]["causers"], 2)

    def test_receipt_and_every_source_and_parameter_window(self):
        root, rows = self.tmp(), example()
        src, dest = export(root, rows), root / "out"
        doc = app.extract(src, dest)
        data = report(dest)
        self.assertEqual(doc, json.loads((dest / "receipt.json").read_bytes()))
        self.assertEqual(doc["replay_build"], BUILD + "13.01")
        self.assertEqual(doc["input_sha256_before"], doc["input_sha256_after"])
        self.assertEqual(doc["input_sha256_before"], {k: sha256_file(src / k) for k in app.INPUTS})
        self.assertEqual(doc["source_sha256"], expected_source_hashes(app.__file__))
        self.assertEqual(doc["effect_receipt_sha256"], sha256_file(dest / "effects" / "receipt.json"))
        self.assertEqual(doc["output_sha256"], {k + ".ndjson": sha256_file(dest / (k + ".ndjson")) for k in data})
        expected = dict(grids=1, pulses=2, footsteps=2, causers=2, selected_rows=28, rejected=0,
                        rejected_rows=0, effect_rejections=0, valid_grids=1, nodes=15, plane_checks=0,
                        plane_matches=0, edge_points=0, true_pulses=1, true_with_steps=1, empty_with_steps=0,
                        pawn_footsteps=0, with_prior_grid=2, with_prior_debuff=2, with_true_pulse=2,
                        bracketed=2, next_tick_equal=2, landing_transition=2, with_geometry=2, near_state_3=2)
        self.assertEqual(doc["counts"], expected)
        self.assertEqual(doc["node_states"], {"0": 3, "2": 1, "3": 2, "4": 9})
        used = []
        for kind in app.CALLS:
            for entry in data[kind]:
                self.assertEqual(entry["status"], "decoded")
                for offset, field in enumerate(entry["windows"]):
                    i = entry["first_row_ordinal"] + offset
                    used.append(i)
                    self.assertEqual(field["physical_row_ordinal"], i)
                    self.assertEqual(field["raw_bits_hex"], rows[i]["raw_bits"].hex())
                    self.assertEqual(field["bit_count"], rows[i]["bit_count"])
                self.assertEqual(entry["last_row_ordinal"], i)
        self.assertEqual(sorted(used), [*range(1, 11), *range(12, 30)])
        self.assertEqual(data["grids"][0]["event"]["nodes"][6]["xy"], [0, 0])
        self.assertEqual(data["grids"][0]["event"]["open"]["physical_row_ordinal"], 0)
        self.assertEqual(data["pulses"][0]["footstep_row_ordinals"], [12, 20])
        self.assertIsNone(data["pulses"][1]["event"]["flag"])
        for shot in data["footsteps"]:
            self.assertEqual(shot["same_time_pulses"], [{"physical_row_ordinal": 28, "flag": True,
                                                       "later_packet": True}])
            self.assertEqual(shot["grid_row_ordinal"], 1)
            self.assertEqual(shot["event"]["patch_open_ordinal"], 0)
            self.assertEqual(shot["event"]["recipient_open_ordinal"], 1)
            self.assertEqual(shot["movement"]["next"]["physical_row_ordinal"], 1)
            self.assertEqual([(v["physical_row_ordinal"], v["replication_id"]) for v in shot["prior_debuffs"]],
                             [(11, 5), (11, 8)])
        for obs in data["causers"]:
            self.assertEqual(obs["item"]["context"]["causer_net_guid"], 200)
            self.assertEqual(obs["item"]["definition_path"], SLOW)
            self.assertEqual(obs["physical_row_ordinal"], 11)
            self.assertEqual(obs["grid_row_ordinal"], 1)

    def test_footsteps_alone_retain_a_pawn_and_its_own_movement(self):
        doc, data = self.run_report(calls(footstep()), body=OPEN_PC | {"class_path": PAWN})
        self.assertEqual(doc["counts"]["pawn_footsteps"], 1)
        shot, = data["footsteps"]
        self.assertEqual(shot["event"]["recipient_class"], PAWN)
        self.assertEqual(shot["event"]["container_path"], FOOT)
        self.assertIsNone(shot["grid_row_ordinal"])
        self.assertEqual(shot["movement"]["previous"]["character_net_guid"], 100)
        self.assertIsNone(shot["movement"]["previous"]["square"])
        self.assertEqual(shot["prior_debuffs"], [])
        self.assertEqual(shot["same_time_pulses"], [])

    def test_prior_effect_is_by_two_netguids_and_definition_and_cannot_look_ahead(self):
        # Keep every GAS update at or before the footstep timestamp so only
        # physical order can rule out the later row.
        rows = [effect(), effect(identities=(10, 11), t=890), *calls(footstep()), effect(identities=(13,), t=890)]
        doc, data = self.run_report(rows)
        self.assertEqual(doc["counts"]["causers"], 4)
        self.assertEqual([v["replication_id"] for v in data["footsteps"][0]["prior_debuffs"]], [10, 11])
        for earlier, kw in ((effect(t=950), {}), (effect(packet=11), {}), (effect(causer=204), {}),
                            (effect(), {"definition": "Other"}), (effect() | {"channel_index": 18}, {}),
                            (effect(t=780), {}), (effect(packet=0), {})):
            with self.subTest(time=earlier["time_ms"], definition=kw):
                _, data = self.run_report([earlier, *calls(footstep())], **kw)
                self.assertEqual(data["footsteps"][0]["prior_debuffs"], [])
        rows = [*calls(footstep()), effect(), *calls(grid())]
        _, data = self.run_report(rows)
        self.assertIsNone(data["causers"][0]["grid_row_ordinal"])
        self.assertIsNone(data["footsteps"][0]["grid_row_ordinal"])

    def test_reversed_effect_clock_fails_the_nested_report(self):
        with self.assertRaisesRegex(ValueError, "updates out of order"):
            self.run_report([effect(t=890), *calls(footstep()), effect(t=875)])

    def test_only_preceding_in_order_grids_are_compared(self):
        for changed in ({"time_ms": 904}, {"packet_id": 11}):
            rows = [r | changed for r in calls(grid())]
            _, data = self.run_report([*rows, *calls(footstep())])
            self.assertIsNone(data["footsteps"][0]["grid_row_ordinal"])
        broken = calls(grid())
        broken[2]["bit_count"] = 31
        doc, data = self.run_report([*calls(grid()), *broken, *calls(footstep())])
        self.assertEqual(doc["counts"]["rejected"], 1)
        self.assertEqual(doc["counts"]["rejected_rows"], 10)
        self.assertEqual(data["grids"][1]["status"], "cellular_scalar_width")
        self.assertIsNone(data["grids"][1]["event"])
        self.assertIsNone(data["footsteps"][0]["grid_row_ordinal"])
        doc, data = self.run_report([*calls(grid(valid=False)), *calls(footstep())])
        self.assertEqual(doc["counts"]["with_prior_grid"], 1)
        self.assertIsNone(data["grids"][0]["event"]["nodes"])
        self.assertEqual(data["footsteps"][0]["grid_row_ordinal"], 0)
        self.assertIsNone(data["footsteps"][0]["movement"]["previous"]["square"])

    def test_early_pandemic_grid_and_unsupported_checkpoint_are_distinct(self):
        cp = [dict(r, checkpoint_index=1, checkpoint_id="repeat") for r in calls(grid(P))]
        doc, data = self.run_report(calls(grid(P)), version="12.00", actor=OPEN | {"class_path": P}, cp=cp)
        self.assertEqual(doc["counts"]["edge_points"], 1)
        self.assertEqual(doc["counts"]["rejected"], 1)
        self.assertEqual(doc["rejection_reasons"], {"unvalidated_checkpoint_route": 1})
        first, other = data["grids"]
        self.assertIsNone(first["event"]["frame"])
        self.assertEqual(other["checkpoint_index"], 1)
        self.assertEqual(other["population"], "checkpoint_fields")
        self.assertEqual(other["windows"][7]["raw_bits_hex"], cp[7]["raw_bits"].hex())
        self.assertIsNone(other["event"])

    def test_only_registered_checkpoint_footsteps_are_reported(self):
        root = self.tmp()
        cp = [dict(r, checkpoint_index=i, checkpoint_id="repeat") for i in (0, 1) for r in calls(footstep())]
        src, dest = export(root, [], cp=cp), root / "out"
        names = [{"checkpoint_index": i, "net_guid": 141, "path": path, "outer_net_guid": 143}
                 for i, path in ((0, "Another_C"), (1, FOOT))]
        pq.write_table(pa.Table.from_pylist(names), src / "checkpoint_net_guids.parquet")
        doc = app.extract(src, dest)
        self.assertEqual(doc["counts"]["rejected_rows"], 8)
        shot, = report(dest)["footsteps"]
        self.assertEqual((shot["first_row_ordinal"], shot["checkpoint_index"]), (8, 1))
        self.assertEqual(shot["status"], "unvalidated_checkpoint_route")
        self.assertIsNone(shot["event"])

    def test_time_alignment_does_not_imply_a_flag_or_a_unique_match(self):
        rows = [*calls(footstep()), pulse(False, packet=9), pulse(ms=904)]
        doc, data = self.run_report(rows)
        self.assertEqual(doc["counts"]["empty_with_steps"], 1)
        self.assertEqual(doc["counts"]["with_true_pulse"], 0)
        self.assertEqual(data["footsteps"][0]["same_time_pulses"],
                         [{"physical_row_ordinal": 8, "later_packet": False, "flag": None}])
        self.assertEqual(data["pulses"][1]["footstep_row_ordinals"], [])
        rows = [*calls(footstep()), pulse(), pulse(packet=11)]
        self.assertEqual(len(self.run_report(rows)[1]["footsteps"][0]["same_time_pulses"]), 2)

    def test_bad_calls_and_nested_rejections_are_counted_independently(self):
        bad = calls(footstep())
        bad[1]["raw_bits"] = b"\2"
        row = pulse() | {"value_bool": False}
        doc, data = self.run_report([*bad, row])
        self.assertEqual(doc["counts"]["rejected"], 2)
        self.assertEqual(doc["counts"]["rejected_rows"], 9)
        self.assertEqual(data["footsteps"][0]["windows"][1]["raw_bits_hex"], "02")
        self.assertEqual(data["pulses"][0]["status"], "cellular_pulse_overlay")
        self.assertIsNone(doc["effect_receipt_sha256"])
        self.assertEqual(data["causers"], [])
        doc, data = self.run_report([effect(component=32), *calls(footstep())])
        self.assertEqual(doc["counts"]["rejected"], 0)
        self.assertEqual(doc["counts"]["effect_rejections"], 1)
        self.assertEqual(sum(doc["effect_rejection_reasons"].values()), 1)
        self.assertFalse(data["footsteps"][0]["prior_debuffs"])

    def test_staging_refuses_unmeasured_builds_existing_output_and_changed_input(self):
        root = self.tmp()
        source, dest = export(root, example(), version="14.00"), root / "out"
        self.assertRaises(WireError, app.extract, source, dest)
        self.assertFalse(dest.exists())
        root = self.tmp()
        source, dest = export(root, []), root / "out"
        original = app.report_hashes

        def change(stage, sources):
            data = original(stage, sources)
            with (source / "fields.parquet").open("ab") as output:
                output.write(b"changed")
            return data

        with patch.object(app, "report_hashes", change):
            self.assertRaisesRegex(ValueError, "input changed", app.extract, source, dest)
        self.assertFalse(dest.exists())
        self.assertFalse(list(root.glob(".cellular-*")))

    def test_cli_exit_includes_nested_and_top_level_rejections(self):
        for rows, expected in ((example(), 0), ([], 0), ([pulse() | {"bit_count": 0}], 1),
                               ([effect(component=32), pulse()], 1)):
            root = self.tmp()
            src = export(root, rows)
            args = ("--export-dir", str(src), "--out-dir", str(root / "out"))
            rc, _, _ = run_cli(app.main, *args)
            self.assertEqual(rc, expected)
            self.assertTrue((root / "out" / "receipt.json").is_file())
            self.assertEqual(run_cli(app.main, *args)[0], 1)

    def test_malformed_manifest_is_rejected(self):
        self.assert_rejects_bad_manifest(app.extract, export(self.tmp(), []))
