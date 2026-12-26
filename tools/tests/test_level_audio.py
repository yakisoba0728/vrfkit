"""Invented audio calls, event times and actor records."""
import json
import unittest

import pyarrow as pa
import pyarrow.parquet as pq

from support import TempDirTestCase
from check_checksum_types import compatible_checksum
import extract_recovered_rpcs as extractor
from test_recovered_rpcs import body, calls, command, fixture, read, unresolved
from wire_bits import WireError
from wire_fixtures import BitWriter

BUILD = "++Ares-Core+release-13.02"
CORE = "/Game/Audio/Core/AmbientAudio.AmbientAudio_C"
BREEZE = ("/Game/Audio/Aud_Blueprints/Aud_AmbientAudio/Breeze/"
          "AmbientAudio_Breeze_Def_Pipe.AmbientAudio_Breeze_Def_Pipe_C")
CNC = "_ClassNetCache"
MULTI = "MulticastPlayAmbientAudio"
PLAY = "PlayAmbientAudio"
WORD = {0: ("RandomInt", 1312762680)}
DECL = {
    CORE + CNC: {0: (MULTI, 3961977633)}, CORE + ":" + MULTI: WORD,
    BREEZE + CNC: {0: (PLAY, 3670618462)}, BREEZE + ":" + PLAY: WORD,
}
SLOTS = {CORE + CNC: {1}, CORE + ":" + MULTI: {3}, BREEZE + CNC: {1}, BREEZE + ":" + PLAY: {2}}
ACTOR = "AmbAud_Bonsai_ASewer_Drips"
PIPE = "AmbientAudio_Breeze_Def_Pipe2_5"


def audio(value=123456, width=32):
    return command(0, 1, body((0, BitWriter().write(value, width))))


def decode(leaf=ACTOR, payload=None, decl=DECL, slots=SLOTS, build=BUILD):
    return read(leaf, payload or audio(), decl, slots, build=build)


class LayoutTests(unittest.TestCase):
    def test_multiposition_cache_inherits_parameter_declaration_from_core(self):
        group = "/Game/Audio/Core/AmbientAudio_MultiPosition.AmbientAudio_MultiPosition_C" + CNC
        decl, slots = {**DECL, group: DECL[CORE + CNC]}, {**SLOTS, group: {1}}
        for name in ("AmbAud_MP_Bonsai_ASewer_Pipes", "AmbAud_MP_Bonsai_ASewer_Pipes_Rnd1",
                     "AmbAud_MP_Bonsai_ASewer_Pipes_LNG", "AmbAud_MultiP_Canyon_AtkSideBridge_SplitWorld_Gust",
                     "AmbAud_MultiP_Canyon_AtkSpawn_SplitWorld_Gusts"):
            result = decode(name, decl=decl, slots=slots)
            self.assertEqual(result["declaration_group"], group)
            self.assertEqual(result["parameter_group"], CORE + ":" + MULTI)
            with self.assertRaises(WireError):
                decode(name, decl=DECL, slots=slots)
            with self.assertRaises(WireError):
                decode(name, decl=decl, slots={**slots, group: {2}})
            with self.assertRaises(WireError):
                decode(name, decl={k: v for k, v in decl.items() if k != CORE + ":" + MULTI}, slots=slots)
        self.assertEqual(decode(ACTOR, decl=decl, slots=slots)["declaration_group"], CORE + CNC)

    def test_static_declarations_and_one_bit_selector(self):
        self.assertEqual(compatible_checksum("RandomInt", "int32"), 1312762680)
        envelope = audio()
        raw, width = envelope.to_bytes()
        self.assertEqual(width, 66)
        self.assertEqual(int.from_bytes(raw, "little"), (57 << 2) | (2 << 10) | (64 << 18) | (123456 << 26))
        for leaf, path, function in ((ACTOR, CORE, MULTI), (PIPE, BREEZE, PLAY)):
            result = decode(leaf, envelope)
            self.assertEqual((result["function"], result["parameter_group"]), (function, path + ":" + function))
            self.assertEqual((result["slots"], result["body_bit_count"]), (1, 57))
            self.assertEqual(result["parameters"], [
                {"handle": 0, "name": "RandomInt", "compatible_checksum": 1312762680,
                 "bit_offset": 26, "bit_count": 32, "value": 123456}])

    def test_measured_levels_and_missing_or_contradictory_slots(self):
        with self.assertRaisesRegex(WireError, "unvalidated_build"):
            decode(build="++Ares-Core+release-13.05")
        with self.assertRaises(WireError):
            decode(leaf=ACTOR + "_2")
        for leaf, path, function in ((ACTOR, CORE, MULTI), (PIPE, BREEZE, PLAY)):
            for group in (path + CNC, path + ":" + function):
                for count in (set(), SLOTS[group] | {4}, {4}):
                    with self.assertRaises(WireError):
                        decode(leaf, slots={**SLOTS, group: count})
                bad = {**DECL, group: {0: (DECL[group][0][0], 7)}}
                with self.assertRaisesRegex(WireError, "declaration_mismatch"):
                    decode(leaf, decl=bad)

    def test_exact_positive_integer_and_no_unmeasured_spline(self):
        self.assertEqual(decode(payload=audio(1 << 29))["parameters"][0]["value"], 1 << 29)
        for bad in (audio(0), audio(-5), audio((1 << 29) + 1), audio(width=31), audio(width=33),
                    command(0, 1), command(0, 1, body()), command(1, 1, body()),
                    command(0, 1, body((0, BitWriter().write(7, 32)), (1, BitWriter().write(1, 32)))),
                    command(0, 1, body((0, BitWriter().write(7, 32)), checksum=True)),
                    audio().write(0, 1)):
            with self.assertRaises(WireError):
                decode(payload=bad)


def example(root, *, times=(939,), path="Bonsai_Audio", channel=26, opened=939, duplicate=False):
    row = unresolved(ACTOR, audio(), None, actor_net_guid=101)
    src = fixture(root, [row], declarations=DECL)
    manifest = src / "manifest.json"
    doc = json.loads(manifest.read_text(encoding="utf-8"))
    doc["replay_build"] = BUILD
    manifest.write_text(json.dumps(doc), encoding="utf-8")
    n = 1 + int(duplicate)
    pq.write_table(pa.table({"actor_net_guid": [101] * n, "event": ["open"] * n,
                             "class_path": pa.array([None] * n, pa.string()), "time_ms": [opened] * n,
                             "packet_id": [151] * n, "channel_index": [channel] * n}), src / "actors.parquet")
    pq.write_table(pa.table({"net_guid": [101, 103, 105], "path": [ACTOR, "PersistentLevel", path],
                             "outer_net_guid": [103, 105, 107]}), src / "net_guids.parquet")
    pq.write_table(pa.table({"group_path": list(SLOTS), "declared_slots": [1, 3, 1, 2]}),
                   src / "checkpoint_export_groups.parquet")
    pq.write_table(pa.table({"group": ["spikePlanted", *(["roundStarted"] * len(times))],
                             "time1": [940, *times]}), src / "events.parquet")
    receipt = extractor.extract(src, root / "out")
    record, = calls(root / "out")
    return receipt, record


class EvidenceTests(TempDirTestCase):
    def test_nontext_group_cannot_discard_an_audio_round_start(self):
        for labels in ([b"roundStarted"], []):
            root = self.tmp()
            example(root)
            src = root / "export"
            table = pa.table({"group": pa.array(labels, pa.binary()), "time1": [939] * len(labels)})
            pq.write_table(table, src / "events.parquet")
            with self.subTest(labels=labels):
                with self.assertRaisesRegex(ValueError, "group"):
                    extractor.extract(src, root / "invalid")
                self.assertFalse((root / "invalid").exists())

    def test_only_round_started_and_its_actual_row(self):
        for tick in (939, 940):
            receipt, record = example(self.tmp(), times=(500, tick))
            self.assertEqual(receipt["functions"], {MULTI: 1})
            self.assertIn("events.parquet", receipt["input_sha256_before"])
            self.assertEqual(record["level"]["round_start"], {"physical_row_ordinal": 2, "time1": tick})
            self.assertEqual(record["level"]["open"]["packet_id"], 151)

    def test_failures_preserve_the_original_window(self):
        for changes in ({"times": ()}, {"times": (938,)}, {"times": (941,)}, {"times": (940, 940)},
                        {"times": (939, 940)}, {"path": "Bonsai_Audio_Spatial"}, {"opened": 941},
                        {"channel": 27}, {"duplicate": True}):
            receipt, record = example(self.tmp(), **changes)
            self.assertEqual(receipt["counts"]["rejected"], 1)
            self.assertIsNone(record["call"])
            self.assertEqual(record["raw_bits_hex"], audio().to_bytes()[0].hex())
