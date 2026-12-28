"""Independent synthetic result windows, physical projections and match-end writes."""
import json
from unittest import mock

from support import TempDirTestCase, read_parquet, run_cli
from test_check_connection_status import write_table
from test_connection_events import event
from test_continuous_effects import fname
import test_team_state as team
from wire_fixtures import CHECKPOINT_FIELD_SCHEMA, FIELD_SCHEMA, array, field_row, write_checkpoint_declarations
import extract_match_observations as app
import match_results as results
import movement_evidence
from movement_evidence import Actors
from wire_bits import WireError

OLD, NEW = team.EARLY, team.NEW
ROOT = ("RoundResults", 1690573007)
CODE = ("CompletionState", 1086860633)
POINTS = ("WinningTeamPoints", 4138790570)


def declarations(build):
    if build == NEW:
        fields = {81 + k: v for k, v in results.EXPANDED.items()}
        return {50: team.WINNER, 51: POINTS, 52: CODE, **fields}
    return {50: team.WINNER, 51: CODE, **{results.handle(build) + k: v for k, v in results.MEMBERS.items()}}


def decoder(build=NEW, *, registry=team.REG):
    return results.Decoder(build, {team.BOMB: declarations(build)}, registry, Actors(team.actors()))


def row(h, payload, member, t=100):
    bits, data = payload
    return field_row(actor_net_guid=100, channel_index=50, time_ms=t, packet_id=t, group_path=team.BOMB,
                     field_name=member[0], compatible_checksum=member[1], handle=h, raw_bits=data, bit_count=bits)


def nested(entries):
    data, n = array(entries)
    return n, data


def label(value):
    data, width = fname(value)
    return width, data


def batch(build=NEW, start=0, count=1, *, code=0, eliminated=(), sides=("Blue", "Red"),
          first_role=1, first_outcome=1, t=100, indices=None):
    early = build != NEW
    h = results.handle(build)
    children, entries = [], []
    for index in range(start, start + count) if indices is None else indices:
        def child(key, value, index=index):
            column = "value_i64" if type(value) is int else "value_str"
            children.append(dict(row(0, (0, None), (f"RoundResults[{index}].{key}", None), t),
                                 **{column: value}))

        child("RoundNumber", index)
        child("WinningTeam", "Blue")
        child("WinningTeamRole", "attacker")
        child("RoundResult", {0: "elimination", 1: "defuse", 2: "detonate", 3: "time_expired",
                              5: "surrendered"}.get(code, "unknown"))
        if early:
            cells = [(h + 1, *label("Blue")), (h + 2, *team.role(1))]
        else:
            child("WinningTeamMode", 1)
            teams = []
            for k, side in enumerate(sides):
                role, outcome = (first_role, first_outcome) if k == 0 else (2, 2)
                teams.append((k, [(86, *label(side)), (87, *team.number(k + 1)),
                                  (88, *team.role(role)), (89, *team.role(outcome))]))
                for key, value in (("Name", side), ("Number", k + 1),
                                   ("Role", "attacker" if role == 1 else "defender"), ("Outcome", outcome)):
                    child(f"TeamResults[{k}].Team{key}", value)
            cells = [(82, *team.role(1)), (83, *label("Blue")), (84, *team.role(1)), (85, *nested(teams))]
        tail = h + 4 if early else 92
        cells.append((tail - 1, 4, bytes([code])))
        if eliminated:
            cells.append((tail, *nested((k, [(tail + 1, *team.guid(g))]) for k, g in enumerate(eliminated))))
        entries.append((index, cells))
    return [*children, row(h, nested(entries), ROOT, t)]


def end(code, *, early=False, winner=302, points=None):
    rows = []
    if winner is not None:
        rows.append(row(50, team.guid(winner), team.WINNER, 240))
    if points is not None:
        rows.append(row(51, team.number(points), POINTS, 240))
    rows.append(dict(row(51 if early else 52, (4, bytes([code])), CODE, 250), value_i64=code))
    return rows


def report(rows, starts, build=NEW):
    ledger, terminal = results.ledger(decoder(build), enumerate(rows))
    return results.completion(ledger, terminal, starts)


class ResultTests(TempDirTestCase):
    def test_layout_changes_on_measured_builds_only(self):
        for tag, h in (("11.06", 88), ("12.05", 89), ("12.06", 92), ("12.09", 95), ("13.00", 92),
                       ("13.02", 80), ("13.04", 81), ("13.08", 81), ("13.09", 81), ("china-13.11", 81)):
            self.assertEqual(results.handle(team.P + tag), h)
        with self.assertRaises(WireError):
            results.handle(team.P + "13.03")

    def test_early_result_and_the_late_layout_preserve_the_winner_on_a_wipe(self):
        for build in (OLD, NEW):
            rows = batch(build, eliminated=(300, 302))
            [r] = results.decode(decoder(build), list(enumerate(rows)))
            self.assertEqual([e["team"] for e in r["eliminated_teams"]], ["Red", "Blue"])
            self.assertEqual(bool(r["team_results"]), build == NEW)
            self.assertEqual(r["winning_team"], "Blue")
            disposition = report([*rows, *end(1, early=build == OLD)], 1, build)
            self.assertEqual(disposition["evidence"], "played_leader")
            self.assertIsNone(disposition["points_match_played"])
        [detonation] = results.decode(decoder(), list(enumerate(batch(code=2, eliminated=(302,)))))
        self.assertEqual(detonation["eliminated_teams"][0]["team"], detonation["winning_team"])

    def test_eliminated_layout_gates_for_both_reference_widths(self):
        registry = {**team.REG, 30: ("RedTeam", 100), 32: ("BlueTeam", 100)}
        for version in ("12.09", "12.10", "12.11", "13.00", "13.01", "13.11"):
            build = team.P + version
            for refs in ((), (30,), (302,), (300, 302), (30, 32), (30, 302), (300, 32)):
                with self.subTest(version=version, refs=refs):
                    source = decoder(build, registry=registry)
                    rows = enumerate(batch(build, eliminated=refs))
                    if ((refs and version in ("12.10", "12.11", "13.00"))
                            or (len(refs) == 2 and min(refs) < 128)):
                        with self.assertRaisesRegex(WireError, "result_eliminated_layout"):
                            results.ledger(source, rows)
                    else:
                        [r], _ = results.ledger(source, rows)
                        self.assertEqual(tuple(e["component_net_guid"] for e in r["eliminated_teams"] or ()), refs)

    def test_same_slot_may_repeat_in_a_complete_update_but_never_change_or_leave_a_hole(self):
        initial = batch(count=2)
        later = batch(indices=(0, 2), t=150)
        rows, _ = results.ledger(decoder(), enumerate(initial + later))
        self.assertEqual([r["result_index"] for r in rows], [0, 1, 2])
        self.assertEqual(rows[0]["time_ms"], 100)
        self.assertEqual(rows[0]["resends"], [dict(physical_row_ordinal=len(initial + later) - 1,
                                                   time_ms=150, packet_id=150)])
        self.assertNotIn("resends", rows[1])
        self.assertEqual(report(initial * 2, 2)["played"], {"Blue": 2, "Red": 0})
        for bad in (batch(start=1, code=2), batch(start=1, eliminated=(300,)), batch(start=3),
                    batch(indices=(1, 0)), batch(start=0), batch(indices=(0, 3)), batch(start=128)):
            with self.assertRaises(WireError):
                results.ledger(decoder(), enumerate(initial + bad))

    def test_score_awards_are_independent_of_starts_and_transmitted_points(self):
        rows = [*batch(count=2), *batch(start=2, count=3, code=5, t=225)]
        x = report([*rows, *end(5, points=2)], 3)
        self.assertEqual(x["evidence"], "surrender_awards")
        self.assertEqual((x["played"]["Blue"], x["awarded"]["Blue"]), (2, 3))
        self.assertTrue(x["points_match_played"])
        self.assertFalse(x["points_match_including_awards"])
        for terminal, starts in ((end(5, points=5), 3), (end(5, winner=300), 3), (end(1), 3), (end(5), 5)):
            self.assertIsNone(report(rows + terminal, starts)["evidence"])
        self.assertIsNone(report(rows + end(4), 3)["evidence"])

    def test_no_points_is_distinct_from_transmitted_zero_and_a_tie_is_not_a_draw_vote(self):
        played = [{"score_award": False, "winning_team": "Red", "time_ms": 200}]
        awards = [{"score_award": True, "winning_team": "Blue", "time_ms": 225}]
        for points in (None, 0):
            _, terminal = results.ledger(decoder(), enumerate(end(5, points=points)))
            x = results.completion(played + awards, terminal, 2)
            self.assertEqual(x["winner_played_points"], 0)
            self.assertEqual(x["evidence"], "surrender_awards")
            self.assertIs(x["points_match_played"], None if points is None else True)
        played.append(dict(played[0], winning_team="Blue"))
        for target, tag in ((None, "tied_without_winner"), (302, None)):
            _, terminal = results.ledger(decoder(), enumerate(end(6, winner=target)))
            self.assertEqual(results.completion(played, terminal, 2)["evidence"], tag)
        self.assertIsNone(results.completion(played, {}, 2)["evidence"])

    def test_shape_and_correlated_wrong_projections_fail(self):
        for kwargs in (dict(code=4), dict(code=6), dict(code=7), dict(first_role=2), dict(first_outcome=2), dict(sides=("Blue",)),
                       dict(sides=("Blue", "Blue")), dict(sides=("Blue", "Green")),
                       dict(eliminated=(300, 300)), dict(eliminated=(28,)), dict(start=1)):
            with self.subTest(**kwargs), self.assertRaises(WireError):
                results.ledger(decoder(), enumerate(batch(**kwargs)))
        for key, bad in (("actor_net_guid", 102), ("bit_count", 1), ("raw_bits", b""),
                         ("handle", 1), ("value_i64", True), ("field_name", "RoundResults[1].RoundNumber")):
            rows = batch()
            rows[0][key] = bad
            with self.subTest(key=key), self.assertRaises(WireError):
                results.ledger(decoder(), enumerate(rows))
        rows = batch()
        for records in (list(enumerate(rows))[1:], list(enumerate(rows))[:-1],
                        [(i + (i > 1), r) for i, r in enumerate(rows)], list(enumerate(rows)) * 2):
            with self.assertRaises(WireError):
                results.ledger(decoder(), records)

    def test_completion_requires_its_own_declaration_width_and_game_outer(self):
        for key, bad, pos in (("compatible_checksum", 2, 1), ("bit_count", 5, 2), ("value_i64", 6, 2),
                              ("group_path", team.INFO, 2), ("handle", 52, 1), ("actor_net_guid", 120, 2)):
            rows = end(5, points=0)
            rows[pos][key] = bad
            with self.subTest(key=key, pos=pos), self.assertRaises(WireError):
                results.ledger(decoder(), enumerate(rows))
        with self.assertRaises(WireError):
            results.ledger(decoder(), enumerate(end(1) * 2))
        with self.assertRaises(WireError):
            results.ledger(decoder(registry={302: ("BlueTeam", 120)}), enumerate(end(1)))

    def fixture(self, root):
        members = [dict(handle=h, name=n, compatible_checksum=c) for h, (n, c) in declarations(NEW).items()]
        groups = [{"path": team.BOMB, "fields": members}]
        (root / "manifest.json").write_text(json.dumps({"replay_build": NEW, "net_field_export_groups": groups}),
                                            encoding="utf-8")
        history = batch(eliminated=(300,))
        write_table(root, "fields", history + end(1, points=1), FIELD_SCHEMA)
        write_table(root, "events", [event(time=20)])
        guids = [dict(net_guid=g, path=n, outer_net_guid=p) for g, (n, p) in team.REG.items()]
        scope = dict(checkpoint_index=1, checkpoint_id="same")
        for key, values in (("actors", team.actors()), ("net_guids", guids)):
            write_table(root, key, values)
            write_table(root, "checkpoint_" + key, [dict(r, **scope) for r in values])
        write_table(root, "checkpoint_fields", [dict(r, **scope) for r in history], CHECKPOINT_FIELD_SCHEMA)
        write_checkpoint_declarations(root,
            [dict(checkpoint_index=1, ordinal=0, path_name_index=10, group_path=team.BOMB, declared_slots=96)],
            [dict(checkpoint_index=1, group_ordinal=0, path_name_index=10, handle=field["handle"],
                  rendered_name=field["name"], compatible_checksum=field["compatible_checksum"]) for field in members])

    def test_json_cli_reads_and_brackets_the_independent_checkpoint_tables(self):
        root, output = self.tmp(), self.tmp() / "analysis.json"
        self.fixture(root)
        args = ["--export", root, "--out", output, "--with-checkpoints"]
        code, _, errors = run_cli(app.main, *args)
        self.assertEqual((code, errors), (0, ""))
        doc = json.loads(output.read_bytes())
        self.assertEqual(doc["completion"]["evidence"], "played_leader")
        self.assertEqual(doc["round_results"][0]["start"]["event_row_ordinal"], 0)
        [snapshot] = doc["result_snapshots"]
        self.assertTrue(snapshot["matches_through_frame"])
        self.assertTrue(snapshot["matches_main_prefix"])
        self.assertTrue(set(app.CHECKPOINTS) <= doc["provenance"]["input_sha256"].keys())
        prior = output.read_bytes()
        (root / "checkpoint_actors.parquet").unlink()
        self.assertEqual(run_cli(app.main, *args)[0], 1)
        self.assertEqual(output.read_bytes(), prior)
        self.assertNotIn("result_snapshots", app.extract(root))

    def test_spilled_result_children_cross_batches_and_reject_a_reopened_scope(self):
        root = self.tmp()
        self.fixture(root)
        expected = app.extract(root, with_checkpoints=True)["result_snapshots"]
        with mock.patch.multiple(movement_evidence, SNAPSHOT_BATCH_ROWS=1, SNAPSHOT_MEMORY_ROWS=1):
            self.assertEqual(app.extract(root, with_checkpoints=True)["result_snapshots"], expected)
            for name in ("fields", "actors", "net_guids", "export_groups", "export_fields"):
                table = read_parquet(root / f"checkpoint_{name}.parquet")
                rows = table.to_pylist()
                copies = rows + [dict(r, checkpoint_index=2) for r in rows]
                if name == "fields":
                    copies.extend(rows)
                write_table(root, "checkpoint_" + name, copies, table.schema)
            with self.assertRaisesRegex(WireError, "^result_snapshot_scope$"):
                app.extract(root, with_checkpoints=True)
