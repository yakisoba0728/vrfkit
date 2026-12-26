"""Order, ambiguity, resets and depletion in armor evidence."""
from collections import defaultdict
import unittest

import support  # noqa: F401  (puts tools/ on sys.path)
from armor_history import History
from test_armor_sections import POINT, RESET
from test_armor_wire import HEAVY, PLASMA


class Log:
    def __init__(self, item=PLASMA):
        self.history = History()
        self.item = item

    def row(self, i, kind, value=None, *, time=10, packet=22, section=44, opening=4, actor=22,
            character=26, checkpoint=False):
        fields = {"actor_net_guid": actor, "time_ms": time, "packet_id": packet, "channel_index": 10}
        if checkpoint:
            fields["checkpoint_index"] = 0
        if kind not in {"last_owner", "clear_owner", "set_owner", "set_life", "alive", "life"}:
            section = None
        event = {"kind": kind, "value": value, "section_net_guid": section,
                 "item_class": self.item, "actor_open_ordinal": opening}
        if kind in {"last_owner", "clear_owner", "set_owner"}:
            event["character_net_guid"] = character if value else 0
        self.history.observe([(i, fields)], event if kind else None)

    def damage(self, i, life, delta, *, time=10, section=44, handler=200, character=26,
               opening=4, reset=False, valid=True, actor=22):
        row = {"time_ms": time, "packet_id": 23, "channel_index": 11, "actor_net_guid": character,
               "object_net_guid": handler}
        data = {"armor": {"life": life, "delta": delta, "section_net_guid": section,
                          "item_net_guid": actor, "actor_open_ordinal": opening, "item_class": self.item,
                          "element_index": 1, "alive_after": True},
                "function": RESET if reset else POINT, "event_index": i + 1,
                "array_row_ordinal": i, "damage_residual": None if reset else 0.}
        self.history.damage([(i, row)], data if valid else None)

    def initial(self):
        self.row(0, "owner", 26)
        self.row(2, "instigator", 26)
        self.row(3, "alive", True)
        self.row(4, "last_owner", 200)
        self.row(6, "set_owner", 200, packet=23)

    def read(self):
        result = defaultdict(list)
        for name, value in self.history.reports():
            result[name].append(value)
        return result


class HistoryTests(unittest.TestCase):
    def test_all_ownership_witnesses_are_exact_and_the_shift_is_separate(self):
        log = Log()
        log.initial()
        log.row(9, "set_owner", 200, time=2010)
        log.row(10, "set_owner", 200, time=2011)
        log.row(11, "clear_owner", 0, time=2012)
        log.row(13, "owner", 0, time=2012)
        log.row(14, "instigator", 0, time=2012)
        log.row(20, "last_owner", 0, time=2012)
        assigned, cleared = log.read()["ownership"]
        self.assertEqual(assigned["physical_row_ordinal"], 4)
        self.assertEqual(assigned["command_row_ordinals"], [6])
        self.assertEqual(assigned["plus_2s_command_row_ordinals"], [9])
        self.assertEqual(assigned["pairs"], [{"owner_row_ordinal": 0, "instigator_row_ordinal": 2}])
        self.assertEqual(assigned["handler_net_guid"], 200)
        self.assertEqual(cleared["handler_net_guid"], 0)
        self.assertEqual(cleared["character_net_guid"], 0)
        self.assertEqual(cleared["command_row_ordinals"], [11])
        self.assertEqual(cleared["pairs"], [{"owner_row_ordinal": 13, "instigator_row_ordinal": 14}])

    def test_wrong_item_wrong_handler_and_mismatched_owner_cannot_corroborate(self):
        for changes in [dict(section=46), dict(actor=24), dict(handler=202), dict(character=28), dict(opening=5)]:
            log = Log()
            log.initial()
            log.damage(10, 20., -5., **changes)
            self.assertFalse(log.read()["changes"][0]["corroborated"])
        for position, packet, t, target in ((3, 22, 10, 26), (1, 23, 10, 26), (1, 22, 11, 26), (1, 22, 10, 28)):
            log = Log()
            log.row(0, "owner", 26)
            log.row(position, "instigator", target, packet=packet, time=t)
            log.row(4, "alive", True, time=t)
            log.row(5, "last_owner", 200, time=t)
            log.row(6, "set_owner", 200, section=46, time=t)
            log.row(7, "set_owner", 202, time=t)
            log.damage(8, 15., -10., time=t)
            rec = log.read()
            self.assertFalse(rec["changes"][0]["corroborated"])
            self.assertEqual(rec["ownership"][0]["pairs"], [])
            self.assertEqual(rec["ownership"][0]["command_row_ordinals"], [])

    def test_damage_comparisons_keep_previous_tick_and_previous_wire_observation(self):
        log = Log()
        log.initial()
        log.damage(8, 0., -25., time=14)
        log.damage(11, 0., 0., time=16, reset=True)
        log.row(12, "set_life", 25., time=16)
        log.damage(13, 0., 0., time=16)
        first, reset, repeated = log.read()["changes"]
        self.assertTrue(first["corroborated"])
        self.assertIsNone(first["previous_life"])
        self.assertEqual(first["life_minus_delta"], 25.)
        self.assertEqual(first["binding_row_ordinal"], 4)
        self.assertEqual(first["alive_row_ordinal"], 3)
        self.assertEqual(first["pair"]["owner_row_ordinal"], 0)
        self.assertIsNone(reset["life_minus_delta"])
        self.assertEqual(repeated["previous_life"]["physical_row_ordinal"], 12)
        self.assertEqual(repeated["previous_tick_life"]["physical_row_ordinal"], 8)
        self.assertEqual(repeated["previous_residual"], 25.)
        self.assertEqual(repeated["previous_tick_residual"], 0.)

    def test_rejection_is_a_barrier_and_snapshot_rows_never_extend_a_timeline(self):
        for dmg in [True, False]:
            log = Log()
            log.initial()
            log.row(7, "pool", 50.)
            log.damage(9, 7., -18.)
            if dmg:
                log.damage(11, 7., 0., valid=False)
            else:
                log.row(11, None)
            log.row(12, "life", 18., checkpoint=True)
            log.row(13, "pool", 44., checkpoint=True)
            log.damage(15, 0., -7., time=11)
            log.row(16, "pool", 43., time=12)
            data = log.read()
            self.assertFalse(data["changes"][1]["corroborated"])
            self.assertIsNone(data["changes"][1]["previous_life"])
            self.assertEqual(len(data["pool_steps"]), 2)
            self.assertIsNone(data["pool_steps"][1]["previous_pool"])
            self.assertEqual(data["pool_steps"][1]["status"], "initial")

    def test_two_updates_share_one_debit_and_matching_reset_is_kept_as_an_echo(self):
        log = Log()
        log.initial()
        log.row(7, "pool", 50.)
        log.damage(8, 5., -20.)
        log.row(10, "regen_start", time=3010)
        log.damage(12, 5.125, 0., time=3011, reset=True)
        log.row(14, "set_life", 5.125, time=3011)
        log.row(15, "set_life", 5.25, time=3011)
        log.damage(16, 0., -5.25, time=3011)
        log.row(17, "pool", 49.75, time=3011)
        log.row(18, "set_life", .0625, time=3019)
        log.row(19, "pool", 49.6875002, time=3019)
        initial, combined, next_step = log.read()["pool_steps"]
        self.assertEqual(initial["status"], "initial")
        self.assertEqual(combined["decrease"], .25)
        self.assertEqual(combined["increase"], .25)
        self.assertEqual(combined["residual"], 0.)
        self.assertEqual(combined["status"], "agrees")
        self.assertEqual([s["physical_row_ordinal"] for s in combined["life_writes"]], [14, 15])
        self.assertEqual([s["previous_life"]["physical_row_ordinal"] for s in combined["life_writes"]], [8, 14])
        self.assertEqual(combined["life_writes"][0]["regen_start_row_ordinal"], 10)
        self.assertEqual(combined["life_writes"][0]["echo_row_ordinals"], [12])
        self.assertEqual(next_step["life_writes"][0]["previous_life"]["physical_row_ordinal"], 16)
        self.assertEqual(next_step["status"], "agrees")
        self.assertAlmostEqual(next_step["residual"], -.0000002)

    def test_no_interpolation_across_missing_updates_and_no_fabricated_zero(self):
        log = Log()
        log.initial()
        log.row(10, "pool", 50.)
        log.row(11, "set_life", 4., time=12)
        log.row(12, "pool", 49., time=12)
        log.row(13, "pool", 48., time=13)
        log.row(14, "set_life", 4.25, time=14)
        log.row(15, "pool", 47., time=14)
        log.row(16, "set_life", 25., time=15)
        log.row(17, "regen_end", time=15)
        log.row(18, "force_pool", time=15)
        steps = log.read()["pool_steps"]
        self.assertEqual([x["status"] for x in steps],
                         ["initial", "unknown_prior", "no_life_write", "different", "no_pool_write"])
        self.assertIsNone(steps[1]["increase"])
        self.assertEqual(steps[3]["residual"], .75)
        self.assertIsNone(steps[-1]["pool"])
        self.assertIsNone(steps[-1]["decrease"])
        self.assertIsNone(log.read()["markers"][-1]["value"])

    def test_latest_owner_alive_and_handler_are_checked_individually(self):
        for update in (("owner", 28, {}), ("alive", True, {"section": 46}),
                       ("last_owner", 200, {"section": 46}), ("last_owner", 200, {"character": 28})):
            log = Log()
            log.initial()
            name, value, options = update
            log.row(7, name, value, **options)
            if name == "owner":
                log.row(8, "instigator", value)
            log.damage(10, 20., -5.)
            self.assertFalse(log.read()["changes"][0]["corroborated"])

    def test_an_unlinked_change_or_another_section_cannot_supply_the_pool_baseline(self):
        for kind in ("damage", "set_life"):
            log = Log()
            log.initial()
            log.row(7, "pool", 50.)
            log.damage(8, 12., -13.)
            if kind == "damage":
                log.damage(10, 10., -2., handler=202)
            else:
                log.row(10, "set_life", 10., section=46)
            log.row(11, "set_life", 12.25, time=11)
            log.row(12, "pool", 49.75, time=11)
            step = log.read()["pool_steps"][-1]
            self.assertEqual(step["status"], "unknown_prior")
            self.assertIsNone(step["residual"])

    def test_later_stream_collection_never_changes_the_physical_order(self):
        log = Log()
        log.row(11, "regen_end", time=42)
        log.row(9, "regen_start", time=30)
        log.initial()
        log.row(7, "pool", 50.)
        log.row(14, "set_life", 8.25, time=43)
        log.row(15, "pool", 49.75, time=43)
        log.damage(8, 12., -13.)
        log.damage(12, 8., 0., reset=True, time=43)
        step = log.read()["pool_steps"][-1]
        self.assertEqual(step["status"], "agrees")
        self.assertEqual(step["life_writes"][0]["echo_row_ordinals"], [])
        self.assertEqual(step["life_writes"][0]["previous_life"]["physical_row_ordinal"], 12)
        self.assertIsNone(step["life_writes"][0]["regen_start_row_ordinal"])

    def test_zero_repeats_do_not_count_as_depleting_hits(self):
        log = Log(HEAVY)
        log.initial()
        log.row(8, "break", time=30)
        log.damage(9, 0., -50., time=30)
        log.damage(10, 0., 0., time=30)
        log.damage(11, 5., -1., time=30)
        log.row(12, "break", time=31)
        log.damage(13, 0., -5., time=2030)
        log.row(14, "set_life", None, time=2030)
        log.damage(15, 0., 0., time=2031)
        rec = log.read()
        self.assertEqual(rec["markers"][0]["depleting_damage_row_ordinals"], [9])
        self.assertEqual(rec["markers"][0]["plus_2s_depleting_damage_row_ordinals"], [13])
        self.assertEqual(rec["markers"][1]["depleting_damage_row_ordinals"], [])
        self.assertEqual(rec["markers"][1]["previous_damage"]["physical_row_ordinal"], 11)
        self.assertIsNone(rec["changes"][-1]["previous_residual"])
        self.assertEqual(rec["pool_steps"], [])


if __name__ == "__main__":
    unittest.main()
