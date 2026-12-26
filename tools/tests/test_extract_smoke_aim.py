"""A complete synthetic report from state bits to a matched zone and optional snapshot."""
from __future__ import annotations

import json
import struct
from unittest.mock import patch

import pyarrow.parquet as pq

from support import TempDirTestCase, expected_source_hashes, read_parquet, run_cli
import test_ability_resources as gear
import test_combat_actors as people
import test_extract_ability_outcomes as views
from test_extract_aim_targets import load, write
import test_health_sources as heroes
import test_input_actions as buttons
import test_smoke_fields as f
from test_smoke_geometry import movement
from wire_fixtures import CHECKPOINT_FIELD_SCHEMA, FIELD_SCHEMA, field_row
import extract_smoke_aim as tool

MACHINE = 410
TOGGLE = 412
REGISTRY = {402: ("EquipmentCharge", 210), 404: ("Comp_Equippable_Charged", 210),
            MACHINE: ("EquippableStateMachine", 210), TOGGLE: ("TargetingToggle_StateMachine", 210),
            414: ("EquipDelayState", 210), 416: ("UnequipDelayState", 210), 418: ("TargetingToggle_WaitForUnequip", 210)}
PROJ, ZONE = 610, 620
ROUTES = {f.PC: {14: ("PlayerState", 3964024390), 11: ("Owner", 1022089157)},
          f.ITEM: {11: ("Owner", 1022089157)}, views.inv.INV: {7: ("ItemSlots", 2408533797)},
          buttons.tool.CONTROLLER: {0: (buttons.legacy.RPC, 1158893449)},
          buttons.tool.ARGUMENTS: {0: ("PlayerID", 2396673102), 1: ("InputEventData", 2690731358)}}


def item(row, t, p):
    return dict(row, actor_net_guid=210, channel_index=105, time_ms=t, packet_id=p)


def machine(t, p, target, component, when):
    raw = f.ref(20, 2, target, obj=component, g=f.MACHINE)
    clock = f.field(20, 4, struct.pack("<f", when), obj=component, g=f.MACHINE, value_f64=when)
    return [item(r, t, p) for r in (raw, clock)]


def flight(a, t, p, rows):
    return [dict(r, actor_net_guid=a, time_ms=t, packet_id=p, channel_index=a//2) for r in rows]


def sequence():
    records = [*views.game_rows(), *people.records()[:2], people.row(30, "PlayerId", 256),
               *views.health.inputs(), *views.inventory()]
    for r in records:
        if r["group_path"] == heroes.HERO:
            r["group_path"] = f.PC
        if r["group_path"] == heroes.ORB:
            r["group_path"] = f.ITEM
        if r["field_name"] == "ItemSlots":
            r.update(handle=7, compatible_checksum=2408533797)
    records.extend([item(gear.value(obj=402), 600, 12), *machine(700, 14, 414, MACHINE, 45.),
                    item(gear.value(gear.AIM, val=.1, obj=404), 710, 15)])
    records.extend(dict(r, actor_net_guid=2220, time_ms=1700, packet_id=29) for r in
                   buttons.call(buttons.select(5, early=True)))
    records.extend([*machine(1700, 32, 416, MACHINE, 46.), field_row(time_ms=1700, packet_id=32, field_name="gap"),
                    *machine(1700, 32, 418, TOGGLE, 46.), item(gear.value(val=0, obj=402), 1700, 32)])
    records.extend(flight(PROJ, 1700, 31, [f.ref(30, 11, 210), f.ref(30, 13, 20),
                                           f.motion(location=(-798, 3, 4), velocity=(3200, 0, 0), rotation=(0, 0, 0))]))
    stats = views.casts.fixture(subject=people.ONE, round_number=0, slot=5, player=90, cast_time=1.25,
                                xyz=(-798., 3., -72.))
    records.extend(dict(r, actor_net_guid=20, channel_index=3, time_ms=1725, packet_id=34) for r in stats)
    records.extend(flight(PROJ, 1950, 38, [f.field(30, 4, g=f.MISSILE+f.CNC),
                                          f.motion(location=(2, 3, 4), velocity=(0, 0, 0), rotation=(0, 0, 0))]))
    records.extend(flight(ZONE, 2942, 50, [f.ref(40, 11, PROJ), f.ref(40, 13, 20),
                                          f.motion(40, location=(2, 3, 4), velocity=(0, 0, 0), rotation=(0, 0, 0))]))
    return sorted(records, key=lambda r: (r["time_ms"], r["packet_id"]))


def fixture(root, rows):
    routes = views.merge(f.roster().declared, ROUTES, gear.DECLARED)
    src = views.fixture(root, rows, declared=routes, registry=REGISTRY)
    opened = read_parquet(src / "actors.parquet").to_pylist()
    for r in opened:
        if r["actor_net_guid"] == 20:
            r["class_path"] = f.PC
        if r["actor_net_guid"] == 210:
            r["class_path"] = f.ITEM
        r.update(spawn_x=0., spawn_y=0., spawn_z=0.)
    for a, path, t, p, x in ((PROJ, f.MISSILE, 1700, 31, -798.), (ZONE, f.ZONE, 2942, 50, 2.)):
        opened.append(dict(event="open", actor_net_guid=a, channel_index=a//2, class_path=path, time_ms=t,
                           packet_id=p, spawn_x=x, spawn_y=3., spawn_z=4.))
    write(src, "actors", opened)
    m = dict(movement(10, 1700), character_net_guid=20, pos_x=-798., pos_y=3., pos_z=-72.,
             vel_y=0., vel_z=0.)
    write(src, "movement", [m, dict(m, packet_id=90, time_ms=3700, timestamp=280, vel_y=140.)])
    return src


def snapshot(src, rows):
    shared = dict(checkpoint_index=0, checkpoint_id="saved")
    groups, fields, writes, registry = [], [], [], []
    for i, (g, obj) in enumerate(((gear.EQUIP, 402), (gear.AIM, 404))):
        prior = [r for r in rows if r["group_path"] == g][-1]
        writes.append(dict(prior, time_ms=1700, packet_id=1, channel_index=8, **shared))
        registry.append(dict(shared, net_guid=obj, path=REGISTRY[obj][0], outer_net_guid=210))
        groups.append(dict(shared, ordinal=i, group_path=g, path_name_index=i+4, declared_slots=11))
        for h, (name, crc) in gear.DECLARED[g].items():
            fields.append(dict(shared, group_ordinal=i, path_name_index=i+4, handle=h,
                               rendered_name=name, compatible_checksum=crc))
    write(src, "checkpoint_actors", [dict(heroes.OPEN[210], class_path=f.ITEM, time_ms=1700, channel_index=8,
                                          packet_id=1, **shared)])
    write(src, "checkpoint_net_guids", registry)
    write(src, "checkpoint_export_groups", groups)
    write(src, "checkpoint_export_fields", fields)
    write(src, "checkpoint_fields", writes, CHECKPOINT_FIELD_SCHEMA)


class SmokeReport(TempDirTestCase):
    def report(self, rows, *, saved=False, code=0):
        root = self.tmp()
        src, out = fixture(root, rows), root / "result"
        args = ["--export-dir", src, "--out-dir", out]
        if saved:
            snapshot(src, rows)
            args.append("--with-checkpoints")
        ret, stdout, stderr = run_cli(tool.main, *args)
        self.assertEqual((ret, stderr), (code, ""), stdout)
        r = json.loads((out / "receipt.json").read_bytes())
        self.assertEqual(list(map(json.loads, stdout.splitlines())), [r["counts"], r["rejection_reasons"]])
        self.assertEqual(r["counts"]["rejected"], sum(r["rejection_reasons"].values()))
        self.assertEqual(r["schema_version"], 1)
        self.assertEqual(r["replay_build"], people.BUILD)
        self.assertIs(r["with_checkpoints"], saved)
        self.assertEqual(r["input_sha256_before"], r["input_sha256_after"])
        expected = set(("manifest.json", "net_guids.parquet", "actors.parquet", "fields.parquet", "events.parquet",
                        "movement.parquet"))
        if saved:
            expected.update("checkpoint_"+k+".parquet" for k in
                            ("fields", "actors", "net_guids", "export_groups", "export_fields"))
        self.assertEqual(expected, set(r["input_sha256_after"]))
        self.assertEqual(r["resource_receipt_sha256"], views.sha((out / "resources" / "receipt.json").read_bytes()))
        self.assertEqual(r["windows_ms"], dict(shift=2000, control=64, spend=80, cast=750,
                                                zone=5000, open_delay=1000, open_tolerance=50))
        self.assertEqual(r["source_sha256"], expected_source_hashes(tool.__file__))
        self.assertTrue({"smoke_stream.py", "smoke_links.py", "smoke_steps.py", "smoke_inputs.py",
                         "smoke_flights.py", "smoke_aim.py", "extract_smoke_aim.py", "smoke_geometry.py",
                         "smoke_fields.py", "extract_input_actions.py", "input_event.py", "firing_motion.py",
                         "effect_casts.py", "extract_ability_resources.py", "wire_bits.py"} <= set(tool.SOURCES))
        self.assertEqual(set(r["output_sha256"]), {k+".ndjson" for k in
                         ("observations", "steps", "inputs", "states", "controls", "releases",
                          "aim", "projectiles", "zones", "paths", "shields")})
        for path in out.rglob("*"):
            if path.is_file():
                b = path.read_bytes()
                for account in (people.ONE, people.TWO):
                    self.assertNotIn(account.encode(), b)
                    self.assertNotIn(account.encode().hex().encode(), b)
                    self.assertNotIn(views.sha(account.encode()).encode(), b)
                if path.parent == out and path.suffix == ".ndjson":
                    self.assertEqual(r["output_sha256"][path.name], views.sha(b))
                    self.assertEqual(r["counts"][path.stem], len(b.splitlines()))
        return out, r["counts"], r["rejection_reasons"]

    def test_resource_scan_collects_smoke_and_controls_and_fallback_matches(self):
        rows = sequence()
        src = fixture(self.tmp(), rows)
        snapshot(src, rows)
        receipt, _ = self.assert_fields_passes_and_fallback(
            lambda source, out: tool.extract(source, out, with_checkpoints=True),
            src, (1, 2), (3, 2), limit="extract_smoke_aim.PENDING_LIMIT")
        self.assertGreater(receipt["counts"]["controller_calls"], 0)
        self.assertGreater(receipt["counts"]["observations"], 0)

    def test_end_to_end(self):
        rows = sequence()
        out, counts, reasons = self.report(rows, saved=True)
        self.assertEqual(reasons, {})
        for key in ("inputs", "paired", "spends", "unique_casts", "delayed_casts", "launches", "deployments",
                    "matched_points", "grid_matches", "flag_only_matches", "final_point_matches", "release_item",
                    "release_press", "releases", "projectiles", "zones", "flight_samples", "zone_samples",
                    "controller_calls", "snapshot_steps"):
            self.assertEqual(counts[key], 1, key)
        for key in ("matched_on_release", "shifted_casts", "shifted_release_press", "shield_calls",
                    "dismiss_calls", "reactivations", "null_owner_links", "spawn_only", "rejected"):
            self.assertEqual(counts[key], 0, key)
        q, = load(out, "releases")
        self.assertEqual((q["character_net_guid"], q["actor_net_guid"], q["cast_lag_ms"]), (20, 210, 25))
        self.assertEqual((q["projectile_net_guid"], q["zone_net_guid"]), (PROJ, ZONE))
        a, = load(out, "aim")
        self.assertEqual(a["target"]["point"], [2., 3., 4.])
        self.assertEqual(a["first_match_lag_ms"], 25)
        self.assertEqual(a["observed"]["prediction"]["angle_deg"], 0.)
        self.assertGreater(a["shifted"]["prediction"]["angle_deg"], 0.)
        self.assertEqual(a["prior_charge"]["step_difference"], 0)
        self.assertEqual([row["checkpoint_index"] for row in load(out, "steps")], [None, 0])
        for obs in load(out, "observations"):
            raw = rows[obs["physical_row_ordinal"]]["raw_bits"]
            self.assertEqual(obs["raw_bits_hex"], raw.hex() if raw is not None else None)

    def test_raw_motion_mismatch_prevents_all_links_but_keeps_the_source(self):
        rows = sequence()
        i = next(j for j, r in enumerate(rows) if r["field_name"] == f.MOTION)
        before = rows[i]["raw_bits"]
        rows[i]["raw_bits"] = bytes([before[0] ^ 1]) + before[1:]
        out, counts, reasons = self.report(rows, code=1)
        self.assertEqual(reasons, {"smoke_flags_or_padding": 1})
        self.assertEqual(counts["releases"], 0)
        self.assertGreater(counts["observations"], 10)
        self.assertTrue((out / "resources" / "receipt.json").is_file())
        bad, = [o for o in load(out, "observations") if o["status"] != "decoded"]
        self.assertEqual((bad["physical_row_ordinal"], bad["raw_bits_hex"]), (i, rows[i]["raw_bits"].hex()))

    def test_source_rejections_block_only_derived_links(self):
        for kind in ("control", "resource", "grid", "clock"):
            rows = sequence()
            if kind == "control":
                data = next(r for r in rows if r["field_name"] == buttons.legacy.EVENT_DATA)
                data["compatible_checksum"] ^= 1
            if kind == "resource":
                data = next(r for r in rows if r["field_name"] == "CurrentCharge")
                data["value_f64"] = .5
            if kind == "grid":
                data = next(r for r in rows if r["field_name"] == "CurrentCharge")
                data.update(value_f64=.5, raw_bits=struct.pack("<d", .5))
            if kind == "clock":
                rows = [r for r in rows if r["field_name"] != f.START or r["object_net_guid"] != TOGGLE]
            out, counts, reasons = self.report(rows, code=1)
            self.assertEqual(counts["releases"] + counts["aim"], 0)
            self.assertGreater(counts["observations"], 10)
            self.assertEqual(counts["input_rejected"], int(kind == "control"))
            self.assertEqual(counts["resource_rejected"], int(kind == "resource"))
            self.assertEqual(counts["states"] > 0, kind == "clock")
            if kind == "clock":
                self.assertEqual(reasons, {"smoke_state_clock": 1})
            if kind == "grid":
                self.assertEqual(reasons, {"smoke_charge_step": 1})
                bad, = load(out, "steps")
                self.assertIsNone(bad["coordinate"])

    def test_no_stop_or_zone_evidence_preserves_unpaired_launch(self):
        rows = [r for r in sequence() if r["field_name"] != f.STOP]
        out, counts, reasons = self.report(rows)
        self.assertFalse(reasons)
        self.assertEqual((counts["launches"], counts["deployments"], counts["matched_points"]), (1, 0, 0))
        self.assertIsNone(load(out, "aim")[0]["target"])
        self.assertIsNone(load(out, "projectiles")[0]["stop_ms"])
        self.assertEqual(counts["flight_samples"], 0)
        self.assertEqual(counts["snapshot_steps"], 0)
        self.assertEqual(counts["paths"], 3)

    def test_lost_or_replaced_inputs_cannot_publish(self):
        root = self.tmp()
        src, out = fixture(root, sequence()), root / "result"
        args = ["--export-dir", src, "--out-dir", out]
        path = src / "movement.parquet"
        original = tool.write

        def replace(export, stage, saved):
            doc = original(export, stage, saved)
            path.write_bytes(b"changed")
            return doc

        with patch.object(tool, "write", side_effect=replace):
            code, stdout, stderr = run_cli(tool.main, *args)
        self.assertEqual((code, stdout), (1, ""))
        self.assertIn("ValueError", stderr)
        self.assertFalse(out.exists())
        self.assertFalse(list(root.glob(".smoke-*")))
        path.unlink()
        self.assertEqual(run_cli(tool.main, *args)[0], 1)
        self.assertFalse(out.exists())
        out.mkdir()
        token = out / "sentinel"
        token.write_text("keep", encoding="utf-8")
        self.assertEqual(run_cli(tool.main, *args)[0], 1)
        self.assertEqual(token.read_text(encoding="utf-8"), "keep")
