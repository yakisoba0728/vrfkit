"""Synthetic replay documents and dispatch tests. Run even with python -S."""
from __future__ import annotations

import ast
import gzip
import json
import subprocess
import sys
import tempfile
import unittest
from copy import deepcopy
from pathlib import Path
from unittest.mock import Mock, patch

from vrfkit_tools import dataframes as df
from vrfkit_tools._frames import convert, sources
from vrfkit_tools.core import process

FIELDS = "time_ms round_number player team agent x y z yaw pitch alive hp armor weapon has_spike".split()
TABLES = "rounds kills damage shots spike_events economy players gameplay_events".split()


class SDKContract(unittest.TestCase):
    """Compare independently shipped Python sources without importing the extension."""

    @staticmethod
    def definitions(path):
        nodes = {}
        for node in ast.parse(path.read_bytes()).body:
            if isinstance(node, ast.Assign) and isinstance(node.targets[0], ast.Name):
                nodes[node.targets[0].id] = node.value
            elif isinstance(node, ast.FunctionDef):
                nodes[node.name] = node
            elif isinstance(node, ast.ClassDef):
                for method in node.body:
                    if isinstance(method, ast.FunctionDef):
                        nodes[f"{node.name}.{method.name}"] = method
        return nodes

    def test_shared_helpers_and_table_conversions_match_the_sdk(self):
        root = Path(__file__).resolve().parents[2]
        sdk = self.definitions(root / "crates/vrfkit-py/python/vrfkit/dataframes.py")
        tools = self.definitions(Path(df.__file__)) | self.definitions(Path(convert.__file__))
        self.assertEqual(df.__all__, ["FrameProvenance", *ast.literal_eval(sdk["__all__"])])
        for name in (
            "Format", "_FORMATS", "_FLOATS", "_BOOLS", "_TEXT",
            "_select", "_rate", "_optional", "_schema", "_converter", "_columns",
            "MatchFrames.__getattr__", "MatchFrames.to_columns", "MatchFrames.to_pyarrow",
            "MatchFrames.to_polars", "MatchFrames.to_pandas", "MatchFrames.to_duckdb",
        ):
            with self.subTest(helper=name):
                self.assertEqual(ast.dump(tools[name]), ast.dump(sdk[name]))

        # Source routing, provenance and caching differ. The positional API
        # stays identical, with an extra keyword-only backend on tools reads.
        for name in ("parse_ticks", "parse_events", "parse_match", "ReplayData.__init__",
                     "ReplayData.parse_ticks", "ReplayData.parse_events", "ReplayData.parse_match"):
            with self.subTest(signature=name):
                args = deepcopy(tools[name].args)
                if name.startswith("parse_") or name == "ReplayData.__init__":
                    self.assertEqual(args.kwonlyargs.pop().arg, "backend")
                    self.assertEqual(ast.literal_eval(args.kw_defaults.pop()), "auto")
                self.assertEqual(ast.dump(args), ast.dump(sdk[name].args))


def cli_program(program):
    """Substitute a synthetic executable while retaining real pipes and process cleanup."""
    managed = process.managed_process

    def launch(command, **options):
        return managed([sys.executable, "-I", "-B", "-S", "-c", program, *command[1:]], **options)

    return patch.object(process, "managed_process", side_effect=launch)


def viewer():
    return {
        "format": "vrfview", "version": 1, "provenance": {"sampleHz": 12},
        "players": [{"id": 1, "agent": "A", "team": "Blue", "label": "PRIVATE"},
                    {"id": 2, "agent": "B", "team": "Red"}],
        "rounds": [
            {"number": 1, "sourceNumber": 0, "start": 100, "end": 400, "live": 150, "post": 350,
             "attack": "Blue", "winner": "Red", "result": "defuse",
             "loadouts": [{"p": 1, "primary": "Rifle", "sidearm": "Pistol", "armorType": "Light"}]},
            {"number": 2, "sourceNumber": 1, "start": 450, "end": 600},
        ],
        "tracks": [
            {"p": 2, "samples": [100, 5, 6, 7, 2, 4, 200, 6, 7, 8, 3, 4, 300, 7, 8, 9, 4, 4]},
            {"p": 1, "samples": [100, 1, -2, 3, 90, -10, 200, 2, -3, 4, 100, -9, 300, 3, -4, 5, 120, -8,
                                 400, 4, -5, 6, 150, -7, 450, 5, -6, 7, 180, -6]},
        ],
        "states": [{"t": 100, "p": 1, "hp": 100, "armor": 25, "weapon": "Rifle"},
                   {"t": 100, "p": 2, "hp": 90}, {"t": 110, "p": 1, "credits": 0},
                   {"t": 200, "p": 1, "armor": None}, {"t": 200, "p": 2, "hp": 0},
                   {"t": 205, "p": 1, "weapon": None}, {"t": 450, "p": 1, "weapon": "Pistol"}],
        "events": [
            {"t": 100, "kind": "carry", "p": 1, "end": 200},
            {"t": 165, "kind": "shot", "p": 1, "projectileCount": 1, "ammo": 0,
             "vector": [1, 0, -1], "at": [1, 2, 3], "weapon": "Rifle"},
            {"t": 195, "kind": "damage", "p": 1, "target": 2, "amount": 110, "taken": 90,
             "lethal": True, "head": True, "hitRegion": "head", "wallbang": False},
            {"t": 200, "kind": "kill", "p": 1, "target": 2, "weapon": "Rifle", "at": [7, 8, 9]},
            {"t": 220, "kind": "plant", "p": 1, "site": "A"},
            {"t": 290, "kind": "revive", "p": 2},
            {"t": 350, "kind": "defuse", "p": 2},
            {"t": 450, "kind": "ability", "p": 1, "slot": 0},
        ],
    }


def gameplay():
    return {
        "schema_version": 1, "source_file": "PRIVATE",
        "players": [{"actor_net_guid": 10, "character_net_guid": 30, "team": "Blue", "subject": "PRIVATE"},
                    {"actor_net_guid": 20, "character_net_guids": [40, 42], "team": "Red"}],
        "rounds": [{"round_ordinal": 0, "round_number": 0, "open_ms": 10, "native_start_ms": 20,
                    "next_open_ms": 500, "buy_end_ms": 30, "post_round_ms": 400,
                    "winning_team": "Red", "attacker_team": "Blue", "plant_ms": 200,
                    "plant_site": 0, "plant_x": 10, "plant_y": -1, "plant_z": 8, "planter_guid": 30,
                    "defuse_ms": 380, "defuser_guid": 42}],
        "custody": [{"from_ms": 30, "to_ms": 200, "carrier_player_state_guid": 10, "holder_kind": "player"}],
        "deaths": [{"time_ms": 100, "round_number": 0, "event_row_ordinal": 1,
                    "killer": {"player_state_ref": 10, "pawn_ref": 30, "status": "resolved"},
                    "victim": {"player_state_ref": 20, "pawn_ref": 40, "status": "resolved"},
                    "observation_index": 0, "kill_data_status": "matched"}],
        "kill_data": [{"matched_death": 0, "damage_taken": 55, "damage_region": 1, "time_ms": 110}],
        "rewards": [{"first_ms": 120, "player_state_net_guid": 10, "reward_name": "Reward", "instances": 2}],
    }


class Documents(unittest.TestCase):
    def test_interface_and_all_layers(self):
        self.assertEqual(df.list_tick_fields(), FIELDS)
        self.assertEqual(df.list_event_tables(), TABLES)
        df.list_tick_fields().pop()
        doc = viewer()
        before = deepcopy(doc)
        match = df.parse_match(doc)
        self.assertIsInstance(match, df.MatchFrames)
        self.assertEqual((match.provenance.backend, match.provenance.projection), ("document", "vrfview"))
        self.assertEqual(match.to_columns().provenance, match.provenance)
        self.assertEqual(set(match), {*TABLES, "ticks"})
        self.assertIs(match["rounds"], match.rounds)
        self.assertEqual(match.rounds["round_number"], [1, 2])
        self.assertEqual(match.rounds["source_number"], [0, 1])
        self.assertEqual(match.players, {"player": [1, 2], "team": ["Blue", "Red"], "agent": ["A", "B"]})
        self.assertEqual(match.kills["victim"], [2])
        self.assertEqual(match.kills["killer"], [1])
        self.assertEqual(match.kills["z"], [9])
        self.assertEqual(match.damage["amount"], [110])
        self.assertEqual(match.damage["wallbang"], [False])
        self.assertEqual(match.shots["vector_z"], [-1])
        self.assertEqual(match.shots["ammo"], [0])
        self.assertEqual(match.economy["credits"], [0, None])
        self.assertEqual(match.economy["kind"], ["credits", "loadout"])
        self.assertEqual(match.economy["armor_type"], [None, "Light"])
        self.assertEqual(match.spike_events["kind"], ["carry", "plant", "defuse"])
        self.assertEqual(match.gameplay_events["kind"], [e["kind"] for e in doc["events"]])
        self.assertEqual(match.gameplay_events["slot"][-1], 0)
        self.assertEqual(match.gameplay_events["round_number"][-1], 2)
        self.assertNotIn("PRIVATE", repr(match))
        self.assertEqual(doc, before)
        for name, table in match.items():
            self.assertEqual(len({len(values) for values in table.values()}), 1, name)
            self.assertTrue(all(isinstance(col, list) for col in table.values()))
        self.assertEqual(df.parse_events(doc), {k: match[k] for k in TABLES})
        self.assertEqual(df.parse_events(doc, "kills"), match.kills)
        self.assertEqual(list(df.parse_events(doc, ["shots", "players"])), ["shots", "players"])

    def test_tick_join_order_nulls_reset_and_half_open_intervals(self):
        ticks = df.parse_ticks(viewer())
        self.assertEqual(list(ticks), FIELDS)
        self.assertEqual(ticks["time_ms"], [100, 100, 200, 200, 300, 300, 400, 450])
        self.assertEqual(ticks["player"], [1, 2, 1, 2, 1, 2, 1, 1])
        self.assertEqual(ticks["round_number"], [1, 1, 1, 1, 1, 1, None, 2])
        self.assertEqual(ticks["alive"], [True, True, True, False, True, True, None, None])
        self.assertEqual(ticks["hp"], [100, 90, 100, 0, 100, None, None, None])
        self.assertEqual(ticks["armor"], [25] + [None] * 7)
        self.assertEqual(ticks["weapon"], ["Rifle", None, "Rifle", None, None, None, None, "Pistol"])
        self.assertEqual(ticks["has_spike"], [True, False, None, None, False, False, None, None])
        self.assertEqual(ticks["yaw"][0], 90)
        self.assertEqual(ticks["pitch"][0], -10)
        self.assertEqual(ticks["team"][1], "Red")
        self.assertEqual(ticks["agent"][1], "B")
        fields = ["y", "player", "x"]
        selected = df.parse_ticks(viewer(), iter(fields))
        self.assertEqual(list(selected), fields)
        self.assertEqual(selected, {k: ticks[k] for k in fields})
        self.assertEqual(df.parse_ticks(viewer(), []), {})

    def test_sampling_corrections_and_discontinuities(self):
        poses = [n for t, x in [(0, 1), (10, 2), (10, 3), (20, 4), (30, 5), (40, 6), (50, 7)]
                 for n in (t, x, 2, 3, 90, 0)]
        doc = {"format": "vrfview", "tracks": [{"p": 1, "samples": poses}], "players": [{"id": 1}]}
        self.assertEqual(df.parse_ticks(doc, "x", 0)["x"], [1, 3, 4, 5, 6, 7])
        self.assertEqual(df.parse_ticks(doc, "time_ms", 1)["time_ms"], [0, 50])
        doc["tracks"][0]["cuts"] = [30]
        doc["states"] = [{"t": 0, "p": 1, "weapon": "Rifle"}]
        ticks = df.parse_ticks(doc, sample_hz=1)
        self.assertEqual(ticks["time_ms"], [0, 20, 30, 50])
        self.assertEqual(ticks["weapon"], ["Rifle", "Rifle", None, None])

    def test_gameplay_roster_damage_and_sparse_clocks(self):
        doc = gameplay()
        frames = df.parse_match(doc)
        self.assertEqual(frames.provenance.projection, "gameplay")
        self.assertIn("movement", frames.provenance.omitted_evidence)
        self.assertNotIn("PRIVATE", repr(frames))
        self.assertEqual(frames.players["player"], [1, 2])
        self.assertEqual(frames.kills["killer"], [1])
        self.assertEqual(frames.kills["victim"], [2])
        self.assertEqual(frames.kills["headshot"], [True])
        self.assertEqual(frames.damage["taken"], [55])
        self.assertEqual(frames.spike_events["kind"], ["carry", "plant", "defuse"])
        self.assertEqual(frames.spike_events["player"], [1, 1, 2])
        self.assertEqual(frames.spike_events["site"], [None, "A", None])
        self.assertEqual(frames.rounds["winner"], ["Red"])
        self.assertEqual(frames.economy["player"], [1])
        self.assertEqual(frames.economy["credits"], [None])
        self.assertEqual(frames.economy["instances"], [2])
        self.assertEqual(frames.gameplay_events["kind"],
                         ["round_started", "character_death", "spike_planted", "spike_defused"])
        self.assertEqual(frames.ticks, {key: [] for key in FIELDS})
        self.assertEqual(frames.shots["player"], [])
        doc["deaths"][0]["killer"]["status"] = "ambiguous"
        doc["kill_data"][0]["matched_death"] = None
        self.assertEqual(df.parse_events(doc, "kills")["killer"], [None])
        self.assertEqual(df.parse_events(doc, "damage")["taken"], [])

    def test_no_native_or_optional_imports_for_documents(self):
        with (tempfile.TemporaryDirectory() as tmp,
              patch.object(sources, "import_module", side_effect=AssertionError),
              patch.object(convert, "import_module", side_effect=AssertionError)):
            for document in (viewer(), gameplay()):
                raw = json.dumps(document).encode()
                expected = df.parse_match(document)
                for suffix, data in [(".json", raw), (".json.gz", gzip.compress(raw))]:
                    path = Path(tmp) / ("input" + suffix)
                    path.write_bytes(data)
                    for source in (path, str(path), data, memoryview(data)):
                        self.assertEqual(df.parse_match(source), expected)
                self.assertEqual(df.parse_match(raw.decode()), expected)

    def test_replay_data_caches_only_the_full_read(self):
        bound = df.ReplayData(viewer())
        self.assertEqual(bound.parse_events("kills"), df.parse_events(viewer(), "kills"))
        self.assertEqual(bound.parse_ticks(["x"]), df.parse_ticks(viewer(), ["x"]))
        match = bound.parse_match()
        with patch.object(df, "_read", side_effect=AssertionError):
            self.assertIs(bound.ticks, match.ticks)
            self.assertIs(bound.parse_match(), match)
            self.assertIs(bound.provenance, match.provenance)
            self.assertEqual(bound.parse_events(["players"]).players, match.players)
            self.assertEqual(bound.parse_events(["players"]).provenance, match.provenance)
            self.assertEqual(bound.parse_ticks("time_ms"), {"time_ms": match.ticks["time_ms"]})
            with self.assertRaises(AttributeError):
                _ = bound.absent

    def test_bad_inputs_and_options_are_rejected_before_decoding(self):
        with patch.object(df, "_read", side_effect=AssertionError):
            for parse in (df.parse_ticks, df.parse_events, df.parse_match, df.ReplayData):
                with self.subTest(parse=parse.__name__), self.assertRaisesRegex(ValueError, "backend"):
                    parse(None, backend="unknown")
            for name in (["x", "x"], ["PRIVATE"], [1]):
                with self.assertRaises(ValueError):
                    df.parse_ticks(None, name)
            for hz in (True, 1001, -1, 2.5, "12", None):
                with self.assertRaises(ValueError):
                    df.parse_match(None, sample_hz=hz)
            for name in ("other", ["kills", "kills"]):
                with self.assertRaises(ValueError):
                    df.parse_events(None, name)
            with self.assertRaises(ValueError):
                df.parse_events(None, "shots", "other")
        for document in ({}, {"format": "vrfview", "version": 2}, b'{"PRIVATE":', b"\x1f\x8btruncated"):
            with self.assertRaises(ValueError) as caught:
                df.parse_match(document)
            self.assertNotIn("PRIVATE", str(caught.exception))
        for samples in ([5], [0, True, 2, 3, 4, 5], [0, float("inf"), 2, 3, 4, 5]):
            doc = viewer()
            doc["tracks"][0]["samples"] = samples
            with self.assertRaises(ValueError):
                df.parse_ticks(doc)


class Adapters(unittest.TestCase):
    def test_native_projection_and_combined_path(self):
        native = Mock()
        native.parse_ticks_columns_bytes.return_value = {"x": [10]}
        native.parse_events_columns.return_value = {"kills": {"time_ms": [100]}}
        native.parse_match_columns.return_value = {"ticks": {"player": [1]}}
        with patch.object(sources, "_native", return_value=native):
            self.assertEqual(df.parse_ticks(b"vrf", ["x"], 0), {"x": [10]})
            self.assertEqual(df.parse_events(Path("synthetic.vrf"), "kills"), {"time_ms": [100]})
            frames = df.parse_match(Path("synthetic.vrf"))
            self.assertEqual(frames.ticks, {"player": [1]})
            self.assertEqual(frames.provenance, df.FrameProvenance("native", "native"))
        native.parse_ticks_columns_bytes.assert_called_once_with(b"vrf", sample_hz=0, fields=("x",))
        native.parse_events_columns.assert_called_once_with("synthetic.vrf", kinds=("kills",))
        native.parse_match_columns.assert_called_once_with("synthetic.vrf", sample_hz=12)
        with patch.object(sources, "_cli", side_effect=AssertionError):
            with patch.object(sources, "_native", return_value=native):
                self.assertEqual(df.parse_match("synthetic.vrf", backend="native"), frames)
                self.assertEqual(df.parse_ticks(b"vrf", ["x"], backend="native"), {"x": [10]})
                native.parse_match_columns.side_effect = ValueError("native decode failed")
                with self.assertRaisesRegex(ValueError, "native decode failed"):
                    df.parse_match("synthetic.vrf")
            with patch.object(sources, "_native", return_value=None):
                with self.assertRaisesRegex(ImportError, "vrfkit-py"):
                    df.parse_match("synthetic.vrf", backend="native")
                with self.assertRaises(ImportError):
                    df.parse_ticks(b"vrf")

    def test_cli_is_bounded_shell_free_and_suppresses_private_diagnostics(self):
        self.enterContext(patch.object(sources.shutil, "which", return_value="vrfkit"))
        self.enterContext(patch.object(sources, "_native", return_value=None))
        raw = json.dumps(viewer()).encode()
        program = f"import sys; sys.stderr.write('PRIVATE'); sys.stdout.buffer.write({raw!r})"
        with cli_program(program) as run, patch.object(sources, "_MAX_DOCUMENT", len(raw)):
            self.assertEqual(df.parse_ticks("-file sample.vrf", ["x"], 0), df.parse_ticks(viewer(), ["x"], 0))
            self.assertEqual(run.call_args.args[0], ["vrfkit", "vrfview", "--sample-hz", "0", "--", "-file sample.vrf"])
            self.assertEqual(run.call_args.kwargs["stderr"], subprocess.PIPE)
            self.assertEqual(run.call_args.kwargs["stdin"], subprocess.DEVNULL)
            self.assertFalse(run.call_args.kwargs.get("shell"))
            # Exercise the portable reader on hosts that normally select pipes.
            with patch.object(sources, "_drain_posix", sources._drain_windows):
                frames = df.parse_match("synthetic.vrf")
            self.assertEqual((frames.provenance.backend, frames.provenance.projection), ("cli", "vrfview"))
        with cli_program("import sys; sys.exit('PRIVATE')") as run:
            with self.assertRaises(ValueError) as err:
                df.parse_match("PRIVATE/missing.vrf")
            self.assertEqual(run.call_count, 1)
            self.assertNotIn("PRIVATE", str(err.exception))

        for stream in ("stdout", "stderr"):
            program = f"import sys, time; sys.{stream}.buffer.write(b'x' * 1025); sys.{stream}.flush(); time.sleep(10)"
            with (self.subTest(stream=stream), cli_program(program), patch.object(sources, "_CLI_TIMEOUT", 3),
                  patch.object(sources, "_MAX_DOCUMENT", 1024), patch.object(sources, "_MAX_STDERR", 1024),
                  self.assertRaisesRegex(ValueError, "size limit")):
                df.parse_match("synthetic.vrf")
        for close in ("", "os.close(1); os.close(2); "):
            with self.subTest(closed=bool(close)), cli_program(f"import os, time; {close}time.sleep(10)"):
                with patch.object(sources, "_CLI_TIMEOUT", 0.25), self.assertRaisesRegex(ValueError, "timed out") as err:
                    df.parse_match("PRIVATE/missing.vrf")
                self.assertNotIn("PRIVATE", str(err.exception))
                self.assertIsNone(err.exception.__context__)

    def test_cli_sparse_gameplay_only_for_missing_viewer_evidence(self):
        self.enterContext(patch.object(sources, "_native", side_effect=AssertionError))
        self.enterContext(patch.object(sources.shutil, "which", return_value="vrfkit"))
        document = dict(gameplay(), rounds=[], custody=[])
        sparse = subprocess.CompletedProcess([], 0, stdout=json.dumps(document).encode(), stderr=b"")
        for message in (b"error: no players with verified roster identities\r\n",
                        b"error: no finite movement for unambiguous player bodies\n"):
            absent = subprocess.CompletedProcess([], 1, stdout=b"", stderr=message)
            with self.subTest(message=message), patch.object(sources, "_run_cli", side_effect=[absent, sparse]) as run:
                result = df.parse_match("synthetic.vrf", backend="cli")
                self.assertEqual(result.kills["victim"], [2])
                self.assertEqual(result.rounds["start_ms"], [])
                self.assertEqual(result.kills["round_number"], [None])
                self.assertEqual(result.spike_events["kind"], [])
                self.assertEqual(result.ticks["time_ms"], [])
                self.assertEqual((result.provenance.backend, result.provenance.projection), ("cli", "gameplay"))
                self.assertIn("unplayed_spike_events", result.provenance.omitted_evidence)
                self.assertEqual(run.call_args.args[0], ["vrfkit", "gameplay", "--json", "--", "synthetic.vrf"])
                self.assertEqual(run.call_args.args[1], run.call_args_list[0].args[1])
        with patch.object(sources, "_run_cli", return_value=absent) as run, self.assertRaises(ValueError):
            df.parse_events("synthetic.vrf", "kills", backend="cli")
        self.assertEqual(run.call_count, 2)
        with patch.object(sources, "_run_cli", side_effect=[absent, sparse] * 3):
            bound = df.ReplayData("synthetic.vrf", backend="cli")
            self.assertEqual(bound.parse_ticks("x"), {"x": []})
            self.assertEqual(bound.parse_events(["kills"]).provenance.backend, "cli")
            self.assertEqual(bound.parse_match().provenance.backend, "cli")
        with self.assertRaisesRegex(ValueError, "path"):
            df.parse_match(b"vrf", backend="cli")
        with patch.object(sources.shutil, "which", return_value=None), self.assertRaisesRegex(ImportError, "CLI backend"):
            df.parse_match("synthetic.vrf", backend="cli")

    def test_path_protocol_exception_does_not_leak(self):
        class BrokenPath:
            def __fspath__(self):
                raise RuntimeError("PRIVATE")

        with self.assertRaises(ValueError) as err:
            df.parse_match(BrokenPath())
        self.assertNotIn("PRIVATE", str(err.exception))
        self.assertIsNone(err.exception.__context__)

    def test_optional_dependencies_are_lazy(self):
        frames = df.parse_match(viewer())
        for name in ("pandas", "pyarrow", "polars", "duckdb"):
            with patch.object(convert, "import_module", side_effect=ModuleNotFoundError(name=name)) as load:
                with self.assertRaisesRegex(ImportError, name):
                    getattr(frames, "to_" + name)()
                load.assert_called_once_with(name)
        with tempfile.TemporaryDirectory() as root, patch.dict(sys.modules, {"pyarrow": None}):
            with self.assertRaisesRegex(ImportError, "pyarrow"):
                df.parse_match(root)


if __name__ == "__main__":
    unittest.main()
