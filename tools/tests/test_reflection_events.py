"""Typed Event and Checkpoint observations from independent synthetic chunks."""
import struct
import unittest

import support
import reflection_events as events
from wire_bits import WireError

GLOBAL = events.RELEASE_PREFIX + "13.11"
CHINA = events.RELEASE_PREFIX + "china-13.11"


def string(value):
    data = value.encode("ascii") + b"\0"
    return struct.pack("<i", len(data)) + data


def chunk(group, meta, time, raw, ident="test"):
    return (string(ident) + string(group) + string(meta)
            + struct.pack("<IIi", time, time, len(raw)) + raw)


def event(group, *words, time=1250):
    seconds = time / 1000
    meta = str(words[0]) if group in ("roundStarted", "switchTeams") else ""
    if group == "bookmark":
        data = bytearray(b"F" * 36)
        for i in (8, 13, 18, 23):
            data[i] = ord("-")
        raw = struct.pack("<Ii", 12, 37) + bytes(data) + b"\0" + string("EReplayEventGroup::Bookmark")
        tag = name = exported = None
    else:
        n, tag, name = events.EVENT_LAYOUTS[group]
        raw = struct.pack(f"<I{n}I", tag, *words) + string(name)
        exported = struct.unpack("<f", struct.pack("<f", seconds))[0]
    raw += struct.pack("<f", seconds)
    row = dict(group=group, metadata=meta, time1=time, time2=time, payload_size=len(raw), raw_payload=raw,
               word0=words[0] if words else None, word1=words[1] if len(words) > 1 else None,
               payload_tag=tag, payload_name=name, payload_seconds=exported)
    return chunk(group, meta, time, raw), row


class EventObservations(unittest.TestCase):
    def test_scoped_event_and_exported_payload_agree(self):
        cases = [("roundStarted", 0), ("switchTeams", 2), ("spikePlanted",), ("spikeDefused",),
                 ("spikeExploded",), ("characterDeath", 0, 4), ("characterDeath", 6, 6),
                 ("characterUltimateUsed", 10), ("bookmark",)]
        for group, *words in cases:
            raw, row = event(group, *words)
            actual = events.event_chunk(raw, GLOBAL)
            self.assertEqual(actual, events.event_observation(row, GLOBAL, trailing_bytes=0))
            self.assertEqual((actual.time_ms, actual.seconds), (1250, 1.25))
            self.assertEqual(actual.kind, (group, tuple(words)))
            for trailer in (False, 1, None):
                with self.assertRaises(WireError):
                    events.event_observation(row, GLOBAL, trailing_bytes=trailer)
            with self.assertRaises(WireError):
                events.event_chunk(raw + b"\0", GLOBAL)
            with self.assertRaises(WireError):
                events.event_chunk(raw[:-1], GLOBAL)
            if group == "bookmark":
                with self.assertRaises(WireError):
                    events.event_chunk(raw, CHINA)
            else:
                self.assertEqual(events.event_chunk(raw, CHINA), actual)
        self.assertEqual(events.event_chunk(event("characterDeath", 0, 4)[0], GLOBAL).kind.death(), (None, 4))
        self.assertEqual(events.event_chunk(event("characterUltimateUsed", 6)[0], GLOBAL).kind.ultimate(), 6)

    def test_branch_coverage_includes_short_and_regional_ledgers(self):
        names = (*events.EVENT_LAYOUTS, "bookmark")
        for version, expected in [("11.06", 7), ("12.10", 1), ("12.11", 1), ("13.00", 1), ("13.03", 0),
                                  ("13.08", 6), ("13.09", 5), ("13.11", 8), ("china-13.11", 7)]:
            build = events.RELEASE_PREFIX + version
            self.assertEqual(sum(events.measured_event_group(build, group) for group in names), expected)
        self.assertFalse(events.measured_event_group("13.11", "characterDeath"))
        self.assertFalse(events.measured_event_group(CHINA, "RoundStarted"))

    def test_export_projections_cannot_substitute_for_metadata_and_raw_bytes(self):
        _, row = event("roundStarted", 1)
        for k, bad in [("word0", True), ("word1", 1), ("payload_tag", 4), ("payload_name", "RoundStarted"),
                       ("metadata", "01"), ("time2", 1251), ("payload_seconds", 1.0), ("payload_size", 46.0),
                       ("raw_payload", row["raw_payload"][:-1] + b"\x00")]:
            with self.assertRaises(WireError):
                events.event_payload(dict(row, **{k: bad}), GLOBAL)
        raw, row = event("bookmark")
        bad = bytearray(raw)
        bad[-73] = ord("_")
        with self.assertRaises(WireError):
            events.event_chunk(bytes(bad), GLOBAL)
        with self.assertRaises(WireError):
            events.event_payload(dict(row, word0=1), GLOBAL)

    def test_order_references_and_failed_updates(self):
        timeline = events.EventTimeline(GLOBAL)
        with self.assertRaises(WireError):
            timeline.observe(event("switchTeams", 0)[0])
        timeline.observe(event("roundStarted", 0)[0])
        for case in [("characterDeath", 2, 0), ("characterDeath", 2, 3), ("characterUltimateUsed", 3),
                     ("characterDeath", 5, 6), ("roundStarted", 2), ("switchTeams", 1)]:
            with self.assertRaises(WireError):
                timeline.observe(event(*case, time=1500)[0])
        self.assertEqual(timeline.rounds_started, 1)
        timeline.observe_row(event("switchTeams", 0)[1], trailing_bytes=0)
        with self.assertRaises(WireError):
            timeline.observe(event("roundStarted", 1, time=1000)[0])
        timeline.observe(event("roundStarted", 1, time=1300)[0])
        self.assertEqual(timeline.rounds_started, 2)

    def test_checkpoint_ordinal_is_a_claim_to_check_against_both_file_counts(self):
        def raw(index, number):
            return chunk("checkpoint", number, 1, bytes(10), "checkpoint" + index)

        for build in events.SAMPLED_29:
            position = events.checkpoint_position(raw("12", "13"), build)
            self.assertEqual(position, (12, 13, 1, 10))
            self.assertTrue(position.matches_order(12, 13))
            self.assertFalse(position.matches_order(13, 13))
            self.assertFalse(position.matches_order(12.0, 13))
        for bad in (raw("0", "0"), raw("0", "01"), raw("0", "+1"), raw("01", "2"), raw("1", "2")[:-1],
                    raw("1", "2") + b"\0", raw("4294967295", "4294967296")):
            with self.assertRaises(WireError):
                events.checkpoint_position(bad, GLOBAL)
