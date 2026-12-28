"""Keep replicated player flags separate from the event feed, including ties."""
from __future__ import annotations

from collections import Counter
import unittest
from unittest import mock

from support import TempDirTestCase, read_parquet
import tactical_export as src
from test_extract_combat import load
from test_life_events import ultimate
from test_tactical_signals import read, roster
import extract_engagements as tool
import match_report
from tactical_ultimates import Ultimates
from wire_bits import WireError


class UltimateEvidenceTests(TempDirTestCase):
    def source(self, flags, events):
        rows = src.records()
        for time, packet, value in flags:
            rows.append(dict(src.f.active(value), time_ms=time, packet_id=packet, channel_index=4))
        timeline = [*src.events(), *(ultimate(time, word) for time, word in events)]
        return src.fixture(self.tmp(), fields=sorted(rows, key=lambda r: r["packet_id"]), timeline=timeline)

    def test_real_slot_width_owner_and_boolean_projection_are_required(self):
        for build, slot in (("11.06", 212), ("11.10", 212), ("11.11", 197), ("12.05", 197),
                            ("12.06", 200), ("13.05", 200), ("china-13.11", 200)):
            actors = roster()
            actors.build = "++Ares-Core+release-" + build
            actors.declared[src.f.PS] = {slot: ("bUltimateActive", 451234599)}
            with self.subTest(build=build):
                self.assertIs(read([dict(src.f.active(), handle=slot)], actors)["value"], True)
        self.assertIs(read([src.f.active(False)])["value"], False)
        for change in (dict(actor_net_guid=20), dict(channel_index=0), dict(object_net_guid=32),
                       dict(value_bool=1), dict(value_bool=False), dict(value_bool=None),
                       dict(raw_bits=b"\x81"), dict(raw_bits=b"\x00"), dict(value_i64=1),
                       dict(bit_count=2), dict(handle=197), dict(compatible_checksum=0)):
            with self.subTest(change=change), self.assertRaises(WireError):
                read([dict(src.f.active(), **change)])
        for build, handle in (("13.05", 197), ("11.06", 200), ("12.05", 212), ("12.10", 200)):
            actors = roster()
            actors.build = "++Ares-Core+release-" + build
            actors.declared[src.f.PS] = {handle: ("bUltimateActive", 451234599)}
            with self.subTest(build=build, handle=handle), self.assertRaises(WireError):
                read([dict(src.f.active(), handle=handle)], actors)

    def test_two_clocked_runs_one_observed_rise_and_one_repeat(self):
        source = self.source([(85, 10, True), (160, 21, True), (175, 22, False), (400, 25, True)],
                             [(185, 20), (300, 20), (399, 80)])
        out = source.parent / "report"
        receipt = match_report.extract(source, out)
        counts = receipt["counts"]
        self.assertEqual(receipt["source_counts"]["ultimate_writes"], 4)
        self.assertEqual(counts["ultimate_repeats"], 1)
        self.assertEqual(counts["ultimate_initial_true"], 1)
        self.assertEqual(counts["live_ultimate_events"], 3)
        self.assertEqual(counts["unpaired_ultimate_events"], 1)
        events = load(out, "ultimate_events")
        flags = [row for row in load(out, "signals") if row["name"] == "bUltimateActive"]
        self.assertEqual([row["previous_value"] for row in flags], [None, True, True, False])
        self.assertEqual([row["starts_true_run"] for row in flags], [True, False, False, True])
        self.assertEqual([row["event_row_ordinal"] for row in flags], [4, None, None, 5])
        self.assertEqual([row["event_minus_write_ms"] for row in events], [100, -100, None])
        self.assertEqual([row["start_row_ordinal"] for row in events],
                         [flags[0]["first_row_ordinal"], flags[3]["first_row_ordinal"], None])
        self.assertEqual(flags[0]["body_at_write"]["character_net_guid"], 20)
        self.assertEqual(flags[3]["previous_row_ordinal"], flags[2]["first_row_ordinal"])
        for name in ("players", "player_rounds", "rounds"):
            rows = read_parquet(out / (name + ".parquet")).to_pylist()
            self.assertEqual([sum(r[k] for r in rows) for k in
                              ("live_ultimate_true_runs", "live_ultimate_rises", "live_ultimate_matches")], [2, 1, 2])
            if name != "rounds":
                self.assertEqual([r["player_state_net_guid"] for r in rows if r["live_ultimate_matches"]], [30])

    def test_dual_uniqueness_no_tie_break_by_row_or_nearest_time(self):
        for flags, timeline in (([(200, 21, True)], [(200, 20), (201, 20)]),
                                ([(200, 21, True), (210, 22, False), (220, 23, True)], [(200, 20)])):
            with self.subTest(flags=flags):
                data = tool.Analysis(tool.Match(self.source(flags, timeline)))
                self.assertEqual(data.counts["live_ultimate_matches"], 0)
                self.assertEqual(data.counts["ambiguous_ultimate_starts"], data.counts["ultimate_true_runs"])
                for row in data.rows["ultimate_events"]:
                    self.assertIsNone(row["start_row_ordinal"])
                    self.assertTrue(row["candidate_start_rows"])

    def test_repeated_payloads_share_a_count_but_never_break_a_tie_or_hide_another_pawn(self):
        source = self.source([(200, 21, True)], [(200, 20), (200, 80), (200, 20), (200, 20)])
        data = tool.Analysis(tool.Match(source))
        counts = data.counts
        self.assertEqual(counts["live_ultimate_events"], 4)
        self.assertEqual(counts["live_distinct_ultimate_payloads"], 2)
        self.assertEqual(counts["distinct_ultimate_payloads"], 2)
        self.assertEqual(counts["repeated_ultimate_payloads"], 2)
        self.assertEqual(counts["live_ultimate_matches"], 0)
        self.assertEqual(counts["ambiguous_ultimate_starts"], 1)
        events = data.rows["ultimate_events"]
        self.assertEqual([r["first_payload_row_ordinal"] for r in events], [4, 5, 4, 4])
        self.assertEqual([r["payload_index"] for r in events], [0, 0, 1, 2])
        self.assertEqual([r["payload_count"] for r in events], [3, 1, 3, 3])
        self.assertTrue(all("raw_payload" not in r for r in events))
        self.assertEqual(data.rows["rounds"][0]["live_distinct_ultimate_payloads"], 2)

    def test_regressed_ultimate_events_are_not_silently_reordered(self):
        with self.assertRaisesRegex(WireError, "ultimate_event_order"):
            tool.Match(self.source([], [(201, 20), (200, 20)]))

    def test_other_body_time_or_phase_is_never_a_unique_match(self):
        source = self.source([(70, 8, True), (85, 10, False), (160, 21, True)],
                             [(70, 20), (161, 80), (261, 20)])
        data = tool.Analysis(tool.Match(source))
        self.assertEqual(data.counts["ultimate_true_runs"], 2)
        self.assertEqual(data.counts["live_ultimate_rises"], 1)
        self.assertEqual(data.counts["live_ultimate_matches"], 0)
        self.assertEqual(data.counts["ultimate_outside_live"], 1)
        self.assertEqual(data.counts["ultimate_missing_event"], 1)
        for row in data.rows["ultimate_events"]:
            self.assertEqual(row["candidate_start_rows"], [])

    def test_same_body_in_two_adjacent_live_rounds_is_not_a_match(self):
        match = tool.Match(self.source([(450, 25, True)], [(510, 20)]))
        match.rounds.append(dict(match.rounds[0], round_number=1, buy_end_ms=510, post_round_ms=800))
        records = Ultimates(match, lambda t: int(t > 500), Counter())
        event, = records.events
        self.assertIs(event["in_live_window"], True)
        self.assertEqual(event["round_number"], 1)
        self.assertEqual(event["candidate_start_rows"], [])
        self.assertIsNone(event["start_row_ordinal"])
        self.assertEqual([r["live_ultimate_events"] for r in records.rounds], [0, 1])
        self.assertEqual([r["live_ultimate_true_runs"] for r in records.rounds], [1, 0])

    def test_unknown_boundaries_do_not_promote_events_or_replace_the_initial_false(self):
        match = tool.Match(self.source([(100, 12, False), (200, 21, True)], [(200, 20)]))
        for key in ("buy_end_ms", "post_round_ms"):
            with self.subTest(key=key), mock.patch.dict(match.rounds[0], {key: None}):
                counts = Counter()
                records = Ultimates(match, lambda t: 0, counts)
                self.assertEqual(counts["ultimate_initial_true"], 0)
                self.assertEqual(counts["ultimate_outside_live"], 1)
                self.assertEqual(counts["live_ultimate_events"], 0)
                self.assertEqual(counts["unpaired_ultimate_events"], 1)
                self.assertEqual(records.events[0]["candidate_start_rows"], [])
                self.assertEqual([r["previous_value"] for r in records.flags.values()], [None, False])

    def test_missing_flag_never_assigns_event_credit_to_the_manifest_body(self):
        data = tool.Analysis(tool.Match(self.source([], [(1, 20), (200, 20)])))
        self.assertEqual([e["round_number"] for e in data.rows["ultimate_events"]], [None, 0])
        self.assertEqual(data.counts["unpaired_ultimate_events"], 2)
        self.assertEqual(data.counts["live_ultimate_events"], 1)
        for k in ("ultimate_true_runs", "live_ultimate_matches", "live_ultimate_rises"):
            self.assertEqual(data.counts[k], 0)

    def test_invalid_slot_name_or_projected_write_withholds_all_analysis(self):
        for change in (dict(field_name="Wrong"), dict(field_name=None), dict(value_bool=False)):
            with self.subTest(change=change):
                fields = src.records()
                fields.append(dict(src.f.active(), time_ms=501, packet_id=31, channel_index=4, **change))
                data = tool.Analysis(tool.Match(src.fixture(self.tmp(), fields=fields)))
                self.assertEqual(data.counts["rejected"], 1)
                self.assertEqual(data.counts["analysis_withheld"], 1)
                self.assertFalse(any(rows for k, rows in data.rows.items() if k != "rejections"))

    def test_an_absent_body_stays_unpaired_and_reversed_clocks_fail(self):
        match = tool.Match(self.source([(200, 21, True), (210, 22, False)], [(200, 20)]))
        with mock.patch.object(match.roster, "body", return_value=None):
            data = tool.Analysis(match)
        self.assertEqual(data.counts["ultimate_unknown_body"], 1)
        self.assertEqual(data.counts["live_ultimate_matches"], 0)
        for key in ("time_ms", "packet_id", "first_row_ordinal"):
            changed = {key: 0}
            with self.subTest(key=key), mock.patch.dict(match.signals["bUltimateActive"][-1], changed):
                with self.assertRaisesRegex(WireError, "ultimate_order"):
                    tool.Analysis(match)


if __name__ == "__main__":
    unittest.main()
