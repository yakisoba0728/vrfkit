"""Check game-state life calls, comparison windows and irreversible evidence gaps."""
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from tests.support.combat import combat_export
from tests.support.evidence import export, field, write
from tests.support.isolated import invoke, read_stream, receipt
from tests.support.lives import RAISE, life, lives_export, reset, revive
from vrfkit_tools.extract import lives, write_view
from vrfkit_tools.extract.lives import build
from vrfkit_tools.parquet import Export, combat_reports, life_links, reader
from vrfkit_tools.parquet.roster import Roster
from vrfkit_tools.wire import InputError


class LifeTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve() / "source"

    def test_same_millisecond_packet_order(self):
        target = invoke("lives", lives_export(self.root), "--with-checkpoints")
        data = receipt(target)
        self.assertTrue(data["with_checkpoints"])
        self.assertEqual(data["counts"]["self_revivals"], 1)
        self.assertEqual(data["counts"]["snapshot_reset_matches"], 1)
        reset_call, revival = read_stream(target, "calls")
        self.assertEqual(reset_call["revive_rows"], [revival["first_row_ordinal"]])
        self.assertEqual(revival["reset_rows"], [reset_call["first_row_ordinal"]])
        self.assertEqual(reset_call["movement"]["previous"]["horizontal_cm"], 7)
        self.assertAlmostEqual(reset_call["movement"]["following"]["yaw_error_degrees"], 0)
        self.assertEqual(revival["target"]["player_state_net_guid"], 6)
        self.assertEqual(revival["events"]["ultimate_rows"], [3])
        self.assertEqual(revival["events"]["shifted_ultimate_rows"], [4])
        self.assertTrue(read_stream(target, "snapshots")[0]["main"]["inventory_agrees"])

    def test_failed_pose_suppresses_later_reset_count(self):
        rows = [life(250, 0), *reset(turn=2), *revive(), life(400, 1, packet_id=402)]
        source = lives_export(self.root, fields=rows)
        report = build(Export.open(source), with_checkpoints=True)
        self.assertEqual(report.problems, ("life_pose",))
        rejected, accepted = report.streams["calls"]
        self.assertTrue(all("raw_bits_hex" not in r for r in rejected["windows"]))
        self.assertIsNone(accepted["life"]["reset_count"])
        self.assertEqual(accepted["life"]["inventory_value"], 0)
        self.assertIsNone(report.streams["snapshots"][0]["main"])

    def test_revive_refuses_unbound_body_and_missing_parameter(self):
        for rows in (revive(target=2), revive()[:-1], list(reversed(revive()))):
            result = build(Export.open(lives_export(self.root, fields=rows)))
            self.assertTrue(result.problems)
            self.assertEqual(result.counts["revivals"], 0)

    def test_full_damage_is_not_a_temporary_death(self):
        item = build(Export.open(combat_export(self.root)))
        hit, = item.streams["damage"]
        self.assertTrue(hit["numbers_agree"])
        self.assertTrue(hit["parameters"]["bDamageKilledTarget"])
        self.assertFalse(hit["temporary_rows"])
        self.assertEqual(item.counts["damage_rows"], len(hit["row_ordinals"]))

    def test_published_damage_is_final_before_movement_and_rolls_back_on_interruption(self):
        source = Export.open(combat_export(self.root))
        expected = build(source)
        self.assertTrue(expected.streams["damage"])
        target = self.root.parent / "published"
        before = set(target.parent.iterdir())
        with patch.object(lives.life, "compare_motion", side_effect=KeyboardInterrupt), \
                self.assertRaises(KeyboardInterrupt):
            write_view(self.root, view="lives", out=target)
        self.assertEqual(set(target.parent.iterdir()), before)
        with patch.object(lives, "build", wraps=build) as publish:
            write_view(self.root, view="lives", out=target)
            self.assertEqual(set(publish.call_args.kwargs["_sinks"]), {"damage"})
        self.assertEqual(receipt(target)["counts"], expected.counts)
        for name, rows in expected.streams.items():
            data = "".join(json.dumps(row, separators=(",", ":"), allow_nan=False) + "\n" for row in rows)
            self.assertEqual((target / (name + ".ndjson")).read_bytes(), data.encode(), name)

    def test_resurrection_times_filter_before_conversion_and_retain_ordinals(self):
        source = Export.open(lives_export(self.root))
        roster = Roster.read(source)
        rows = [field("Rounds", 100), field("Rounds", 400), field("Rounds", 500),
                field("Rounds[0].Reports[1].ResurrectorPlayerState", 600),
                field("DamagedName", 600, group=combat_reports.GROUP), field("Rounds", 700)]
        write(self.root, "fields", rows, chunk=2)
        convert = reader.batch_records
        clocks = []

        def capture(batch):
            if "raw_bits" in batch.schema.names:
                clocks.extend(batch["time_ms"].to_pylist())
            return convert(batch)

        calls = [{"function": RAISE, "time_ms": 400}]
        with patch.object(reader, "batch_records", side_effect=capture):
            reports = list(life_links.resurrections(source, roster, calls))
        self.assertEqual(clocks, [400, 600, 600])
        self.assertEqual([(r["first_row_ordinal"], r["last_row_ordinal"]) for r in reports], [(1, 1), (3, 4)])

    def test_resurrection_time_cannot_coerce_a_boolean_or_wrap_an_integer(self):
        source = Export.open(lives_export(self.root))
        roster = Roster.read(source)
        for stamp in (True, -1, 2**32):
            with self.subTest(stamp=stamp), self.assertRaises(InputError):
                list(life_links.resurrections(source, roster, [{"function": RAISE, "time_ms": stamp}]))

    def test_valid_empty_streams(self):
        out = invoke("lives", export(self.root, checkpoints=False))
        self.assertFalse(read_stream(out, "calls"))
        self.assertEqual(len(receipt(out)["output_sha256"]), 8)

    def test_temporary_death_keeps_only_the_observed_placeholder(self):
        from tests.support.lives import temporary_export

        result = build(Export.open(temporary_export(self.root)))
        call, = result.streams["calls"]
        self.assertIsNone(call["dealer"])
        self.assertIsNone(call["damage"]["DamageOrigin"])
        self.assertEqual(call["unlocated_origin_bits_per_axis"], 1)
        self.assertTrue(call["recovers_instantly"])
        self.assertEqual(result.streams["episodes"][0]["elapsed_ms"], 10)
        invalid = build(Export.open(temporary_export(self.root, bad=True)))
        self.assertEqual(invalid.problems, ("down_placeholder",))
        self.assertFalse(invalid.streams["episodes"])
