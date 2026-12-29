"""Batched event selection must leave physical ordinals and validation intact."""
from __future__ import annotations

from collections import Counter
from types import SimpleNamespace
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, dictionary_columns
from test_extract_combat import fixture as combat_export, load as report_rows
from test_resource_respawns import setup as roster
from test_life_events import death, round_start, switch, ultimate
from ability_bindings import Rounds
from atomic_io import ndjson_files
import export_scan
import extract_combat as combat
from extract_kill_ledger import event_candidate, read_candidates
from extract_match_observations import _event_times
from life_events import Events, GROUPS
from match_context import Match
from resource_respawns import BodySignals
from wire_bits import InputError, WireError, event_rows


class EventProjections(TempDirTestCase):
    def write(self, rows, root=None):
        root = root or self.tmp()
        table = pa.Table.from_pylist([dict(r, extra=i, time2=r["time1"]) for i, r in enumerate(rows)])
        labels = [key for key in ("group", "payload_name") if pa.types.is_string(table[key].type)]
        pq.write_table(dictionary_columns(table, *labels), root / "events.parquet", row_group_size=3)
        return root

    def test_batches_keep_alias_candidates_physical_ordinals_and_optional_columns(self):
        other = dict(switch(1050), group="other", payload_tag=70, payload_name=None)
        root = self.write([
            other, round_start(1000, 0), other, death(1200, 10, 20), other,
            dict(ultimate(1300, 20), group=None, payload_name=None),
            dict(death(1400, 20, 10), group="other", payload_tag=None),
            switch(1500), other, round_start(1600, 1), other,
        ])
        with mock.patch.object(export_scan, "EVENT_BATCH_SIZE", 2):
            for all_columns in (False, True):
                rows = list(event_rows(root, all_columns=all_columns))
                expected = [(i, r) for i, r in enumerate(rows) if event_candidate(r, *GROUPS)]
                actual = read_candidates(root, *GROUPS, all_columns=all_columns)
                self.assertEqual(actual, expected)
                self.assertEqual([i for i, _ in actual], [1, 3, 5, 6, 7, 9])
                self.assertEqual([list(r) for _, r in actual], [list(r) for _, r in expected])
                self.assertEqual(Events.read(root).records, Events(rows).records)
            self.assertEqual(Rounds.read(root).starts, Rounds(rows).starts)
            self.assertEqual([r["event_row_ordinal"] for r in Rounds.read(root).starts], [1, 9])
            self.assertEqual(_event_times(root / "events.parquet"),
                             {"roundStarted": [1000, 1600], "switchTeams": [1500], "spikeDefused": []})

    def test_sparse_repeated_payloads_keep_original_ordinals_in_both_passes(self):
        other = dict(switch(1000), group="other", payload_tag=70, payload_name=None)
        use = ultimate(1100, 100)
        root = self.write([other, round_start(1000, 0), other, use, other,
                           death(1100, 100, 150), use, switch(1300)])
        with mock.patch.object(export_scan, "EVENT_BATCH_SIZE", 2):
            events = read_candidates(root, "roundStarted", "characterUltimateUsed",
                                     "characterDeath", "switchTeams", consume=dict)
        self.assertEqual(list(events), [1, 3, 5, 6, 7])
        signals = list(BodySignals(roster()).records(root, events, rows=[]))
        self.assertEqual(signals, list(BodySignals(roster()).records(root, list(event_rows(root)), rows=[])))
        self.assertEqual([r["event_row_ordinal"] for _, r in signals], [3, 6])
        clock = dict(round_number=0, reset_ms=None, start_ms=1000, buy_end_ms=None, post_round_ms=None,
                     plant_ms=None, defuse_ms=None, explode_ms=None)
        match = SimpleNamespace(rounds=[clock], starts=Rounds(events.items(), indexed=True).starts, counts=Counter())
        Match._check_events(match, events)
        self.assertEqual(match.counts["switch_events"], 1)
        self.assertEqual([(r["event_row_ordinal"], r["first_payload_row_ordinal"], r["payload_index"],
                           r["payload_count"]) for r in match.ultimates], [(3, 3, 0, 2), (6, 3, 1, 2)])

    def test_standalone_and_shared_death_rows_agree_on_bad_labels_and_file_offsets(self):
        hit = death(1100, 100, 150)
        root = self.write([switch(1000), hit, ultimate(1100, 100), dict(hit, group=None), hit],
                          combat_export(self.tmp(), fields=[]))
        with mock.patch.object(export_scan, "EVENT_BATCH_SIZE", 2):
            events = read_candidates(root, "characterDeath", "characterUltimateUsed", consume=dict)
            for source in (None, events, list(event_rows(root))):
                out = self.tmp()
                with ndjson_files(out, combat.OUTPUTS) as files:
                    combat.Combat(combat.stream.roster(root), files).read(root, events=source)
                self.assertEqual([(r["event_row_ordinal"], r["status"]) for r in report_rows(out, "death_events")],
                                 [(1, "decoded"), (3, "group"), (4, "decoded")])

    def test_tag_only_candidate_never_coerces_non_integer_projections(self):
        for tag in (True, 2.0, "2", None, 2):
            with self.subTest(tag=tag):
                root = self.write([dict(round_start(1000, 0), group="other", payload_name=None, payload_tag=tag)])
                with self.assertRaisesRegex(WireError, "^ability_round$" if type(tag) is int else "^ability_no_round$"):
                    Rounds.read(root)

    def test_projection_and_missing_input_errors_remain_distinct_on_empty_tables(self):
        root = self.tmp()
        path = root / "events.parquet"
        with self.assertRaises(FileNotFoundError):
            Rounds.read(root)
        pq.write_table(pa.table({"time1": [], "group": []}), path)
        self.assertEqual(_event_times(path)["roundStarted"], [])
        with self.assertRaisesRegex(KeyError, "missing Parquet columns: .*payload_tag"):
            Rounds.read(root)
        pq.write_table(pa.table({"time1": [], "group": pa.array([], pa.binary())}), path)
        with self.assertRaisesRegex(InputError, "expected a string column for group"):
            _event_times(path)

    def test_late_read_failure_precedes_an_earlier_invalid_round(self):
        root = self.write([round_start(1000, 1), switch(1200)])
        iterate = pq.ParquetFile.iter_batches

        def broken(source, **options):
            yield next(iterate(source, **options))
            raise OSError("late read")

        with (mock.patch.object(export_scan, "EVENT_BATCH_SIZE", 1),
              mock.patch.object(pq.ParquetFile, "iter_batches", broken),
              self.assertRaisesRegex(OSError, "late read")):
            Rounds.read(root)
        with self.assertRaisesRegex(WireError, "^ability_round$"):
            Rounds.read(root)
        (root / "events.parquet").unlink()
