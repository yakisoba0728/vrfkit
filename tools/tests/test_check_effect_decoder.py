import unittest
from unittest.mock import patch

import support  # noqa: F401  (puts tools/ on sys.path)
import check_effect_decoder as checker


class CheckEffectDecoderTests(unittest.TestCase):
    def test_every_named_corruption_is_detected(self):
        names = [case.name for case in checker.CASES]
        # docs/USAGE.md quotes 12 cases; a repeated name would corrupt two.
        self.assertEqual((len(names), len(set(names))), (12, 12))
        # The clean run first: a checker that fails every case would also
        # "detect" every corruption below.
        self.assertEqual(checker.check(), [])

        for name in names:
            with self.subTest(name=name):
                failures = checker.check(name)
                self.assertGreaterEqual(len(failures), 1, name)

    def test_count_preserving_tag_and_value_changes_are_detected(self):
        case = checker.CASES[0]
        # The first tag and its scalar occupy separate parts of the first
        # element. Leave the array count and every framing bit untouched.
        for offset, mask in ((4, 2), (10, 1)):
            with self.subTest(offset=offset):
                data = bytearray(case.data)
                data[offset] ^= mask
                with patch.object(checker, "CASES", (case._replace(data=bytes(data)),)):
                    failures = checker.check()
                self.assertEqual(len(failures), 1, failures)
                self.assertIn(f"{case.name}[0]: expected {case.expected[0]!r}, got ", failures[0])

    def test_equal_values_with_wrong_wire_types_are_detected(self):
        for case, first in ((checker.CASES[0], (284.0, 1.0)),
                            (checker.CASES[0], (284, True)),
                            (checker.CASES[0], (284, 1)),
                            (checker.CASES[3], (283, 3086.0))):
            actual = (first, *case.expected[1:])
            with (self.subTest(first=first), patch.object(checker, "CASES", (case,)),
                  patch.object(checker.bundle, "_decode_effect_elements", return_value=actual)):
                failures = checker.check()
                self.assertEqual(len(failures), 1)
                self.assertIn(f"{case.name}[0]", failures[0])

    def test_unknown_corruption_name_is_rejected(self):
        self.assertEqual(
            checker.check("not_a_case"),
            ["unknown case to corrupt: not_a_case"],
        )
