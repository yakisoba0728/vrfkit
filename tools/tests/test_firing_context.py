"""A shot has several independent and potentially absent witnesses."""
from types import SimpleNamespace
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
import test_combat_actors as a
import firing_context as evidence


def play(i=110, *, t=100, pk=100, state=62, burst=None, ammo=1, **options):
    firing = dict(weapon_net_guid=60, state_net_guid=state, character_net_guid=20, player_state_net_guid=30,
                  ammo_remaining=ammo, burst_shot_number=burst) | options
    return dict(actor_net_guid=10, channel_index=2, first_row_ordinal=i, last_row_ordinal=i + 10,
                packet_id=pk, time_ms=t, firing=firing)


def state():
    return a.read(a.records() + [a.row(30, "PlayerId", 256)])[0]


def write(i, value, t=100, pk=100, obj=64):
    return dict(physical_row_ordinal=i, packet_id=pk, time_ms=t, object_net_guid=obj, value=value)


def equipment():
    return SimpleNamespace(held={20: [write(80, 60)]}, owner={60: [write(71, 20)]},
                           exact={(60, 62, 100): [([write(140, 62)], 0)]},
                           resources={(60, "MagazineAmmo"): [write(85, 2), write(130, 1), write(141, 3, 101)]})


def action(i=100, *, t=100, pk=100, code=0, down=True, sec=5., actor=10, ch=2):
    identity = dict(time_ms=t, packet_id=pk, actor_net_guid=actor, channel_index=ch, object_net_guid=None)
    return dict(identity=identity, player_parameter={"physical_row_ordinal": i - 1},
                data_parameter={"physical_row_ordinal": i}, status="decoded", player_id=256,
                input=dict(tag=0, code=code, pressed=down, movement_time_seconds=sec),
                association=dict(status="mapped", character_net_guid=20, state_net_guid=30, spawn_row_ordinal=6))


class ContextTests(unittest.TestCase):
    def test_independent_earlier_and_following_writes(self):
        bag, roster = equipment(), state()
        result = evidence.equipment(play(), bag, roster)
        self.assertTrue(result["body_agrees"])
        self.assertEqual((result["body"]["player_state_row_ordinal"], result["body"]["spawned_row_ordinal"]), (7, 6))
        self.assertEqual(result["owner"], {"row_ordinal": 71, "value": 20, "agrees": True})
        self.assertEqual(result["held"], {"row_ordinal": 80, "value": 60, "agrees": True})
        self.assertEqual(result["state_row_ordinals"], [140])
        self.assertEqual(result["magazine"], {"previous_row_ordinal": 85, "previous": 2,
                                              "following_row_ordinals": [130], "following": 1, "decrease": 1,
                                              "reported_agrees": True, "omitted_then_zero": False})
        self.assertFalse(evidence.equipment(play(player_state_net_guid=90), bag, roster)["body_agrees"])
        bag.owner[60].append(write(96, 80))
        bag.held[20].extend([write(95, 0), write(110, 60)])
        result = evidence.equipment(play(ammo=2), bag, roster)
        self.assertFalse(result["owner"]["agrees"] or result["held"]["agrees"] or result["magazine"]["reported_agrees"])
        self.assertEqual(result["held"]["value"], 0)
        bag.held[20].insert(2, write(103, None))
        self.assertIsNone(evidence.equipment(play(), bag, roster)["held"])

    def test_omission_zero_multiple_writes_and_replacement(self):
        bag, roster = equipment(), state()
        seq = bag.resources[60, "MagazineAmmo"]

        def ammo():
            return evidence.equipment(play(ammo=None), bag, roster)["magazine"]

        self.assertFalse(ammo()["omitted_then_zero"])
        self.assertIsNone(ammo()["reported_agrees"])
        seq[1] = write(130, 0)
        self.assertTrue(ammo()["omitted_then_zero"])
        self.assertEqual(ammo()["decrease"], 2)
        seq[1] = write(130, 0, obj=66)
        self.assertIsNone(ammo()["decrease"])
        seq.insert(1, write(127, 0))
        self.assertEqual(ammo()["following_row_ordinals"], [127, 130])
        self.assertIsNone(ammo()["following"])
        self.assertFalse(ammo()["omitted_then_zero"])
        seq[:] = [write(121, 1, pk=98), write(135, None)]
        self.assertIsNone(ammo()["previous"])
        self.assertIsNone(ammo()["following"])
        self.assertEqual(ammo()["following_row_ordinals"], [135])
        seq[:] = [write(120, 7), write(200, 5, 101)]
        self.assertEqual(ammo()["following_row_ordinals"], [])

    def test_burst_previous_same_weapon_state_player_and_order(self):
        tracker = evidence.Bursts()
        self.assertIsNone(tracker.observe(play())["number_agrees"])
        for x in ({"character_net_guid": 22}, {"player_state_net_guid": 90}, {"weapon_net_guid": 70}):
            self.assertIsNone(tracker.observe(play(150, burst=1, **x))["previous_shot_row_ordinal"])
        self.assertEqual(tracker.observe(play(200, t=930, burst=1)), {"previous_shot_row_ordinal": 110,
                         "same_state": True, "gap_ms": 830, "number_agrees": True})
        self.assertTrue(tracker.observe(play(250, t=955, burst=2))["number_agrees"])
        self.assertFalse(tracker.observe(play(280, t=980, burst=4))["number_agrees"])
        self.assertFalse(tracker.observe(play(300, t=990, state=64, burst=5))["number_agrees"])
        self.assertIsNone(tracker.observe(play(400))["number_agrees"])
        for x in ({"i": 115}, {"t": 98}, {"pk": 98}):
            tracker = evidence.Bursts()
            tracker.observe(play())
            self.assertFalse(tracker.observe(play(**({"i": 211, "burst": 1} | x)))["number_agrees"])

    def test_button_edges_same_tick_across_play_and_release_batches(self):
        roster, ledger = state(), evidence.Buttons()
        early = ledger.add(action(80, t=75, pk=80), roster)
        body = early["body"]
        ledger.add(action(90, code=1, sec=-1., down=False) | {"release_batch_index": 3}, roster)
        ledger.add(action(130, down=False), roster)
        ledger.add(action(140), roster)
        ledger.add(action(150, code=1), roster)
        ledger.add(action(180, t=2100, pk=155), roster)
        ledger.add(action(190, t=2100, pk=165, down=False), roster)
        pairs = ledger.context(play(), {"timestamp": 638}, body)
        primary, secondary = pairs["primary"], pairs["secondary"]
        self.assertEqual(primary["previous"], {"row_ordinal": 80, "packet_id": 80, "time_ms": 75,
                         "age_ms": 25, "before_play": True, "movement_time_seconds": 5., "pressed": True,
                         "input_minus_previous_ticks": 2., "release_batch_index": None})
        self.assertEqual([(e["row_ordinal"], e["pressed"]) for e in primary["same_tick"]], [(130, False), (140, True)])
        self.assertEqual(primary["plus_2s_press_row_ordinals"], [180])
        self.assertEqual([e["before_play"] for e in secondary["same_tick"]], [True, False])
        self.assertIsNone(secondary["previous"]["input_minus_previous_ticks"])
        self.assertEqual(secondary["previous"]["release_batch_index"], 3)
        self.assertIsNone(ledger.context(play(), None, body)["primary"]["previous"]["input_minus_previous_ticks"])

    def test_button_scope_requires_controller_body_and_spawn(self):
        ledger, roster = evidence.Buttons(), state()
        body = ledger.add(action(), roster)["body"]
        for key, value in (("actor_net_guid", 12), ("channel_index", 4)):
            result = ledger.context(play() | {key: value}, None, body)
            self.assertFalse(result["primary"]["same_tick"])
        changed = body | {"spawned_row_ordinal": 42}
        self.assertIsNone(ledger.context(play(), None, changed)["primary"]["previous"])
        for invalid in (None, body | {"character_net_guid": 24}, body | {"player_state_net_guid": 90}):
            self.assertIsNone(ledger.context(play(), None, invalid))
        for key, value in (("spawn_row_ordinal", 1), ("status", "ambiguous_player_id"),
                           ("character_net_guid", 100), ("state_net_guid", 90)):
            bad = action()
            bad["association"][key] = value
            self.assertIsNone(ledger.add(bad, roster)["body"])
        wrong_state = action() | {"player_id": 4}
        wrong_state["association"]["state_net_guid"] = 90
        self.assertIsNone(ledger.add(wrong_state, roster)["body"])
        self.assertIsNone(ledger.add(action() | {"player_id": 999}, roster)["body"])
        self.assertIsNone(ledger.add(action(code=2), roster))
        self.assertIsNone(ledger.add(action() | {"input": {"tag": 1}}, roster))
        bad = action()
        bad["identity"]["object_net_guid"] = 14
        self.assertIsNone(ledger.add(bad, roster)["body"])
        self.assertEqual(len(ledger.context(play(), None, body)["primary"]["same_tick"]), 1)

    def test_bad_input_prevents_stale_previous_edge(self):
        roster = state()
        for bad in (action(98) | {"status": "missing_data", "data_parameter": None},
                    action(98, t=105), action(98, pk=105)):
            ledger = evidence.Buttons()
            body = ledger.add(action(80, t=90), roster)["body"]
            ledger.add(bad, roster)
            self.assertIsNone(ledger.context(play(), None, body)["primary"]["previous"])
            ledger.add(action(106, t=100), roster)
            self.assertEqual(ledger.context(play(), None, body)["primary"]["previous"]["row_ordinal"], 106)


if __name__ == "__main__":
    unittest.main()
