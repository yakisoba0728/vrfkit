import ast
from hashlib import sha256
import io
import json
import sys
import unittest
from collections import Counter
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import mock

import support  # Adds tools/ to sys.path when running this module alone.
import atomic_io
import domain_report
from domain_report import Report, closed_counts, source_files

TOOLS = Path(domain_report.__file__).parent


class SourceFileTests(unittest.TestCase):
    def closure(self, files):
        with TemporaryDirectory() as folder, mock.patch.object(domain_report, "TOOLS", Path(folder)):
            for name, text in files.items():
                (Path(folder) / name).write_text(text, encoding="utf-8")
            self.addCleanup(source_files.cache_clear)
            source_files.cache_clear()
            return source_files(Path("elsewhere") / "main.py")

    def test_transitive_aliased_and_nested_imports_are_found_once(self):
        self.assertEqual(self.closure({
            "main.py": "import json, b as alias\nfrom a import x\n",
            "a.py": "def f():\n    from c import (\n        y)\n    import b\n",
            "b.py": "import main\n", "c.py": "", "unused.py": "",
        }), ("a.py", "b.py", "c.py", "main.py"))

    def test_the_pattern_finds_what_the_syntax_tree_imports(self):
        checked = 0
        for path in TOOLS.glob("*.py"):
            tree = ast.walk(ast.parse(path.read_bytes()))
            names = {name for node in tree for name in (
                [alias.name for alias in node.names] if isinstance(node, ast.Import)
                else [node.module] if isinstance(node, ast.ImportFrom) else [])}
            expected = {f"{name}.py" for name in names if (TOOLS / f"{name}.py").is_file()}
            self.assertEqual(set(domain_report._imports(path.name)), expected, path.name)
            checked += bool(expected)
        self.assertGreater(checked, 150)

    def test_a_script_that_loads_lists_every_module_it_loaded(self):
        import extract_smoke_aim
        listed = source_files(extract_smoke_aim.__file__)
        loaded, pending = set(), ["extract_smoke_aim"]
        while pending:
            name = pending.pop()
            if name in loaded:
                continue
            loaded.add(name)
            pending += [value.__name__ for value in vars(sys.modules[name]).values()
                        if type(value) is type(sys) and Path(getattr(value, "__file__", None) or "/").parent == TOOLS]
        self.assertGreater(len(loaded), 10)
        self.assertLessEqual({f"{name}.py" for name in loaded}, set(listed))
        self.assertEqual(listed, tuple(sorted(set(listed))))


class ReportTests(unittest.TestCase):
    def test_flat_hashes_bind_explicit_outputs_and_aliases_to_the_source_closure(self):
        with TemporaryDirectory() as folder:
            stage = Path(folder)
            atomic_io.write_streams(stage, empty=(), samples=iter([{"count": 1}]), ignored=[1])
            script = domain_report.__file__
            actual = domain_report.stream_hashes(stage, script, "samples", "empty", extractor="domain_report.py")
            expected = {name: sha256((TOOLS / name).read_bytes()).hexdigest() for name in source_files(script)}
            self.assertEqual(actual, {
                "source_sha256": expected, "extractor_sha256": expected["domain_report.py"],
                "empty_sha256": sha256(b"").hexdigest(), "samples_sha256": sha256(b'{"count":1}\n').hexdigest(),
            })
            with self.assertRaises(KeyError):
                domain_report.stream_hashes(stage, script, unrelated="extract_armor.py")
            with self.assertRaises(FileNotFoundError):
                domain_report.stream_hashes(stage, script, "missing")

    def test_artifact_hashes_bind_nested_receipts_and_named_streams(self):
        with TemporaryDirectory() as folder:
            stage = Path(folder)
            atomic_io.write_streams(stage, empty=(), ignored=[1])
            (stage / "effects").mkdir()
            (stage / "effects" / "receipt.json").write_bytes(b"{}\n")
            for key, options in (("tools_sha256", {}), ("source_sha256", {"sources_key": "source_sha256"})):
                actual = domain_report.artifact_hashes(stage, domain_report.__file__, ("empty",), "effects", **options)
                self.assertEqual(set(actual), {"artifacts_sha256", key})
                self.assertEqual(set(actual[key]), set(source_files(domain_report.__file__)))
                self.assertEqual(actual["artifacts_sha256"], {
                    "empty.ndjson": sha256(b"").hexdigest(), "effects/receipt.json": sha256(b"{}\n").hexdigest(),
                })
            with self.assertRaises(FileNotFoundError):
                domain_report.artifact_hashes(stage, domain_report.__file__, ("empty",), "ground")

    def test_an_interrupted_collection_cannot_leave_a_report_or_open_streams(self):
        with TemporaryDirectory() as folder:
            dest = Path(folder) / "out"
            handles = []

            def broken():
                yield {"count": 2}
                raise OSError("upstream")

            def capture(handle, row):
                handles.append(handle)

            def write(stage):
                atomic_io.write_streams(stage, a=[1], b=broken(), c=[3])

            with mock.patch.object(atomic_io, "write_line", capture), self.assertRaisesRegex(OSError, "upstream"):
                atomic_io.staged_output(Path(folder) / "export", dest, (), write, prefix=".test-")
            self.assertEqual(len(handles), 2)
            self.assertTrue(all(handle.closed for handle in handles))
            self.assertEqual(list(Path(folder).iterdir()), [])

    def test_a_counter_no_summary_would_print_is_an_error(self):
        self.assertEqual(list(closed_counts(Counter(b=2, a=1), ("a", "b", "idle")).items()),
                         [("a", 1), ("b", 2), ("idle", 0)])
        with self.assertRaisesRegex(ValueError, "stray"):
            closed_counts(Counter(a=1, stray=0), ("a",))

    def test_receipts_verify_rejection_totals_and_zero_included_names(self):
        with TemporaryDirectory() as folder:
            stage = Path(folder)
            source = source_files(domain_report.__file__)
            report = Report({}, ("nested", "rejected", "idle"))
            report.reject("unknown", 2)
            report.counts["nested"] = 2
            receipt = report.receipt(stage, source, "example", with_checkpoints=True)
            self.assertEqual(receipt["counts"], {"nested": 2, "rejected": 2, "idle": 0})
            self.assertEqual(receipt["rejection_reasons"], {"unknown": 2})
            self.assertEqual(receipt["replay_build"], "example")
            self.assertTrue(receipt["with_checkpoints"])
            self.assertEqual(receipt["output_sha256"], {})
            self.assertEqual(set(receipt["source_sha256"]), set(source))
            report.counts["typo"] = 0
            with self.assertRaisesRegex(ValueError, "typo"):
                report.receipt(stage, source, "example")
            del report.counts["typo"]
            report.counts["rejected"] -= 1
            with self.assertRaisesRegex(ValueError, "rejection"):
                report.receipt(stage, source, "example")
            report.counts["nested"] = 1
            combined = report.receipt(stage, source, "example", rejection_keys=("rejected", "nested"))
            self.assertEqual(combined["counts"], {"nested": 1, "rejected": 1, "idle": 0})

    def test_receipt_cannot_override_its_sources_or_counts(self):
        with TemporaryDirectory() as folder:
            report = Report({}, ("rejected",))
            for key in ("source_sha256", "output_sha256", "counts", "rejection_reasons", "replay_build"):
                with self.subTest(key=key), self.assertRaises(TypeError):
                    report.receipt(Path(folder), (), "example", **{key: None})

    def test_a_rejected_row_is_counted_twice_and_still_written(self):
        out = io.StringIO()
        report = Report({"rows": out}, ("rows", "rejected", "idle"))
        report.emit("rows", {"status": "decoded"})
        report.emit("rows", {"value": 1})
        report.emit("rows", {"status": "bad"})
        report.reject("nested", 3)
        self.assertEqual(report.counts, {"rows": 3, "rejected": 4, "idle": 0})
        self.assertEqual(report.reasons, {"bad": 1, "nested": 3})
        self.assertEqual([json.loads(line) for line in out.getvalue().splitlines()],
                         [{"status": "decoded"}, {"value": 1}, {"status": "bad"}])


if __name__ == "__main__":
    unittest.main()
