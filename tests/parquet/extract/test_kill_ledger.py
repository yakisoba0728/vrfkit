from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

from tests.support.commands import dispatch
from tests.support.evidence import actor, field, ref
from tests.support.kills import kill_export, update
from tests.support.match import PAWN, observed, pair
from vrfkit_tools.extract import write_view
from vrfkit_tools.extract.kill_ledger import build
from vrfkit_tools.parquet import Export
from vrfkit_tools.parquet.death_events import ActorIdentityIndex
from vrfkit_tools.parquet.export_scan import RELEASE_PREFIX
from vrfkit_tools.wire import InputError


class LedgerTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve() / "data"

    def result(self, **changes):
        return build(Export.open(kill_export(self.root, **changes)))

    def test_complete_revision_and_resolution_changes(self):
        root = kill_export(self.root)
        dest = root.with_suffix(".json")
        write_view(root, view="kill_ledger", out=dest)
        ledger = json.loads(dest.read_bytes())
        self.assertEqual(ledger["counts"]["matched_pairs"], 1)
        event, = ledger["death_events"]
        self.assertEqual(event["killdata_join"]["replication_lag_ms"], 25)
        self.assertTrue(event["victim_time_join"]["instigator_matches_owner"])
        state, = ledger["state_projection"]["entities"]
        self.assertEqual([a["ref"] for a in state["base"]["members"]["assisting_players"]], [20, 22])
        self.assertFalse(state["base"]["members"]["did_kill_trigger_finisher"])
        self.assertTrue(state["latest"]["members"]["did_kill_trigger_finisher"])
        match, = ledger["state_projection"]["checkpoint_snapshots"]["matches"]
        self.assertEqual(match["matched_revision_indices"], [1])
        self.assertEqual(match["resolution_difference_revision_indices"], [1])
        self.assertIn("events.parquet", ledger["provenance"]["input_sha256"])
        self.assertNotIn("events.parquet", ledger["source_observations"]["provenance"]["input_sha256"])

    def test_unmeasured_build_refuses_even_a_well_formed_projection(self):
        root = kill_export(self.root)
        manifest = root / "manifest.json"
        valid = json.loads(manifest.read_bytes())
        dest = root.with_suffix(".json")
        for patch in ("12.10", "12.11", "13.00"):
            with self.subTest(patch=patch):
                manifest.write_text(json.dumps(dict(valid, replay_build=RELEASE_PREFIX + patch)), encoding="utf-8")
                status, _, error = dispatch("extract", "kill_ledger", "--export", root, "--out", dest)
                self.assertEqual(status, 1)
                self.assertNotIn(str(root), error)
                self.assertFalse(dest.exists())

    def test_lag_and_independent_owner(self):
        for amount, expected in ((-1, 0), (0, 1), (50, 1), (51, 0)):
            self.assertEqual(self.result(lag=amount)["counts"]["matched_pairs"], expected)
        values = self.result(owner=20)
        self.assertEqual(values["counts"]["victim_time_instigator_disagreements"], 1)
        self.assertEqual(values["counts"]["unmatched_with_different_killer_context"], 1)
        self.assertEqual(values["counts"]["matched_pairs"], 0)

    def test_same_time_and_unconfirmed_events_are_not_matches(self):
        death = observed("characterDeath", 500, 8, 14)
        self.assertEqual(self.result(deaths=[death, death])["counts"]["ambiguous_events"], 2)
        self.assertEqual(self.result(deaths=[dict(death, word0=10)])["counts"]["validated_payloads"], 0)
        self.assertEqual(self.result(more=pair(6, 8, 499))["counts"]["victim_time_unknown_instigators"], 1)
        self.assertEqual(self.result(change=False)["counts"]["state"]["checkpoint_unresolved"], 1)

    def test_no_base_corrupt_child_or_ownership_change(self):
        rows = update(525)
        changed = [dict(row, value_i64=99) if row["handle"] == 7 else row for row in rows]
        for fields in (changed, rows[1:], rows + rows, update(525, partial=True),
                       rows + update(600, owner=12, partial=True), rows[:2] + [field("gap")] + rows[2:]):
            with self.assertRaises(InputError):
                self.result(fields=fields)

    def test_wake_continues_mapping_and_detects_channel_conflict(self):
        actors = [actor(8, PAWN), actor(8, PAWN, 300, "dormant"), actor(8, PAWN, 350, channel_index=77)]
        first = dict(pair()[1], object_net_guid=None, value_str=None, value_bool=None, value_f64=None)
        index = ActorIdentityIndex(actors, [(10, first)])
        self.assertEqual(index.wakes, 1)
        self.assertEqual(index.resolve(8, 350)["player_state_ref"], 6)
        self.assertEqual(index.resolve(8, 201)["status"], "event_time_mapping_boundary")
        self.assertEqual(index.resolve(8, 1)["status"], "event_time_lifecycle_boundary")
        second = dict(first, time_ms=370, packet_id=370)
        conflict = ActorIdentityIndex(actors, [(10, first), (20, second)])
        self.assertEqual(conflict.resolve(8, 500)["status"], "ambiguous_player_state")
        bad = dict(second, channel_index=77, raw_bits=ref(12)[0])
        with self.assertRaises(InputError):
            ActorIdentityIndex(actors, [(10, first), (20, bad)]).resolve(8, 500)
