import json
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq

from tests.support.evidence import actor, field, ref
from tests.support.isolated import invoke
from tests.support.spike import BOMB, POSITION, beep, defuse, plant, prop, rpc, spike_export
from vrfkit_tools.extract.spike_interactions import build
from vrfkit_tools.parquet import Export, player_identity, spike_attempts, spike_calls, spike_clock
from vrfkit_tools.parquet.roster import Roster
from vrfkit_tools.parquet.spike_attempts import recovered_starts
from vrfkit_tools.wire import InputError, WireError


class SpikeTests(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve() / "export"

    def source(self, rows, **options):
        return Export.open(spike_export(self.root, rows=rows, **options))

    def test_local_dicts_preserve_null_calls_marker_and_independent_beep_evidence(self):
        groups = [spike_calls.CACHE, spike_calls.BOMB, spike_attempts.DESTINATION, "other",
                  spike_calls.CACHE, spike_calls.BOMB, spike_clock.CACHE, None, "other"]
        names = [None, spike_calls.STATE, spike_calls.SITE_EFFECT, "Instigator",
                 "BombPlantStartRPC", "SpawnedCharacter", None, "Instigator", "Instigator"]
        objects = [None] * 8 + [1]
        handles = [0, 0, 0, 0, 0, 15, 1, 0, 0]
        for beeps in (False, True):
            select = spike_attempts._probe(beeps)
            for step in (1, -1):
                plain = pa.record_batch([pa.array(groups[::step]), pa.array(names[::step]),
                                         pa.array(objects[::step]), pa.array(handles[::step], type=pa.uint32())],
                                        names=["group_path", "field_name", "object_net_guid", "handle"])
                encoded = pa.record_batch([a.dictionary_encode() if pa.types.is_string(a.type) else a
                                           for a in plain.columns], names=plain.schema.names)
                expected = list(range(7 if beeps else 5)) + [7]
                if step < 0:
                    expected = sorted(8 - i for i in expected)
                for batch in (plain, encoded):
                    with self.subTest(beeps=beeps, step=step, dtype=batch[0].type):
                        self.assertEqual(pc.indices_nonzero(select(batch)).to_pylist(), expected)

    def test_real_command_and_interleaved_beeps(self):
        path = invoke("spike_interactions", spike_export(self.root), "--with-beeps", directory=False)
        data = json.loads(path.read_bytes())
        attempt, = data["defuse_attempts"]
        self.assertEqual(7., attempt["progress_last"])
        self.assertEqual([1, 2], attempt["sections_written"])
        self.assertEqual([1], attempt["checkpoint_numbers"])
        self.assertTrue(attempt["bomb_has_been_defused"])
        self.assertEqual(8, attempt["credited_body_net_guid"])
        entry, = data["plant_attempts"]
        self.assertEqual(("omitted", "A", None), (entry["site_source"], entry["site"], entry["observed_site_index"]))
        self.assertEqual("defused", entry["clock"]["terminal"])
        self.assertEqual([None, 1], [row["state_code"] for row in data["beeps"]])
        self.assertEqual(20, data["beeps"][1]["prior_clock"]["remaining_s"])
        self.assertEqual(19, data["beeps"][1]["next_clock"]["remaining_s"])
        self.assertEqual(0, data["beep_counts"]["band_miss"])

    def test_body_write_scan_preserves_interleaving_and_conflicting_beep_slots(self):
        spawn = field("SpawnedCharacter", 11, 2, 8, group=player_identity.PLAYER_STATE_GROUPS[0])
        source = self.source([spawn, *plant(), *defuse()])
        reports = []
        for budget, reads in [(1 << 20, 1), (0, 2)]:
            with self.subTest(budget=budget), patch.object(player_identity, "PENDING_LIMIT", budget), \
                    patch.object(pq, "ParquetFile", wraps=pq.ParquetFile) as opened:
                reports.append(build(source, with_beeps=True))
                self.assertEqual(sum(call.args[0].name == "fields.parquet" for call in opened.call_args_list), reads)
        self.assertEqual(*reports)
        conflict = dict(prop(15, 700, 20.), field_name="SpawnedCharacter")
        with self.assertRaisesRegex(InputError, "clock label"):
            build(self.source([*plant(), conflict]), with_beeps=True)

    def test_damaged_beep_label_and_wrong_projection_fail(self):
        bad = dict(beep(700, 1), value_i64=2)
        for item in (bad, dict(prop(15, 700, 20.), field_name="Invalid")):
            with self.subTest(name=item["field_name"]), self.assertRaises(InputError):
                build(self.source([*plant(), item]), with_beeps=True)

    def test_zero_and_unknown_codes_are_diagnostics(self):
        rows = [*plant(), beep(625, 0), beep(650, 7), beep(720, 4)]
        counts = build(self.source(rows), with_beeps=True)["beep_counts"]
        self.assertEqual(1, counts["explicit_zero"])
        self.assertEqual(1, counts["unknown_code"])
        self.assertEqual(1, counts["band_miss"])
        self.assertEqual(3, counts["clock_unbracketed"])
        self.assertEqual(0, counts["skipped_step"])

    def test_site_witnesses_are_not_interchangeable(self):
        explicit = rpc("Planted", 600, POSITION, (8, ref(8)), (1, (bytes([1]), 2)))
        rows = [*explicit, *plant()[3:], prop(16, 605, 2)]
        entry, = build(self.source(rows))["plant_attempts"]
        self.assertEqual(("conflict", "A", None), (entry["site_source"], entry["destination_site"], entry["site"]))
        self.assertIsNone(entry["site_agrees_with_destination"])
        truncated = [*plant()[:3], *rpc("Planted", 600), *plant()[3:]]
        entry, = build(self.source(truncated))["plant_attempts"]
        self.assertEqual("unreadable", entry["site_source"])
        self.assertIsNone(entry["site"])

    def test_actor_close_needs_unique_terminal(self):
        exploded = rpc("Exploded", 1200)
        rows = [*plant(), prop(15, 950, .25)]
        for copies, status in ((0, None), (1, "exploded"), (2, None)):
            with self.subTest(copies=copies):
                data = build(self.source(rows + exploded * copies))
                clock = data["plant_attempts"][0]["clock"]
                self.assertEqual(status, clock["terminal"])
                self.assertEqual(0 if copies == 1 else None, clock["explosion_clock_error_ms"])

    def test_instant_paired_calls_need_clock_and_packet_order(self):
        rows = [*plant(), *rpc("DefuseStart", 710, (8, ref(8)), packet_id=701),
                *rpc("DefuseStop", 710, packet_id=702), prop(15, 710, 19.)]
        self.assertEqual({710: "instant"}, recovered_starts(self.source(rows)))
        attempt, = build(self.source(rows))["defuse_attempts"]
        self.assertEqual(("cancelled", 0), (attempt["outcome"], attempt["duration_ms"]))
        self.assertEqual({}, recovered_starts(self.source([*rows[:-1], prop(15, 710, 22.)])))
        self.assertEqual({}, recovered_starts(self.source([*rows[:-2], dict(rows[-2], packet_id=701), rows[-1]])))

    def test_restart_and_same_packet_cancellation_reset(self):
        who = 8, ref(8)
        rows = [*plant(), *rpc("DefuseStart", 700, who), prop(19, 700, 8), prop(18, 700, 1),
                *rpc("DefuseStop", 750), *rpc("DefuseStart", 750, who)]
        restarted = self.source([*rows, prop(20, 750, 1.)])
        self.assertEqual({750: "restart"}, recovered_starts(restarted))
        one, two = build(restarted)["defuse_attempts"]
        self.assertEqual("cancelled", one["outcome"])
        self.assertEqual(("restart", "bomb_closed"), (two["start_source"], two["outcome"]))
        reset = [*rows, *rpc("DefuseStop", 750), prop(15, 750, 19.), prop(18, 750, 0), prop(19, 750, 0), prop(20, 750, 0.)]
        second = build(self.source(reset))["defuse_attempts"][1]
        self.assertEqual(("instant", 0, 0), (second["start_source"], second["duration_ms"], second["progress_writes"]))

    def test_wrong_channel_and_wake(self):
        dormant = actor(12, BOMB, 680, "dormant")
        wake = actor(12, BOMB, 690, channel_index=11)
        rows = [*plant(), prop(15, 700, 15.), prop(15, 800, 14., channel_index=11)]
        close = actor(12, BOMB, 1200, "close", channel_index=11)
        data = build(self.source(rows, extra=[dormant, wake, close], close=None))
        self.assertEqual(1, data["counts"]["TimedBomb rows outside the actor scope"])
        self.assertEqual(2, data["plant_attempts"][0]["clock"]["samples"])

    def test_wingman_requires_unique_start_rpc(self):
        path = spike_calls.BOT
        info = [actor(14, path, time=270)]
        pointer = field("Instigator", 280, 14, 8, bits=ref(8), group=path)
        rows = [pointer, *plant(14), *defuse(14)]
        data = build(self.source(rows, extra=info))
        self.assertEqual(8, data["defuse_attempts"][0]["credited_body_net_guid"])
        self.assertEqual(8, data["plant_attempts"][0]["credited_body_net_guid"])
        i = next(i for i, r in enumerate(rows) if r["field_name"] == "BombDefuseStartRPC.Defuser")
        rows.insert(i, rows[i])
        self.assertIsNone(build(self.source(rows, extra=info))["defuse_attempts"][0]["subject"])

    def test_strict_declared_decoder(self):
        source = self.source([*plant(), *defuse()])
        decoder = spike_calls.Decoder(Roster.read(source))
        groups = list(spike_calls.grouped((i, row) for i, row in source.fields() if spike_calls.relevant(row)))
        calls = [decoder.decode(run) for run in groups]
        self.assertEqual((8., 9., 10.), calls[1]["position"])
        self.assertEqual(1, next(r["checkpoint_number"] for r in calls if "checkpoint_number" in r))
        groups[1][1][1]["compatible_checksum"] = 9
        with self.assertRaises(WireError):
            decoder.decode(groups[1])


class SpikeEvidenceTests(unittest.TestCase):
    def read(self, records):
        from vrfkit_tools.extract.rounds import spike_evidence

        with TemporaryDirectory() as name:
            return spike_evidence(spike_export(Path(name).resolve(), rows=records))

    def test_explicit_window_requires_independent_completion_sources(self):
        evidence = self.read([*plant(), *defuse()])
        finished, = evidence.confirmed_completions()
        self.assertEqual(finished.character, 8)
        self.assertEqual(finished.completion_call.name, "BombDefusedRPC")
        self.assertEqual(finished.completion_flag.time_ms, finished.end.time_ms)
        self.assertEqual(evidence.defusing_at(12, finished.opening, finished.start.row), finished)
        self.assertIsNone(evidence.defusing_at(12, finished.opening, finished.end.row))
        self.assertIsNone(evidence.defusing_at(12, finished.opening + 1, finished.start.row))
        self.assertEqual(tuple(evidence.for_bomb(12)), evidence.writes)
        self.assertEqual(tuple(evidence.clocks_for(12, finished.opening)), evidence.clocks)
        for extra in ([prop(17, 1000, True)], rpc("Defused", 1000, (8, ref(8)))):
            data = self.read([*plant(), *defuse(), *extra])
            self.assertEqual(len(list(data.completions())), 1)
            self.assertFalse(list(data.confirmed_completions()))

    def test_censored_and_superseded_defuses(self):
        data = self.read([*plant(), prop(18, 800, 1), prop(18, 900, 1), prop(18, 950, 0), prop(18, 970, 1)])
        self.assertEqual([w.outcome for w in data.windows], ["superseded", "cancelled", "censored"])
        self.assertIsNone(data.defusing_at(12, data.windows[2].opening, data.windows[2].start.row))
        self.assertFalse(list(data.completions()))

    def test_countdown_equal_distance_chooses_prior_sample(self):
        data = self.read([*plant(), beep(650), prop(15, 700, 20.), beep(705, 0), beep(715, 4), beep(725, 7)])
        first, zero, known, unknown = data.beeps_for(12, data.ticks[0].opening)
        self.assertEqual(first.nearest(), first.prior_clock)
        self.assertEqual(first.next_clock, zero.nearest())
        self.assertTrue(first.band_agrees())
        self.assertIsNone(zero.band_agrees())
        self.assertFalse(known.band_agrees())
        self.assertIsNone(unknown.band_agrees())
        self.assertFalse(data.windows)

    def test_refused_slots_keep_source_ordinals(self):
        data = self.read([prop(15, 601, 10., value_f64=13.), dict(beep(630, 1), compatible_checksum=5),
                          prop(18, 700, 3), prop(18, 710, 1)])
        self.assertEqual(data.refused, (2, 3, 4))
        self.assertEqual(data.windows[0].start.row, 5)
        self.assertFalse(data.ticks)
