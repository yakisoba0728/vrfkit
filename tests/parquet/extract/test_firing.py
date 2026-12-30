"""The shot join retains repeated hits, ambiguous projectiles and negative controls."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import pyarrow as pa
import pyarrow.compute as pc

from tests.support.evidence import Window, export, field, write
from tests.support.firing import (AMMO, BUCKY, STATE, button, calls, command, firing_export, gear,
                                  point, samples)
from tests.support.isolated import invoke, read_stream, receipt
from vrfkit_tools.extract import firing, write_view
from vrfkit_tools.parquet import Export, firing_motion
from vrfkit_tools.parquet.firing_geometry import interval
from vrfkit_tools.wire import InputError


class FiringTests(unittest.TestCase):
    def setUp(self):
        d = TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.root = Path(d.name).resolve() / "input"

    def read(self, *parts, **options):
        if parts:
            options["fields"] = [row for part in parts for row in part]
        return firing.build(Export.open(firing_export(self.root, **options)))

    def test_motion_reuses_shot_direction_only_with_samples(self):
        motion = firing_motion.Motion(pa.Table.from_pylist(samples()))
        shot = dict(firing={"character_net_guid": 8}, time_ms=500, packet_id=500,
                    movement_time=.5, position=(0., 0., 0.))
        with patch.object(firing_motion, "_forward", wraps=firing_motion._forward) as forward:
            view = motion.shot(dict(shot, rotation=(0., 90., 0.)))
            for key in ("previous", "next", "plus_2s"):
                self.assertEqual(view[key]["view_error_degrees"], 90.)
            self.assertEqual(forward.call_count, 4)
            missing = motion.shot(dict(shot, firing={"character_net_guid": 42}))
            self.assertTrue(all(missing[k] is None for k in ("previous", "next", "plus_2s")))
            self.assertEqual(forward.call_count, 4)

    def test_control_uses_time_even_when_packet_order_disagrees_and_refuses_ties(self):
        rows = samples()
        for when, ordinal in ((506, 2), (485, 0), (495, None)):
            with self.subTest(time=when):
                rows[2]["time_ms"] = when
                motion = firing_motion.Motion(pa.Table.from_pylist(rows))
                sample = motion.control(8, 510)
                self.assertEqual(sample and sample["physical_row_ordinal"], ordinal)

    def test_dictionary_mask_preserves_name_and_slot_conflicts(self):
        select = firing._probe()
        groups = [firing.location.CNC, firing.damage_calls.CNC, "elsewhere", "elsewhere",
                  firing.context.MACHINE, firing.context.AMMO, firing.context.AMMO, "elsewhere"]
        names = [None, "unknown", firing.damage_calls.POINT + ".DamageTaken", "Owner",
                 firing.context.STATE, firing.context.AMOUNT, firing.context.STATE, None]
        slots = [2, 1, 99, 99, 2, 2, 2, None]
        for step in (1, -1):
            arrays = [pa.array(groups[::step]), pa.array(names[::step]), pa.array(slots[::step], pa.uint32())]
            expected = list(range(6)) if step > 0 else list(range(2, 8))
            for encoded in (False, True):
                data = [c.dictionary_encode() if encoded and pa.types.is_string(c.type) else c for c in arrays]
                batch = pa.record_batch(data, names=["group_path", "field_name", "handle"])
                with self.subTest(step=step, encoded=encoded):
                    self.assertEqual(pc.indices_nonzero(select(batch)).to_pylist(), expected)

    def test_physical_join_and_review_contract(self):
        root = firing_export(self.root, checkpoints=False)
        (root / "events.parquet").unlink()
        target = invoke("firing", root)
        meta = receipt(target)
        self.assertEqual(len(meta["output_sha256"]), 6)
        self.assertEqual(len(meta["input_sha256_before"]), 5)
        self.assertEqual(meta["counts"]["all_reciprocal"], 1)
        self.assertEqual(meta["counts"]["ammo_agrees"], 1)
        self.assertEqual(meta["counts"]["same_tick_state"], 1)
        self.assertEqual(meta["counts"]["unique_intersecting"], 1)
        self.assertEqual(meta["counts"]["location_stops"], 1)
        shot, = read_stream(target, "shots")
        hit, = read_stream(target, "points")
        self.assertEqual(shot["firing"]["attack_vectors"], [[1., 0., 0.]])
        self.assertEqual(shot["equipment"]["magazine"]["decrease"], 1)
        self.assertEqual(shot["motion"]["previous"]["height_cm"], 50)
        self.assertEqual(shot["motion"]["plus_2s"]["movement_row_ordinal"], 4)
        self.assertEqual(shot["buttons"]["primary"]["previous"]["input_minus_previous_ticks"], 1)
        self.assertEqual(shot["projectiles"][0]["direct"], [dict(damage_row_ordinal=hit["damage_row_ordinal"], unique=True)])
        self.assertEqual(hit["candidates"][0]["impact_intersections"], [dict(index=1, distance_cm=[249.5, 250.5])])

    def test_one_vector_can_supply_multiple_hits(self):
        result = self.read(point(), point(), command(noise=True), command(ms=2500), command(other=True))
        self.assertEqual(result.counts["shots"], 2)
        self.assertEqual(result.counts["other_plays"], 1)
        self.assertEqual(result.counts["multiple_hits"], 1)
        self.assertEqual(result.counts["plus_2s_matches"], 2)
        shot = result.streams["shots"][0]
        self.assertEqual(shot["firing"]["noise_net_guid"], 51)
        self.assertEqual(len(shot["candidate_damage_row_ordinals"]), 2)
        self.assertTrue(result.streams["points"][0]["candidates"][0]["damage_before_play"])

    def test_same_origin_other_shooter_is_a_control(self):
        result = self.read(command(), command(ids=(34, 12, 14)), point())
        self.assertEqual(result.counts["other_shooter_matches"], 1)
        self.assertEqual(result.counts["unique_direct"], 1)
        self.assertEqual(result.streams["shots"][1]["candidate_damage_row_ordinals"], [])

    def test_multiple_identical_vectors_do_not_establish_unique_hit(self):
        result = self.read(command(count=15), point())
        self.assertEqual(result.counts["ambiguous_direct"], 1)
        self.assertEqual(result.counts["linked_projectiles"], 15)
        self.assertEqual(result.counts["unique_intersecting"], 0)
        self.assertFalse(result.streams["shots"][0]["projectiles"][0]["direct"][0]["unique"])

    def test_direction_and_impact_control_are_independent(self):
        result = self.read(command(), point(direction=(32768, 65535, 32768)), point(direction=(32768,) * 3))
        self.assertEqual(result.counts["zero_direction"], 1)
        self.assertEqual(result.counts["with_damage"], 0)
        first = result.streams["points"][0]["candidates"][0]
        self.assertTrue(first["impact_intersections"])
        self.assertEqual(first["direction_indices"], [])
        self.assertIsNone(interval((0.,) * 3, (0.,) * 3, (0.,) * 3))
        self.assertIsNone(interval((0.,) * 3, (1., 0., 0.), (-1., 0., 0.)))
        self.assertEqual(interval((0.,) * 3, (1., 0., 0.), (20., .5, 0.)), [19.5, 20.5])

    def test_airburst_has_no_invented_pellet_index(self):
        result = self.read(command(), point(origin=750, impact=1024, DamageType=57),
                           weapon=BUCKY, state="FiringStateAirBurst")
        self.assertEqual(result.counts["airburst_type_agrees"], 1)
        self.assertEqual(result.counts["with_airburst_damage"], 1)
        shot, = result.streams["shots"]
        self.assertEqual(shot["projectiles"][0]["direct"], [])
        self.assertTrue(shot["airburst"][0]["unique"])

    def test_ammo_omission_ambiguous_following_values_and_bursts(self):
        result = self.read(command(ammo=None), [gear(AMMO, 500, 0)], command(ms=600, burst=1))
        self.assertEqual(result.counts["ammo_omitted_then_zero"], 1)
        self.assertEqual(result.counts["burst_agrees"], 1)
        result = self.read(command(), [gear(AMMO, 500, 8), gear(AMMO, 500, 9)])
        magazine = result.streams["shots"][0]["equipment"]["magazine"]
        self.assertEqual(len(magazine["following_row_ordinals"]), 2)
        self.assertIsNone(magazine["reported_agrees"])

    def test_nonadjacent_input_invalidates_prior_press(self):
        result = self.read([gear(STATE, 210, 1)], calls(), calls()[1:], command(), calls(ms=2500, packet=2500))
        self.assertEqual(result.problems, ("missing_player_id",))
        self.assertEqual(result.counts["previous_press"], 0)
        self.assertEqual(result.counts["same_tick_press"], 1)
        self.assertEqual(result.counts["plus_2s_press"], 1)
        self.assertEqual(result.streams["buttons"][1]["player_parameter"], None)

    def test_release_batch_requires_every_core_button(self):
        actions = [button(code, False) for code in (0, 4, 5, 7, 8, 9, 10, 11, 12, 13)]
        actions.append(Window().put(1, 4).put(0, 1).put(14, 10).done())
        records = [row for n, body in enumerate(actions) for row in calls(body, packet=500 + n)]
        result = self.read([gear(STATE, 210, 1)], records, command(ms=530))
        self.assertEqual(result.counts["input_calls"], 11)
        self.assertEqual(result.streams["buttons"][0]["release_batch_index"], 0)
        extra_press = records[:2] + calls(button(6), packet=500) + records[2:]
        interrupted = self.read([gear(STATE, 210, 1)], extra_press, command(ms=530))
        self.assertEqual(interrupted.counts["input_calls"], 12)
        self.assertNotIn("release_batch_index", interrupted.streams["buttons"][0])
        records[2:4] = [field("other")]
        interrupted = self.read([gear(STATE, 210, 1)], records, command(ms=530))
        self.assertNotIn("release_batch_index", interrupted.streams["buttons"][0])

    def test_unrelated_inputs_are_still_validated_and_counted(self):
        result = self.read(calls(button(6)), calls(button(6), trailer=1), calls(button(1)))
        self.assertEqual(result.counts["input_calls"], 3)
        self.assertEqual(result.counts["button_edges"], 1)
        refused, secondary = result.streams["buttons"]
        self.assertEqual(refused["status"], "input_trailer")
        self.assertIsNotNone(refused["data_parameter"]["raw_bits_hex"])
        self.assertEqual(secondary["input"]["code"], 1)

    def test_actor_profile_and_parser_refusals_retain_witnesses(self):
        cases = [
            (command(count=4), "location_projectiles"), (command(stop=True, clock=1.), "location_stop_clock"),
            (command(wait=1), "location_list_shape"), (command(ammo=101), "location_firing_range"),
            (command(burst=0), "location_firing_values"), (command(ids=(34, 6, 12)), "location_firing_actor"),
            (command(objects=[(5, 34), (6, 6), (7, 8), (7, 8)]), "location_duplicate_tag"),
            (command()[:-1], "effect_missing_parameter"),
        ]
        report = self.read(*(run for run, _ in cases))
        self.assertEqual(report.counts["shots"], 0)
        self.assertEqual(report.counts["parsed_commands"], 6)
        self.assertEqual([r["status"] for r in report.streams["commands"]], [kind for _, kind in cases])
        self.assertTrue(all(r["windows"][0]["raw_bits_hex"] for r in report.streams["commands"]))
        failed = self.read(command(), weapon="/Game/Unbound")
        self.assertEqual(failed.problems, ("location_weapon",))
        self.assertIn("firing_references", failed.streams["commands"][0]["event"])

    def test_empty_and_unequal_state_failures(self):
        folder = invoke("firing", export(self.root))
        self.assertEqual(len(receipt(folder)["output_sha256"]), 6)
        self.assertEqual(read_stream(folder, "shots"), [])
        root = firing_export(self.root)
        write(root, "fields", [gear(STATE, 210, 1, handle=12), *calls(), *command()], chunk=1)
        report = firing.build(Export.open(root))
        self.assertEqual(report.counts["input_state_errors"], 1)
        self.assertEqual(report.counts["rejected"], 1)
        self.assertEqual(report.counts["body_edges"], 0)

    def test_staged_firing_matches_in_memory_streams_and_drops_completed_rows(self):
        root = firing_export(self.root)
        expected = firing.build(Export.open(root))
        target = root.parent / "published"
        original = firing._inputs

        def after_commands(source, roster, ledger, selected):
            self.assertGreater(ledger.counts["commands"], 0)
            self.assertFalse(any(ledger.streams.values()))
            self.assertFalse(target.exists())
            with patch.object(Export, "fields", side_effect=AssertionError("unexpected second field scan")):
                return original(source, roster, ledger, selected)

        with patch.object(firing, "_inputs", after_commands):
            write_view(root, view="firing", out=target)
        self.assertEqual(receipt(target)["counts"], expected.counts)
        for name, rows in expected.streams.items():
            text = "".join(json.dumps(row, separators=(",", ":"), allow_nan=False) + "\n" for row in rows)
            self.assertEqual((target / (name + ".ndjson")).read_bytes(), text.encode(), name)

    def test_interrupt_after_first_command_rolls_back_all_streams(self):
        root = firing_export(self.root)
        target = root.parent / "interrupted"
        before = set(root.parent.iterdir())
        with patch.object(firing, "_inputs", side_effect=KeyboardInterrupt), self.assertRaises(KeyboardInterrupt):
            write_view(root, view="firing", out=target)
        self.assertEqual(set(root.parent.iterdir()), before)

    def test_rewritten_stream_is_rejected_before_publication(self):
        root = firing_export(self.root)
        target = root.parent / "result"

        def change():
            stage, = root.parent.glob(".vrfkit-*/result")
            (stage / "commands.ndjson").write_bytes(b"{}\n")

        with self.assertRaisesRegex(InputError, "evidence changed"):
            write_view(root, view="firing", out=target, _verify=change)
        self.assertFalse(target.exists())

    def test_inverted_or_duplicate_movement_order_refuses_bracket(self):
        self.assertEqual(self.read(movement=list(reversed(samples()))).counts["movement_brackets"], 0)
        self.assertEqual(self.read(movement=[samples()[0], *samples()]).counts["movement_brackets"], 0)
