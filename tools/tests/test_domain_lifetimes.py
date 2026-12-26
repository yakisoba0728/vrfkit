import unittest

import support  # Adds tools/ to sys.path when running this module alone.
from domain_lifetimes import Dormancy


def follow(*events):
    state = Dormancy()
    return [state.continues(7, event) for event in events], state.wakes


class DormancyTests(unittest.TestCase):
    def test_an_open_after_dormancy_continues_the_lifetime(self):
        self.assertEqual(follow("open", "dormant", "open", "dormant", "dormant", "open"),
                         ([False, False, True, False, False, True], 2))

    def test_a_second_open_without_dormancy_is_a_new_one(self):
        self.assertEqual(follow("open", "open"), ([False, False], 0))
        self.assertEqual(follow("open", "dormant", "open", "open"), ([False, False, True, False], 1))

    def test_a_close_ends_the_lifetime_even_while_dormant(self):
        self.assertEqual(follow("open", "dormant", "close", "open"), ([False] * 4, 0))

    def test_dormancy_without_an_observed_open_continues_nothing(self):
        self.assertEqual(follow("dormant", "open"), ([False, False], 0))

    def test_actors_are_independent(self):
        state = Dormancy()
        state.continues((None, 7), "open")
        state.continues((None, 7), "dormant")
        self.assertFalse(state.continues((0, 7), "open"))
        self.assertTrue(state.continues((None, 7), "open"))


class ScopedEvidenceTests(unittest.TestCase):
    def test_state_and_level_use_the_channel_active_at_each_row(self):
        from state_rpc_evidence import StateEvidence
        from level_evidence import LevelEvidence
        from wire_bits import WireError
        opened = dict(actor_net_guid=8, event="open", channel_index=3, packet_id=1, time_ms=10)
        dormant = dict(opened, event="dormant", packet_id=3, time_ms=30)
        woke = dict(opened, channel_index=9, packet_id=5, time_ms=50)
        rows = [opened, dormant, woke]
        state = StateEvidence({}, {})
        state.lifetimes[8] = list(enumerate(rows))
        level = LevelEvidence(rows, [])
        for event, ordinal, channel in ((2, 0, 3), (6, 2, 9)):
            request = dict(actor_net_guid=8, channel_index=channel, packet_id=event, time_ms=event * 10)
            for resolve in (state._open, level.opening):
                self.assertEqual(resolve(request)["physical_row_ordinal"], ordinal)
                with self.assertRaises(WireError):
                    resolve(dict(request, channel_index=12 - channel))
        for invalid in ([opened, woke], [opened, dormant, dict(woke, time_ms=12)],
                        [opened, dict(dormant, channel_index=1), woke]):
            state.lifetimes[8] = list(enumerate(invalid))
            for resolve in (state._open, LevelEvidence(invalid, []).opening):
                with self.assertRaises(WireError):
                    resolve(request)

    def test_only_state_writes_can_reuse_the_opening_packet_and_neither_uses_a_sleeping_channel(self):
        from state_rpc_evidence import StateEvidence
        from level_evidence import LevelEvidence
        from wire_bits import WireError
        opened = dict(actor_net_guid=8, event="open", channel_index=3, packet_id=1, time_ms=10)
        dormant = dict(opened, event="dormant", packet_id=3, time_ms=30)
        wake = dict(opened, channel_index=9, packet_id=5, time_ms=50)
        rows = [opened, dormant, wake]
        state = StateEvidence({}, {})
        state.lifetimes[8] = list(enumerate(rows))
        for resolve in (state._open, LevelEvidence(rows, []).opening):
            for row in (opened, wake, dict(opened, packet_id=4, time_ms=40)):
                with self.subTest(resolve=resolve, row=row), self.assertRaises(WireError):
                    resolve(row)
        for ordinal in (0, 2):
            self.assertEqual(state._open(rows[ordinal], allow_open_packet=True)["physical_row_ordinal"], ordinal)

    def test_levitation_wakes_are_scoped_and_keep_the_original_open(self):
        from levitation_tracks import Scene
        begin = dict(actor_net_guid=8, class_path="/A", event="open", channel_index=3, packet_id=1, time_ms=10)
        slept = dict(begin, event="dormant", packet_id=3, time_ms=30)
        wake = dict(begin, packet_id=5, time_ms=50, channel_index=9)
        end = dict(wake, event="close", packet_id=7, time_ms=70)
        scene = Scene([begin, slept, dict(begin, checkpoint_index=0), wake, end], [])
        self.assertEqual(scene.opening(8), begin)
        self.assertEqual(scene.close(8), end)
        self.assertEqual(scene.channel(8, wake), 9)
        self.assertEqual(scene.channel(8, wake, 0), 3)
        self.assertIsNone(Scene([begin, wake], []).opening(8))


if __name__ == "__main__":
    unittest.main()
