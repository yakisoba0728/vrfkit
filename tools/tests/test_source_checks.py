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

    def test_module_openers_and_literal_locale_encodings(self):
        for mod in ("gzip", "bz2", "lzma"):
            for args, flagged in (("p", 0), ("p, 'rb'", 0), ("p, 'rt'", 1),
                                  ("p, mode='wt', encoding='utf-8'", 0)):
                source = f"import {mod} as io_tools\nio_tools.open({args})"
                with self.subTest(source=source):
                    self.assertEqual(len(unencoded_text_io(source)[0]), flagged)
        for source in ("import codecs\ncodecs.open(p)",
                       "from pathlib import Path\nPath.open(p, 'r')",
                       "open(p, encoding='locale')", "path.read_text(encoding='locale')"):
            with self.subTest(source=source):
                self.assertEqual(unencoded_text_io(source)[1], 1)
                self.assertEqual(len(unencoded_text_io(source)[0]), 1)
        self.assertEqual(unencoded_text_io("from pathlib import Path\nPath.open(p, 'rb')"), ([], 0))

    def test_simple_assignment_and_partial_reader_aliases(self):
        for expected, code in ((1, "load = pq.read_pandas\nload(file)"),
                               (1, "reader = pq.ParquetDataset\nreader(p)"),
                               (1, "load = partial(pq.read_table, columns=['a'])\nload(p)"),
                               (1, "load = pq.read_table\nalias = load\nalias(p)"),
                               (1, "partial(pq.read_table, p)()"),
                               (0, "reader = pq.ParquetFile\nwith reader(p): pass"),
                               (0, "load = partial(pq.read_table, columns=['a'])\n"
                                   "with open(p, 'rb') as f: load(f)")):
            source = "from functools import partial\nimport pyarrow.parquet as pq\n" + code
            with self.subTest(code=code):
                flagged, count = unowned_parquet_readers(source)
                self.assertEqual((len(flagged), count), (expected, 1))
        for name in ("open_stream", "open_file"):
            source = f"import pyarrow.ipc as ipc\nipc.{name}(p)"
            self.assertEqual(unowned_parquet_readers(source), ([2], 1))

    def test_alias_preserves_prebound_modes_and_encodings(self):
        for args, expected in (("p", ([3], 1)), ("p, 'wb'", ([], 0)),
                               ("p, 'w', encoding='utf-8'", ([], 1))):
            source = f"import functools as f\nsave = f.partial(open, {args})\nsave()"
            with self.subTest(source=source):
                self.assertEqual(unencoded_text_io(source), expected)
        self.assertEqual(unencoded_text_io("opener = open\nopener(p)"), ([2], 1))
        self.assertEqual(unencoded_text_io("opener = path.open\nopener('rb')"), ([], 0))
        self.assertEqual(unencoded_text_io("opener = path.open\nopener('r')"), ([2], 1))
        self.assertEqual(unencoded_text_io("opener = path.read_text\nopener()"), ([2], 1))

    def test_managed_children_and_literal_options_share_the_decoding_policy(self):
        for prefix in ("from summary_counters import managed_process as launch\nlaunch",
                       "import summary_counters as sc\nsc.managed_process",
                       "import subprocess as sp\nsp.Popen"):
            for options, expected in (
                ("text=True", ([2], 1)),
                ("**{'text': True}", ([2], 1)),
                ("text=True, **{'encoding': 'utf-8', 'errors': 'strict'}", ([], 1)),
                ("**{'text': False}", ([], 0)),
            ):
                with self.subTest(prefix=prefix, options=options):
                    self.assertEqual(undecided_subprocess_text(f"{prefix}(c, {options})"), expected)

    def test_shell_and_subprocess_aliases_also_decode_text(self):
        for method in ("getoutput", "getstatusoutput"):
            source = f"import subprocess as sp\nsp.{method}(c)"
            self.assertEqual(undecided_subprocess_text(source), ([2], 1))
            explicit = source[:-1] + ", encoding='utf-8', errors='strict')"
            self.assertEqual(undecided_subprocess_text(explicit), ([], 1))
        for source in ("import os\nos.popen(c)", "import subprocess as sp\ngo = sp.run\ngo(c, text=True)",
                       "import subprocess\nsubprocess.run(c, encoding='locale', errors='strict')",
                       "import subprocess as sp\nfrom functools import partial\ngo = partial(sp.run, text=True)\ngo(c)"):
            with self.subTest(source=source):
                self.assertEqual(undecided_subprocess_text(source), ([len(source.splitlines())], 1))

    def test_every_source_is_parsed_even_without_scanner_tokens(self):
        for scanner in (unencoded_text_io, undecided_subprocess_text, unowned_parquet_readers):
            with self.subTest(scanner=scanner.__name__):
                with self.assertRaises(SyntaxError):
                    scanner("x = (\n")


if __name__ == "__main__":
    unittest.main()
