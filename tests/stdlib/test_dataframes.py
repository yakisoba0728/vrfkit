"""Synthetic replay documents and dispatch tests. Run even with python -S."""
from __future__ import annotations

import gzip
import json
import subprocess
import sys
import tempfile
import unittest
from copy import deepcopy
from importlib.util import find_spec
from pathlib import Path
from unittest.mock import Mock, patch

from vrfkit_tools import dataframes as df

FIELDS = "time_ms round_number player team agent x y z yaw pitch alive hp armor weapon has_spike".split()
TABLES = "rounds kills damage shots spike_events economy players gameplay_events".split()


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
        with tempfile.TemporaryDirectory() as tmp, patch.object(df, "import_module", side_effect=AssertionError):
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
            self.assertEqual(bound.parse_events(["players"]).players, match.players)
            self.assertEqual(bound.parse_ticks("time_ms"), {"time_ms": match.ticks["time_ms"]})
            with self.assertRaises(AttributeError):
                _ = bound.absent

    def test_bad_inputs_and_options_are_rejected_before_decoding(self):
        with patch.object(df, "_read", side_effect=AssertionError):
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
        with patch.object(df, "_native", return_value=native):
            self.assertEqual(df.parse_ticks(b"vrf", ["x"], 0), {"x": [10]})
            self.assertEqual(df.parse_events(Path("synthetic.vrf"), "kills"), {"time_ms": [100]})
            self.assertEqual(df.parse_match(Path("synthetic.vrf")).ticks, {"player": [1]})
        native.parse_ticks_columns_bytes.assert_called_once_with(b"vrf", sample_hz=0, fields=("x",))
        native.parse_events_columns.assert_called_once_with("synthetic.vrf", kinds=("kills",))
        native.parse_match_columns.assert_called_once_with("synthetic.vrf", sample_hz=12)

    def test_cli_is_shell_free_and_suppresses_private_diagnostics(self):
        result = subprocess.CompletedProcess([], 0, stdout=json.dumps(viewer()).encode(), stderr=b"PRIVATE")
        with (patch.object(df, "_native", return_value=None), patch.object(df.shutil, "which", return_value="vrfkit"),
              patch.object(df.subprocess, "run", return_value=result) as run):
            self.assertEqual(df.parse_ticks("-file sample.vrf", ["x"], 0), df.parse_ticks(viewer(), ["x"], 0))
            self.assertEqual(run.call_args.args[0], ["vrfkit", "vrfview", "--sample-hz", "0", "--", "-file sample.vrf"])
            self.assertEqual(run.call_args.kwargs["stderr"], subprocess.PIPE)
            result.returncode = 1
            with self.assertRaises(ValueError) as err:
                df.parse_match("PRIVATE/missing.vrf")
            self.assertNotIn("PRIVATE", str(err.exception))
            with self.assertRaises(ImportError):
                df.parse_ticks(b"vrf")

    def test_cli_sparse_gameplay_only_for_missing_viewer_evidence(self):
        message = b"error: no players with verified roster identities\r\n"
        absent = subprocess.CompletedProcess([], 1, stdout=b"", stderr=message)
        sparse = subprocess.CompletedProcess([], 0, stdout=json.dumps(gameplay()).encode(), stderr=b"")
        with (patch.object(df, "_native", return_value=None), patch.object(df.shutil, "which", return_value="vrfkit"),
              patch.object(df.subprocess, "run", side_effect=[absent, sparse]) as run):
            result = df.parse_match("synthetic.vrf")
            self.assertEqual(result.kills["victim"], [2])
            self.assertEqual(result.ticks["time_ms"], [])
            self.assertEqual(run.call_args.args[0], ["vrfkit", "gameplay", "--json", "--", "synthetic.vrf"])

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
            with patch.object(df, "import_module", side_effect=ModuleNotFoundError(name=name)) as load:
                with self.assertRaisesRegex(ImportError, name):
                    getattr(frames, "to_" + name)()
                load.assert_called_once_with(name)
        with tempfile.TemporaryDirectory() as root, patch.dict(sys.modules, {"pyarrow": None}):
            with self.assertRaisesRegex(ImportError, "pyarrow"):
                df.parse_match(root)


# Keep the stdlib suite independent of optional site-packages. The same
# test module also exercises physical Parquet files when run with Arrow.
if find_spec("pyarrow") is not None:
    class ExportDirectories(unittest.TestCase):
        def test_projected_tables_allowlist_fields_and_fill_absent_columns(self):
            import pyarrow as pa
            import pyarrow.parquet as pq

            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                pq.write_table(pa.table({"time_ms": [10, 20], "x": [1., 2.], "label": ["PRIVATE"] * 2}),
                               root / "ticks.parquet")
                pq.write_table(pa.table({"killer": [1], "victim": [2], "subject": ["PRIVATE"]}),
                               root / "kills.parquet")
                columns = df.parse_ticks(root, ["x", "hp"])
                self.assertEqual(columns, {"x": [1., 2.], "hp": [None, None]})
                frames = df.parse_match(root)
                self.assertEqual(frames.kills["killer"], [1])
                self.assertNotIn("PRIVATE", repr(frames))
                self.assertEqual(frames.to_pyarrow().to_columns(), frames)

        def test_standalone_movement_table_uses_consistent_track_ids(self):
            import pyarrow as pa
            import pyarrow.parquet as pq

            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                data = dict(time_ms=[10, 10, 20], character_net_guid=[12, 8, 8],
                            pos_x=[1, 2, 3], pos_y=[3, 4, 5], pos_z=[6, 7, 8])
                pq.write_table(pa.table(data), root / "movement.parquet")
                frames = df.parse_match(root, 0)
                self.assertEqual(df.parse_events(root, "players"), frames.players)
                self.assertEqual(frames.players["player"], [1, 2])
                self.assertEqual(frames.ticks["player"], [1, 2, 2])
                self.assertEqual(frames.ticks["pitch"], [None] * 3)

        def test_raw_firing_damage_equipment_and_reciprocal_player_links(self):
            from tests.support.firing import firing_export

            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                firing_export(root)
                frames = df.parse_match(root)
                self.assertEqual(frames.players["player"], [1, 2])
                self.assertEqual(frames.rounds["start_ms"], [60])
                self.assertEqual(frames.rounds["live_ms"], [160])
                self.assertEqual(frames.gameplay_events["phase"], [2, None, 3, 4])
                self.assertEqual(frames.shots["player"], [1])
                self.assertEqual(frames.shots["ammo"], [8])
                self.assertIs(type(frames.shots["ammo"][0]), int)
                self.assertEqual(frames.shots["weapon"], ["Vandal"])
                self.assertEqual(frames.damage["attacker"], [1])
                self.assertEqual(frames.damage["victim"], [2])
                self.assertEqual(frames.damage["amount"], [55.0])
                self.assertEqual(frames.damage["headshot"], [True])
                self.assertEqual(frames.ticks["weapon"][0], "Vandal")
                self.assertEqual(frames.ticks["hp"][-1], 0.)
                self.assertEqual(df.parse_ticks(root, ["alive"]), {"alive": frames.ticks["alive"]})
                self.assertEqual(df.parse_events(root, "shots"), frames.shots)
                self.assertEqual(frames.to_pyarrow().to_columns(), frames)
                for name in ("polars", "pandas"):
                    if find_spec(name) is not None:
                        self.assertEqual(getattr(frames, "to_" + name)().to_columns(), frames)

        def test_raw_earlier_life_is_superseded_and_reset_pose_is_bounded(self):
            from tests.support.lives import lives_export

            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                lives_export(root)
                self.assertEqual(df.parse_ticks(root, ["x", "pitch"]), {"x": [1.0], "pitch": [None]})
                self.assertEqual(df.parse_events(root, "kills")["victim"], [1])
                for t, expected in ((401, [400, 401]), (880, [400, 880]), (881, [881])):
                    rows = [dict(time_ms=t, packet_id=t + 4, character_net_guid=8,
                                 pos_x=10, pos_y=12, pos_z=13, yaw=45)]
                    lives_export(root, movement=rows)
                    frames = df.parse_match(root, sample_hz=0)
                    self.assertEqual(frames.ticks["time_ms"], expected)
                    self.assertEqual(df.parse_ticks(root, ["time_ms"], 0)["time_ms"], expected)
                    if len(expected) == 2:
                        self.assertAlmostEqual(frames.ticks["yaw"][0], 60.0)

        def test_life_array_precedes_parent_and_checks_the_wire_values(self):
            from tests.support.armor import BASE, CACHE, RESET, SLOTS, loss
            from tests.support.evidence import field, packed, ref
            from tests.support.match import basic_export

            groups = {path: SLOTS[path] for path in (BASE + CACHE, BASE + ":" + RESET)}
            registry = [dict(net_guid=200, outer_net_guid=8, path="DamageHandlerComponent"),
                        dict(net_guid=210, outer_net_guid=8, path="HealthDamageSection")]
            parent = loss(300, 100., 0., attached=210, reset=True)
            children = []
            values = [(210, ref(210)), (100., packed("f", 100.)), (0., packed("f", 0.)), (True, (b"\1", 1))]
            for i, (value, bits) in enumerate(values, 1):
                name = SLOTS[BASE + ":" + RESET][i][0]
                children.append(field(f"{RESET}.LifeChangeEvents[0].{name}", 300, 8, value,
                                      group=BASE + CACHE, handle=8, object_net_guid=200, bits=bits))
            movement = [dict(time_ms=t, packet_id=t, character_net_guid=8, pos_x=1, pos_y=2, pos_z=3)
                        for t in (299, 300)]
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                for reading in (100., 99.):
                    children[1]["value_f64"] = reading
                    basic_export(root, fields=[*children, *parent], groups=groups, registry=registry, movement=movement)
                    expected = [None, 100.] if reading == 100. else [None, None]
                    self.assertEqual(df.parse_ticks(root, ["hp"], 0)["hp"], expected)

        def test_armor_damage_regeneration_and_clear_owner(self):
            from tests.support.armor import BASIC, CACHE, armor_export, set_life
            from tests.support.evidence import field, write

            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                clear = field("MulticastClearDamageOwner", 275, 20, group=BASIC + CACHE, object_net_guid=22)
                armor_export(root, extra=[clear, *set_life(290, 15.)])
                manifest = root / "manifest.json"
                info = json.loads(manifest.read_bytes())
                info["players"] = [dict(actor_net_guid=6, character_net_guid=8)]
                manifest.write_bytes(json.dumps(info).encode())
                write(root, "movement", [dict(time_ms=t, packet_id=t, character_net_guid=8,
                                              pos_x=0, pos_y=1, pos_z=2) for t in (112, 140, 190, 250, 275, 300)])
                expected = [None, 25., 0., 10., None, None]
                self.assertEqual(df.parse_ticks(root, ["armor"], 0)["armor"], expected)
                self.assertEqual(df.parse_match(root, 0).ticks["armor"], expected)

        def test_spike_interactions_and_clocks_are_distinct(self):
            from tests.support.spike import spike_export

            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                spike_export(root)
                events = df.parse_events(root, "spike_events")
                self.assertEqual(events["kind"], ["planting", "fuse", "fuse", "fuse", "defusing"] + ["progress"] * 4)
                self.assertEqual(events["player"][:5], [1, None, None, None, 1])
                self.assertEqual(events["seconds"][1:4], [21., 20., 19.])
                self.assertEqual(events["section"][-4:], [None, 1, None, 2])
                self.assertEqual(df.parse_match(root).spike_events, events)

        def test_raw_event_and_credit_tables_without_movement(self):
            from tests.support.combat import combat_export
            from tests.support.economy import economy

            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                combat_export(root)
                self.assertEqual(df.parse_match(root).kills["victim"], [2])
                self.assertEqual(df.parse_ticks(root, ["time_ms"]), {"time_ms": []})
                economy(root)
                credits = df.parse_events(root, "economy")
                self.assertEqual(credits["credits"], [800, 540, 5000, 3100])
                self.assertEqual(credits["kind"], ["credits"] * 4)


if __name__ == "__main__":
    unittest.main()
