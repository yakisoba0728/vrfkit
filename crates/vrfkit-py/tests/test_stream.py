"""Listener semantics across the Python/native boundary."""

import tempfile
import threading
import unittest
import weakref
from dataclasses import FrozenInstanceError
from pathlib import Path

import vrfkit as sdk
from fixtures import PRIVATE, chunk, event, phases, preamble


class Streaming(unittest.TestCase):
    def test_phase_writes_and_unresolved_references(self):
        raw = (preamble() + event("roundStarted", 1200, 12) + event("unknown")
               + phases() + chunk(2) + event("characterDeath", 2000, 0, 42))
        seen = []
        counts = sdk.stream_gameplay(raw, seen.append)
        self.assertEqual(counts, sdk.EventCounts(
            emitted=5, round_started=1, round_phase_observed=3, character_death=1,
            unknown_events=1, unknown_phases=1,
        ))
        self.assertEqual([e.ordinal for e in seen], list(range(5)))
        self.assertEqual([e.time_ms for e in seen], [1200, 1000, 1000, 1000, 2000])
        self.assertEqual([(e.phase.kind, e.phase.wire_value) for e in seen[1:4]],
                         [("round_start", 3), ("round_start", 3), ("unknown", 247)])
        self.assertEqual(seen[-1].killer.status, "null")
        self.assertEqual(seen[-1].victim.status, "unresolved")
        with self.assertRaises(FrozenInstanceError):
            seen[-1].victim.net_guid = 1

    def test_all_native_kinds(self):
        pieces = [
            event("roundStarted", 3000, 4),
            event("characterDeath", 2000, 0, 18),
            event("unknown"),
            event("characterDeath", 2000, 24, 18),
            event("spikePlanted"),
            event("spikeExploded"),
            event("spikeDefused"),
            event("characterUltimateUsed", 5500, 8),
            event("switchTeams", 100, 4),
        ]
        raw = preamble() + b"".join(pieces)
        expected = [
            sdk.GameplayEvent(0, 3000, "round_started", round_number=4),
            sdk.GameplayEvent(1, 2000, "character_death", killer=sdk.ActorReference(0), victim=sdk.ActorReference(18)),
            sdk.GameplayEvent(2, 2000, "character_death", killer=sdk.ActorReference(24), victim=sdk.ActorReference(18)),
            sdk.GameplayEvent(3, 1000, "spike_planted"),
            sdk.GameplayEvent(4, 1000, "spike_exploded"),
            sdk.GameplayEvent(5, 1000, "spike_defused"),
            sdk.GameplayEvent(6, 5500, "character_ultimate_used", character=sdk.ActorReference(8)),
            sdk.GameplayEvent(7, 100, "switch_teams", completed_round=4),
        ]
        received = []
        counts = sdk.stream_gameplay(raw, received.append)
        self.assertEqual(counts, sdk.EventCounts(
            emitted=8, round_started=1, character_death=2, spike_planted=1, spike_exploded=1,
            spike_defused=1, character_ultimate_used=1, switch_teams=1, unknown_events=1,
        ))
        self.assertEqual(received, expected)
        self.assertNotIn(PRIVATE, repr(received))
        with self.assertRaises(FrozenInstanceError):
            received[0].kind = "changed"
        with self.assertRaises(FrozenInstanceError):
            counts.emitted = 1

    def test_late_failure_and_consumer_priority(self):
        class Stop(Exception):
            pass

        raw = preamble() + event() * 3 + chunk(3, b"broken")
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "synthetic"
            path.write_bytes(raw)
            for source in (path, raw):
                values = []
                with self.assertRaises(sdk.VrfContainerError):
                    sdk.stream_gameplay(source, values.append)
                self.assertEqual([e.ordinal for e in values], [0, 1, 2])
                for exc in (Stop(), KeyboardInterrupt(), sdk.VrfDecodeError("application")):
                    seen = []

                    def reject(value):
                        seen.append(value)
                        raise exc

                    with self.assertRaises(type(exc)) as caught:
                        sdk.stream_gameplay(source, reject)
                    self.assertIs(caught.exception, exc)
                    self.assertEqual(seen, values[:1])

    def test_reject_non_none(self):
        calls = []

        def wrong(value):
            calls.append(value)
            return False

        with self.assertRaises(sdk.VrfInputError):
            sdk.stream_gameplay(preamble() + event() * 2, wrong)
        self.assertEqual(len(calls), 1)

    def test_mutation_reentrancy_and_thread(self):
        caller = threading.get_ident()
        source = bytearray(preamble() + event() * 3)
        seen = []

        def receive(value):
            self.assertEqual(threading.get_ident(), caller)
            source.clear()
            self.assertEqual(sdk.validate(preamble())["exit_code"], 2)
            seen.append(value.ordinal)

        self.assertEqual(sdk.stream_gameplay(source, receive).emitted, 3)
        self.assertEqual(seen, [0, 1, 2])

    def test_events_are_not_retained(self):
        previous = None

        def consume(value):
            nonlocal previous
            if previous is not None:
                self.assertIsNone(previous())
            previous = weakref.ref(value)

        result = sdk.stream_gameplay(preamble() + event() * 4096, consume)
        self.assertEqual(result, sdk.EventCounts(emitted=4096, round_started=4096))
        self.assertIsNone(previous())

    def test_no_checkpoint_notifications(self):
        raw = preamble() + chunk(2, event())
        self.assertEqual(sdk.stream_gameplay(raw, self.fail), sdk.EventCounts())
