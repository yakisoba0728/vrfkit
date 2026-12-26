"""Slot and timed-button comparisons independent of completed releases."""
from __future__ import annotations

import json
from unittest.mock import patch

import test_input_actions as actions
import test_smoke_fields as f
from smoke_inputs import Edges
from support import TempDirTestCase
from wire_bits import WireError


def event(i=15, t=200, who=10, *, tag=1, code=5, flag=True, item=20, index=0):
    identity = dict(packet_id=i, time_ms=t, actor_net_guid=40)
    data = dict(physical_row_ordinal=i, raw_bits_hex="abcd")
    slot = dict(status="observed" if item else "empty", item_net_guid=item)
    command = dict(tag=tag, pressed=flag)
    if tag == 1:
        command.update(slot=code, item_index=index)
    else:
        slot = None
        command.update(code=code, movement_time_seconds=.125)
    return dict(status="decoded", input=command, identity=identity, player_parameter=dict(physical_row_ordinal=i-1),
                data_parameter=data, association=dict(character_net_guid=who, status="mapped"), slot_observation=slot)


def state(k="UnequipDelayState", a=10):
    return dict(state=k, character_net_guid=a, actor_net_guid=20, time_ms=200, physical_row_ordinal=16)


class ButtonTests(TempDirTestCase):
    def test_preceding_press_window_does_not_resolve_a_tie(self):
        rows = [event(2, 135), event(4, 136), event(6, 145, item=30), event(8, 154, item=0),
                event(10, 156, flag=False), event(12, 200, tag=0, code=0), event(15),
                event(17, 200), event(19, 201), event(21, 264), event(23, 265), event(25, 2200)]
        reader = Edges(rows, {10})
        self.assertEqual((reader.calls, reader.rejected), (12, {}))
        self.assertEqual([v["physical_row_ordinal"] for v in reader.rows], [2, 4, 6, 8, 10, 12, 15, 17, 19, 21, 23, 25])
        r = reader.rows[5]
        self.assertEqual((r["controller_net_guid"], r["player_parameter_row"], r["movement_time_seconds"]),
                         (40, 11, .125))
        self.assertEqual(r["data_parameter"], rows[5]["data_parameter"])
        q, untouched = reader.compare([state(), state("InactiveState"), state("EquipDelayState", 50)])
        self.assertEqual(q["state_row"], 16)
        self.assertEqual(untouched["observed"]["edges"], [])
        w = q["observed"]
        self.assertEqual(w["preceding_slot_presses"], [4, 6, 8, 15, 17])
        self.assertEqual(w["matching_item_presses"], [4, 15, 17])
        self.assertEqual([z["delta_ms"] for z in w["edges"]], [-64, -55, -46, -44, 0, 0, 0, 1, 64])
        self.assertEqual([z["item_matches"] for z in w["edges"]], [True, False, None, True, None, True, True, True, True])
        self.assertEqual([z["before_state_row"] for z in w["edges"]], [True]*6 + [False]*3)
        self.assertEqual(q["shifted"]["matching_item_presses"], [25])
        self.assertEqual(q["shifted"]["edges"][0]["delta_ms"], 0)

    def test_other_characters_unmapped_slots_and_timed_codes(self):
        rows = [event(1, who=40), event(2, index=2), event(3, code=4), event(4, tag=0, code=14),
                event(5, tag=3, code=0), event(6) | {"association": {"character_net_guid": 10, "status": "cleared"}},
                event(7, tag=0, code=0), event(8, tag=0, code=1), event(9, tag=0, code=2), event(10, who=30)]
        reader = Edges(rows, {10, 30})
        self.assertEqual([r["code"] for r in reader.rows], [0, 1, 2, 5])
        labels = ["RespondToEventState_IncreasingCharge", "RespondToEventState_DecreasingCharge",
                  "TargetingToggle_TargetViewMode", "TargetingToggle_NormalMode",
                  "RespondToEventState_StartCast", "Reactivate_ReactivateTimeState"]
        for q in reader.compare(map(state, labels)):
            self.assertEqual([j["data_row"] for j in q["observed"]["edges"]], [7, 8, 9])
            self.assertEqual(q["observed"]["preceding_slot_presses"], [])
        self.assertEqual([r["state"] for r in reader.compare(map(state, labels))], labels)
        with self.assertRaises(WireError):
            Edges([event(1, 300), event(2, 200)], {10})

    def test_decreasing_mapped_action_times_close_the_reader(self):
        rows = [*actions.state(),
                *[dict(r, time_ms=200, packet_id=20) for r in actions.call(actions.timed(0, True, .25))],
                *[dict(r, time_ms=100, packet_id=30) for r in actions.call(actions.timed(0, True, .25))]]
        export = actions.generate(self.tmp(), rows)
        manifest = json.loads((export / "manifest.json").read_text(encoding="utf-8"))
        with self.assert_parquet_error(WireError, "smoke_order"):
            Edges.read(export, manifest, {802})

    def test_unusable_and_unavailable_controller_observations(self):
        def source(export, manifest, counts, reasons, *, collected):
            self.assertIsNone(collected)
            reasons["state_id_handle"] += 1
            yield {"status": "missing_data"}
            yield event()

        with patch("smoke_inputs.observations", side_effect=source) as read:
            x = Edges.read(None, {}, set())
            read.assert_not_called()
            self.assertEqual(x.calls, 0)
            y = Edges.read(None, {"replay_build": f.BUILD}, {10})
        self.assertEqual(y.rejected, {"missing_data": 1, "state_id_handle": 1})
        self.assertEqual((y.calls, len(y.rows)), (2, 1))
