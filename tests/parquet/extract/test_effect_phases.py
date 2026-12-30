"""Pair exact receiver commands, refusing competing identities and partial screen evidence."""
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import pyarrow.parquet as pq

from tests.support.effects import (ACTIVATE, BASE, BOT, CLOUD, SCREEN, STOP, actor, field, opening, phase_export, screen,
                                   stopped, toggle)
from tests.support.evidence import packed
from tests.support.isolated import typed
from vrfkit_tools.extract.effect_phases import build
from vrfkit_tools.parquet.reader import FieldScan


class EffectPhaseTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve() / "source"

    def history(self, rows, **args):
        return build(phase_export(self.root, rows=rows, **args), with_programs=False, with_blinds=False, with_effects=False)

    def test_joined_selections_preserve_competitors_and_positions(self):
        rival = field(STOP + ".EffectID", 450, 8, 999, group="/Other", bits=packed("q", 1001))
        source = phase_export(self.root, rows=opening() + stopped() + [rival])
        histories = []
        for budget in (FieldScan.BUFFER_BYTES, 0):
            with self.subTest(budget=budget), patch.object(FieldScan, "BUFFER_BYTES", budget), \
                    patch.object(pq, "ParquetFile", wraps=pq.ParquetFile) as opened:
                histories.append(build(source))
                tables = [call.args[0].name for call in opened.call_args_list]
                self.assertEqual(tables.count("fields.parquet"), 1 if budget else 2)
        self.assertEqual(*histories)
        self.assertIsNone(histories[0].spans[0].first.loop.stop)

    def test_consumer_contract(self):
        typed("extract_effect_phases", source=phase_export(self.root), probe="""
history = bridge.build(root, with_blinds=False, with_effects=False, with_programs=False)
assert history.blinds is history.effects is history.programs is None
wall, trap, cloud = history.spans
assert [span.role for span in history.spans] == ["screen", "burrowed", "cloud"]
assert not history.refused and wall.duration_ms == 60 and trap.duration_ms == 40 and cloud.duration_ms == 150
for span in history.spans:
    assert span.censored is None and span.first.on is True and span.end.on is False
    for edge in (span.first, span.end):
        assert span.lifetime.includes(edge.at) and edge.at.actor == span.lifetime.actor
        assert edge.at.channel == span.lifetime.channel
        if span.role == "screen":
            assert edge.component.component and edge.component.clock() == edge.at.clock()
            assert edge.known_at.row == edge.component.row > edge.at.row
assert cloud.same_loop and cloud.first.loop.anchor == cloud.first.at
assert cloud.first.loop == cloud.end.loop and cloud.end.loop.stop.row > cloud.end.at.row
assert tuple(history.active_at(10, 449)) == (cloud,) and not tuple(history.active_at(10, 450))
assert next(history.command_stops())[1] == cloud.end.loop
""")

    def test_competing_id_even_without_a_well_formed_command(self):
        rival = field(STOP + ".EffectID", 450, 8, 999, group="/Other", bits=packed("q", 1001))
        history = self.history(opening() + stopped() + [rival])
        span, = history.spans
        self.assertFalse(span.same_loop)
        self.assertIsNone(span.end.loop)
        self.assertIsNone(span.first.loop.stop)
        replay = self.history(opening() + stopped() + stopped(480)[1:])
        self.assertTrue(replay.spans[0].same_loop)
        self.assertEqual(replay.loops[0].repeated_stops[0].at.time_ms, 480)
        malformed = dict(rival, field_name="ServerActiveEffects[0].EffectID", raw_bits=packed("q", 999)[0])
        self.assertFalse(self.history(opening() + [malformed] + stopped()).loops)

    def test_unpaired_screen_or_failed_projection_censors(self):
        rows = screen(100, True) + [toggle(SCREEN, 22, False, 130)]
        result = self.history(rows)
        self.assertEqual(result.refused[0].reason, "screen_pair")
        self.assertEqual(result.spans[0].censored, "invalidated")
        self.assertIsNone(result.spans[0].end)
        self.assertFalse(result.reading_at(2, None, "WallActivated", 3).value)
        self.assertFalse(list(result.observed(2, 0)))
        rows[2]["value_bool"] = True
        self.assertIsNone(self.history(rows).reading_at(2, None, "WallActivated", 3))

    def test_zero_length_and_censored(self):
        rows = [toggle(BOT, 61, True, 210), toggle(BOT, 61, False, 210), toggle(BOT, 61, True, 220)]
        history = self.history(rows, people=[actor(8, BOT), actor(8, BOT, 250, "close")])
        point, tail = history.spans
        self.assertEqual(point.duration_ms, 0)
        self.assertEqual(tail.censored, "closed")
        self.assertFalse(tail.initial)
        self.assertIsNone(tail.duration_ms)
        self.assertEqual(self.history(rows[:1]).spans[0].censored, "stream_end")

    def test_parent_window_and_call_receiver(self):
        rows = opening()
        rows[0]["raw_bits"] = packed("q", 500)[0]
        self.assertFalse(self.history(rows + stopped()).spans)
        end = stopped()
        end[1]["channel_index"] = 999
        self.assertFalse(self.history(opening() + end).spans[0].same_loop)
        single = [toggle(ACTIVATE, 2, True, 150), toggle(SCREEN, 22, True, 150)]
        self.assertEqual(self.history(single).refused[0].reason, "screen_pair")
