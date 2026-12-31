"""Bundle v2 field shapes, upstream counts, event ordering, and safe replacement."""
from __future__ import annotations

import io
import json
import math
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import pyarrow as pa

from tests.support.evidence import actor, export, field, schema, write
from tests.support.firing import firing_export, samples
from tests.support.match import observed
from tests.support.valplay import CACHE, damage, direct_shot, rpc, tied
from vrfkit_tools.convert import _bundle_io, valplay, valplay_bundle, valplay_events, valplay_movement
from vrfkit_tools.parquet.bundle_shots import load_net_guids
from vrfkit_tools.wire import InputError


class Bundle(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve() / "input"
        self.out = self.root.parent / "bundle"

    def read(self, **options):
        tied(self.root, **options)
        return valplay_bundle(self.root, out=self.out)

    def lines(self, name="events"):
        return [json.loads(line) for line in (self.out / (name + ".ndjson")).read_bytes().splitlines()]

    def manifest(self):
        return json.loads((self.out / "manifest.json").read_bytes())

    def contents(self):
        return {path.name: path.read_bytes() for path in self.out.iterdir()}

    def test_ties_and_privacy(self):
        result = self.read()
        records = self.lines()
        self.assertEqual(len(records), result["events_written"])
        self.assertEqual([row["type"] for row in records[:6]],
                         ["actor_spawned", "export_group_received", "export_group_received",
                          "rpc_received", "rpc_received", "server_timeline_event"])
        self.assertEqual(records[0]["replication_class_path"], "/Test/Actor")
        self.assertEqual(records[0]["location"], dict(x=None, y=2, z=None))
        self.assertIsNone(records[0]["rotation"])
        self.assertEqual(records[1]["object_net_guid"], 4)
        self.assertEqual(records[2]["object_net_guid"], 22)
        self.assertEqual(records[1]["payload"], dict(Health=100, IsReady=True))
        self.assertEqual([r["payload"]["Value"] for r in records[3:5]], [42, 18])
        self.assertEqual(records[5]["payload_tag"], 2)
        self.assertEqual((records[-2]["word0"], records[-2]["word1"]), (4, 6))
        self.assertNotIn("payload_name", records[-2])
        self.assertEqual(records[-1]["type"], "actor_dormant")
        self.assertNotIn(b"excluded", b"".join(self.contents().values()))
        info = self.manifest()
        self.assertEqual(len(info["level_names_and_times"]), 2)
        self.assertEqual(info["adapter"]["field_rows_unresolved_class_net_cache"], 1)
        self.assertEqual(set(info["adapter"]["losses"]), set(valplay.LOSSES))
        self.assertEqual(result["tally"].total, 0)

    def test_split_batches_and_late_duplicate(self):
        self.read()
        expected = self.contents()
        for size in (1, 2, 4, 7):
            with patch.object(valplay_events, "FIELD_BATCH_ROWS", size), patch.object(valplay_movement, "BATCH_ROWS", size):
                valplay_bundle(self.root, out=self.out)
                self.assertEqual(self.contents(), expected)
        with patch.object(valplay_events, "FIELD_BATCH_ROWS", 1):
            result = self.read(shuffled=True)
            self.assertEqual(self.lines()[1]["payload"]["Health"], 90)
            self.assertEqual(result["tally"]["property_key_collisions"], 1)

    def test_movement_collapse_and_rounding(self):
        result = self.read()
        self.assertEqual(result["movement_written"], 2)
        first, last = self.lines("movement")
        self.assertEqual(first["shooter_character_net_guid"], 14)
        self.assertEqual(last["position"]["x"], 2382.2)
        self.assertEqual(last["yaw"], 0.10000000149011612)
        self.assertEqual(self.manifest()["adapter"]["movement_rows_read"], 3)

    def test_both_streams_use_exact_lf_bytes_on_every_platform(self):
        export(self.root, fields=[field("Speed", 100, 4, 2)], movement=samples()[:2])
        valplay_bundle(self.root, out=self.out)
        self.assertEqual(
            (self.out / "movement.ndjson").read_bytes(),
            b'{"time_ms":495,"shooter_character_net_guid":8,"position":{"x":0,"y":0,"z":-50},'
            b'"velocity":{"x":0,"y":0,"z":0},"yaw":0.0,"pitch":0.0}\n'
            b'{"time_ms":495,"shooter_character_net_guid":14,"position":{"x":250,"y":0,"z":-50},'
            b'"velocity":{"x":0,"y":0,"z":0},"yaw":0.0,"pitch":0.0}\n',
        )
        self.assertEqual(
            (self.out / "events.ndjson").read_bytes(),
            b'{"type":"export_group_received","time_ms":100,"export_group_path":"/Test",'
            b'"actor_net_guid":4,"object_net_guid":4,"payload":{"Speed":2}}\n',
        )

    def test_movement_gathers_only_final_rows_before_numpy_conversion(self):
        move = samples()[0]
        for shuffled in (False, True):
            rows = [dict(move, packet_id=i // 12, character_net_guid=i % 7 + 1, pos_x=i + 0.25)
                    for i in range(24)]
            rows[0]["pos_z"] = math.inf
            rows[12]["yaw"] = math.nan
            rows[-1]["vel_y"] = -math.inf
            if shuffled:
                rows = [item for pair in zip(rows[:12], rows[12:], strict=True) for item in pair]
            last = {(row["packet_id"], row["character_net_guid"]): i for i, row in enumerate(rows)}
            survivors = [rows[i] for i in sorted(last.values())]
            self.read(movement=survivors)
            expected = (self.out / "movement.ndjson").read_bytes()
            with self.subTest(shuffled=shuffled), patch.object(valplay_movement, "BATCH_ROWS", 6), \
                    patch.object(valplay_movement, "TOKEN_ROWS", 3), \
                    patch.object(valplay_movement, "plain", wraps=valplay_movement.plain) as convert:
                result = self.read(movement=rows)
                self.assertEqual((self.out / "movement.ndjson").read_bytes(), expected)
                self.assertEqual(result["movement_written"], 14)
                self.assertEqual(result["tally"]["non_finite_movement_rows"], 1)
                lengths = [len(call.args[0]) for call in convert.call_args_list]
                self.assertEqual(sum(lengths), 8 * len(survivors))
                self.assertLessEqual(max(lengths), 3)

    def test_movement_checks_discarded_rows_and_source_types_before_writing(self):
        move = samples()[0]
        table = pa.Table.from_pylist([move, move])
        slot = table.schema.get_field_index("pitch")
        for invalid in (pa.array([None, 0.0]), pa.array([0, 1]), pa.array(["bad", "data"])):
            output = io.BytesIO()
            with self.subTest(kind=invalid.type), self.assertRaises(InputError):
                valplay_movement.write_window(table.set_column(slot, "pitch", invalid), output)
            self.assertEqual(output.getvalue(), b"")

    def test_grid_tokens_cross_chunk_tails_and_share_dictionaries_without_mixing_axes(self):
        move = samples()[0]
        rows = [dict(move, packet_id=i // 2, time_ms=i, vel_x=2.5, vel_y=-1.5, vel_z=0.,
                     yaw=90., pitch=180.) for i in range(2062)]
        table = pa.Table.from_pylist(rows, schema=schema("movement"))
        chunked = pa.Table.from_batches(table.to_batches(max_chunksize=97))
        control, output = io.BytesIO(), io.BytesIO()
        # Small blocks render each axis independently without the shared grids.
        with patch.object(valplay_movement, "TOKEN_ROWS", 128):
            valplay_movement.write_window(table.take(pa.array(range(1, len(rows), 2))), control)
        with patch.object(valplay_movement, "TOKEN_ROWS", 600), \
                patch.object(valplay_movement, "plain", wraps=valplay_movement.plain) as convert:
            self.assertEqual(valplay_movement.write_window(chunked, output), (1031, 0))
        self.assertEqual([len(call.args[0]) for call in convert.call_args_list], [600] * 8 + [431] * 8)
        self.assertEqual(output.getvalue(), control.getvalue())

    def test_movement_late_duplicates_cross_token_blocks(self):
        rows = samples()
        rows[0].update(pos_x=math.inf)
        rows[1].update(yaw=-0.0)
        rows.append(dict(rows[0], pos_x=3.25))
        self.read(movement=rows)
        expected = self.contents()
        with patch.object(valplay_movement, "TOKEN_ROWS", 4), patch.object(valplay_movement, "BLOCK_ROWS", 3), \
                patch.object(valplay_movement, "BATCH_ROWS", 2):
            report = valplay_bundle(self.root, out=self.out)
        self.assertEqual(self.contents(), expected)
        self.assertEqual(report["movement_written"], 6)
        self.assertEqual(report["tally"]["non_finite_movement_rows"], 0)
        movement = self.lines("movement")
        self.assertEqual(math.copysign(1, movement[0]["yaw"]), -1)
        self.assertEqual(movement[-1]["position"]["x"], 3.25)

    def test_absent_and_inconsistent_counts(self):
        info = dict(quality=dict(net_guid_rows=1, movement_rows=True))
        result = self.read(metadata=info)
        checks = self.manifest()["adapter"]["upstream_row_counts"]
        self.assertFalse(checks["movement_rows"]["agrees"])
        self.assertIsNone(checks["event_rows"]["agrees"])
        self.assertEqual(result["tally"]["upstream_row_count_disagreement"], 2)
        self.read(metadata=dict(quality=None))
        self.assertIsNone(self.manifest()["quality"])

    def test_empty_bundle(self):
        export(self.root)
        result = valplay_bundle(self.root, output_dir=self.out)
        self.assertEqual(set(self.contents()), set(_bundle_io.FILES))
        self.assertEqual(result["events_written"], 0)
        self.assertEqual(result["movement_written"], 0)
        self.assertEqual(result["tally"].total, 0)
        self.assertFalse(self.contents()["events.ndjson"])

    def test_server_event_words_are_selected_independently(self):
        events = [observed("spikePlanted", 150, 6, word0=4, word1=12), observed("roundStarted", 150, 7, time2=151),
                  observed("characterDeath", 600, 4, 8, group_alias="excluded")]
        events[2].update(group="unrecognized")
        self.read(events=events)
        rows = [r for r in self.lines() if r["type"] == "server_timeline_event"]
        self.assertEqual(len(rows), 3)
        self.assertNotIn("word0", rows[0])
        self.assertNotIn("payload_tag", rows[1])
        self.assertEqual(rows[1]["word0"], 7)
        self.assertTrue(set(rows[2]).isdisjoint({"payload_tag", "payload_seconds", "payload_name", "word0", "word1"}))

    def test_unknown_lifecycle_and_regression(self):
        self.read()
        write(self.root, "actors", [actor(4, "/Test", time=100), actor(4, None, 10, "other", packet_id=400)])
        report = valplay_bundle(self.root, out=self.out)
        self.assertEqual(self.lines()[-1]["type"], "actor_lifecycle_unknown")
        self.assertEqual(report["tally"]["unknown_actor_lifecycle_events"], 1)
        self.assertEqual(report["tally"]["events_time_ms_regressions"], 1)

    def test_partial_shot_and_damage(self):
        report = self.read(props=direct_shot(origin=(1, 2, 3)) + damage())
        rows = self.lines()
        at = next(i for i, r in enumerate(rows) if r["type"] == "valorant_shot_received")
        shot = rows[at]["shot"]
        self.assertEqual(shot["location"], dict(x=1, y=2, z=3))
        self.assertEqual(shot["rotation"], dict(pitch=0, yaw=0, roll=0))
        self.assertEqual(shot["alliance_filter"], "alliance_any")
        self.assertEqual(rows[at + 1]["type"], "rpc_received")
        self.assertIn("Data", rows[at + 1]["payload"]["248"])
        hit = rows[at + 2]["payload"]
        self.assertEqual(hit["EquippableUsed"]["NetGuid"], 18)
        self.assertEqual(hit["DamageOrigin"], dict(x=2, y=3, z=4))
        self.assertEqual(hit["RegionalDamage"], "regional_damage__headshot")
        self.assertTrue(hit["DamageKilledTarget"])
        self.assertIsNone(hit["DamagedBone"])
        self.assertEqual(hit["LifeChangeEvents"]["TypeName"], "LifeChangeEvents")
        self.assertEqual(report["tally"]["empty_gameplay_tag_table"], 1)
        self.assertEqual(report["tally"]["damaged_bone_undecoded"], 1)

    def test_firing_state_join(self):
        firing_export(self.root, fields=direct_shot(count=2), state="ZoomedFiringState")
        valplay_bundle(self.root, out=self.out)
        shot, = [r["shot"] for r in self.lines() if r["type"] == "valorant_shot_received"]
        self.assertEqual(shot["fire_mode"], "alternate")
        self.assertEqual(shot["num_projectiles"], 2)
        self.assertEqual(len(shot["attack_vectors"]), 2)
        self.assertEqual(shot["equippable"]["net_guid"], 10)
        self.assertEqual(shot["ammo_remaining"], 8)
        self.assertEqual(shot["firing_player_state"], 6)

    def test_missing_blobs_and_unnamed_calls(self):
        rows = [rpc("Data[0].Field", 3), field(None, 100, 4, group=CACHE, handle=30),
                field("RoundInfos[0].Money", 100, 4, 0), field(None, 100, 4), field("empty", 100, 4)]
        report = self.read(props=rows)
        for key, expected in {"raw_blobs_unavailable": 2, "unnamed_rpc_invocations": 1, "unnamed_rpc_rows": 1,
                              "empty_property_rows": 1, "unnamed_property_rows": 1}.items():
            self.assertEqual(report["tally"][key], expected)

    def test_nonfinite_loss_is_explicit_and_counts_survivors_only(self):
        move = samples()[0]
        report = self.read(props=[field("Sentinel", 180, 4, math.inf), field("Literal", 180, 4, "NaN")],
                           movement=[dict(move, pos_z=math.nan), move, dict(move, packet_id=501, pos_y=math.nan, yaw=math.inf)])
        self.assertEqual(report["tally"]["non_finite_event_values"], 1)
        self.assertEqual(report["tally"]["non_finite_movement_rows"], 1)

    def test_single_numeric_fields_and_bare_calls_preserve_exact_json_and_losses(self):
        key = 'Quoted"\\\n\u2603'
        numbers = (2**63 - 1, -0.0, 1.25e-18, math.inf)
        rows = [field(key, 120 + i, 4, value) for i, value in enumerate(numbers)]
        rows.extend([
            field(key, 130, 4, group=CACHE),
            field(key, 131, 4, group=CACHE, object_net_guid=8),
            field(key, 132, 4, 0, group=CACHE),
            field(key, 133, 4, group=CACHE, bits=(b"\x01", 1)),
            rpc("Missing", time=134),
        ])
        result = self.read(props=rows, events=[])
        lines = (self.out / "events.ndjson").read_bytes().splitlines()
        records = [json.loads(line) for line in lines]
        for line, record in zip(lines, records, strict=True):
            self.assertEqual(line, json.dumps(record, separators=(",", ":")).encode())
        values = [r["payload"][key] for r in records if r["type"] == "export_group_received"]
        self.assertEqual(tuple(values), numbers)
        self.assertEqual(math.copysign(1, values[1]), -1)
        calls = [r for r in records if r["type"] == "rpc_received"]
        self.assertEqual([r["function_name"] for r in calls], [key] * 4 + ["Notify"])
        self.assertEqual([r["object_net_guid"] for r in calls[:2]], [None, 8])
        self.assertEqual([r["payload"] for r in calls],
                         [None, None, {key: 0}, {key: {"BitCount": 1, "Data": "AQ=="}}, None])
        self.assertEqual(result["tally"]["non_finite_event_values"], 1)
        self.assertEqual(result["tally"]["empty_rpc_parameters"], 1)

    def test_last_guid_write_clears_labels_and_parents_across_batches(self):
        root = tied(self.root)
        write(root, "net_guids", [
            dict(net_guid=2, path="First", outer_net_guid=4),
            dict(net_guid=4, path="Second", outer_net_guid=6),
            dict(net_guid=2, path=None, outer_net_guid=8),
            dict(net_guid=4, path="Last", outer_net_guid=None),
        ], chunk=1)
        self.assertEqual(load_net_guids(root), ({2: 8}, {4: "Last"}, 4))

    def test_strict_replicated_json(self):
        for value in ('{"n":1,"n":2}', '{"n":NaN}', "[0]"):
            with self.assertRaises(InputError):
                self.read(props=[field("ReplicatedMovement", 100, 4, value)])
            self.assertFalse(self.out.exists())

    def test_refuse_unrelated_bundle_or_extra_file(self):
        self.read()
        before = self.contents()
        with self.assertRaises(InputError):
            self.read(metadata=dict(guid=[4, 3, 2, 1]))
        self.assertEqual(self.contents(), before)
        (self.out / "other").write_bytes(b"do not replace")
        with self.assertRaises(InputError):
            self.read()
        self.assertEqual((self.out / "other").read_bytes(), b"do not replace")

    def test_failed_publication_recovers_previous_bundle(self):
        self.read()
        previous = self.contents()
        rename = os.replace

        def fail(source, dest):
            if Path(source).name == "new":
                raise OSError("simulated publication failure")
            rename(source, dest)

        with patch.object(os, "replace", fail), self.assertRaises(OSError):
            self.read(shuffled=True)
        self.assertEqual(self.contents(), previous)
        self.assertFalse(list(self.out.parent.glob(".bundle.*")))

    def test_changed_inputs_and_dirty_output_block_commit(self):
        self.read()
        before = self.contents()
        convert = valplay._convert

        def interrupted(*args):
            result = convert(*args)
            (self.root / "events.parquet").touch()
            (self.root / "events.parquet").write_bytes(b"changed")
            return result

        with patch.object(valplay, "_convert", interrupted), self.assertRaises(InputError):
            self.read(shuffled=True)
        self.assertEqual(self.contents(), before)
        for dest in (self.root, self.root.parent, self.root / "nested"):
            with self.assertRaises(InputError):
                valplay_bundle(self.root, out=dest)

    def test_bad_manifest_or_missing_table(self):
        for bad in ([1, 0], [0, 1, True, 3], [1, 2, 3, -1]):
            with self.assertRaises(InputError):
                self.read(metadata={"guid": bad})
        tied(self.root)
        (self.root / "movement.parquet").unlink()
        with self.assertRaises(InputError):
            valplay_bundle(self.root, out=self.out)
        self.assertFalse(self.out.exists())
