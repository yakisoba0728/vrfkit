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


if __name__ == "__main__":
    unittest.main()
