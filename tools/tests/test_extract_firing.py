"""Location plays, firing state, input and point damage on the same synthetic tick."""
from __future__ import annotations

import hashlib
import json
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, expected_source_hashes, run_cli
import test_combat_actors as a
import test_continuous_effects as e
import test_damage_calls as d
from test_extract_combat import call, fixture as export, load, source
import test_firing_motion as motion
import test_input_actions as inp
import test_location_effects as loc
from wire_fixtures import field_row
import domain_report
import extract_firing as tool


def button(code, down=True, tm=100, pk=14, pid=256):
    return [dict(r, actor_net_guid=10, channel_index=2, time_ms=tm, packet_id=pk)
            for r in inp.call(inp.timed(code, down, 6.015625), pid)]


def shot(**kwargs):
    return [dict(r, packet_id=12) for r in loc.rows(**kwargs)]


def begin():
    # The generic inventory fixture puts the gun on channel 4. Here the
    # gun actor uses channel 5 and its owner's player state uses channel 4.
    before = [r if r["actor_net_guid"] == 20 else dict(r, channel_index=5) for r in e.begin()]
    return [*source(), a.row(30, "PlayerId", 256), *before, *button(1, False, 70, 7),
            *button(2, True, 75, 8), field_row()]


def end():
    return [dict(e.enter(), channel_index=5, packet_id=13),
            dict(e.put(e.AMMO, 1, 100, 13, obj=72), channel_index=5), *button(0),
            *[dict(r, packet_id=16) for r in loc.rows(stop=True)], *button(1, tm=2100, pk=220)]


def records():
    return [*begin(), *call(), *shot(amount=1, count=3), *end()]


def fixture(root, fields=None, *, profiles=None, moves=None, alternate=False, smoke=False):
    profiles = profiles or a.declarations() | e.EQUIPMENT | d.decl() | loc.declared()
    profiles[loc.TAGS].update(d.decl()[loc.TAGS])
    controller = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C_ClassNetCache"
    arguments = "/Script/ShooterGame.ReplayPlayerController:ClientReplayReceiveInputEventProcessingCapture"
    profiles[controller] = {0: ("ClientReplayReceiveInputEventProcessingCapture", 1158893449)}
    profiles[arguments] = {0: ("PlayerID", 2396673102), 1: ("InputEventData", 2690731358)}
    lives = [loc.actors()[0], loc.actors()[-1]]
    registry = e.MORE | loc.REGISTRY
    if smoke:
        lives.append(d.opening(330, 42, d.SMOKE))
        registry.update(d.smoke_registry(d.MORTAR))
        registry[332] = "DamageHandlerComponent", 330
    if alternate:
        path = "/Game/Equippables/Guns/Shotguns/PumpShotgun/"
        lives[-1]["class_path"] = path + "PumpShotgun.PumpShotgun_C"
        registry.update({41: ("FXC_PumpShotgun_Alternate_Fire_C", 43), 43: (path + "FXC_PumpShotgun_Alternate_Fire", None),
                         62: ("FiringStateAirBurst", 60), 115: ("DmgType_PumpShotgun_C", 117),
                         117: (path + "DmgType_PumpShotgun", None)})
    classes = {a.PC: loc.PC, e.GUN: lives[1]["class_path"]}
    actors = [dict(r, class_path=classes.get(r["class_path"], r["class_path"])) for r in a.ACTORS]
    fields = [dict(r, group_path=classes.get(r["group_path"], r["group_path"]))
              for r in (records() if fields is None else fields)]
    src = export(root, fields, extra=lives, registry=registry, actors=actors,
                 declarations={classes.get(k, k): v for k, v in profiles.items()})
    if smoke:
        meta = src / "manifest.json"
        meta.write_text(json.dumps(dict(json.loads(meta.read_bytes()), replay_build=d.BUILD)), encoding="utf-8")
    if moves is None:
        moves = motion.records()
        moves[1].update(pos_x=11.25, pos_y=-15.5, pos_z=0.)
        moves[4]["packet_id"] = 17
    pq.write_table(pa.Table.from_pylist(moves), src / "movement.parquet", row_group_size=2)
    return src


class ExportTests(TempDirTestCase):
    def run_export(self, *args, code=0, **opts):
        root = self.tmp()
        src, out = fixture(root, *args, **opts), root / "result"
        result, stdout, stderr = run_cli(tool.main, "--export-dir", src, "--out-dir", out)
        self.assertEqual((result, stderr), (code, ""))
        meta = json.loads((out / "receipt.json").read_text(encoding="utf-8"))
        self.assertEqual([meta["counts"], meta["rejection_reasons"]], list(map(json.loads, stdout.splitlines())))
        self.assertEqual(meta["input_sha256_before"], meta["input_sha256_after"])
        for key in tool.INPUTS:
            self.assertEqual(meta["input_sha256_after"][key], hashlib.sha256((src / key).read_bytes()).hexdigest())
        self.assertIn("export_scan.py", meta["source_sha256"])
        self.assertEqual(meta["source_sha256"], expected_source_hashes(tool.__file__))
        for name in tool.OUTPUTS:
            file = out / (name + ".ndjson")
            raw = file.read_bytes()
            self.assertEqual(len(raw.splitlines()), meta["counts"][name])
            self.assertEqual(hashlib.sha256(raw).hexdigest(), meta["output_sha256"][file.name])
        return out, meta["counts"]

    def test_commands_damage_shots_and_independent_observations(self):
        out, c = self.run_export()
        self.assertEqual((c["location_plays"], c["location_stops"], c["shots"], c["other_plays"]), (1, 1, 1, 0))
        self.assertEqual((c["button_edges"], c["body_edges"], c["input_calls"]), (3, 3, 4))
        self.assertEqual(c["command_rows"], len(shot()) + len(loc.rows(stop=True)))
        self.assertEqual((c["damage_rows"], c["damage"], c["points"], c["projectiles"]), (len(call()), 1, 1, 3))
        self.assertEqual(c["rejected"], 0)
        for key in ("body", "owner", "held", "all_reciprocal", "same_tick_state", "ammo_reported", "ammo_agrees",
                    "same_tick_press", "plus_2s_press", "movement_brackets", "near_previous", "plus_2s_samples",
                    "linked_projectiles", "with_damage", "points_with_candidates", "unique_direct",
                    "unique_intersecting", "damage_intersecting", "burst_number"):
            self.assertEqual(c[key], 1, key)
        for key in ("near_plus_2s", "previous_press", "burst_agrees", "ammo_omitted_then_zero", "multiple_hits",
                    "with_airburst_damage", "zero_direction", "saturated_direction", "ambiguous_direct", "airburst"):
            self.assertEqual(c[key], 0, key)
        command, stop = load(out, "commands")
        self.assertEqual((command["event"]["function"], stop["event"]["function"]), (loc.PLAY, loc.STOP))
        for entry in (command, stop):
            start = entry["first_row_ordinal"]
            raw = records()[start:entry["last_row_ordinal"] + 1]
            self.assertEqual([w["raw_bits_hex"] for w in entry["windows"]], [r["raw_bits"].hex() for r in raw])
        row, = load(out, "shots")
        self.assertEqual(row["first_row_ordinal"], len(begin()) + len(call()))
        self.assertEqual(row["firing"], command["event"]["firing"])
        damage, = load(out, "damage")
        raw = [r["raw_bits"].hex() for r in call() if "[" not in r["field_name"]]
        self.assertEqual([w["raw_bits_hex"] for w in damage["windows"]], raw)
        self.assertEqual(row["equipment"]["magazine"]["decrease"], 1)
        point, = load(out, "points")
        self.assertEqual(point["damage_row_ordinal"], len(begin()))
        self.assertEqual(point["candidates"][0]["shot_row_ordinal"], row["first_row_ordinal"])
        self.assertTrue(point["candidates"][0]["damage_before_play"])
        self.assertEqual(point["motion"]["shooter"]["previous"]["movement_row_ordinal"], 1)
        self.assertEqual(row["projectiles"][0]["direct"], [{"damage_row_ordinal": len(begin()), "unique": True}])
        self.assertEqual(row["projectiles"][1]["direct"], [])
        trigger, = row["buttons"]["primary"]["same_tick"]
        self.assertFalse(trigger["before_play"])
        self.assertEqual(trigger["input_minus_previous_ticks"], 0.)
        self.assertEqual(row["motion"]["previous"]["height_cm"], 76.)

    def test_one_vector_can_match_two_hits_or_have_a_competing_play(self):
        src = [*begin(), *call(), *call(), *shot()]
        out, c = self.run_export(src)
        self.assertEqual((c["multiple_hits"], c["unique_direct"], c["with_damage"]), (1, 2, 1))
        self.assertEqual(len(load(out, "shots")[0]["projectiles"][0]["direct"]), 2)
        out, c = self.run_export(src + shot(ident=89))
        self.assertEqual((c["ambiguous_direct"], c["unique_direct"], c["unique_intersecting"]), (2, 0, 0))
        self.assertEqual(c["multiple_hits"], 2)
        for entry in load(out, "shots"):
            self.assertFalse(entry["projectiles"][0]["direct"][0]["unique"])

    def test_nonfiring_and_base_calls_are_not_point_matches(self):
        out, c = self.run_export([*begin(), *shot(fire=False), *call(fn=d.DIRECT), *end()])
        self.assertEqual((c["location_plays"], c["other_plays"], c["damage"], c["points"], c["shots"]), (1, 1, 1, 0, 0))
        self.assertEqual(load(out, "damage")[0]["function"], d.DIRECT)
        self.assertIsNone(load(out, "commands")[0]["event"]["firing"])

    def test_unmeasured_numeric_tag_is_retained_without_a_shot_or_damage_join(self):
        out, c = self.run_export([*begin(), *call(), *shot(amount=100), *end()], code=1)
        self.assertEqual((c["parsed_commands"], c["measured_commands"], c["verified_commands"]), (2, 1, 1))
        self.assertEqual((c["shots"], c["location_plays"], c["location_stops"], c["unique_direct"]), (0, 0, 1, 0))
        command, stop = load(out, "commands")
        self.assertEqual(command["event"]["floats"]["FiringState.AmmoRemaining"], 100)
        self.assertEqual(command["profile_status"], "location_firing_range")
        self.assertIsNone(command["actor_status"])
        self.assertEqual(stop["actor_status"], "verified")

    def test_separate_launch_and_impact_direction(self):
        hit = call()
        d.put(hit, "DamageOrigin", d.qvec(76125, -1550, 7600, 18))
        d.put(hit, "DamageDirection", (d.normal(32767, 1, 0), 48))
        out, c = self.run_export([*source(), *hit, *shot()], alternate=True)
        self.assertEqual((c["airburst"], c["airburst_type_agrees"], c["with_airburst_damage"], c["with_damage"]),
                         (1, 1, 1, 1))
        self.assertEqual((c["linked_projectiles"], c["unique_direct"]), (0, 0))
        record, = load(out, "shots")
        self.assertEqual(record["airburst"], [{"damage_row_ordinal": len(source()), "unique": True}])

    def test_number_and_missing_magazine_value(self):
        early = shot(ident=1)
        loc.put(early, "FloatValues", loc.values(7, [(200, 1), (201, 1), (202, -2)]))
        late = shot(ident=2)
        loc.put(late, "FloatValues", loc.values(7, [(200, 1), (205, 1), (202, 9)]))
        used = dict(e.put(e.AMMO, 0, 160, 19, obj=72), channel_index=5)
        bag = begin() + button(1, tm=90, pk=8) + early + [dict(r, time_ms=160, packet_id=18) for r in late]
        out, c = self.run_export([*bag, used])
        self.assertEqual((c["ammo_reported"], c["ammo_omitted_then_zero"], c["burst_number"], c["burst_agrees"]),
                         (1, 1, 1, 1))
        self.assertEqual(c["previous_press"], 2)
        first, second = load(out, "shots")
        self.assertIsNone(second["firing"]["ammo_remaining"])
        self.assertEqual(second["burst"]["previous_shot_row_ordinal"], first["first_row_ordinal"])

    def test_duplicate_input_identity_errors_are_reported_separately(self):
        src = records()
        next(r for r in src if r["field_name"] == "SpawnedCharacter")["handle"] = 199
        out, c = self.run_export(src, code=1)
        self.assertEqual((c["input_state_errors"], c["rejected"], c["all_reciprocal"]), (1, 1, 0))
        self.assertEqual((c["button_edges"], c["body_edges"]), (3, 0))
        reasons = json.loads((out / "receipt.json").read_bytes())["rejection_reasons"]
        self.assertEqual(reasons["input_state_spawn_identity"], 1)

    def test_unresolved_damage_and_unmatched_shots_survive(self):
        shifted = [dict(r, time_ms=2100, packet_id=200) for r in shot()]
        out, c = self.run_export([*begin(), *call(), *shifted])
        self.assertEqual((c["plus_2s_candidates"], c["plus_2s_matches"], c["unique_direct"]), (1, 1, 0))
        item, = load(out, "points")
        self.assertEqual(item["candidates"], [])
        self.assertEqual(c["with_damage"], 0)
        out, c = self.run_export([*call(), *shot(), *source()])
        self.assertEqual((c["all_reciprocal"], c["unique_direct"]), (0, 1))
        self.assertIsNone(load(out, "shots")[0]["buttons"])

    def test_identical_ray_from_another_pawn_is_only_a_control(self):
        other = shot()
        loc.put(other, "ObjectValues", loc.values(15, [(206, 62), (207, 90), (300, 80)]))
        hit = call()
        d.put(hit, "DamageDirection", (d.normal(0, 0, 0), 48))
        out, c = self.run_export([*begin(), *call(), *hit, *other])
        self.assertEqual((c["other_shooter_candidates"], c["other_shooter_matches"], c["zero_direction"]), (2, 1, 1))
        self.assertEqual((c["owner"], c["held"], c["body"], c["all_reciprocal"]), (0, 0, 1, 0))
        self.assertEqual((c["unique_direct"], c["points_with_candidates"]), (0, 0))
        self.assertEqual(load(out, "points")[0]["other_shooter"]["direct_matches"], [len(begin()) + 2 * len(hit)])

    def test_saturated_smoke_hit_keeps_wire_and_marks_no_distance(self):
        rows = [dict(r, channel_index=42, actor_net_guid=330, object_net_guid=332) for r in d.smoke_hit()]
        out, c = self.run_export(rows, smoke=True)
        self.assertEqual((c["points"], c["saturated_direction"], c["zero_direction"]), (1, 1, 0))
        self.assertEqual((c["unique_direct"], c["damage_intersecting"]), (0, 0))
        point, = load(out, "points")
        self.assertTrue(point["saturated_direction"])
        self.assertIsNone(point["damage_distance_cm"])
        event, = load(out, "damage")
        direction = d.get(rows, "DamageDirection")
        win, = (w for w in event["windows"] if w["name"] == "DamageDirection")
        self.assertEqual(win["raw_bits_hex"], direction["raw_bits"].hex())
        self.assertEqual(event["parameters"]["DamageDirection"], [-32768/32767, -32768/32767, 1.])

    def test_corrupt_children_never_supply_a_join(self):
        src = records()
        loc.get(src[len(begin()):], "VectorValues")["compatible_checksum"] ^= 1
        d.get(src[len(begin()):], "DamageDirection")["bit_count"] -= 1
        next(r for r in src if (r["field_name"] or "").endswith(".InputEventData"))["raw_bits"] = bytes(8)
        out, c = self.run_export(src, code=1)
        self.assertEqual((c["rejected"], c["points"], c["shots"], c["location_stops"]), (3, 0, 0, 1))
        err, ok = load(out, "commands")
        self.assertIsNone(err["event"])
        self.assertEqual(len(err["windows"]), len(shot()))
        self.assertIsNotNone(ok["event"])
        self.assertIsNone(load(out, "damage")[0]["parameters"])
        self.assertEqual(load(out, "buttons")[0]["data_parameter"]["raw_bits_hex"], bytes(8).hex())

    def test_interrupted_headers_and_split_play_are_accounted_for(self):
        rows = shot()
        wrong = [dict(r, group_path="wrong") for r in rows]
        missing = [dict(r, field_name="other") for r in rows]
        out, c = self.run_export(wrong + missing + rows[:3] + [field_row()] + rows[3:], code=1)
        self.assertEqual((c["rejected"], c["shots"], c["command_rows"]), (4, 0, 3 * len(rows)))
        self.assertEqual(sum(len(r["windows"]) for r in load(out, "commands")), c["command_rows"])

    def test_errors_do_not_disclose_input_path_or_replace_a_result(self):
        root = self.tmp()
        src = fixture(root)
        for dest in (src, src / "nested", root):
            code, text, stderr = run_cli(tool.main, "--export-dir", src, "--out-dir", dest)
            self.assertEqual((code, text), (1, ""))
            self.assertNotIn(str(src), stderr)
        self.assertFalse(list(root.glob(".firing-*")))

    def test_one_fields_scan_and_cap_fallback_match(self):
        self.assert_fields_passes_and_fallback(tool.extract, fixture(self.tmp()), 1, 2)

    def test_failed_history_or_button_write_closes_the_reader(self):
        src = fixture(self.tmp())
        for name in ("history.ndjson", "buttons.ndjson"):
            with self.subTest(name=name), self.assert_failed_write_closes_readers(domain_report, name) as out:
                tool.extract(src, out)


if __name__ == "__main__":
    unittest.main()
