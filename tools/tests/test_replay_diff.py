"""Synthetic gameplay, flat vrfview v1 tracks, and match-report streams."""

import copy
import gzip
import json
import subprocess
import sys
from unittest import mock

from support import TempDirTestCase, run_cli
import replay_diff as diff

NAME = "SensitiveName#1234"
UUID = "aabbccdd-ff00-40ee-a19d-123456789abc"
PUUID = "EncryptedPlayerSubject_9876"
CANARIES = (NAME, UUID, PUUID, "PrivateFolder", "SecretLeft", "SecretRight", "99887766")
STREAMS = ("rounds", "contacts", "trades", "signals", "scoreboard", "ultimate_events")


def write(path, doc):
    path.write_text(json.dumps(doc), encoding="utf-8")


def gameplay():
    return {
        "schema_version": 1, "replay_build": "++Ares-Core+release-13.10", "map": "Ascent",
        "counts": {"played": 1, "deaths": 1}, "coverage": {"decode_errors": 0},
        "players": [{"actor_net_guid": k, "name": NAME, "puuid": PUUID} for k in (99887766, 44, 66)],
        "rounds": [{"round_ordinal": 0, "round_number": 1, "winning_team": "Blue", "result": "defuse",
                    "plant_ms": 0, "defuse_ms": 4000, "switch_events": 0}],
        "deaths": [{"time_ms": 100, "round_number": 1, "killer": {"player_state_ref": 99887766},
                    "victim": {"player_state_ref": 44}, "observation_index": 0}],
        "kill_data": [{"time_ms": 110, "round_number": 1, "matched_death": 0, "assisting_players": [66]}],
        "awarded": [], "custody": [], "rewards": [],
    }


def viewer():
    return {
        "format": "vrfview", "version": 1, "provenance": {"sampleHz": 12, "build": UUID},
        "players": [{"id": 1, "label": NAME}, {"id": 2, "label": PUUID}],
        "tracks": [{"p": 1, "samples": [0, 10, 20, 30, 359, 0, 100, 40, 50, 60, 180, 1]},
                   {"p": 2, "samples": [10, 4, 5, 6, 0, 0]}],
        "events": [{"kind": "shot", "t": 30, "projectileCount": 2}, {"kind": "smoke", "t": 50, "end": 80}],
    }


def report(path):
    path.mkdir()
    write(path / "receipt.json", {"counts": {"rounds": 1, "contacts": 1}, "coverage": {"players": 2},
                                  "rejection_reasons": {}, "output_sha256": {"contacts.ndjson": "stale"}})
    write(path / "match.json", {"schema_version": 1, "players": [], "rounds": [],
                                "confirmed_played_rounds": 1,
                                "confirmed_teams": [{"team": "Blue", "played_round_wins": 1},
                                                    {"team": "Red", "played_round_wins": 0}]})
    for key in STREAMS:
        write(path / (key + ".ndjson"), {"round_number": 1, "name": NAME})


class ReplayDiffTests(TempDirTestCase):
    def setUp(self):
        self.root = self.tmp() / "PrivateFolder"
        self.root.mkdir()
        self.a = self.root / "SecretLeft"
        self.b = self.root / "SecretRight"

    def invoke(self, *args, code=1):
        actual, out, err = run_cli(diff.main, self.a, self.b, *args)
        self.assertEqual(actual, code, (out, err))
        self.assertEqual(bool(err), code == 2, err)
        self.assertNotIn("Traceback", err)
        for token in CANARIES:
            self.assertNotIn(token, out + err)
        if code == 2:
            self.assertEqual(out, "")
        return out

    def compare(self, *args, code=1):
        result = json.loads(self.invoke("--format", "json", *args, code=code))
        self.assertEqual(result["equivalent"], code == 0)
        self.assertEqual(bool(result["differences"]), code == 1)
        self.maxima = result["max_deltas"]
        return {d["field"]: d for d in result["differences"]}

    def files(self, doc):
        write(self.a, doc)
        write(self.b, doc)
        return doc

    def reports(self):
        report(self.a)
        report(self.b)

    def test_gameplay_identical(self):
        self.files(gameplay())
        self.assertEqual(self.compare(code=0), {})

    def test_explicit_kda(self):
        doc = gameplay()
        doc["players"][0].update(kills=3, deaths=1, assists=0)
        self.files(doc)
        doc["players"][0].update(kills=4, deaths=0, assists=2)
        write(self.b, doc)
        changes = self.compare("--kind", "gameplay")
        self.assertEqual({k: v["delta"] for k, v in changes.items()},
                         {"players[0].kills": 1, "players[0].deaths": -1, "players[0].assists": 2})

    def test_native_kda(self):
        doc = self.files(gameplay())
        doc["deaths"].clear()
        doc["kill_data"].clear()
        write(self.b, doc)
        changes = self.compare()
        for i, key in enumerate(("kills", "deaths", "assists")):
            self.assertEqual(changes[f"players[{i}].observed.{key}"]["delta"], -1)
        self.assertIn("rounds[0].deaths.count", changes)

    def test_self_and_known_team_kills_have_no_enemy_or_assist_credit(self):
        for friendly in (False, True):
            doc = gameplay()
            if friendly:
                for player in doc["players"]:
                    player["team"] = "Blue"
            else:
                doc["deaths"][0]["killer"] = doc["deaths"][0]["victim"]
            totals, _ = diff.ledger(doc)
            self.assertEqual(sum(p["kills"] for p in totals.values()), 0)
            self.assertEqual(sum(p["deaths"] for p in totals.values()), 1)
            self.assertEqual(sum(p["assists"] for p in totals.values()), 0)

    def test_unresolved_actor_and_unlinked_assist(self):
        doc = gameplay()
        doc["deaths"][0].update(observation_index=None)
        doc["deaths"][0]["killer"]["status"] = "ambiguous_player_state"
        totals, _ = diff.ledger(doc)
        self.assertEqual(sum(p["kills"] + p["assists"] for p in totals.values()), 0)

    def test_viewer_round_and_event_positions_follow_tolerances(self):
        doc = viewer()
        doc["rounds"] = [dict(start=1, live=10, post=80, end=100, winner="Blue")]
        doc["events"][0].update(at=[10, 0, 100], p=1)
        self.files(doc)
        doc["rounds"][0]["live"] += 1
        doc["events"][0]["at"][1] = -3
        write(self.b, doc)
        self.compare("--time-tol-ms", 1, "--pos-tol-cm", 3, code=0)
        self.assertEqual(set(self.compare()), {"rounds[0].live", "events[0].at.y"})
        doc["events"][0]["p"] = 99887766
        write(self.b, doc)
        self.assertEqual(self.compare()["events[0].p"], {"field": "events[0].p"})

    def test_changed_holder_key_is_never_published(self):
        doc = self.files(gameplay())
        doc["custody"] = [dict(round_number=1, owner_net_guid=44)]
        self.files(doc)
        doc["custody"][0]["owner_net_guid"] = 99887766
        write(self.b, doc)
        self.assertEqual(self.compare()["rounds[0].custody[0].owner_net_guid"],
                         {"field": "rounds[0].custody[0].owner_net_guid"})

    def test_reward_changes_do_not_reveal_payload_or_name(self):
        doc = gameplay()
        doc["rewards"] = [dict(first_ms=0, last_ms=100, word_bits=[1])]
        self.files(doc)
        doc["rewards"][0].update(reward_name=NAME, word_bits=[99887766])
        write(self.b, doc)
        changes = self.compare()
        self.assertEqual(set(changes), {"rewards[0].reward_name", "rewards[0].word_bits"})
        self.assertTrue(all(list(value) == ["field"] for value in changes.values()))

    def test_viewer_states_and_auxiliary_vectors(self):
        doc = viewer()
        doc["states"] = [dict(t=1, p=1, weapon=None)]
        doc["events"][0]["extraVectors"] = [[1, 2, 3]]
        self.files(doc)
        doc["states"][0].update(t=2, weapon=NAME)
        doc["events"][0]["extraVectors"][0][2] = 7
        write(self.b, doc)
        self.assertEqual(set(self.compare("--time-tol-ms", 1, "--pos-tol-cm", 4)), {"states[0].weapon"})
        self.assertEqual(set(self.compare()), {"states[0].t", "states[0].weapon", "events[0].extraVectors[0].z"})

    def test_unmatched_assist_is_not_credit(self):
        doc = self.files(gameplay())
        doc["kill_data"][0]["matched_death"] = None
        write(self.b, doc)
        self.assertEqual(self.compare()["players[2].observed.assists"]["delta"], -1)

    def test_player_alignment(self):
        doc = self.files(gameplay())
        doc["players"].reverse()
        write(self.b, doc)
        self.compare(code=0)

    def test_round_outcome(self):
        doc = self.files(gameplay())
        doc["rounds"][0].update(winning_team="Red", result="detonate")
        write(self.b, doc)
        changes = self.compare()
        self.assertEqual(changes["rounds[0].winning_team"]["candidate"], "Red")
        self.assertEqual(changes["rounds[0].result"]["baseline"], "defuse")

    def test_round_count_and_coverage(self):
        doc = self.files(gameplay())
        doc["rounds"].append({"round_number": 2})
        doc["coverage"]["decode_errors"] = 4
        doc["counts"]["played"] = 2
        write(self.b, doc)
        self.assertEqual(set(self.compare()), {"rounds.count", "counts.played", "coverage.decode_errors"})

    def test_zero_time_plant_and_defuse(self):
        doc = self.files(gameplay())
        doc["rounds"][0].update(plant_ms=None, defuse_ms=None)
        write(self.b, doc)
        self.assertEqual(set(self.compare()), {"rounds[0].plant_ms", "rounds[0].defuse_ms",
                                               "spike.plants", "spike.defuses"})

    def test_round_event_time_and_assignment(self):
        doc = self.files(gameplay())
        doc["deaths"][0]["time_ms"] += 1
        doc["kill_data"][0]["round_number"] = None
        write(self.b, doc)
        self.assertEqual(set(self.compare()), {"rounds[0].deaths[0].time_ms", "rounds[0].kill_data.count",
                                               "unplaced[0].kill_data.count"})

    def test_native_actor_reference_is_never_rendered(self):
        doc = self.files(gameplay())
        doc["deaths"][0]["killer"]["player_state_ref"] = 66
        write(self.b, doc)
        changes = self.compare()
        field = "rounds[0].deaths[0].killer.player_state_ref"
        self.assertEqual(changes[field], {"field": field})
        self.assertEqual(changes["players[2].observed.kills"]["delta"], 1)

    def test_embedded_event_and_award(self):
        doc = gameplay()
        doc["rounds"][0]["events"] = [{"kind": "plant", "time_ms": 0}]
        self.files(doc)
        doc["rounds"][0]["events"][0]["time_ms"] = 42
        doc["awarded"].append({"winning_team": "Red", "result": "surrendered"})
        write(self.b, doc)
        self.assertEqual(set(self.compare()), {"rounds[0].events[0].time_ms", "awarded.count"})

    def test_metadata_and_anonymity_all_formats(self):
        doc = self.files(gameplay())
        doc.update(schema_version=2, replay_build=str(self.a), map=UUID, counts={PUUID: 1})
        doc["rounds"][0].update(planter_guid=99887766, ceremony=NAME)
        write(self.b, doc)
        changes = self.compare()
        self.assertTrue({"schema_version", "replay_build", "map"} <= changes.keys())
        self.assertIn("rounds[0].planter_guid", self.invoke("--format", "markdown"))
        self.assertIn("baseline vs candidate", self.invoke())

    def test_viewer_gzip_magic(self):
        doc = self.files(viewer())
        self.b = self.b.with_suffix(".json.gz")
        self.b.write_bytes(gzip.compress(json.dumps(doc).encode()))
        self.compare("--kind", "vrfview", code=0)

    def test_truncated_gzip(self):
        doc = self.files(viewer())
        self.b.write_bytes(gzip.compress(json.dumps(doc).encode())[:-4])
        self.invoke(code=2)

    def test_axis_boundary_and_worst_sample(self):
        doc = self.files(viewer())
        values = doc["tracks"][0]["samples"]
        values[1] += 1
        values[7] -= 2.5
        write(self.b, doc)
        self.compare("--pos-tol-cm", 2.5, code=0)
        self.assertEqual(self.maxima["coordinate_cm"], 2.5)
        changes = self.compare("--pos-tol-cm", 2.499)
        self.assertEqual(changes["tracks[0].samples[1].x"]["max_abs_delta"], 2.5)

    def test_track_and_event_time_boundary(self):
        doc = self.files(viewer())
        doc["tracks"][0]["samples"][6] += 2
        doc["events"][0]["t"] -= 2
        doc["events"][1]["end"] += 2
        write(self.b, doc)
        self.compare("--time-tol-ms", 2, code=0)
        self.assertEqual(self.maxima["time_ms"], 2)
        self.assertEqual(set(self.compare("--time-tol-ms", 1)),
                         {"tracks[0].samples[1].t", "events[0].t", "events[1].end"})

    def test_decimal_tolerance_is_inclusive(self):
        doc = self.files(viewer())
        doc["tracks"][0]["samples"][2] = 20.1
        write(self.b, doc)
        self.compare("--pos-tol-cm", "0.1", code=0)
        self.assertEqual(self.maxima["coordinate_cm"], 0.1)
        self.compare("--pos-tol-cm", "0.09999")

    def test_yaw_wrap(self):
        doc = self.files(viewer())
        doc["tracks"][0]["samples"][4] = -1
        write(self.b, doc)
        self.compare(code=0)
        doc["tracks"][0]["samples"][4] = 1
        write(self.b, doc)
        self.compare("--pos-tol-cm", 100)
        self.assertEqual(self.maxima["yaw_deg"], 2)

    def test_track_order_and_counts(self):
        doc = self.files(viewer())
        doc["tracks"].reverse()
        write(self.b, doc)
        self.compare(code=0)
        doc["tracks"][1]["samples"] = doc["tracks"][1]["samples"][:6]
        write(self.b, doc)
        self.assertEqual(self.compare()["tracks[0].samples.count"]["delta"], -1)

    def test_viewer_provenance_and_version(self):
        doc = self.files(viewer())
        doc["players"].pop()
        doc["version"] = 2
        doc["provenance"].update(sampleHz=0, build=NAME, diagnostics={UUID: 4})
        write(self.b, doc)
        changes = self.compare()
        self.assertTrue({"players.count", "version", "provenance.sampleHz", "provenance.build"} <= changes.keys())

    def test_missing_track_does_not_shift_later_samples(self):
        doc = self.files(viewer())
        doc["tracks"].pop(0)
        write(self.b, doc)
        changes = self.compare()
        self.assertEqual(changes["tracks[0].samples.count"]["delta"], -2)
        self.assertEqual(self.maxima["coordinate_cm"], 0)

    def test_duplicate_track_key_is_invalid(self):
        doc = self.files(viewer())
        doc["tracks"][1]["p"] = 1
        write(self.b, doc)
        self.invoke(code=2)

    def test_invalid_viewer_headers_and_timestamps(self):
        self.files(viewer())
        for key, value in (("format", PUUID), ("version", True), ("provenance", {"sampleHz": 1001}),
                           ("events", [{"kind": "wall", "end": 10}]), ("events", [{"t": -1}])):
            write(self.b, {**viewer(), key: value})
            self.invoke(code=2)

    def test_viewer_cuts_and_gaps_follow_time_tolerance(self):
        doc = viewer()
        doc["tracks"][0].update(cuts=[10], gaps=[12])
        self.files(doc)
        doc["tracks"][0].update(cuts=[12], gaps=[10])
        write(self.b, doc)
        self.compare("--time-tol-ms", 2, code=0)
        self.assertEqual(set(self.compare()), {"tracks[0].cuts[0]", "tracks[0].gaps[0]"})

    def test_effect_event_counts(self):
        doc = self.files(viewer())
        doc["events"][0]["projectileCount"] += 1
        doc["events"][1]["kind"] = "wall"
        doc["events"].append({"kind": "projectile", "t": 100})
        write(self.b, doc)
        changes = self.compare()
        for key in ("events.count", "events.smoke.count", "events.wall.count", "events.projectile.count",
                    "events.projectileCount"):
            self.assertIn(key, changes)

    def test_effect_arrays(self):
        doc = viewer()
        doc.update(smokes=[{"start": 1, "end": 4}], walls=[{"t": 3}], projectiles=[])
        self.files(doc)
        doc["smokes"][0]["end"] = 8
        doc["walls"][0]["t"] = 2
        doc["projectiles"].append({"startMs": 3})
        write(self.b, doc)
        self.assertEqual(set(self.compare()), {"smokes[0].end", "walls[0].t", "projectiles.count"})

    def test_invalid_samples_even_on_added_track(self):
        doc = self.files(viewer())
        for samples in ([1], [1, 2, 3, 4, 5, NAME], [0, True, 2, 3, 4, 5]):
            doc["tracks"] = [*viewer()["tracks"], {"p": 3, "samples": samples}]
            write(self.b, doc)
            self.invoke(code=2)

    def test_report_identical(self):
        self.reports()
        self.compare("--kind", "match-report", code=0)

    def test_report_receipt_and_score(self):
        self.reports()
        write(self.b / "receipt.json", {"counts": {"rounds": 1, "contacts": 2},
                                        "rejection_reasons": {UUID: 1}, "coverage": {"players": 3}})
        write(self.b / "match.json", {"confirmed_played_rounds": 2,
                                     "confirmed_teams": [{"team": "Red", "played_round_wins": 1},
                                                         {"team": "Blue", "played_round_wins": 1}]})
        changes = self.compare()
        self.assertEqual(changes["receipt.counts.contacts"]["delta"], 1)
        self.assertIn("receipt.coverage.players", changes)
        self.assertIn("receipt.rejection_reasons.other[0]", changes)
        self.assertIn("match.confirmed_played_rounds", changes)
        self.assertIn("match.confirmed_teams[1].played_round_wins", changes)

    def test_report_withheld(self):
        self.reports()
        (self.b / "match.json").unlink()
        write(self.b / "receipt.json", {"counts": {"analysis_withheld": 1}, "rejection_reasons": {NAME: 1}})
        self.assertIn("match.present", self.compare())

    def test_receipt_invalid_metrics(self):
        self.reports()
        for value in (-1, True, UUID, None):
            write(self.b / "receipt.json", {"counts": {"rounds": value}})
            self.invoke(code=2)

    def test_refuse_report_as_output_directory(self):
        self.reports()
        target = self.a / "rounds.ndjson"
        before = target.read_bytes()
        self.invoke("--output", target, code=2)
        self.assertEqual(target.read_bytes(), before)

    def test_stream_digests_ignore_formatting(self):
        self.reports()
        (self.b / "trades.ndjson").write_text('{"name":"SensitiveName#1234","round_number":1}\n',
                                             encoding="utf-8")
        self.compare(code=0)

    def test_all_streams_rehashed_even_with_stale_receipt(self):
        self.reports()
        for key in STREAMS:
            write(self.b / (key + ".ndjson"), {"changed": PUUID})
        changes = self.compare()
        self.assertEqual(set(changes), {f"streams.{key}.digest" for key in STREAMS})
        self.assertTrue(all(set(row) == {"field"} for row in changes.values()))

    def test_stream_row_count(self):
        self.reports()
        (self.b / "signals.ndjson").write_bytes(b"")
        self.assertEqual(self.compare()["streams.signals.rows"]["delta"], -1)

    def test_stream_missing_or_invalid(self):
        self.reports()
        path = self.b / "scoreboard.ndjson"
        path.unlink()
        self.invoke(code=2)
        write(path, [NAME])
        self.invoke(code=2)

    def test_missing_match(self):
        self.reports()
        (self.b / "match.json").unlink()
        self.invoke(code=2)

    def test_standalone_match_is_not_gameplay(self):
        self.reports()
        self.a /= "match.json"
        self.b /= "match.json"
        self.invoke(code=2)

    def test_unknown_mixed_and_wrong_kind(self):
        self.files(gameplay())
        self.invoke("--kind", "vrfview", code=2)
        write(self.b, viewer())
        self.invoke(code=2)
        write(self.b, {})
        self.invoke(code=2)

    def test_missing_or_invalid_json(self):
        self.invoke(code=2)
        self.files(gameplay())
        for raw in (b"\xff", b"[", b'{"a":0,"a":1}', b'{"a":1e999}', b"NaN", b"[]"):
            self.b.write_bytes(raw)
            self.invoke(code=2)

    def test_invalid_gameplay_metrics_and_rows(self):
        self.files(gameplay())
        for key, value in (("counts", {"played": False}), ("players", [{"assists": NAME}]),
                           ("deaths", [{"killer": UUID}]), ("rounds", [{"events": [NAME]}])):
            write(self.b, {**gameplay(), key: value})
            self.invoke(code=2)

    def test_invalid_cli_anonymous(self):
        self.files(viewer())
        for option, value in (("--kind", UUID), ("--pos-tol-cm", -1), ("--time-tol-ms", "nan"),
                              ("--time-tol-ms", "inf"), ("--format", NAME), ("--extra", self.a)):
            self.invoke(option, value, code=2)

    def test_atomic_output_and_no_stdout(self):
        doc = self.files(gameplay())
        doc["rounds"][0]["winning_team"] = "Red"
        write(self.b, doc)
        output = self.root / "summary.md"
        output.write_bytes(b"old")
        self.assertEqual(self.invoke("--output", output, "--format", "markdown"), "")
        text = output.read_text(encoding="utf-8")
        self.assertIn("Blue -> Red", text)
        for token in CANARIES:
            self.assertNotIn(token, text)

    def test_output_failure_preserves_destination(self):
        self.files(viewer())
        output = self.root / NAME
        output.write_bytes(b"old")
        with mock.patch("atomic_io.os.replace", side_effect=OSError(UUID)):
            self.invoke("--output", output, code=2)
        self.assertEqual(output.read_bytes(), b"old")

    def test_refuse_overwrite_inputs(self):
        self.files(gameplay())
        before = self.a.read_bytes()
        self.invoke("--output", self.a, code=2)
        self.assertEqual(self.a.read_bytes(), before)

    def test_process_exit_codes(self):
        doc = self.files(gameplay())
        changed = copy.deepcopy(doc)
        changed["schema_version"] = 2
        for expected, value in enumerate((doc, changed, {"bad": NAME})):
            write(self.b, value)
            run = subprocess.run([sys.executable, "-W", "error", diff.__file__, self.a, self.b],
                                 capture_output=True, text=True, encoding="utf-8", errors="replace",
                                 check=False)
            self.assertEqual(run.returncode, expected, run.stderr)
            for token in CANARIES:
                self.assertNotIn(token, run.stdout + run.stderr)
