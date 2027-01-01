"""Installed SDK tests using generated local observations only."""
import inspect
import json
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from importlib.util import find_spec
from pathlib import Path
from struct import pack
from unittest.mock import patch

import vrfkit
from fixtures import PRIVATE, chunk, event, phases, preamble, text, words
from vrfkit import _native as native
from vrfkit import dataframes as df


def movement():
    """Two submoves in one packet followed by a late roster binding.

    Only the two encoded actor packets are opaque. They come from
    vrf-testkit movement::viewer_replay(Build::V1311), with synthetic actors.
    """
    controller = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C"
    state = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
    method = "ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous"

    def packed(n):
        return bytes([2 * n]) if n < 128 else bytes([2 * (n % 128) + 1, 2 * (n // 128)])

    def frame(seconds, actor, path, groups, packet):
        schema = bytearray(packed(sum(len(fields) + 1 for _, _, _, fields in groups)))
        for index, name, slots, fields in groups:
            schema += packed(index) + packed(1) + text(name) + packed(slots) + b"\0"
            for handle, key, checksum in fields:
                schema += packed(index) + b"\0\1" + packed(handle) + words(checksum) + b"\0" + text(key) + words(0)
        declaration = packed(actor) + b"\1\0" + text(path)
        return (pack("<If", 0, seconds) + schema + packed(1) + words(len(declaration)) + declaration
                + bytes(19) + words(len(packet)) + packet + bytes(5))

    poses = frame(1.25, 3, controller, [
        (7, controller + "_ClassNetCache", 23, [(0, method, 1292596038)]),
        (8, "/Script/ShooterGame.ReplayPlayerController:" + method, 6,
         [(1, "RemoteCharacterUpdates", 3517287995), (2, "ShooterCharacterNetGuidValue", 1346155746),
          (3, "ComponentDataStream", 639077222)]),
    ], bytes.fromhex(
        "93000a100f08060000608783609304b404714e42b8307f30d30000020000043a"
        "d94b933d0000e88cb5158121bd0200cc6a21a5b2b9ca06840000548bce56d420"
        "00050000d2860b500000e0532829002000a0361b2080c572d37374c822536083"
        "0100802000008cc73212240010adbf74000000400100605457be54925213"))
    roster = frame(1.5, 5, state, [
        (9, state, 199, [(23, "Subject", 739601100), (198, "SpawnedCharacter", 1413303948)]),
    ], bytes.fromhex(
        "13010adc06180a00f084010028088389242501a061e4743c7438f4d0d0e149a5"
        "b71e5143874383fb0dfa8bb02035719746b03024c0987cbb3f3434d6"))
    size = len(poses) + len(roster)
    return preamble() + event() + chunk(1, words(1250, 1500, size, size) + poses + roster)


class NativeColumns(unittest.TestCase):
    def test_inventory_and_signatures(self):
        self.assertEqual(native.list_event_tables(),
                         "rounds kills damage shots spike_events economy players gameplay_events".split())
        fields = "time_ms round_number player team agent x y z yaw pitch alive hp armor weapon has_spike".split()
        self.assertEqual(native.list_tick_fields(), fields)
        self.assertEqual(df.list_tick_fields(), fields)
        self.assertEqual(str(inspect.signature(native.parse_ticks_columns)), "(path, sample_hz=12, fields=None)")
        self.assertEqual(str(inspect.signature(native.parse_events_columns_bytes)), "(data, kinds=None)")

    def test_path_bytes_and_viewer_agree(self):
        raw = movement()
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "synthetic"
            path.write_bytes(raw)
            for hz in (0, 12, 1000):
                ticks = native.parse_ticks_columns_bytes(raw, sample_hz=hz)
                self.assertEqual(ticks, native.parse_ticks_columns(path, hz))
                self.assertEqual(ticks, native.parse_ticks_columns(str(path), hz))
                self.assertEqual(list(ticks), df.list_tick_fields())
                for kind in (bytes, bytearray, memoryview):
                    self.assertEqual(df.parse_ticks(kind(raw), sample_hz=hz), ticks)
                viewer = json.loads(vrfkit.to_vrfview_bytes(raw, sample_hz=hz))
                self.assertEqual([ticks[k][0] for k in ("time_ms", "x", "y", "z", "yaw", "pitch")],
                                 viewer["tracks"][0]["samples"])
                self.assertEqual(ticks["x"], [2.0])
                self.assertEqual(ticks["player"], [1])
                self.assertEqual(ticks["round_number"], [1])
                self.assertIsNone(ticks["hp"][0])
                self.assertEqual(df.parse_ticks(path, ["yaw", "x"], hz), {"yaw": [180.0], "x": [2.0]})
            events = native.parse_events_columns(path)
            self.assertEqual(events, native.parse_events_columns_bytes(raw))
            self.assertEqual(list(events), native.list_event_tables())
            self.assertEqual(events["rounds"]["source_number"], [0])
            self.assertEqual(events["players"]["player"], [1])
            self.assertEqual(events["gameplay_events"]["kind"], ["round_started"])
            self.assertEqual(native.parse_events_columns_bytes(raw, []), {})
            self.assertEqual(native.parse_events_columns_bytes(raw, "shots"), {"shots": events["shots"]})
            self.assertEqual(native.parse_ticks_columns(path, fields="x"), {"x": ticks["x"]})
            self.assertEqual(list(native.parse_events_columns(path, ["shots", "kills"])), ["shots", "kills"])
            self.assertEqual(df.parse_match(path), {**events, "ticks": ticks})
            self.assertEqual(df.parse_match(path), native.parse_match_columns_bytes(raw))
            self.assertNotIn(PRIVATE, repr(events))

    def test_combined_decode_and_reuse(self):
        raw = movement()
        obj = df.ReplayData(raw)
        with patch.object(native, "parse_match_columns_bytes", wraps=native.parse_match_columns_bytes) as read:
            self.assertEqual(obj.players["player"], [1])
            self.assertEqual(obj.parse_ticks("x"), {"x": [2.0]})
            self.assertEqual(obj.parse_events("rounds"), obj.parse_match().rounds)
            read.assert_called_once()
        with ThreadPoolExecutor(max_workers=3) as pool:
            results = list(pool.map(df.parse_match, [raw] * 6))
        self.assertEqual(results, [obj.parse_match()] * 6)
        self.assertIsNot(results[0].ticks["player"], results[1].ticks["player"])

    def test_native_events_without_viewer_evidence(self):
        raw = (preamble() + event() + event("characterDeath", 1200, 0, 42)
               + event("unknown") + event("spikePlanted", 1400) + event("spikeExploded", 2000))
        frames = df.parse_match(raw)
        self.assertEqual(frames.kills["time_ms"], [1200])
        self.assertEqual(frames.kills["victim"], [None])
        self.assertEqual(frames.spike_events["kind"], ["plant", "explode"])
        self.assertEqual(frames.ticks["time_ms"], [])
        self.assertEqual(df.parse_ticks(raw), frames.ticks)
        self.assertEqual(native.parse_ticks_columns_bytes(raw, fields=["hp"]), {"hp": []})
        self.assertEqual(frames.gameplay_events["killer_net_guid"], [None, 0, None, None])
        self.assertEqual(frames.gameplay_events["victim_net_guid"], [None, 42, None, None])
        self.assertEqual(df.parse_events(raw, "kills"), frames.kills)
        self.assertEqual(df.parse_events(raw, ["kills", "rounds"]).rounds, frames.rounds)

    def test_stream_matches_physical_order_and_unknown_phases(self):
        raw = (preamble() + event("roundStarted", 1200, 12) + event("unknown")
               + phases() + event("characterDeath", 2000, 0, 42) + event("characterUltimateUsed", 2400, 8))
        seen = []
        vrfkit.stream_gameplay(raw, seen.append)
        table = df.parse_events(raw, "gameplay_events")
        for key in ("ordinal", "time_ms", "kind", "round_number"):
            self.assertEqual(table[key], [getattr(e, key) for e in seen])
        self.assertEqual(table["phase"], [None, 3, 3, 247, None, None])
        self.assertEqual(table["character_net_guid"][-1], 8)
        self.assertNotIn(PRIVATE, repr(table))

    def test_validation_errors_are_private_and_no_partial_results_escape(self):
        raw = movement()
        for name in ("parse_events_columns_bytes", "parse_ticks_columns_bytes", "parse_match_columns_bytes"):
            parse = getattr(native, name)
            with self.assertRaises(vrfkit.VrfInputError):
                parse(b"")
            with self.assertRaises(vrfkit.VrfContainerError):
                parse(raw + chunk(3, b"x"))
            with self.assertRaises(vrfkit.VrfUnsupportedVersionError):
                parse(preamble(PRIVATE))
        for hz in (True, -1, 1001, 1.1, None):
            with self.assertRaises(vrfkit.VrfInputError):
                native.parse_ticks_columns_bytes(raw, sample_hz=hz)
        for fields in (["x", "x"], [PRIVATE]):
            with self.assertRaises(ValueError) as err:
                native.parse_ticks_columns_bytes(raw, fields=fields)
            self.assertNotIn(PRIVATE, str(err.exception))
        with self.assertRaises(ValueError):
            native.parse_events_columns_bytes(raw, [PRIVATE])
        with tempfile.TemporaryDirectory() as folder:
            with self.assertRaises(vrfkit.VrfInputError) as err:
                native.parse_match_columns(Path(folder) / PRIVATE)
            self.assertNotIn(PRIVATE, str(err.exception))


class OptionalFormats(unittest.TestCase):
    @unittest.skipUnless(find_spec("pyarrow"), "requires pyarrow")
    def test_arrow(self):
        raw = movement()
        frames = df.parse_match(raw)
        arrow = frames.to_pyarrow()
        self.assertEqual(arrow.to_columns(), frames)
        for key, table in arrow.items():
            self.assertEqual(table.to_pydict(), frames[key])
        self.assertEqual(df.parse_ticks(raw, ["x"], as_format="pyarrow").to_pydict(), {"x": [2.0]})
        self.assertEqual(str(arrow.kills.schema.field("killer").type), "int64")

    @unittest.skipUnless(find_spec("polars"), "requires polars")
    def test_polars(self):
        raw = movement()
        frames = df.parse_match(raw)
        self.assertEqual(frames.to_polars().to_columns(), frames)
        for name, frame in frames.to_polars().items():
            self.assertEqual(frame.to_dict(as_series=False), frames[name])
        self.assertEqual(df.parse_events(raw, "rounds", "polars").get_column("source_number").to_list(), [0])

    @unittest.skipUnless(find_spec("pandas"), "requires pandas")
    def test_pandas(self):
        raw = movement()
        frames = df.parse_match(raw)
        self.assertEqual(frames.to_pandas().to_columns(), frames)
        for name, frame in frames.to_pandas().items():
            self.assertEqual(frame.to_dict(orient="list"), frames[name])
        self.assertEqual(df.parse_ticks(raw, ["x"], as_format="pandas")["x"].tolist(), [2.0])

    @unittest.skipUnless(find_spec("duckdb"), "requires duckdb")
    def test_duckdb(self):
        import duckdb

        frames = df.parse_match(movement())
        with duckdb.connect(":memory:") as con:
            with patch.object(df, "import_module", side_effect=AssertionError):
                self.assertIs(con, frames.to_duckdb(con))
            self.assertEqual(con.execute("SELECT x, hp FROM ticks JOIN players USING (player)").fetchall(),
                             [(2.0, None)])
            self.assertEqual(con.execute("SELECT count(*) FROM kills").fetchone(), (0,))


if __name__ == "__main__":
    unittest.main()
