"""`extract_rounds.py`: rows come from the phase RPCs, never from RoundResults."""
from __future__ import annotations

from pathlib import Path
from unittest import mock

import pyarrow as pa
import pyarrow.parquet as pq

from support import ExportTestCase, TempDirTestCase, denied_stat, read_parquet, retained_parquet_readers, run_cli
import extract_rounds as rounds


def phase_rows(reset, *, buy_end=True, post=True):
    """One round's phase RPC rows, each named RPC in its phase's frame."""
    rows = [(reset, rounds.SET_PHASE, 2, None), (reset, "ClientResetRound", None, None),
            (reset + 10, rounds.SET_PHASE, 3, None), (reset + 10, "ClientRoundStart", None, None)]
    if buy_end:
        rows += [(reset + 100, rounds.SET_PHASE, 4, None), (reset + 100, "ClientBuyPhaseEnd", None, None)]
    if post:
        rows.append((reset + 500, rounds.SET_PHASE, 5, None))
    return rows


def result_rows(t, index, team, role, result):
    prefix = f"RoundResults[{index}]."
    return [(t, prefix + "RoundNumber", index, None), (t, prefix + "WinningTeam", None, team),
            (t, prefix + "WinningTeamRole", None, role), (t, prefix + "RoundResult", None, result)]


EVENTS = [("roundStarted", 1011, 0), ("spikePlanted", 2200, None),
          ("spikeExploded", 2490, None), ("roundStarted", 2010, 1)]


class ParquetCliGuardTests(TempDirTestCase):
    """`parquet_cli` is shared by three scripts: each protects its own source
    and reports a row that does not fit the schema instead of a traceback."""

    def modules(self):
        import extract_damage_events
        import extract_round_rewards
        return (rounds, extract_damage_events, extract_round_rewards)

    def test_a_script_cannot_overwrite_its_own_source(self):
        export = self.tmp() / "export"
        export.mkdir()
        for module in self.modules():
            with self.subTest(module=module.__name__):
                source = Path(module.__file__)
                before = source.read_bytes()
                code, stdout, stderr = run_cli(module.main, "--export", export, "--out", source)
                self.assertEqual(code, 1)
                self.assertIn("FAILED: output aliases an input or implementation file", stderr)
                self.assertEqual(stdout, "")
                self.assertEqual(source.read_bytes(), before)

    def test_the_source_check_names_the_caller_not_extract_rounds(self):
        """Another script's file is an ordinary path: only the caller's own
        `source` is protected, so the guard is not a blanket refusal."""
        export = self.tmp() / "export"
        export.mkdir()
        sentinel = export / "other.py"
        sentinel.write_bytes(b"x")
        built = ([], {}, [])
        with mock.patch.object(rounds, "build", return_value=built):
            code, _, _ = run_cli(rounds.main, "--export", export, "--out",
                                 export / "rounds.parquet")
        self.assertEqual(code, 0)
        self.assertEqual(sentinel.read_bytes(), b"x")

    def test_a_value_of_the_wrong_type_fails_cleanly_and_writes_nothing(self):
        export = self.tmp() / "export"
        export.mkdir()
        out = export / "rounds.parquet"
        row = dict.fromkeys(rounds.SCHEMA.names)
        row["winning_team"] = 1.5  # a float where the schema wants a string
        with mock.patch.object(rounds, "build", return_value=([row], {}, [])):
            code, stdout, stderr = run_cli(rounds.main, "--export", export, "--out", out)
        self.assertEqual(code, 1)
        self.assertIn("FAILED:", stderr)
        self.assertNotIn("Traceback", stderr)
        self.assertFalse(out.exists())

    def test_a_type_error_raised_while_building_fails_cleanly(self):
        export = self.tmp() / "export"
        export.mkdir()
        with mock.patch.object(rounds, "build", side_effect=pa.ArrowTypeError("bad column")):
            code, _, stderr = run_cli(rounds.main, "--export", export, "--out",
                                      export / "rounds.parquet")
        self.assertEqual((code, "FAILED: bad column" in stderr), (1, True))


class ExtractRoundsTests(ExportTestCase):
    def write(self, fields, events):
        pq.write_table(pa.table({
            "time_ms": pa.array([r[0] for r in fields], pa.uint32()),
            "field_name": pa.array([r[1] for r in fields], pa.string()).dictionary_encode(),
            "value_i64": pa.array([r[2] for r in fields], pa.int64()),
            "value_str": pa.array([r[3] for r in fields], pa.string())}), self.export / "fields.parquet")
        pq.write_table(pa.table({
            "group": pa.array([e[0] for e in events], pa.string()),
            "time1": pa.array([e[1] for e in events], pa.uint32()),
            "word0": pa.array([e[2] for e in events], pa.uint32())}), self.export / "events.parquet")
        return self.export

    def two_rounds(self, extra=(), events=EVENTS, *, move_buy_end=0):
        fields = [*phase_rows(1000), *result_rows(1500, 0, "Blue", "defender", "elimination"),
                  *phase_rows(2000), *result_rows(2500, 1, "Red", "attacker", "detonate"), *extra]
        fields = [(t + move_buy_end if (name, value) == (rounds.SET_PHASE, 4) else t, name, value, text)
                  for t, name, value, text in sorted(fields, key=lambda r: r[0])]
        return self.write(fields, events)

    def run_main(self, out):
        return run_cli(rounds.main, "--export", self.export, "--out", out)

    def test_bad_input_columns_never_replace_the_previous_table(self):
        fields = [*phase_rows(1000), (1200, rounds.PLANTED_AT_SITE, 0, None)]
        invalid = {
            "field_name": pa.array([[1]] * len(fields)),
            "time_ms": pa.array([str(row[0]) for row in fields]),
            "value_i64": pa.array([r[2] for r in fields[:-1]] + [2**63], pa.uint64()),
        }
        path = self.write(fields, [("roundStarted", 1010, 0)]) / "fields.parquet"
        table = read_parquet(path)
        out = self.root / "rounds.parquet"
        for key, values in invalid.items():
            with self.subTest(column=key):
                pq.write_table(table.set_column(table.schema.get_field_index(key), key, values), path)
                self.assert_export_refused(rounds.main, self.export, out, prior=b"previous")

    def test_non_integer_numeric_keys_fail_cleanly_without_publication(self):
        fields = [*phase_rows(1000, post=False), (1300, rounds.PLANTED_AT_SITE, 1, None),
                  (1500, rounds.SET_PHASE, 5, None)]
        self.write(fields, [("roundStarted", 1011, 0), ("spikePlanted", 2200, None)])
        out = self.root / "rounds.parquet"
        fields_path, events_path = self.export / "fields.parquet", self.export / "events.parquet"
        ft, et = read_parquet(fields_path), read_parquet(events_path)
        ftimes, fvalues = ft["time_ms"].to_pylist(), ft["value_i64"].to_pylist()
        etimes = et["time1"].to_pylist()
        cases = (
            (fields_path, ft, "time_ms", [float(t) for t in ftimes]),
            (fields_path, ft, "time_ms", [1000.5, 1000.5, *ftimes[2:]]),
            (fields_path, ft, "time_ms", [-1000, -1000, *ftimes[2:]]),
            (fields_path, ft, "time_ms", [*ftimes[:-1], 2**32 + 1500]),
            (fields_path, ft, "time_ms", [*ftimes[:-1], None]),
            (fields_path, ft, "value_i64", [float(v) if v is not None else None for v in fvalues]),
            (fields_path, ft, "value_i64", [*fvalues[:-2], 1.5, fvalues[-1]]),
            (events_path, et, "time1", [float(t) for t in etimes]),
            (events_path, et, "time1", [1011.5, etimes[1]]),
            (events_path, et, "time1", [etimes[0], 2200.5]),
            (events_path, et, "time1", [etimes[0], 2**32 + 2200]),
            (events_path, et, "word0", [0.0, None]),
            (events_path, et, "word0", [0.5, None]),
        )
        for path, table, column, values in cases:
            with self.subTest(path=path.name, column=column, values=values):
                pq.write_table(table.set_column(table.schema.get_field_index(column), column,
                                                pa.array(values)), path)
                self.assert_export_refused(rounds.main, self.export, out, prior=b"previous")
            pq.write_table(table, path)

    def test_a_round_is_its_phases_joined_to_its_events_and_result(self):
        rows, counts, problems = rounds.build(self.two_rounds())
        self.assertEqual(problems, [])
        self.assertEqual([(r["round_number"], r["reset_ms"], r["start_ms"], r["buy_end_ms"],
                           r["post_round_ms"]) for r in rows],
                         [(0, 1000, 1010, 1100, 1500), (1, 2000, 2010, 2100, 2500)])
        self.assertEqual([(r["winning_team"], r["attacker_team"], r["result"]) for r in rows],
                         [("Blue", "Red", "elimination"), ("Red", "Red", "detonate")])
        self.assertEqual((rows[1]["plant_ms"], rows[1]["explode_ms"], rows[0]["plant_ms"]),
                         (2200, 2490, None))
        self.assertEqual(counts["max |roundStarted - start_ms| ms"], 1)

    def test_a_buy_phase_end_off_its_rpc_fails_and_writes_nothing(self):
        self.two_rounds(move_buy_end=7)
        out = self.root / "rounds.parquet"
        with retained_parquet_readers() as readers:
            code, _, stderr = self.run_main(out)
            self.assertGreaterEqual(len(readers), 2)
            self.assertTrue(all(reader.closed for reader in readers))
        self.assertEqual(code, 1)
        self.assertIn("phase 4", stderr)
        self.assertFalse(out.exists())

    def test_an_overtime_switch_resets_twice_in_one_frame(self):
        rows, counts, problems = rounds.build(self.two_rounds([(2000, "ClientResetRound", None, None)]))
        self.assertEqual((len(rows), problems), (2, []))
        self.assertEqual(counts["named RPC repeated in its frame"], 1)

    def test_a_reset_that_never_starts_a_round_is_dropped_and_counted(self):
        extra = [(3000, rounds.SET_PHASE, 2, None), (3000, "ClientResetRound", None, None)]
        rows, counts, problems = rounds.build(self.two_rounds(extra))
        self.assertEqual((len(rows), problems), (2, []))
        self.assertEqual(counts["unstarted final round (dropped)"], 1)

    def test_a_side_switch_after_the_dropped_final_round_is_counted_not_a_crash(self):
        extra = [(3000, rounds.SET_PHASE, 2, None), (3000, "ClientResetRound", None, None)]
        events = [*EVENTS, ("switchTeams", 3001, None)]
        rows, counts, problems = rounds.build(self.two_rounds(extra, events))
        self.assertEqual((len(rows), problems), (2, []))
        self.assertEqual((counts["switchTeams events after the last played round"],
                          counts["switchTeams events on a side-switch round"]), (1, 0))

    def test_surrender_padding_is_counted_never_a_row(self):
        padding = [row for i in range(2, 13) for row in result_rows(2600, i, "Red", "attacker", "surrendered")]
        rows, counts, problems = rounds.build(self.two_rounds(padding))
        self.assertEqual((len(rows), problems), (2, []))
        self.assertEqual(counts["RoundResults awarded, not played"], 11)

    def test_the_last_start_and_first_score_award_share_an_index(self):
        fields = [*phase_rows(1000), *phase_rows(2000),
                  *result_rows(1500, 0, "Blue", "attacker", "elimination"),
                  *result_rows(2200, 1, "Red", "defender", "surrendered"),
                  *result_rows(2200, 2, "Red", "defender", "surrendered")]
        starts = [("roundStarted", 1010, 0), ("roundStarted", 2010, 1)]
        rows, counts, problems = rounds.build(self.write(fields, starts))
        self.assertFalse(problems)
        self.assertEqual([(r["result_index"], r["has_played_result"], r["score_award"]) for r in rows],
                         [(0, True, False), (1, False, True)])
        self.assertEqual(counts["RoundResults joined to a played round"], 1)
        self.assertEqual(counts["RoundResults awards at a started index"], 1)
        self.assertEqual(counts["RoundResults awarded, not played"], 2)

    def test_a_repeated_member_cannot_silently_replace_a_played_result(self):
        self.two_rounds([(2600, "RoundResults[1].RoundResult", None, "surrendered")])
        with self.assertRaisesRegex(ValueError, "repeated member"):
            rounds.build(self.export)

    def test_only_a_complete_identical_projection_may_repeat(self):
        repeated = result_rows(2600, 1, "Red", "attacker", "detonate")
        rows, counts, problems = rounds.build(self.two_rounds(repeated))
        self.assertEqual(problems, [])
        self.assertEqual([r["result"] for r in rows], ["elimination", "detonate"])
        self.assertEqual(counts["RoundResults identical projected resends"], 1)
        self.assertEqual(counts["RoundResults entries"], 2)
        for bad in (repeated[:2], repeated[1:], list(reversed(repeated)),
                    result_rows(2600, 1, "Red", "attacker", "surrendered"),
                    [*repeated[:1], (2600, "Other", None, None), *repeated[1:]],
                    [*repeated[:3], (2601, *repeated[3][1:])]):
            with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, "repeated member"):
                rounds.build(self.two_rounds(bad))

    def test_result_sentinels_do_not_confirm_a_win_or_award(self):
        for sentinel in ("invalid", "count"):
            fields = [*phase_rows(1000), *result_rows(1500, 0, "Blue", "attacker", sentinel)]
            [row], counts, problems = rounds.build(self.write(fields, EVENTS[:1]))
            self.assertEqual(problems, [])
            self.assertEqual(counts["starts without a known result"], 1)
            self.assertIsNone(row["has_played_result"])
            self.assertIsNone(row["score_award"])

    def test_results_join_by_round_number_not_by_position(self):
        fields = [*phase_rows(1000), *phase_rows(2000),
                  *result_rows(2600, 6, "Red", "attacker", "defuse"),
                  *result_rows(2600, 5, "Blue", "attacker", "detonate")]
        rows, _, problems = rounds.build(self.write(fields, [("roundStarted", 1010, 5),
                                                             ("roundStarted", 2010, 6)]))
        self.assertEqual(problems, [])
        self.assertEqual([(r["round_number"], r["result"]) for r in rows], [(5, "detonate"), (6, "defuse")])

    def test_an_unplayed_result_that_is_not_a_surrender_is_a_problem(self):
        _, _, problems = rounds.build(self.two_rounds(result_rows(2600, 5, "Red", "attacker", "elimination")))
        self.assertEqual(problems, ["RoundResults round 5 (elimination) has no played round"])

    def test_a_repeated_or_unknown_phase_opens_no_round(self):
        rows, counts, problems = rounds.build(self.two_rounds([(1050, rounds.SET_PHASE, 3, None),
                                                               (1060, rounds.SET_PHASE, 7, None)]))
        self.assertEqual((len(rows), rows[0]["start_ms"], problems), (2, 1010, []))
        self.assertEqual((counts["phase repeated in a round (first kept)"], counts["phase other"]), (1, 1))

    def test_a_regressed_non_reset_phase_does_not_move_events_to_the_next_round(self):
        fields = [
            *phase_rows(1000),
            (2000, rounds.SET_PHASE, 2, None), (2000, "ClientResetRound", None, None),
            (2010, rounds.SET_PHASE, 3, None), (2010, "ClientRoundStart", None, None),
            (900, rounds.SET_PHASE, 4, None), (900, "ClientBuyPhaseEnd", None, None),
            (2500, rounds.SET_PHASE, 5, None),
        ]
        events = [("roundStarted", 1010, 0), ("spikePlanted", 1200, None),
                  ("roundStarted", 2010, 1), ("spikePlanted", 2200, None)]
        rows, counts, problems = rounds.build(self.write(fields, events))
        self.assertEqual(problems, [])
        self.assertEqual([(r["round_number"], r["plant_ms"], r["buy_end_ms"]) for r in rows],
                         [(0, 1200, 1100), (1, 2200, 900)])
        self.assertEqual(counts["max |roundStarted - start_ms| ms"], 0)

    def test_a_phase_before_its_reset_does_not_steal_the_previous_round_events(self):
        fields = [
            *phase_rows(1000),
            (2000, rounds.SET_PHASE, 2, None), (2000, "ClientResetRound", None, None),
            (2010, rounds.SET_PHASE, 3, None), (2010, "ClientRoundStart", None, None),
            (1950, rounds.SET_PHASE, 4, None), (1950, "ClientBuyPhaseEnd", None, None),
            (2500, rounds.SET_PHASE, 5, None),
        ]
        events = [("roundStarted", 1010, 0), ("spikeExploded", 1970, None),
                  ("roundStarted", 2010, 1)]
        rows, _, problems = rounds.build(self.write(fields, events))
        self.assertEqual(problems, [])
        self.assertEqual([(r["round_number"], r["explode_ms"], r["buy_end_ms"]) for r in rows],
                         [(0, 1970, 1100), (1, None, 1950)])

    def test_two_reset_calls_at_the_same_millisecond_cannot_share_events(self):
        fields = [*phase_rows(1000), *phase_rows(1000)]
        rows, _, problems = rounds.build(self.write(fields, [("roundStarted", 1010, 1)]))
        self.assertEqual(rows, [])
        self.assertIn("round openings are not strictly increasing", " ".join(problems))

    def test_reset_clocks_that_regress_refuse_the_run_instead_of_misjoining(self):
        _, _, problems = rounds.build(self.write([*phase_rows(1000), *phase_rows(400)], []))
        self.assertEqual(len(problems), 1)
        self.assertIn("round openings are not strictly increasing", problems[0])
        code, _, stderr = self.run_main(self.root / "rounds.parquet")
        self.assertEqual(code, 1)
        self.assertIn("round openings are not strictly increasing", stderr)
        self.assertFalse((self.root / "rounds.parquet").exists())

    def test_a_round_without_a_reset_still_opens_at_its_earliest_phase(self):
        fields = [(1010, rounds.SET_PHASE, 3, None), (1010, "ClientRoundStart", None, None),
                  (1100, rounds.SET_PHASE, 4, None), (1100, "ClientBuyPhaseEnd", None, None),
                  (1500, rounds.SET_PHASE, 5, None), *phase_rows(2000)]
        events = [("roundStarted", 1010, 0), ("spikePlanted", 1200, None),
                  ("roundStarted", 2010, 1)]
        rows, _, problems = rounds.build(self.write(fields, events))
        self.assertEqual(problems, [])
        self.assertEqual([(r["reset_ms"], r["round_number"], r["plant_ms"]) for r in rows],
                         [(None, 0, 1200), (2000, 1, None)])

    def test_a_round_without_a_reset_takes_a_round_start_one_ms_before_its_start(self):
        fields = [(1010, rounds.SET_PHASE, 3, None), (1010, "ClientRoundStart", None, None),
                  (1100, rounds.SET_PHASE, 4, None), (1100, "ClientBuyPhaseEnd", None, None),
                  (1500, rounds.SET_PHASE, 5, None), *phase_rows(2000)]
        events = [("roundStarted", 1009, 0), ("roundStarted", 2010, 1)]
        rows, counts, problems = rounds.build(self.write(fields, events))
        self.assertEqual(problems, [])
        self.assertEqual([(r["round_number"], r["start_ms"]) for r in rows],
                         [(0, 1010), (1, 2010)])
        self.assertEqual((counts["round_number before the first round"],
                          counts["max |roundStarted - start_ms| ms"]), (0, 1))

    def test_switch_event_totals_preserve_repeats_within_one_round(self):
        fields = [*phase_rows(1000), (1600, rounds.SET_PHASE, 6, None),
                  (1600, "Multicast Side Switch Event", None, None), *phase_rows(2000)]
        _, counts, problems = rounds.build(self.write(
            fields, [("roundStarted", 1010, 5), ("roundStarted", 2010, 6),
                     ("switchTeams", 1600, None), ("switchTeams", 1601, None)]))
        self.assertEqual(problems, [])
        self.assertEqual((counts["switchTeams events"], counts["switchTeams events on a side-switch round"]),
                         (2, 2))

    def test_switch_teams_word0_is_not_a_round_number(self):
        fields = [*phase_rows(1000), (1600, rounds.SET_PHASE, 6, None),
                  (1600, "Multicast Side Switch Event", None, None), *phase_rows(2000)]
        for word0 in (0, None):
            with self.subTest(word0=word0):
                rows, counts, problems = rounds.build(self.write(
                    fields, [("roundStarted", 1010, 5), ("roundStarted", 2010, 6),
                             ("switchTeams", 1600, word0)]))
                self.assertEqual(problems, [])
                self.assertEqual([r["round_number"] for r in rows], [5, 6])
                self.assertEqual(counts["switchTeams events on a side-switch round"], 1)

    def test_a_missing_phase_stays_null_and_a_side_switch_joins_the_round_before(self):
        def fields(rpc_ms):
            return [*phase_rows(1000), (1600, rounds.SET_PHASE, 6, None),
                    (rpc_ms, "Multicast Side Switch Event", None, None),
                    *phase_rows(2000, buy_end=False, post=False)]
        rows, _, problems = rounds.build(self.write(fields(1600), []))
        self.assertEqual(problems, [])
        self.assertEqual([(r["side_switch_ms"], r["buy_end_ms"], r["round_number"]) for r in rows],
                         [(1600, 1100, None), (None, None, None)])
        self.write(fields(1601), [])
        code, _, stderr = self.run_main(self.root / "rounds.parquet")
        self.assertEqual(code, 1)
        self.assertIn("phase 6", stderr)

    def test_a_second_plant_in_a_round_is_left_null_and_counted(self):
        events = [("spikePlanted", 2200, None), ("spikePlanted", 2300, None), ("roundStarted", 500, 9)]
        rows, counts, _ = rounds.build(self.two_rounds(events=events))
        self.assertIsNone(rows[1]["plant_ms"])
        self.assertEqual(counts["plant_ms repeated in a round (left null)"], 1)
        self.assertEqual(counts["round_number before the first round"], 1)

    def test_the_cli_writes_the_table_and_prints_every_count(self):
        self.two_rounds()
        out = self.root / "rounds.parquet"
        code, stdout, _ = self.run_main(out)
        self.assertEqual(code, 0)
        with retained_parquet_readers() as readers:
            self.assertEqual(read_parquet(out).schema, rounds.SCHEMA)
            self.assertTrue(readers)
            self.assertTrue(all(reader.closed for reader in readers))
        for key in rounds.COUNT_KEYS:
            self.assertIn(f"  {key}: ", stdout)
        self.assertIn("  non-null: round_ordinal 2, round_number 2, reset_ms 2", stdout)
        self.assertEqual(self.run_main(self.export / "fields.parquet")[0], 1)


class BombColumnsTests(ExportTestCase):
    """The plant, defuse and ceremony columns, from a hand-made full export."""

    SITE_A, SITE_B, CEREMONY_ACTOR = 1573, 1591, 54

    def write(self, fields, events=(), *, net_guids=None, actors=None):
        """Rows contain time, packet, actor, name, int, text and optional component."""
        phases = [(t, 1, 1, name, value, text) for t, name, value, text in
                  [*phase_rows(1000), *phase_rows(2000)]]
        rows = sorted([*phases, *fields], key=lambda r: r[0])
        rpc = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C_ClassNetCache"
        bomb = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C"
        groups = [rpc if r[3].startswith("Bomb") and "RPC" in r[3] else bomb for r in rows]
        components = [r[6] if len(r) > 6 else 3074 if g == rpc else None for r, g in zip(rows, groups)]
        pq.write_table(pa.table({
            "time_ms": pa.array([r[0] for r in rows], pa.uint32()),
            "packet_id": pa.array([r[1] for r in rows], pa.uint32()),
            "actor_net_guid": pa.array([r[2] for r in rows], pa.uint32()),
            "object_net_guid": pa.array(components, pa.uint32()),
            "group_path": pa.array(groups, pa.string()).dictionary_encode(),
            "field_name": pa.array([r[3] for r in rows], pa.string()).dictionary_encode(),
            "value_i64": pa.array([r[4] for r in rows], pa.int64()),
            "value_str": pa.array([r[5] for r in rows], pa.string())}),
            self.export / "fields.parquet")
        pq.write_table(pa.table({
            "group": pa.array([e[0] for e in events], pa.string()),
            "time1": pa.array([e[1] for e in events], pa.uint32()),
            "word0": pa.array([e[2] for e in events], pa.uint32())}), self.export / "events.parquet")
        guids = {self.SITE_A: "BombDestination_A3", self.SITE_B: "BombDestination_B3"}
        pq.write_table(pa.table({
            "net_guid": pa.array(list(guids if net_guids is None else net_guids), pa.uint32()),
            "path": pa.array(list((guids if net_guids is None else net_guids).values()), pa.string())
            .dictionary_encode()}), self.export / "net_guids.parquet")
        classes = {self.CEREMONY_ACTOR: "/Game/Ceremonies/DefaultCeremony.DefaultCeremony_C",
                   306: "/Game/Ceremonies/ClutchCeremony.ClutchCeremony_C"}
        classes = classes if actors is None else actors
        pq.write_table(pa.table({
            "actor_net_guid": pa.array(list(classes), pa.uint32()),
            "class_path": pa.array(list(classes.values()), pa.string()).dictionary_encode()}),
            self.export / "actors.parquet")

    @staticmethod
    def plant(t, site_actor, where, *, planter=1220, rpc_site=None, packet=100):
        """The frame of a plant: the site actor's effects, then the RPC."""
        text = "(%s,%s,%s)" % where
        rows = [(t, packet, site_actor, "MulticastActivateBombSiteEffects.BombLocation", None, text),
                (t, packet + 5, 46, "BombPlantedRPC.PlantLocation", None, text),
                (t, packet + 5, 46, "BombPlantedRPC.BombPlanter", planter, None)]
        if rpc_site is not None:
            rows.append((t, packet + 5, 46, "BombPlantedRPC.PlantSite", rpc_site, None))
        return rows

    EVENTS = [("roundStarted", 1010, 0), ("spikePlanted", 1300, None), ("spikeDefused", 1700, None),
              ("roundStarted", 2010, 1), ("spikePlanted", 2300, None)]

    def test_site_a_is_the_omitted_enum_default(self):
        """Site A is enum 0, which delta compression never replicates."""
        self.write([*self.plant(1300, self.SITE_A, (1.5, -2.5, 3.0)),
                    *self.plant(2300, self.SITE_B, (4.0, 5.0, 6.0), rpc_site=1, packet=300),
                    (2300, 310, 77, "PlantedAtSite", 1, None)], self.EVENTS)
        rows, counts, problems = rounds.build(self.export)
        self.assertEqual(problems, [])
        self.assertEqual([r["plant_site"] for r in rows], [0, 1])
        self.assertEqual([r["observed_site_index"] for r in rows], [None, 1])
        self.assertEqual([r["site_source"] for r in rows], ["omitted", "both"])
        self.assertEqual([(r["plant_x"], r["plant_y"], r["plant_z"]) for r in rows],
                         [(1.5, -2.5, 3.0), (4.0, 5.0, 6.0)])
        self.assertEqual([r["planter_guid"] for r in rows], [1220, 1220])
        self.assertEqual(counts["plant_site from default A"], 1)
        self.assertEqual(counts["plant_site from PlantedAtSite"], 1)
        self.assertEqual(counts["plants without a plant_site"], 0)

    def test_explicit_zero_and_absent_plant_remain_distinct_from_omission(self):
        self.write(self.plant(1300, self.SITE_B, (1.0, 2.0, 3.0), rpc_site=0), self.EVENTS[:2])
        rows, counts, problems = rounds.build(self.export)
        self.assertEqual(problems, [])
        self.assertEqual((rows[0]["observed_site_index"], rows[0]["site_source"]), (0, "rpc"))
        self.assertEqual(counts["plant_site from default A"], 0)
        self.assertEqual(rows[0]["destination_site"], "B")
        self.assertIs(rows[0]["site_agrees_with_destination"], False)
        self.assertTrue(all(rows[1][key] is None for key in rounds.SITE_FIELDS))

    def test_the_site_falls_back_to_the_value_a_plant_replicates(self):
        """An actor the export never named still leaves the replicated site."""
        self.write([*self.plant(1300, 9999, (1.0, 2.0, 3.0), rpc_site=2),
                    (1300, 110, 77, "PlantedAtSite", 2, None)], self.EVENTS[:2])
        rows, counts, problems = rounds.build(self.export)
        self.assertEqual((problems, rows[0]["plant_site"]), ([], 2))
        self.assertEqual(counts["BombLocation rows on an unnamed actor"], 1)
        self.assertEqual(counts["plant_site from PlantedAtSite"], 1)
        # With the actor unnamed and no value sent the omitted enum is site A.
        self.write(self.plant(1300, 9999, (1.0, 2.0, 3.0)), self.EVENTS[:2])
        rows, counts, _ = rounds.build(self.export)
        self.assertEqual(rows[0]["plant_site"], 0)
        self.assertEqual(counts["plant_site from default A"], 1)
        self.assertEqual(counts["plants without a plant_site"], 0)

    def test_destination_name_does_not_name_the_site_or_fail_the_run(self):
        self.write([*self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0), rpc_site=1),
                    (1300, 110, 77, "PlantedAtSite", 1, None)], self.EVENTS[:2])
        rows, counts, problems = rounds.build(self.export)
        self.assertEqual(problems, [])
        self.assertEqual(rows[0]["plant_site"], 1)
        self.assertEqual(rows[0]["destination_site"], "A")
        self.assertIs(rows[0]["site_agrees_with_destination"], False)
        self.assertEqual(counts["BombDestination name disagrees with plant_site"], 1)
        self.assertEqual(counts["plant_site from PlantedAtSite"], 1)

    def test_replicated_sources_that_name_different_sites_fail_the_run(self):
        self.write([*self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0), rpc_site=1),
                    (1300, 110, 77, "PlantedAtSite", 0, None)], self.EVENTS[:2])
        code, _, stderr = run_cli(rounds.main, "--export", self.export, "--out",
                                  self.export.parent / "rounds.parquet")
        self.assertEqual(code, 1)
        self.assertIn("plant site sources disagree in round 0", stderr)
        self.assertFalse((self.export.parent / "rounds.parquet").exists())

    def test_locations_that_differ_fail_the_run(self):
        rows = self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0))
        rows[1] = (1300, 105, 46, "BombPlantedRPC.PlantLocation", None, "(1.0,2.0,3.5)")
        self.write(rows, self.EVENTS[:2])
        built, counts, problems = rounds.build(self.export)
        self.assertIsNone(built[0]["plant_x"])
        self.assertEqual(counts["plant location sources disagree"], 1)
        self.assertEqual(len(problems), 1)

    def test_nonfinite_plant_locations_are_absent_and_do_not_disagree(self):
        for text in ("(inf,0,0)", "(-inf,0,0)", "(nan,0,0)", "(1e400,0,0)"):
            with self.subTest(location=text):
                self.write(self.plant(1300, self.SITE_A, tuple(text.strip("()").split(","))),
                           self.EVENTS[:2])
                rows, counts, problems = rounds.build(self.export)
                self.assertEqual([rows[0][axis] for axis in ("plant_x", "plant_y", "plant_z")],
                                 [None, None, None])
                self.assertEqual(problems, [])
                self.assertEqual(counts["plant location sources disagree"], 0)
        rows = [row for row in self.plant(1300, self.SITE_A, ("nan", "0", "0"))
                if row[3] != rounds.PLANT_LOCATION]
        self.write(rows, self.EVENTS[:2])
        built, counts, problems = rounds.build(self.export)
        self.assertEqual((built[0]["plant_x"], problems, counts["plant location sources disagree"]),
                         (None, [], 0))
        out = self.export.parent / "rounds.parquet"
        code, _, stderr = run_cli(rounds.main, "--export", self.export, "--out", out)
        self.assertEqual((code, stderr), (0, ""))
        self.assertEqual([row["plant_x"] for row in read_parquet(out).to_pylist()], [None, None])

    def test_a_malformed_location_does_not_hide_or_override_a_valid_one(self):
        for index, bad in ((0, "(nan,0,0)"), (1, "(inf,0,0)"), (0, "(4,5,6"), (1, "4,5,6)"),
                           (0, "((4,5,6))"), (1, "4,5,6")):
            with self.subTest(bad_source=index):
                rows = self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0))
                rows[index] = (*rows[index][:5], bad)
                self.write(rows, self.EVENTS[:2])
                built, counts, problems = rounds.build(self.export)
                self.assertEqual([built[0][axis] for axis in ("plant_x", "plant_y", "plant_z")],
                                 [1.0, 2.0, 3.0])
                self.assertEqual((problems, counts["plant location sources disagree"]), ([], 0))

    def test_finite_plant_locations_preserve_signed_zero(self):
        for value in ("0", "-0"):
            with self.subTest(value=value):
                self.write(self.plant(1300, self.SITE_A, (value, 0, 0)), self.EVENTS[:2])
                rows, _, problems = rounds.build(self.export)
                self.assertEqual(problems, [])
                self.assertEqual(str(rows[0]["plant_x"]), value + ".0")

    def test_a_second_plant_in_a_round_leaves_its_site_and_location_null(self):
        self.write([*self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0)),
                    *self.plant(1400, self.SITE_B, (4.0, 5.0, 6.0), packet=200)], self.EVENTS[:2])
        rows, counts, _ = rounds.build(self.export)
        self.assertEqual((rows[0]["plant_site"], rows[0]["plant_x"]), (None, None))
        self.assertEqual(counts["site_effects repeated in a round (left null)"], 1)
        self.assertEqual(counts["plant_site from default A"], 0)

    def test_omission_needs_one_complete_adjacent_call_on_a_known_component(self):
        effect, location, planter = self.plant(1300, self.SITE_A, (1., 2., 3.))
        gap = (*location[:3], "Unrelated", None, None)
        for fields in ([], [effect], [location], [planter], [planter, location], [location, gap, planter],
                       [location, (*planter[:4], 0, None)], [location, (*planter, 3076)],
                       [location, (1300, 106, *planter[2:])], [location, (1300, 105, 48, *planter[3:])],
                       [(*location, None), (*planter, None)], [(*location, 0), (*planter, 0)],
                       [location, planter, location, planter]):
            with self.subTest(fields=fields):
                self.write(fields, self.EVENTS[:2])
                rows, counts, problems = rounds.build(self.export)
                self.assertEqual((rows[0]["plant_site"], rows[0]["site_source"]), (None, "incomplete"))
                self.assertEqual((counts["plant_site from default A"], problems), (0, []))
        self.write([location, planter], self.EVENTS[:1])
        rows, _, _ = rounds.build(self.export)
        self.assertEqual((rows[0]["plant_site"], rows[0]["site_source"]), (0, "omitted"))

    def test_repeated_planted_at_site_stays_null_even_with_the_rpc_site(self):
        self.write([*self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0), rpc_site=0),
                    (1300, 110, 77, "PlantedAtSite", 1, None),
                    (1300, 111, 77, "PlantedAtSite", 2, None)], self.EVENTS[:2])
        rows, counts, problems = rounds.build(self.export)
        self.assertEqual(problems, [])
        self.assertIsNone(rows[0]["plant_site"])
        self.assertEqual(counts["plant_site repeated in a round (left null)"], 1)
        self.assertEqual(rows[0]["site_source"], "ambiguous")
        self.assertEqual(counts["plant_site from default A"], 0)

    def test_an_unusable_planted_at_site_does_not_default_to_a(self):
        self.write([*self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0)),
                    (1300, 110, 77, "PlantedAtSite", None, None)], self.EVENTS[:2])
        rows, counts, _ = rounds.build(self.export)
        self.assertIsNone(rows[0]["plant_site"])
        self.assertEqual(rows[0]["site_source"], "unreadable")
        self.assertIsNone(rows[0]["site_agrees_with_destination"])
        self.assertEqual(counts["plant_site from default A"], 0)
        self.assertEqual(counts["plants without a plant_site"], 1)

    def test_a_truncated_plant_call_does_not_default_to_a(self):
        bare = (1300, 105, 46, "BombPlantedRPC", None, None)
        self.write([*self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0)), bare], self.EVENTS[:2])
        rows, counts, problems = rounds.build(self.export)
        self.assertIsNone(rows[0]["plant_site"])
        self.assertEqual(problems, [])
        self.assertEqual((counts["truncated BombPlantedRPC rows"], counts["plant_site from default A"],
                          counts["plants without a plant_site"]), (1, 0, 1))

    def test_a_truncated_plant_call_still_takes_a_replicated_site(self):
        bare = (1300, 105, 46, "BombPlantedRPC", None, None)
        self.write([*self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0), rpc_site=1), bare], self.EVENTS[:2])
        rows, _, _ = rounds.build(self.export)
        self.assertEqual(rows[0]["plant_site"], 1)

    def test_a_null_planted_at_site_does_not_discard_a_real_value(self):
        self.write([*self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0)),
                    (1300, 110, 77, "PlantedAtSite", None, None),
                    (1300, 111, 77, "PlantedAtSite", 1, None)], self.EVENTS[:2])
        rows, counts, _ = rounds.build(self.export)
        self.assertEqual(rows[0]["plant_site"], 1)
        self.assertEqual(counts["plant_site from PlantedAtSite"], 1)
        self.assertEqual(counts["plant_site repeated in a round (left null)"], 0)

    def test_attempts_taps_half_and_defuser_come_from_their_rpc_and_state(self):
        fields = [
            *self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0)),
            (1100, 10, 46, "BombPlantStartRPC.Planter", None, None),  # a tap that never planted
            (1110, 11, 46, "BombPlantCancelRPC", None, None),
            (1200, 20, 46, "BombPlantStartRPC.Planter", None, None),
            (1200, 20, 46, "BombPlantStartRPC.PlantSite", None, None),  # one RPC, two rows
            (1400, 30, 88, "BombDefuseState", 1, None), (1400, 30, 88, "CurrentDefuser", 770, None),
            (1450, 31, 88, "BombDefuseState", 0, None), (1450, 31, 88, "CurrentDefuser", 0, None),
            (1500, 32, 88, "BombDefuseState", 1, None), (1500, 32, 88, "CurrentDefuser", 578, None),
            (1600, 33, 88, "CurrentDefuseSection", 1, None),
            (1700, 34, 88, "BombDefuseState", 2, None), (1700, 34, 88, "CurrentDefuseSection", 2, None),
            *self.plant(2300, self.SITE_B, (4.0, 5.0, 6.0), packet=300)]
        self.write(fields, self.EVENTS)
        rows, counts, problems = rounds.build(self.export)
        self.assertEqual(problems, [])
        first, second = rows
        self.assertEqual((first["plant_attempts"], second["plant_attempts"]), (2, 0))
        self.assertEqual((first["defuse_taps"], second["defuse_taps"]), (2, 0))
        self.assertEqual((first["defuse_reached_half"], second["defuse_reached_half"]), (True, False))
        self.assertEqual((first["defuser_guid"], second["defuser_guid"]), (578, None))
        self.assertEqual(counts["BombPlantStartRPC invocations"], 2)

    def test_half_section_and_defuser_clock_endpoints_are_inclusive(self):
        for time, expected in ((1299, None), (1300, 770), (1800, 770), (1801, None)):
            with self.subTest(time=time):
                self.write([*self.plant(1300, self.SITE_A, (1., 2., 3.)),
                            (1600, 33, 88, "CurrentDefuseSection", 1, None),
                            (time, 34, 88, "CurrentDefuser", 770, None)], self.EVENTS[:3])
                rows, _, problems = rounds.build(self.export)
                self.assertEqual(problems, [])
                self.assertIs(rows[0]["defuse_reached_half"], True)
                self.assertEqual(rows[0]["defuser_guid"], expected)

    def test_defuse_rpc_pairs_alone_cannot_establish_a_restart_or_tap(self):
        fields = [*self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0)),
                  (1400, 30, 46, "BombDefuseStartRPC.Defuser", None, None),
                  (1400, 31, 88, "BombDefuseState", 1, None),
                  (1450, 32, 46, "BombDefuseStopRPC", None, None),
                  (1450, 33, 46, "BombDefuseStartRPC.Defuser", None, None),
                  (1500, 34, 88, "BombDefuseState", 0, None),
                  (1600, 35, 46, "BombDefuseStartRPC.Defuser", None, None),
                  (1600, 36, 46, "BombDefuseStopRPC", None, None),
                  (1650, 37, 46, "BombDefuseStartRPC.Defuser", None, None),
                  (1650, 38, 47, "BombDefuseStopRPC", None, None),
                  (1700, 39, 88, "BombDefuseState", 1, None)]
        self.write(fields, self.EVENTS[:2])
        rows, counts, problems = rounds.build(self.export)
        self.assertEqual(problems, [])
        self.assertEqual(rows[0]["defuse_taps"], 2)
        self.assertEqual(counts["BombDefuseStartRPC invocations"], 4)
        self.assertEqual(counts["defuse start RPCs without a defusing write"], 3)
        self.assertEqual(counts["defusing writes without a start RPC"], 1)
        self.assertEqual(counts["defuse taps recovered from paired RPCs"], 0)
        self.assertEqual(counts["uncorroborated defuse RPC pairs"], 2)

    def test_missing_or_zero_component_keys_cannot_pair_a_tap(self):
        for actor, component in ((46, None), (46, 0), (0, 500), (46, 46)):
            with self.subTest(actor=actor, component=component):
                self.write([(1400, 30, actor, rounds.DEFUSE_START, 88, None, component),
                            (1400, 31, actor, rounds.DEFUSE_STOP, None, None, component)], self.EVENTS[:2])
                rows, counts, _ = rounds.build(self.export)
                self.assertIsNone(rows[0]["defuse_taps"])
                self.assertEqual(counts["uncorroborated defuse RPC pairs"], 0)

    def test_a_defuser_is_named_only_on_a_defused_round(self):
        """A defuse that was abandoned names nobody."""
        self.write([*self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0)),
                    (1400, 30, 88, "BombDefuseState", 1, None), (1400, 30, 88, "CurrentDefuser", 770, None)],
                   [("roundStarted", 1010, 0), ("spikePlanted", 1300, None), ("spikeExploded", 1900, None)])
        rows, _, _ = rounds.build(self.export)
        self.assertEqual((rows[0]["defuse_taps"], rows[0]["defuser_guid"]), (1, None))

    def test_a_cleared_or_preplant_defuser_is_not_credited(self):
        for writes in ([(1200, 20, 88, "CurrentDefuser", 770, None)],
                       [(1400, 30, 88, "CurrentDefuser", 770, None), (1500, 31, 88, "CurrentDefuser", 0, None)]):
            with self.subTest(writes=writes):
                self.write([*self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0)), *writes], self.EVENTS[:3])
                rows, _, _ = rounds.build(self.export)
                self.assertIsNone(rows[0]["defuser_guid"])

    def test_plant_calls_use_an_exact_name_and_count_repeated_parameters(self):
        fields = [(1200, 20, 46, "BombPlantStartRPC.Planter", 1, None),
                  (1200, 20, 46, "BombPlantStartRPC.PlantSite", 1, None),
                  (1200, 20, 46, "BombPlantStartRPC.Planter", 2, None),
                  (1300, 40, 46, "BombPlantStartRPCExtra", None, None)]
        for subset, expected in ((fields[:-1], 2), (fields[-1:], None), (fields[:2], 1),
                                 ([fields[0], (*fields[1], 600)], 2), ([fields[0], (1200, *fields[3][1:]), fields[1]], 2)):
            with self.subTest(expected=expected):
                self.write(subset, self.EVENTS[:1])
                rows, counts, _ = rounds.build(self.export)
                self.assertEqual(rows[0]["plant_attempts"], expected)
                self.assertEqual(counts["BombPlantStartRPC invocations"], expected or 0)

    def test_unknown_plant_sites_cannot_reach_the_public_site_column(self):
        for name in (rounds.PLANTED_AT_SITE, rounds.RPC_PLANT_SITE):
            for value in (-1, 3):
                with self.subTest(name=name, value=value):
                    self.write([(1300, 20, 46, name, value, None)], self.EVENTS[:2])
                    self.assert_export_refused(rounds.main, self.export, self.export.parent / "out.parquet",
                                               prior=b"saved")

    def test_same_time_defuser_writes_keep_file_order_even_when_guid_decreases(self):
        self.write([*self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0)),
                    (1400, 30, 88, "BombDefuseState", 1, None),
                    (1400, 32, 88, "CurrentDefuser", 900, None),
                    (1400, 31, 88, "CurrentDefuser", 100, None),
                    (1700, 34, 88, "BombDefuseState", 2, None)],
                   [("roundStarted", 1010, 0), ("spikePlanted", 1300, None), ("spikeDefused", 1700, None)])
        rows, _, problems = rounds.build(self.export)
        self.assertEqual(problems, [])
        self.assertEqual(rows[0]["defuser_guid"], 100)

    def test_a_same_time_null_defuser_does_not_crash_the_sort(self):
        self.write([*self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0)),
                    (1400, 30, 88, "BombDefuseState", 1, None),
                    (1400, 31, 88, "CurrentDefuser", 770, None),
                    (1400, 32, 88, "CurrentDefuser", None, None),
                    (1700, 34, 88, "BombDefuseState", 2, None)],
                   [("roundStarted", 1010, 0), ("spikePlanted", 1300, None), ("spikeDefused", 1700, None)])
        rows, _, _ = rounds.build(self.export)
        self.assertEqual(rows[0]["defuser_guid"], 770)

    def test_an_empty_name_table_still_requires_text_for_the_selected_column(self):
        for table, key, text, read in (("net_guids", "net_guid", "path", rounds._site_actors),
                                       ("actors", "actor_net_guid", "class_path", rounds._ceremony_classes)):
            pq.write_table(pa.table({key: pa.array([], pa.uint32()), text: pa.array([], pa.binary())}),
                           self.export / (table + ".parquet"))
            with self.subTest(table=table), self.assertRaisesRegex(ValueError, f"string column for {text}"):
                read(self.export, {})

    def test_a_named_value_after_a_null_is_kept_not_ignored(self):
        pq.write_table(pa.table({
            "net_guid": pa.array([7, 7], pa.uint32()),
            "path": pa.array([None, "BombDestination_A3"], pa.string())}),
            self.export / "net_guids.parquet")
        counts = {}
        found = rounds._named(self.export, "net_guids", "path",
                              lambda b: b.column("net_guid").is_valid(), counts, "conflicts")
        self.assertEqual(found, {7: "BombDestination_A3"})
        self.assertEqual(counts, {})

    def test_a_count_is_null_when_the_replay_never_replicates_its_field(self):
        self.write(self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0)), self.EVENTS[:2])
        rows, _, _ = rounds.build(self.export)
        self.assertEqual([(r["plant_attempts"], r["defuse_taps"], r["defuse_reached_half"],
                           r["ultimates_used"]) for r in rows], [(None,) * 4] * 2)

    def test_ultimates_and_the_ceremony_are_filed_by_round(self):
        fields = [(1500, 50, 46, "ChosenCeremonyForRound", 306, None),
                  (2000, 51, 46, "ChosenCeremonyForRound", 0, None),
                  (2600, 52, 46, "ChosenCeremonyForRound", 54, None)]
        self.write(fields, [*self.EVENTS[:1], ("characterUltimateUsed", 1200, None),
                            ("characterUltimateUsed", 1300, None), ("roundStarted", 2010, 1),
                            ("switchTeams", 1500, 0)])
        rows, counts, problems = rounds.build(self.export)
        self.assertEqual(problems, [])
        self.assertEqual([(r["ceremony"], r["ultimates_used"]) for r in rows],
                         [("ClutchCeremony_C", 2), ("DefaultCeremony_C", 0)])
        self.assertEqual((counts["switchTeams events"], counts["switchTeams events on a side-switch round"]),
                         (1, 0))

    def test_a_ceremony_actor_the_export_does_not_know_is_counted(self):
        self.write([(1500, 50, 46, "ChosenCeremonyForRound", 4242, None)], self.EVENTS[:1], actors={})
        rows, counts, _ = rounds.build(self.export)
        self.assertEqual((rows[0]["ceremony"], counts["ceremony GUIDs without a class"]), (None, 1))

    def test_denied_lookup_tables_fail_without_replacing_the_output(self):
        self.write([*self.plant(1300, self.SITE_A, (1.5, -2.5, 3.0)),
                    (1500, 50, 46, rounds.CEREMONY, self.CEREMONY_ACTOR, None)], self.EVENTS[:2])
        out = self.export.parent / "rounds.parquet"
        for name in ("net_guids.parquet", "actors.parquet"):
            with self.subTest(table=name), denied_stat(self.export / name):
                self.assert_export_refused(rounds.main, self.export, out, prior=b"previous")

    def test_float_optional_field_keys_fail_cleanly_when_present(self):
        self.write([*self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0)),
                    (1200, 20, 46, "BombPlantStartRPC.Planter", None, None)], self.EVENTS[:2])
        self.assert_rejects_float_keys(rounds, ("fields", "packet_id"), ("fields", "actor_net_guid"))

    def test_site_and_ceremony_lookup_keys_must_be_integers(self):
        self.write([*self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0)),
                    (1500, 50, 46, rounds.CEREMONY, self.CEREMONY_ACTOR, None)], self.EVENTS[:2])
        self.assert_rejects_float_keys(rounds, ("actors", "actor_net_guid"), ("net_guids", "net_guid"))

    def test_out_of_range_ceremony_planter_and_defuser_references_are_refused(self):
        for name in (rounds.CEREMONY, rounds.PLANTER, rounds.DEFUSER):
            for value in (-1, 2**32):
                with self.subTest(name=name, value=value):
                    plant = self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0),
                                       planter=value if name == rounds.PLANTER else 1220)
                    if name != rounds.PLANTER:
                        plant.append((1500, 31, 88, name, value, None))
                    self.write(plant, self.EVENTS[:3])
                    self.assert_export_refused(rounds.main, self.export, self.export.parent / "out.parquet",
                                               prior=b"previous")

    def test_missing_optional_columns_and_null_word0_are_preserved(self):
        self.write([*self.plant(1300, self.SITE_A, (1.0, 2.0, 3.0)),
                    (1200, 20, 46, "BombPlantStartRPC.Planter", None, None)],
                   [("roundStarted", 1010, None), ("spikePlanted", 1300, None)])
        path, out = self.export / "fields.parquet", self.export.parent / "rounds.parquet"
        pq.write_table(read_parquet(path).drop(["packet_id", "actor_net_guid"]), path)
        code, _, stderr = run_cli(rounds.main, "--export", self.export, "--out", out)
        self.assertEqual((code, stderr), (0, ""))
        rows = read_parquet(out).to_pylist()
        self.assertEqual([(r["round_number"], r["plant_x"], r["plant_site"], r["plant_attempts"])
                          for r in rows], [(None, 1.0, None, 1), (None, None, None, 0)])

    def test_unverified_team_pairs_cannot_pass_the_winner_check(self):
        winner = {"TeamName": "Blue", "TeamRole": "defender"}
        loser = {"TeamName": "Red", "TeamRole": "attacker"}
        for rows in ((winner, winner), (loser, loser), (loser,), (winner, {}),
                     (winner, dict(loser, TeamName="Other")), (winner, dict(loser, TeamRole="unknown"))):
            with self.subTest(rows=rows):
                entry = {f"TeamResults[{i}].{k}": v for i, pair in enumerate(rows)
                         for k, v in {**pair, "TeamOutcome": 2}.items()}
                counts = dict.fromkeys(rounds.COUNT_KEYS, 0)
                problems = []
                rounds._check_team_results(entry, "Blue", "defender", counts, problems)
                self.assertTrue(problems)
                self.assertGreater(counts["TeamResults disagreeing with the winner"], 0)
                self.assertLessEqual(counts["TeamResults disagreeing with the winner"], len(rows))

    def test_noncanonical_round_result_indices_must_not_merge_with_the_winner(self):
        for index in ("00", " 0", "-0", "4096"):
            with self.subTest(index=index):
                self.write([(1400, 30, 88, f"RoundResults[{index}].RoundNumber", 0, None),
                            (1400, 30, 88, f"RoundResults[{index}].WinningTeam", None, "Blue")],
                           self.EVENTS[:1])
                self.assert_export_refused(rounds.main, self.export, self.export.parent / "out.parquet",
                                           prior=b"saved")

    def test_noncanonical_team_indices_and_missing_required_projections_fail_closed(self):
        out = self.export.parent / "rounds.parquet"
        for index in ("00", "-1", "1 ", "4096", "٢"):
            with self.subTest(index=index):
                fields = [(1400, 30, 88, f"RoundResults[0].{name}", val, label)
                          for name, val, label in [("RoundNumber", 0, None),
                                                   ("WinningTeam", None, "Blue"),
                                                   ("WinningTeamRole", None, "defender"),
                                                   (f"TeamResults[{index}].TeamName", None, "Blue"),
                                                   (f"TeamResults[{index}].TeamRole", None, "defender")]]
                self.write(fields, self.EVENTS[:1])
                self.assert_export_refused(rounds.main, self.export, out, prior=b"saved")
        self.write([], self.EVENTS[:1])
        path = self.export / "fields.parquet"
        table = read_parquet(path).slice(0, 0)
        for key in ("time_ms", "field_name", "value_i64", "value_str"):
            with self.subTest(column=key):
                pq.write_table(table.drop([key]), path)
                self.assert_export_refused(rounds.main, self.export, out, prior=b"saved")

    def test_team_results_must_repeat_the_winner(self):
        winner = result_rows(1500, 0, "Blue", "defender", "defuse")
        teams = [(1500, "RoundResults[0].TeamResults[0].TeamName", None, "Blue"),
                 (1500, "RoundResults[0].TeamResults[0].TeamRole", None, "defender"),
                 (1500, "RoundResults[0].TeamResults[1].TeamName", None, "Red"),
                 (1500, "RoundResults[0].TeamResults[1].TeamRole", None, "attacker"),
                 (1500, "RoundResults[0].TeamResults[1].TeamOutcome", 2, None)]
        pq.write_table(pa.table({
            "time_ms": pa.array([r[0] for r in [*phase_rows(1000), *winner, *teams]], pa.uint32()),
            "field_name": pa.array([r[1] for r in [*phase_rows(1000), *winner, *teams]],
                                   pa.string()).dictionary_encode(),
            "value_i64": pa.array([r[2] for r in [*phase_rows(1000), *winner, *teams]], pa.int64()),
            "value_str": pa.array([r[3] for r in [*phase_rows(1000), *winner, *teams]], pa.string())}),
            self.export / "fields.parquet")
        pq.write_table(pa.table({"group": pa.array(["roundStarted"], pa.string()),
                                 "time1": pa.array([1010], pa.uint32()),
                                 "word0": pa.array([0], pa.uint32())}), self.export / "events.parquet")
        _, counts, problems = rounds.build(self.export)
        self.assertEqual((problems, counts["TeamResults entries"],
                          counts["TeamResults disagreeing with the winner"]), ([], 2, 0))
        # Swap the roles: Blue now claims to be the attacker it did not win as.
        teams[1] = (1500, "RoundResults[0].TeamResults[0].TeamRole", None, "attacker")
        teams[3] = (1500, "RoundResults[0].TeamResults[1].TeamRole", None, "defender")
        fields = [*phase_rows(1000), *winner, *teams]
        pq.write_table(pa.table({
            "time_ms": pa.array([r[0] for r in fields], pa.uint32()),
            "field_name": pa.array([r[1] for r in fields], pa.string()).dictionary_encode(),
            "value_i64": pa.array([r[2] for r in fields], pa.int64()),
            "value_str": pa.array([r[3] for r in fields], pa.string())}), self.export / "fields.parquet")
        _, counts, problems = rounds.build(self.export)
        self.assertEqual(counts["TeamResults disagreeing with the winner"], 2)
        self.assertEqual(len(problems), 2)
