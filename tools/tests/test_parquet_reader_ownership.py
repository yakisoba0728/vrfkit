"""Every Parquet reader in tools/, tools/tests and the interop script is owned.

`pq.read_table(path)`, `pq.read_schema(path)`, `pq.read_metadata(path)`,
`ds.dataset(path)` and a bare `pq.ParquetFile(path)` open a file the caller
never closes. On Windows an open handle blocks the next atomic replace or
cleanup of that file, and nothing fails until it does. This reads the source
(like test_text_io_encoding.py), so a reader added later is held to the rule.

A call is owned when it is part of a `with` item (`with pq.ParquetFile(p) as f`)
or sits in the body of a `with` that opened the file it reads (`open`,
`Path.open`, `pa.OSFile`, `pa.memory_map`): that handle's `with` closes it.
Names are resolved through the imports, so `from pyarrow.parquet import
read_table` and `import pyarrow.parquet as parquet` are caught too.
"""
import ast
import unittest

from support import REPO, TOOLS

#: Fully qualified readers that hold a file open until the caller closes them.
READERS = {
    "pyarrow.parquet.read_table",
    "pyarrow.parquet.read_schema",
    "pyarrow.parquet.read_metadata",
    "pyarrow.parquet.ParquetFile",
    "pyarrow.dataset.dataset",
}
#: A `with` item whose last name segment is one of these opens the file the
#: body then reads, so the body's readers are owned by that handle.
HANDLE_OPENERS = {"open", "OSFile", "memory_map", "ParquetFile"}


def _dotted(node: ast.expr) -> str | None:
    parts = []
    while isinstance(node, ast.Attribute):
        parts.append(node.attr)
        node = node.value
    if isinstance(node, ast.Name):
        parts.append(node.id)
        return ".".join(reversed(parts))
    return None


def _imports(tree: ast.AST) -> dict[str, str]:
    """Local name -> the fully qualified name it was imported as."""
    names: dict[str, str] = {}
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                if alias.asname:
                    names[alias.asname] = alias.name
                else:
                    head = alias.name.split(".")[0]
                    names[head] = head
        elif isinstance(node, ast.ImportFrom) and node.module and node.level == 0:
            for alias in node.names:
                names[alias.asname or alias.name] = f"{node.module}.{alias.name}"
    return names


def unowned_parquet_readers(source: str, filename: str = "<source>") -> tuple[list[int], int]:
    """Lines of reader calls outside a `with`, and the reader call count."""
    tree = ast.parse(source, filename)
    imports = _imports(tree)
    owned: set[int] = set()
    for node in ast.walk(tree):
        if not isinstance(node, (ast.With, ast.AsyncWith)):
            continue
        for item in node.items:
            owned.update(id(inner) for inner in ast.walk(item.context_expr))
        opens_handle = any(
            isinstance(item.context_expr, ast.Call)
            and (_dotted(item.context_expr.func) or "").rpartition(".")[2] in HANDLE_OPENERS
            for item in node.items)
        if opens_handle:
            owned.update(id(inner) for statement in node.body for inner in ast.walk(statement))
    flagged, checked = [], 0
    for node in ast.walk(tree):
        if not isinstance(node, ast.Call):
            continue
        name = _dotted(node.func)
        if name is None:
            continue
        head, _, rest = name.partition(".")
        if head not in imports:
            continue
        if imports[head] + ("." + rest if rest else "") not in READERS:
            continue
        checked += 1
        if id(node) not in owned:
            flagged.append(node.lineno)
    return flagged, checked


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
                sources = {path.name: path.read_text(encoding="utf-8")
                           for path in sorted(folder.glob(pattern))}
                # A glob that found nothing would pass vacuously.
                self.assertIn(sentinel, sources)
                flagged, checked = [], 0
                for name, source in sources.items():
                    lines, count = unowned_parquet_readers(source, name)
                    flagged += [f"{name}:{line}" for line in lines]
                    checked += count
                self.assertGreaterEqual(checked, floor)
                self.assertEqual(flagged, [], "a Parquet reader outside a `with` leaves its "
                                 "file open; use `with pq.ParquetFile(path) as f:` or "
                                 "wire_bits.read_parquet / support.read_parquet")

    def test_the_interop_script_is_checked_and_owns_its_reader(self):
        script = REPO / "crates" / "vrf-export" / "tests" / "python_interop.py"
        flagged, checked = unowned_parquet_readers(script.read_text(encoding="utf-8"))
        self.assertEqual((flagged, checked >= 1), ([], True))

    def test_the_scanner_flags_each_unowned_shape(self):
        pq = "import pyarrow.parquet as pq\n"
        cases = {
            pq + "pq.read_table(p)": 1,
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
            # owned
            pq + "with pq.ParquetFile(p) as f:\n    f.read()": 0,
            pq + "with pq.ParquetFile(p, pre_buffer=False) as f, other() as g:\n    pass": 0,
            pq + "with contextlib.closing(pq.ParquetFile(p)) as f:\n    pass": 0,
            pq + "with p.open('rb') as s:\n    pq.read_table(s)": 0,
            pq + "with open(p, 'rb') as s:\n    f = pq.ParquetFile(s)": 0,
            "import pyarrow as pa\nimport pyarrow.parquet as pq\n"
            "with pa.OSFile(p, 'rb') as s:\n    pq.read_table(s)": 0,
            # not a reader
            pq + "pq.write_table(t, p)": 0,
            "import other\nother.read_table(p)": 0,
            "read_table(p)": 0,
            pq + "reader.ParquetFile(p)": 0,
        }
        for source, expected in cases.items():
            with self.subTest(source=source):
                flagged, _ = unowned_parquet_readers(source)
                self.assertEqual(len(flagged), expected)

    def test_a_reader_after_the_with_is_not_owned_by_it(self):
        source = ("import pyarrow.parquet as pq\n"
                  "with pq.ParquetFile(a) as f:\n    pass\n"
                  "pq.read_table(b)\n")
        self.assertEqual(unowned_parquet_readers(source), ([4], 2))


if __name__ == "__main__":
    unittest.main()
