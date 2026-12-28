"""Batched event selection must leave physical ordinals and validation intact."""
from __future__ import annotations

from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase, dictionary_columns
from test_life_events import death, round_start, switch, ultimate
from ability_bindings import Rounds
import export_scan
from extract_kill_ledger import event_candidate, read_candidates
from extract_match_observations import _event_times
from life_events import Events, GROUPS
from wire_bits import InputError, WireError, event_rows


class EventProjections(TempDirTestCase):
    def write(self, rows):
        root = self.tmp()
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
