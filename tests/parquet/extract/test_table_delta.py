"""Raw deltas stay authoritative when table exports also include JSON."""
from __future__ import annotations

import json
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest import TestCase

from tests.support import blinds, ground, projectiles, targeting, walls
from tests.support.evidence import BUILD, delta, field, packed, ref
from tests.support.kills import SLOTS, kill_export, update
from tests.support.match import GAME, STATE
from tests.support.observations import bits, member, results_export
from tests.support.orbs import DECL, TARGET
from tests.support.tactics import participant, participants_export
from vrfkit_tools.extract import blinds as blind_report, ground_volumes, match_observations, patch_geometry
from vrfkit_tools.extract import round_participants, wall_paths
from vrfkit_tools.parquet import Export, armor_wire, damage_arrays, effect_signals, hold_interactions, kill_data, team_state
from vrfkit_tools.parquet import spike_events
from vrfkit_tools.parquet import targeting as target_reader, validate_ability_array_evidence as arrays
from vrfkit_tools.wire import InputError, WireError


def body(capacity, *edits):
    return dict(capacity=capacity, edits=[
        dict(index=i, members=[dict(handle=h, name=k, value=v) for h, k, v in values])
        for i, values in edits
    ])


class TableDeltaTests(TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name) / "data"

    def test_kill_and_indexed_assist_must_agree_with_their_own_raw_windows(self):
        rows = update(500)

        def observations():
            return kill_data.observations(Export.open(kill_export(self.root, fields=rows)))

        before = observations()
        nested = body(2, (0, [(7, "AssistingPlayers", 20)]), (1, [(7, "AssistingPlayers", 22)]))
        values = {3: 12, 4: 23, 5: "Sky", 6: nested, 9: 31, 10: 55, 11: 1, 12: 4.25, 13: 0.5, 14: 0, 15: False}
        raw = body(1, (0, [(h, SLOTS[h][0], v) for h, v in values.items()]))
        child = next(row for row in rows if row["handle"] == 6)
        child["value_str"] = json.dumps(nested)
        rows[-1]["value_str"] = json.dumps(raw)
        self.assertEqual(before, observations())
        for row, old, new in ((child, "22", "20"), (rows[-1], "false", "0"), (rows[-1], "4.25", "4.5")):
            good = row["value_str"]
            row["value_str"] = good.replace(old, new)
            with self.assertRaises(InputError):
                observations()
            row["value_str"] = good
        rows[-1]["bit_count"] -= 1
        with self.assertRaises(InputError):
            observations()

    def test_participant_penalties_are_verified_in_both_streams(self):
        main, saved = participant(people=[12]), participant(212, people=[12])

        def updates():
            root = participants_export(self.root, main=[main], saved=[saved])
            return round_participants.build(Export.open(root), with_checkpoints=True)

        before = updates()
        penalties = body(1, (0, [(115, "PenalizedPlayers", 12)]))
        data = body(1, (0, [(113, "RoundNumber", 0), (114, "PenalizedPlayers", penalties)]))
        main["value_str"] = saved["value_str"] = json.dumps(data)
        after = updates()
        self.assertEqual(before.streams, after.streams)
        self.assertFalse(after.problems)
        saved["value_str"] = json.dumps(body(1, (0, [(113, "RoundNumber", 0)])))
        self.assertIn("typed_parent", updates().problems)

    def test_round_results_and_vote_participants_validate_wire_order(self):
        def observations(change=None):
            root = results_export(self.root, classic=True, mutate=change)
            return match_observations.build(Export.open(root), with_checkpoints=True)

        def companions(rows):
            for row in rows:
                if row["field_name"] == "Participants":
                    row["value_str"] = json.dumps(body(1, (0, [(17, "Participants", 6)])))
                if row["field_name"] == "RoundResults" and row["time_ms"] == 400:
                    eliminated = body(1, (0, [(86, "EliminatedTeams", 20)]))
                    values = [(82, "WinningTeam", dict(name="Blue", number=0)), (83, "WinningTeamRole", 1),
                              (84, "RoundResult", 0), (85, "EliminatedTeams", eliminated)]
                    row["value_str"] = json.dumps(body(1, (0, values)))

        self.assertEqual(observations(), observations(companions))
        for key in ("Participants", "RoundResults"):
            def disagree(rows):
                companions(rows)
                row = next(r for r in rows if r["field_name"] == key)
                row["value_str"] = json.dumps(body(1))

            with self.assertRaises(InputError):
                observations(disagree)

    def test_authorized_user_and_empty_clear(self):
        guids = {302: ("Usable", 300), 202: ("InteractableUser", 200)}
        source = dict(actor=300, object_net_guid=302, group=TARGET)
        child = field("AuthUsingCharacters[0].User", value=202, bits=ref(202), handle=6, **source)
        parent = field("AuthUsingCharacters", bits=delta((0, [(6, ref(202))])), handle=5, checksum=2354322982, **source)
        rows = [(0, child), (1, parent)]

        def read():
            return hold_interactions.target_user(rows, DECL, guids, BUILD)

        self.assertEqual(read(), 202)
        parent["value_str"] = json.dumps(body(1, (0, [(6, "User", 202)])))
        self.assertEqual(read(), 202)
        child["value_i64"] = 204
        with self.assertRaises(InputError):
            read()
        rows.pop(0)
        parent["raw_bits"], parent["bit_count"] = delta()
        with self.assertRaises(WireError):
            read()
        parent["value_str"] = json.dumps(body(0))
        self.assertEqual(read(), 0)

    def test_economy_checks_sparse_edits_without_trusting_typed_input(self):
        layout = {52: ("TeamEconomy", 338800366), 54: ("LoadoutValue", 2405257731)}
        actors = SimpleNamespace(on_channel=lambda row: {"class_path": GAME})
        decode = team_state.Decoder("++Ares-Core+release-11.06", {GAME: layout}, {}, actors).decode
        row = member(GAME, layout, 52, 2, 400, None, delta((1, [(54, packed("i", 120))])))
        before = decode(row)
        good = json.dumps(body(2, (1, [(54, "LoadoutValue", 120)])))
        self.assertEqual(before, decode(dict(row, value_str=good)))
        for bad in ("null", "{}", good + "x", good.replace("120", "121"), good.replace("120", "120.0"),
                    good.replace("120", "NaN"), good.replace('"capacity": 2', '"capacity": 2, "capacity": 2')):
            with self.assertRaises(WireError):
                decode(dict(row, value_str=bad))
        with self.assertRaises(WireError):
            decode(dict(row, value_str=good, value_bool=False))
        with self.assertRaises(WireError):
            decode(dict(row, value_str=good, raw_bits=row["raw_bits"] + b"\x00"))

    def test_assist_projection_cannot_override_payload_or_padding(self):
        row = field("MulticastNotifyDamage_Point.AssistsList", bits=delta((0, [(10, bits(1, 5)), (11, ref(6))])))
        actors = SimpleNamespace(at=lambda _, __: dict(class_path=STATE, physical_row_ordinal=0))

        def read():
            return damage_arrays.assists(row, "MulticastNotifyDamage_Point", "11.06", 9, {}, {}, actors)

        before = read()
        data = body(1, (0, [(10, "AssistType", 1), (11, "Assister", 6)]))
        row["value_str"] = json.dumps(data)
        self.assertEqual(read(), before)
        with self.assertRaises(WireError):
            row["value_str"] = json.dumps(body(1, (0, [(11, "Assister", 6), (10, "AssistType", 1)])))
            read()
        row["value_str"] = json.dumps(data)
        row["raw_bits"] = row["raw_bits"][:-1] + b"\x80"
        with self.assertRaises(WireError):
            read()

    def test_projectile_vectors_use_double_precision_and_wire_member_names(self):
        row = projectiles.path(end=.1)[-1]
        path = arrays.projectile_path(row)
        data = body(2, *[(i, [(1, "Timestamp", t), (2, "248", [2, i + 1, -1]), (3, "Velocity", [0, 4, 0])])
                         for i, t in enumerate((0, .1))])
        row["value_str"] = json.dumps(data)
        self.assertEqual(path, arrays.projectile_path(row))
        for wrong in ("Location", "249"):
            with self.assertRaises(WireError):
                arrays.projectile_path(dict(row, value_str=row["value_str"].replace("248", wrong)))
        data["edits"][1]["members"][1]["value"][0] = 2.0000000001
        with self.assertRaises(WireError):
            arrays.projectile_path(dict(row, value_str=json.dumps(data)))

    def test_blind_manager_validates_source_name_and_resize(self):
        values = blinds.values()
        rows = [*blinds.array(410, values), *blinds.array(520)]

        def report():
            return blind_report.build(Export.open(blinds.blind_export(self.root, rows=rows)))

        old = report()
        edits = [(h, blinds.BLIND[h][0], dict(name=v, number=0) if h == 5 else v)
                 for h, (v, _) in values.items()]
        start = next(r for r in rows if r["handle"] == 2)
        start["value_str"] = json.dumps(body(1, (0, edits)))
        rows[-1]["value_str"] = json.dumps(body(0))
        self.assertEqual(report(), old)
        start["value_str"] = start["value_str"].replace('"number": 0', '"number": 1')
        self.assertIn("report_columns", report().problems)

    def test_wall_chunks_and_effect_trails_verify_sparse_references(self):
        row = walls.chunks(300, (0, 14))

        def history():
            return wall_paths.evidence(walls.walls_export(self.root, rows=[row]))

        before = history()
        self.assertTrue(before.windows)
        row["value_str"] = json.dumps(body(1, (0, [(16, "AliveChunks", 14)])))
        self.assertEqual(history(), before)
        row["value_str"] = json.dumps(body(1))
        self.assertEqual(history().rejected[0].reason, "path_projection")

        group = effect_signals.TRAILS
        slots = {2: ("Trails", 452421793), 3: ("Trails", 2532514693)}
        roster = SimpleNamespace(declared={group: slots}, actors=SimpleNamespace(at=lambda *args: None))
        point = SimpleNamespace(actor=2, component=4)
        trail = member(group, slots, 2, 2, 300, None, delta((1, [(3, ref(6))])), 4)
        old = effect_signals._trail(roster, trail, point, GAME)
        trail["value_str"] = json.dumps(body(2, (1, [(3, "Trails", 6)])))
        self.assertEqual(effect_signals._trail(roster, trail, point, GAME), old)
        trail["value_str"] = json.dumps(body(2, (0, [(3, "Trails", 6)])))
        with self.assertRaises(WireError):
            effect_signals._trail(roster, trail, point, GAME)

    def test_ground_fragment_distinguishes_absent_lists_and_clears(self):
        rows = ground.prefix(box=True)
        update = ground.change((7, [(25, bits(1, 1)), (30, delta()), (39, packed("f", .1))]), deletes=(3,))
        rows.append(ground.window(update, box=True, tail=True))

        def source():
            return Export.open(ground.ground_export(self.root, box=True, fields=rows))

        baseline = ground_volumes.build(source())
        self.assertFalse(baseline.problems)
        before = patch_geometry.build(source())
        change = dict(replication_id=7, id=None, active=True, status=None, segments=None, points=[],
                      ceilings=None, distances=None, junctions_cleared=False, grid_x=None, grid_y=None,
                      travel_distance=.1, ceiling=None, floor=None)
        data = [dict(array_replication_key=1, base_replication_key=0, deleted=[3], changes=[change])]
        rows[-1]["value_str"] = json.dumps(data)
        child = next(r for r in rows if r["handle"] == 4)
        child["value_str"] = json.dumps(body(1, (0, [(5, "AttachChildren", 203)])))
        next(r for r in rows if r["handle"] == 19)["value_i64"] = 203
        self.assertEqual(baseline, ground_volumes.build(source()))
        self.assertEqual(before, patch_geometry.build(source()))
        child["value_str"] = json.dumps(body(1))
        self.assertIn("component_overlay", patch_geometry.build(source()).problems)
        change["points"] = None
        rows[-1]["value_str"] = json.dumps(data)
        self.assertIn("route_identity", ground_volumes.build(source()).problems)

    def test_omitted_and_zero_length_calls_stay_distinct(self):
        label = "ForceRegenPoolUpdate"
        row = field(label, bits=(b"\0\0", 9))
        armor_wire._marker(row, label, True)
        row["value_str"] = json.dumps(dict(method=label, body="omitted", arguments=[]))
        armor_wire._marker(row, label, True)
        for changes in (dict(bit_count=8), dict(value_str=row["value_str"].replace("omitted", "empty"))):
            with self.assertRaises(WireError):
                armor_wire._marker({**row, **changes}, label, True)
        reader = target_reader.Recovery(Export.open(targeting.targeting_export(self.root)))
        for slot, method, form in ((0, "ClientMapClosed", "empty"), (1, "MulticastClearClickedLocations", "omitted"),
                                   (5, "MulticastStopClickedLocationsFXCs", "empty")):
            row = targeting.recovered(slot)
            old = reader._call(row, targeting.ABILITY)
            row["value_str"] = json.dumps(dict(method=method, body=form, arguments=[]))
            self.assertEqual(old, reader._call(row, targeting.ABILITY))
            row["value_str"] = row["value_str"].replace(method, "Wrong")
            with self.assertRaises(WireError):
                reader._call(row, targeting.ABILITY)

    def test_spike_omission_is_limited_to_the_two_verified_site_calls(self):
        for handle, method in ((7, spike_events.EXPLODE), (9, spike_events.CANCEL), (0, "MulticastBeep")):
            row = dict(handle=handle, group_path=spike_events.CACHE, field_name=method, raw_bits=bytes(2), bit_count=9)
            self.assertTrue(spike_events.empty_parameters(row))
            text = json.dumps(dict(method=method, body="omitted", arguments=[]))
            row["value_str"] = text
            if method == "MulticastBeep":
                self.assertFalse(spike_events.empty_parameters(row))
                continue
            self.assertTrue(spike_events.empty_parameters(row))
            self.assertTrue(spike_events.empty_parameters({k: v for k, v in row.items() if k != "handle"}))
            for change in (dict(bit_count=8), dict(raw_bits=b"\0\x80"), dict(raw_bits=b"\1\0"),
                           dict(group_path=spike_events.BOMB), dict(handle=8), dict(handle=float(handle)),
                           dict(handle=None), dict(compatible_checksum=1),
                           dict(value_bool=False), dict(value_str=text.replace(method, "Wrong")),
                           dict(value_str=text.replace("omitted", "empty")), dict(value_str=text + "x")):
                self.assertFalse(spike_events.empty_parameters({**row, **change}))
