"""Every Parquet reader in tools/, tools/tests and the interop script is owned.

`pq.read_table(path)`, `pq.read_schema(path)`, `pq.read_metadata(path)`,
`ds.dataset(path)` and a bare `pq.ParquetFile(path)` open a file the caller
never closes. On Windows an open handle blocks the next atomic replace or
cleanup of that file, and nothing fails until it does. This reads the source
(like test_text_io_encoding.py), so a reader added later is held to the rule.

A `with` item owns the reader if it manages the result directly or via
`contextlib.closing`. A reader can also borrow a file handle while its
`with` block is still open, including handles opened by `tempfile`.
Names are resolved through the imports, so `from pyarrow.parquet import
read_table` and `import pyarrow.parquet as parquet` are caught too.
"""
import unittest

from source_checks import scan_file, unowned_parquet_readers
from support import REPO, TOOLS


#: (folder or file, glob, a file the scan must find, floor on the readers it checks).
SCANS = [
    (TOOLS, "*.py", "wire_bits.py", 15),
    (TOOLS / "tests", "*.py", "test_text_io_encoding.py", 2),
    (REPO / "crates" / "vrf-export" / "tests", "python_interop.py", "python_interop.py", 1),
    (REPO / "docs" / "examples", "*.py", "summarize_fields.py", 1),
]


class ParquetReaderOwnershipTests(unittest.TestCase):
    def test_every_parquet_reader_is_owned_by_a_with(self):
        for folder, pattern, sentinel, floor in SCANS:
            with self.subTest(folder=folder.name):
                paths = sorted(folder.glob(pattern))
                # A glob that found nothing would pass vacuously.
                self.assertIn(sentinel, {path.name for path in paths})
                flagged, checked = [], 0
                for path in paths:
                    lines, count = scan_file(path)[unowned_parquet_readers]
                    flagged += [f"{path.name}:{line}" for line in lines]
                    checked += count
                self.assertGreaterEqual(checked, floor)
                self.assertEqual(flagged, [], "a Parquet reader outside a `with` leaves its "
                                 "file open; use `with pq.ParquetFile(path) as f:` or "
                                 "wire_bits.read_parquet / support.read_parquet")

    def test_the_interop_script_is_checked_and_owns_its_reader(self):
        script = REPO / "crates" / "vrf-export" / "tests" / "python_interop.py"
        flagged, checked = scan_file(script)[unowned_parquet_readers]
        self.assertEqual((flagged, checked >= 1), ([], True))

    def test_the_scanner_flags_each_unowned_shape(self):
        pq = "import pyarrow.parquet as pq\n"
        cases = {
            pq + "pq.read_table(p)": 1,
            pq + "with open(other, 'rb') as s:\n    pq.read_table(p, columns=s.names)": 1,
            pq + "with open(p, 'rb') as s:\n    pq.read_table(source=s)": 0,
            "import pyarrow as pa\npa.OSFile(p, 'rb')": 1,
            "import pyarrow as pa\npa.memory_map(p)": 1,
            pq + "pq.read_schema(p)": 1,
            pq + "pq.read_metadata(p)": 1,
            pq + "pq.ParquetFile(p)": 1,
            pq + "f = pq.ParquetFile(p)\nf.read()": 1,
            pq + "with lock:\n    pq.read_table(p)": 1,
            pq + "def f():\n    return pq.read_schema(p).names": 1,
            "import pyarrow.dataset as ds\nds.dataset(p)": 1,
            "import pyarrow.parquet as parquet\nparquet.read_table(p)": 1,
            "import pyarrow.parquet\npyarrow.parquet.read_table(p)": 1,
            "from pyarrow import parquet as pq\npq.read_table(p)": 1,
            "from pyarrow.parquet import read_table\nread_table(p)": 1,
            "from pyarrow.parquet import ParquetFile as PF\nPF(p)": 1,
            pq + "with open(other, 'rb') as s:\n    pq.read_table('unrelated.parquet')": 1,
            pq + "with open(p, 'rb') as s:\n    pq.read_table(other)": 1,
            pq + "with pq.ParquetFile(p) as f:\n    pq.read_table(other)": 1,
            "import pyarrow as pa\nimport pyarrow.parquet as pq\n"
            "with pa.OSFile(p, 'rb') as s:\n    pq.read_table(other)": 1,
            "import tempfile\nimport pyarrow.parquet as pq\n"
            "with tempfile.SpooledTemporaryFile() as s:\n    pq.read_table(other)": 1,
            "import tempfile\nimport pyarrow.parquet as pq\n"
            "with tempfile.NamedTemporaryFile() as s:\n    pq.read_table(other)": 1,
            "import tempfile\nimport pyarrow.parquet as pq\n"
            "with tempfile.TemporaryFile() as s:\n    pq.read_table(other)": 1,
            "import os\nimport pyarrow.parquet as pq\n"
            "with os.fdopen(fd, 'rb') as f:\n    pq.read_table(other)": 1,
            pq + "with contextlib.closing(open(p, 'rb')) as s:\n    pq.read_table(other)": 1,
            pq + "with contextlib.closing(pq.ParquetFile(p)) as f:\n    pq.read_table(other)": 1,
            pq + "with suppress(pq.read_table(p)):\n    pq.read_table(other)": 2,
            pq + "with other.closing(pq.ParquetFile(p)):\n    pass": 1,
            # owned
            pq + "with pq.ParquetFile(p) as f:\n    f.read()": 0,
            pq + "with pq.ParquetFile(p, pre_buffer=False) as f, other() as g:\n    pass": 0,
            pq + "with contextlib.closing(pq.ParquetFile(p)) as f:\n    pass": 0,
            pq + "with p.open('rb') as s:\n    pq.read_table(s)": 0,
            pq + "with Path(p).open('rb') as s:\n    pq.read_table(s)": 0,
            pq + "def use():\n    with close(PF(p)) as f:\n        pq.read_table(f)\n"
            "from contextlib import closing as close\nfrom pyarrow.parquet import ParquetFile as PF": 0,
            pq + "with open(p, 'rb') as s:\n    f = pq.ParquetFile(s)": 0,
            pq + "with open(a, 'rb') as x, open(b, 'rb') as y:\n    pq.read_table(x)": 0,
            "import pyarrow as pa\nimport pyarrow.parquet as pq\n"
            "with pa.OSFile(p, 'rb') as s:\n    pq.read_table(s)": 0,
            "import tempfile\nimport pyarrow.parquet as pq\n"
            "with tempfile.SpooledTemporaryFile() as s:\n    pq.read_table(s)": 0,
            "import tempfile\nimport pyarrow.parquet as pq\n"
            "with tempfile.NamedTemporaryFile() as s:\n    pq.read_table(s)": 0,
            "import tempfile\nimport pyarrow.parquet as pq\n"
            "with tempfile.TemporaryFile() as s:\n    pq.read_table(s)": 0,
            "import os\nimport pyarrow.parquet as pq\n"
            "with os.fdopen(fd, 'rb') as f:\n    pq.read_table(f)": 0,
            "from tempfile import NamedTemporaryFile as tmp\nimport pyarrow.parquet as pq\n"
            "with tmp() as f:\n    pq.read_table(f)": 0,
            "from builtins import open as o\nimport pyarrow.parquet as pq\n"
            "with o(p, 'rb') as f:\n    pq.read_table(f)": 0,
            "from pyarrow.parquet import ParquetFile as PF\nimport pyarrow.parquet as pq\n"
            "with PF(p) as f:\n    pq.read_table(f)": 0,
            pq + "with contextlib.closing(open(p, 'rb')) as s:\n    pq.read_table(s)": 0,
            pq + "with contextlib.closing(pq.ParquetFile(p)) as f:\n    pq.read_table(f)": 0,
            "from pyarrow.parquet import ParquetFile as PF\nimport pyarrow.parquet as pq\n"
            "with contextlib.closing(PF(p)) as f:\n    pq.read_table(f)": 0,
            pq + "with suppress(pq.read_table(p)):\n    pass": 1,
            # not a reader
            pq + "pq.write_table(t, p)": 0,
            "import other\nother.read_table(p)": 0,
            "read_table(p)": 0,
            pq + "reader.ParquetFile(p)": 0,
            pq + "pq.read_tables(p)": 0,
            "read_tables = 1\n" + pq + "pq.read_table(p)": 1,
        }
        for source, expected in cases.items():
            with self.subTest(source=source):
                flagged, _ = unowned_parquet_readers(source)
                self.assertEqual(len(flagged), expected)

    def test_a_reader_in_a_deferred_scope_is_not_owned_by_an_open_handle(self):
        pq = "import pyarrow.parquet as pq\n"
        body = pq + "with open(p, 'rb') as s:\n    "
        cases = {
            # Deferred bodies may run after the handle closes.
            body + "def later():\n        return pq.read_table(s)": 1,
            body + "async def later():\n        return pq.read_table(s)": 1,
            body + "def later():\n        yield pq.read_table(s)": 1,
            body + "rows = (pq.read_table(s) for _ in range(1))": 1,
            body + "later = lambda: pq.read_table(s)": 1,
            pq + "with defer(lambda: pq.read_table(p)):\n    pass": 1,
            # These expressions run while the handle is open.
            body + "pq.read_table(s)": 0,
            body + "rows = [pq.read_table(s) for _ in range(1)]": 0,
            body + "@wrap(pq.read_table(s))\n    def later(): pass": 0,
            body + "def later(reader=pq.read_table(s)):\n        return reader": 0,
            body + "rows = (x for x in pq.read_table(s))": 0,
        }
        for source, expected in cases.items():
            with self.subTest(source=source):
                flagged, checked = unowned_parquet_readers(source)
                self.assertEqual((len(flagged), checked), (expected, 1))

    def test_a_reader_after_the_with_is_not_owned_by_it(self):
        source = ("import pyarrow.parquet as pq\n"
                  "with pq.ParquetFile(a) as f:\n    pass\n"
                  "pq.read_table(b)\n")
        self.assertEqual(unowned_parquet_readers(source), ([4], 2))


if __name__ == "__main__":
    unittest.main()
