"""Shared source scanner checks for exhaustive traversal and identifier handling."""
import unittest

from source_checks import (
    undecided_subprocess_text,
    unencoded_text_io,
    unowned_parquet_readers,
)


class SourceScannerTests(unittest.TestCase):
    def test_identifier_normalization_still_flags_every_scanner(self):
        cases = [
            (unencoded_text_io, "ｐ = 1\nｐ.ｒｅａｄ＿ｔｅｘｔ()"),
            (unencoded_text_io, "from io import open as ｏ\nｏ(name)"),
            (undecided_subprocess_text, "import subprocess as ｓｐ\nｓｐ.ｒｕｎ(c, text=True)"),
            (undecided_subprocess_text, "from subprocess import run as ｒ\nｒ(c, text=True)"),
            (unowned_parquet_readers, "import pyarrow.parquet as ｐｑ\nｐｑ.ｒｅａｄ＿ｔａｂｌｅ(p)"),
        ]
        for scanner, source in cases:
            with self.subTest(scanner=scanner.__name__, source=source):
                flagged, checked = scanner(source)
                self.assertEqual((flagged, checked), ([2], 1))

    def test_deferred_bodies_are_scanned(self):
        source = ("import subprocess\n"
                  "import pyarrow.parquet as pq\n"
                  "def later():\n"
                  "    open(name)\n"
                  "    subprocess.run(c, text=True)\n"
                  "    pq.read_table(p)\n")
        self.assertEqual(unencoded_text_io(source), ([4], 1))
        self.assertEqual(undecided_subprocess_text(source), ([5], 1))
        self.assertEqual(unowned_parquet_readers(source), ([6], 1))

    def test_every_source_is_parsed_even_without_scanner_tokens(self):
        for scanner in (unencoded_text_io, undecided_subprocess_text, unowned_parquet_readers):
            with self.subTest(scanner=scanner.__name__):
                with self.assertRaises(SyntaxError):
                    scanner("x = (\n")


if __name__ == "__main__":
    unittest.main()
