"""Sparse cast changes, independent clocks, and same-tick checkpoint controls."""
from pathlib import Path
import tempfile
import unittest

from tests.support.abilities import (ABILITY, CHARGE, COOL, ELAPSED, GAME, REGISTRY, ability_export, cast,
                                     item, observations, setup_fields, synthetic_token)
from tests.support.evidence import export, write
from tests.support.isolated import invoke, read_stream, receipt
from vrfkit_tools.extract import write_view
from vrfkit_tools.extract.ability_resources import build
from vrfkit_tools.parquet import Export
from vrfkit_tools.parquet.ability_history import Casts
from vrfkit_tools.parquet.ability_stream import Stream
from vrfkit_tools.parquet.roster import Roster


class ResourceTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name) / "source"

    def _casts(self, rows):
        source = Export.open(ability_export(self.root, fields=[*setup_fields(), *rows]))
        stream = Stream(Roster.read(source))
        list(stream.records(source))
        casts = Casts(stream)
        return [casts.read(r) for r in stream.updates()], casts

    def test_real_adapter_spend_and_cooldown(self):
        output = invoke("ability_resources", ability_export(self.root), "--with-checkpoints")
        counts = receipt(output)["counts"]
        self.assertEqual((counts["resources"], counts["cast_rows"], counts["casts"]), (7, 19, 1))
        self.assertEqual((counts["matching_snapshots"], counts["prior_matching_snapshots"]), (4, 1))
        self.assertEqual((counts["phase_cast"], counts["shifted_phase_cast"], counts["cooldown_gains"]), (1, 0, 1))
        spend, = read_stream(output, "spending")
        self.assertEqual(spend["reported_phase"], [0])
        self.assertTrue(spend["observations"][0]["game_elapsed"]["equal"])
        cooldown, = read_stream(output, "cooldowns")
        self.assertEqual((cooldown["reason"], cooldown["duration"]["difference_ms"]), ("inactive", 0))
        self.assertTrue(cooldown["world"]["equal"])
        cast_row, = read_stream(output, "casts")
        self.assertEqual(cast_row["source_player_state_net_guid"], 6)
        self.assertEqual(cast_row["values"]["slot"], 4)
        earlier, later = read_stream(output, "placements")
        self.assertEqual(earlier["parent_row_ordinal"], later["previous_placement_parent"])
        self.assertEqual(later["effect_locations"], [])
        token = synthetic_token().encode()
        for path in output.iterdir():
            self.assertNotIn(token, path.read_bytes())
            self.assertNotIn(token.hex().encode(), path.read_bytes())

    def test_ambiguous_or_missing_identity_withholds_binding(self):
        rows = observations()[1:]
        result = build(Export.open(ability_export(self.root, fields=rows)))
        self.assertTrue(result.streams["casts"])
        self.assertTrue(all(c["source_player_state_net_guid"] is None for c in result.streams["casts"]))
        self.assertEqual(result.counts["observed_cast"], 0)

    def test_streamed_clocks_preserve_duplicate_ticks_and_neighbor_controls(self):
        rows = observations()
        pos = next(i for i, row in enumerate(rows) if row["field_name"] == ELAPSED)
        rows[pos:pos + 1] = [item(GAME, 20, ms, value) for ms, value in
                             ((400, 0.25), (410, 0.25), (410, 0.5), (420, 0.75))]
        root = ability_export(self.root, fields=rows)
        expected = build(Export.open(root), with_checkpoints=True)
        target = root.parent / "published"
        write_view(root, view="ability_resources", out=target, with_checkpoints=True)
        self.assertEqual(receipt(target)["counts"], expected.counts)
        self.assertEqual(read_stream(target, "clocks"), expected.streams["clocks"])
        spend, = read_stream(target, "spending")
        observed = spend["observations"][0]["game_elapsed"]
        self.assertEqual(observed["samples"], 2)
        self.assertIsNone(observed["seconds"])
        self.assertIsNone(observed["row_ordinal"])
        self.assertIs(observed["previous_equal"], True)
        self.assertIs(observed["next_equal"], False)

    def test_changed_target_and_replacement(self):
        rows = [*cast(), *cast(440, initial=False, amount=1.5, location=False), *cast(480, effect=False)]
        frames, reader = self._casts(rows)
        self.assertEqual(reader.changes[-1]["targets"][0]["difference"], 0.75)
        self.assertEqual(len(reader.history.observed), 1)
        self.assertEqual(frames[2][1][0]["values"]["effects"], [])
        self.assertTrue(frames[2][1][0]["changed"])

    def test_invalid_parent_prevents_inheritance(self):
        corrupt = cast(450, initial=False)
        corrupt[0]["raw_bits"] = bytes(len(corrupt[0]["raw_bits"]))
        rows = [*cast(), *corrupt, *cast(460, initial=False, amount=1.0)]
        frames, _ = self._casts(rows)
        self.assertEqual([update["status"] for update, _ in frames], ["decoded", "cast_child", "cast_incomplete_item"])
        self.assertTrue(all("raw_bits" not in str(update) and update["redacted"] for update, _ in frames))

    def test_conflict_and_missing_snapshot(self):
        from tests.support.match import snapshot

        root = ability_export(self.root)
        saved = snapshot({}, [item(CHARGE, 2, 410, 2)], [])["checkpoint_fields"]
        write(root, "checkpoint_fields", saved)
        result = build(Export.open(root), with_checkpoints=True)
        self.assertEqual(result.counts["missing"], 3)
        self.assertEqual(result.counts["matching_snapshots"], 0)
        self.assertEqual(result.counts["prior_matching_snapshots"], 1)
        self.assertEqual(set(result.problems), {"resource_snapshot_bits", "resource_snapshot_missing"})

    def test_conflicting_owner_interrupts_interval(self):
        rows = observations()
        rows.insert(-2, item(COOL, 3, 580, 1.0, object_net_guid=16))
        result = build(Export.open(ability_export(self.root, fields=rows)))
        self.assertEqual(result.problems, ("resource_component",))
        self.assertIsNone(result.streams["resources"][-1]["difference"])
        self.assertEqual(result.streams["cooldowns"][0]["reason"], "interrupted")
        self.assertEqual(result.counts["cooldown_gains"], 0)

    def test_empty(self):
        out = invoke("ability_resources", export(self.root, checkpoints=False))
        data = receipt(out)
        self.assertEqual(len(data["output_sha256"]), 21)
        self.assertFalse(any(data["counts"].values()))
