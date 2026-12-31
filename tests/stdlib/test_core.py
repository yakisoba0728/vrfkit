"""Synthetic deny cases for transport, publication, provenance and route gates."""

import gzip
import io
import json
import math
import os
import stat
import subprocess
import sys
import unittest
from collections import Counter
from contextlib import redirect_stderr, redirect_stdout
from copy import deepcopy
from importlib import resources
from pathlib import Path
from tempfile import TemporaryDirectory
from types import ModuleType
from unittest.mock import patch

from vrfkit_tools import cli
from vrfkit_tools.core import atomic_io as files
from vrfkit_tools.core import domain_lifetimes as life
from vrfkit_tools.core import domain_report
from vrfkit_tools.core.catalog import CatalogUnavailable, load_catalog
from vrfkit_tools.core.errors import InvalidInput, InvalidOutputError, LimitError
from vrfkit_tools.core.json_io import (
    JsonRows,
    json_pieces,
    read_object,
    strict_json_loads,
)


def snapshot():
    return {
        "schema_version": 1,
        "builds": ["test"],
        "tables": [{"path": "one.tsv", "header": ["kind"], "rows": [["Bool"]], "sha256": "0" * 64}],
        "field_types": ["Bool", "Raw", "ObjectNetGuid"],
        "enums": [
            {
                "crc": 5,
                "property": "flag",
                "cpp_type": "Flag",
                "parent": 0,
                "width": 2,
                "generated": False,
                "nested": False,
                "observed": [0, 3],
            }
        ],
        "overlay": {
            "entries": [{"group": "Owner", "name": "bFlag", "kind": "Bool"}],
            "handles": [{"group": "Owner", "handle": 1, "name": "bFlag"}],
            "scoped": [{"group": "Other", "name": "Actor", "crc": 4, "kind": "Raw"}],
            "checksums": [{"crc": 4, "kind": "Bool"}],
            "group_aliases": [{"group": "Alias", "target": "Owner"}],
            "engine_object_refs": ["Actor"],
        },
        "routes": [
            {
                "branch": "test",
                "scope": "both",
                "name": "flags",
                "enabled": False,
                "profile": "manual",
                "required": [{"group": "Owner", "name": "bFlag", "handle": 1, "crc": 5, "kind": ""}],
                "watch": ["Owner"],
            }
        ],
    }


class CatalogTests(unittest.TestCase):
    def test_every_source_decision_is_queryable_by_build_and_scope(self):
        resource = resources.files("vrfkit_tools.contracts").joinpath("routes.v1.json")
        if resource.is_file():
            raw = json.loads(resource.read_bytes())
            catalog = load_catalog()
        else:
            with self.assertRaises(CatalogUnavailable):
                load_catalog()
            raw = snapshot()
            catalog = load_catalog(raw)

        scopes = ("main", "checkpoint")
        expected = {
            (row["branch"], scope, row["name"]): (row["enabled"], row["profile"])
            for row in raw["routes"]
            for scope in scopes
            if row["scope"] in (scope, "both")
        }
        self.assertTrue(expected)
        actual = {}
        for branch in raw["builds"]:
            for scope in scopes:
                for name, route in catalog.profiles(branch, scope=scope).items():
                    actual[branch, scope, name] = route.enabled, route.profile
                for key in catalog.profiles(branch, scope=scope, report=True):
                    self.assertIn(scope, catalog.report_scopes(branch, key))
        self.assertEqual(actual, expected)

    def test_package_and_injected_catalog_have_same_precedence(self):
        source = snapshot()
        catalog = load_catalog(source)
        source["routes"].clear()
        for scope in ("main", "checkpoint"):
            self.assertFalse(catalog.profiles("test", scope=scope)["flags"].enabled)
        self.assertEqual(catalog.profiles("other"), {})
        self.assertEqual(catalog.resolve("Alias", "Flag", 1, 4), ("Bool", "alias b-prefix"))
        self.assertEqual(catalog.resolve("Owner", "42", 1, None), ("Bool", "handle"))
        self.assertEqual(catalog.resolve("Owner", "Else", 1, None), (None, None))
        self.assertEqual(catalog.resolve("Other", "Actor", 0, 4), ("Raw", "scoped"))
        self.assertEqual(catalog.resolve("Owner", "Actor", 0, 4), ("ObjectNetGuid", "engine reference"))
        with TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "routes.v1.json").write_text(json.dumps(snapshot()), encoding="utf-8")
            with patch("vrfkit_tools.core.catalog.resources.files", return_value=root):
                self.assertEqual(load_catalog(), catalog)

    def test_bomb_player_byte_requires_its_own_slot(self):
        group = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
        source = snapshot()
        byte = "SerializedInt { max: 256 }"
        source["field_types"].extend([byte, "UInt32"])
        source["overlay"]["scoped"].extend([
            dict(group=group, name="B", crc=2260609057, kind=byte),
            dict(group=group, name="B", crc=943211507, kind="UInt32"),
        ])
        catalog = load_catalog(source)
        self.assertEqual(catalog.resolve(group, "B", 59, 2260609057), (byte, "scoped"))
        for slot in (None, 58, 60):
            self.assertEqual(catalog.resolve(group, "B", slot, 2260609057), (None, None))
            self.assertEqual(catalog.resolve(group, "B", slot, 943211507), ("UInt32", "scoped"))
        self.assertEqual(catalog.resolve("Other", "B", 59, 2260609057), (None, None))

    def test_repeated_declarations_still_validate_types_and_shape(self):
        for change in ({"handle": True}, {"crc": 5.0}, {"name": []}, {"unused": 0}):
            doc = snapshot()
            route, = doc["routes"]
            entry, = route["required"]
            doc["routes"].append(dict(route, name="second", required=[dict(entry, **change)]))
            with self.subTest(change=change), self.assertRaises(InvalidInput):
                load_catalog(doc)

    def test_malformed_catalog_is_refused(self):
        for keys, value in [
            (("schema_version",), True),
            (("schema_version",), 2),
            (("builds",), ["a", "a"]),
            (("enums", 0, "parent"), -1),
            (("enums", 0, "width"), 9),
            (("enums", 0, "width"), False),
            (("enums", 0, "observed"), [4]),
            (("enums", 0, "observed"), [0, 0]),
            (("overlay", "handles", 0, "name"), "missing"),
            (("overlay", "entries", 0, "kind"), "missing"),
            (("overlay", "group_aliases", 0, "target"), "missing"),
            (("routes", 0, "branch"), "missing"),
            (("routes", 0, "scope"), "missing"),
            (("routes", 0, "enabled"), 1),
            (("routes", 0, "required", 0, "handle"), -1),
            (("tables", 0, "path"), "../outside"),
            (("tables", 0, "sha256"), "bad"),
        ]:
            doc = snapshot()
            owner = doc
            for key in keys[:-1]:
                owner = owner[key]
            owner[keys[-1]] = value
            with self.subTest(keys=keys, value=value), self.assertRaises(InvalidInput):
                load_catalog(doc)
        doc = snapshot()
        doc["routes"].append(dict(deepcopy(doc["routes"][0]), scope="main"))
        with self.assertRaises(InvalidInput):
            load_catalog(doc)
        with self.assertRaises(InvalidInput):
            load_catalog(b'{"schema_version":1,"schema_version":1}')
        for missing in snapshot():
            doc = snapshot()
            del doc[missing]
            with self.subTest(missing), self.assertRaises(InvalidInput):
                load_catalog(doc)

    def test_frozen_snapshot_preserves_scalar_types_and_checks_nested_values(self):
        doc = snapshot()
        doc["extra"] = [{"numbers": [None, False, 0, 1.5, "abc"]}]
        catalog = load_catalog(doc)
        doc["extra"][0]["numbers"].clear()
        stored = catalog.snapshot["extra"][0]
        self.assertEqual(stored["numbers"], (None, False, 0, 1.5, "abc"))
        self.assertIs(stored["numbers"][1], False)
        self.assertIs(type(stored["numbers"][2]), int)
        with self.assertRaises(TypeError):
            stored["numbers"] = ()
        for invalid in (float("nan"), float("inf"), object(), {1: True}):
            doc["extra"] = [invalid]
            with self.assertRaises(InvalidInput):
                load_catalog(doc)


class TemporaryTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()


class AtomicTests(TemporaryTest):
    def test_strict_json_and_bounded_gzip(self):
        for value in [
            '{"a":1,"a":2}',
            "NaN",
            "-Infinity",
            "1e309",
            "[" * 513 + "]" * 513,
            "1e-999",
            b"\xff",
            "{",
        ]:
            with self.subTest(value), self.assertRaises(InvalidInput):
                strict_json_loads(value, reject_underflow=True)
        self.assertEqual(strict_json_loads('"[[["', max_depth=1), "[[[")
        self.assertEqual(math.copysign(1, strict_json_loads("-0", preserve_negative_zero=True)), -1)
        path = self.root / "data"
        path.write_bytes(gzip.compress(b"{}"))
        self.assertEqual(read_object(path, limit=2), {})
        with self.assertRaises(LimitError):
            read_object(path, limit=1)
        path.write_bytes(path.read_bytes()[:-2])
        with self.assertRaises(InvalidInput):
            read_object(path)

    def test_large_json_number_checks_cross_block_boundaries(self):
        from vrfkit_tools.core.json_io import _BLOCK

        for start in (_BLOCK - 3, _BLOCK - 2, _BLOCK - 1, _BLOCK):
            prefix = " " * start
            for bad in ("1e309", "1E+999", "1e00000309", "9" * 309 + ".0", "Infinity", "NaN"):
                with self.subTest(start=start, token=bad[:6]), self.assertRaises(InvalidInput):
                    strict_json_loads(prefix + bad)
            valid = prefix + '[-0,-0.0,1e-320,9007199254740993,' + "9" * 308 + '.0]'
            numbers = strict_json_loads(valid)
            self.assertEqual(numbers, json.loads(valid))
            self.assertIs(type(numbers[0]), int)
            self.assertIs(type(numbers[3]), int)
            signed = strict_json_loads(valid, preserve_negative_zero=True)
            self.assertEqual([math.copysign(1, n) for n in signed[:2]], [-1, -1])
            with self.assertRaises(InvalidInput):
                strict_json_loads(prefix + "1e-999", reject_underflow=True)
            with self.assertRaises(InvalidInput):
                strict_json_loads(prefix + '{"a":2,"a":3}')

    def test_incremental_json_matches_standard_layout(self):
        for indent in (None, 0, 2, "\t"):
            doc = {"rows": JsonRows(2, lambda: [[1], [{"x": [2, 3]}]]), "count": 2}
            text = "".join(json_pieces(doc, indent=indent, sort_keys=True))
            expected = {"rows": [1, {"x": [2, 3]}], "count": 2}
            self.assertEqual(text, json.dumps(expected, indent=indent, sort_keys=True))
        with self.assertRaises(InvalidInput):
            list(json_pieces(JsonRows(1, list)))

    def test_protected_inputs_and_links(self):
        original = self.root / "data"
        original.write_bytes(files.REPLAY_MAGIC)
        for destination in (original, self.root / "out.VRF", self.root / "out.Replay", self.root):
            with self.assertRaises(InvalidOutputError):
                files.atomic_write_text(destination, "new")
        with self.assertRaises(InvalidOutputError):
            files.refuse_input_path(self.root / "fields.parquet", files.protected_tables(self.root))
        with self.assertRaises(InvalidOutputError):
            files.refuse_input_path(self.root / "absent" / "inner", [self.root / "absent"])
        with self.assertRaises(InvalidOutputError):
            files.remove_tree(self.root, self.root)
        if os.name == "posix":
            link = self.root / "link"
            link.symlink_to("missing")
            self.assertTrue(files.path_lexists(link))
            self.assertFalse(files.path_exists(link))
            with self.assertRaises(InvalidOutputError):
                files.atomic_write_text(link, "new")
            named_pipe = self.root / "pipe"
            os.mkfifo(named_pipe)
            with self.assertRaises(InvalidOutputError):
                files.atomic_write_text(named_pipe, "new")

    def test_failed_write_and_late_substitution(self):
        destination = self.root / "data"
        destination.write_text("old", encoding="utf-8")
        destination.chmod(0o600)
        with self.assertRaises(ValueError):
            files.atomic_write_json(destination, {"x": float("nan")})
        self.assertEqual(destination.read_bytes(), b"old")
        files.atomic_write_text(destination, "new\n")
        if os.name == "posix":
            self.assertEqual(stat.S_IMODE(destination.stat().st_mode), 0o600)
        with self.assertRaises(InvalidOutputError):
            files.atomic_write_file(destination, lambda f: destination.write_bytes(files.REPLAY_MAGIC))
        self.assertEqual(destination.read_bytes(), files.REPLAY_MAGIC)
        self.assertEqual(list(self.root.iterdir()), [destination])

    def test_depth_scan_ignores_escaped_delimiters_in_large_strings(self):
        text = ('[{}] " ' + chr(92)) * 100_000
        self.assertEqual(strict_json_loads(json.dumps([text]), max_depth=1), [text])
        with self.assertRaises(InvalidInput):
            strict_json_loads(json.dumps([text, []]), max_depth=1)
        with self.assertRaises(InvalidInput):
            strict_json_loads(json.dumps([text])[:-2], max_depth=1)

    def test_depth_scan_respects_escape_parity_at_every_block_boundary(self):
        for slashes in range(7):
            value = ("\\\\" * slashes) + '"[]{}\\\u2603"'
            inner = json.dumps({"[": [value]}, ensure_ascii=False)
            outer = json.dumps([value, value, value], ensure_ascii=False)
            for block in range(1, len(inner) + 1):
                with self.subTest(slashes=slashes, block=block), patch("vrfkit_tools.core.json_io._BLOCK", block):
                    self.assertEqual(strict_json_loads(outer, max_depth=1), [value] * 3)
                    self.assertEqual(strict_json_loads(inner, max_depth=2), {"[": [value]})
                    with self.assertRaisesRegex(InvalidInput, "nesting"):
                        strict_json_loads(inner, max_depth=1)

    def test_depth_scan_counts_siblings_and_escaped_keys_independently(self):
        key = '"]}' + chr(92) + "[{"
        items = [{key: [None, 42, False, key]} for _ in range(1000)]
        text = json.dumps(items)
        self.assertEqual(strict_json_loads(text, max_depth=3), items)
        items[-1][key].append({})
        with self.assertRaisesRegex(InvalidInput, "nesting"):
            strict_json_loads(json.dumps(items), max_depth=3)
        self.assertEqual(strict_json_loads(json.dumps(key), max_depth=0), key)

    def test_failed_pair_restores_first_and_removes_stages(self):
        a, b = self.root / "a", self.root / "b"
        real_replace = os.replace

        def fault(src, dst):
            if Path(dst) == b:
                raise OSError
            real_replace(src, dst)

        b.write_bytes(b"previous")
        for had_first in (False, True):
            if had_first:
                a.write_bytes(b"original")
            with patch("os.replace", side_effect=fault), self.assertRaises(OSError):
                files.write_pair(a, b, text="one", other_text="two")
            self.assertEqual(b.read_bytes(), b"previous")
            self.assertEqual(a.exists(), had_first)
            if had_first:
                self.assertEqual(a.read_bytes(), b"original")
            self.assertEqual(set(self.root.iterdir()), {a, b} if had_first else {b})
        with self.assertRaises(InvalidOutputError):
            files.write_pair(a, a, text="one", other_text="two")

    def test_staged_directory_integrity_and_interruption(self):
        source = self.root / "source"
        source.mkdir()
        data = source / "table"
        data.write_bytes(b"input")
        target = self.root / "target"

        def mutate(stage):
            files.write_streams(stage, empty=[], full=[{"value": 1}])
            data.write_bytes(b"changed")
            return {}

        with self.assertRaises(InvalidInput):
            files.staged_output(source, target, ["table"], mutate)
        self.assertEqual(list(self.root.iterdir()), [source])
        receipt = files.staged_output(source, target, ["table"], mutate)
        self.assertEqual(receipt["input_sha256_before"], receipt["input_sha256_after"])
        self.assertEqual(read_object(target / "receipt.json"), receipt)
        self.assertEqual((target / "empty.ndjson").read_bytes(), b"")
        with files.ndjson_reader(target, "full") as rows:
            self.assertEqual(list(rows), [{"value": 1}])

    def test_report_counts_and_transitive_sources(self):
        file = io.StringIO()
        report = domain_report.Report({"rows": file}, ("rows", "idle", "rejected"))
        report.emit("rows", {"status": "invalid"})
        report.reject("missing", 2)
        sources = domain_report.source_files(domain_report.__file__)
        self.assertIn("core/json_io.py", sources)
        receipt = report.receipt(self.root, sources, "test")
        self.assertEqual(receipt["counts"], {"rows": 1, "idle": 0, "rejected": 3})
        self.assertEqual(receipt["rejection_reasons"], {"missing": 2, "invalid": 1})
        self.assertEqual(set(receipt["source_sha256"]), set(sources))
        with self.assertRaises(TypeError):
            report.receipt(self.root, (), "test", counts={})
        with self.assertRaises(InvalidInput):
            domain_report.closed_counts(Counter(unexpected=0), ())
        report.counts["rejected"] = 0
        with self.assertRaises(InvalidInput):
            report.receipt(self.root, (), "test")


class LifetimeTests(unittest.TestCase):
    def test_wake_and_reopen_have_distinct_meanings(self):
        tracker = life.Dormancy()
        for event in ("open", "dormant"):
            tracker.continues((0, 8), event)
        self.assertFalse(tracker.continues((1, 8), "open"))
        self.assertTrue(tracker.continues((0, 8), "open"))
        self.assertFalse(tracker.continues((0, 8), "open"))
        for event in ("dormant", "close", "open"):
            self.assertFalse(tracker.continues((0, 8), event))
        self.assertEqual(tracker.wakes, 1)

    def test_physical_clocks_sleep_intervals_and_close_policy(self):
        start = {
            "event": "open",
            "actor_net_guid": 1,
            "class_path": "A",
            "channel_index": 1,
            "time_ms": 0,
            "packet_id": 0,
        }
        sleep = dict(start, event="dormant", time_ms=20, packet_id=2)
        wake = dict(start, time_ms=40, packet_id=4, channel_index=2)
        close = dict(wake, event="close", time_ms=60, packet_id=6)
        edges = [start, sleep, wake]
        self.assertEqual(life.replay_openings(edges)[0], [None, start, start, wake])
        self.assertEqual(life.replay_openings([start, wake])[2], "reopen_without_close")
        self.assertEqual(life.lifecycle_clocks([start, start])[0], "ambiguous_actor_lifecycle")
        self.assertEqual(life.lifecycle_clocks([sleep, start])[0], "lifecycle_time_regression")
        self.assertEqual(life.lifecycle_clocks([{}])[0], "missing_lifecycle_clock")
        self.assertIsNone(life.channel_opening(enumerate(edges), wake))
        self.assertEqual(life.channel_opening(enumerate(edges), wake, allow_open_packet=True), (2, wake))
        self.assertIsNone(life.channel_opening(enumerate(edges), dict(start, time_ms=30, packet_id=3)))
        self.assertIsNone(life.channel_opening(enumerate(edges + [close]), close))
        self.assertEqual(life.channel_opening(enumerate(edges + [close]), close, allow_close=True), (2, wake))


class DispatcherTests(unittest.TestCase):
    def test_every_module_imports_without_the_parquet_extra(self):
        script = """
from importlib import import_module
from pkgutil import walk_packages
import sys
import vrfkit_tools

for info in walk_packages(vrfkit_tools.__path__, vrfkit_tools.__name__ + "."):
    import_module(info.name)
assert "vrfkit_tools.parquet.reader" in sys.modules
assert not {"pyarrow", "numpy"}.intersection(sys.modules)
"""
        result = subprocess.run(
            [sys.executable, "-B", "-S", "-W", "error", "-c", script],
            cwd=Path(__file__).resolve().parents[2],
            capture_output=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((result.stdout, result.stderr), (b"", b""))

    def test_domain_imports_are_lazy_without_installed_extras(self):
        script = """
import sys
from vrfkit_tools import analytics, review, ops
for pkg in (analytics, review, ops):
    assert set(pkg.__all__) <= set(dir(pkg))
for name in ('analytics.aggregate', 'analytics.session', 'review.controls', 'ops.mode', 'ops.patch'):
    assert 'vrfkit_tools.' + name not in sys.modules
from vrfkit_tools.analytics import load_match
assert 'vrfkit_tools.analytics.session' not in sys.modules
assert 'vrfkit_tools.analytics.inputs' in sys.modules
assert not {'numpy', 'pyarrow'}.intersection(sys.modules)
"""
        result = subprocess.run(
            [sys.executable, "-B", "-S", "-W", "error", "-c", script],
            cwd=Path(__file__).resolve().parents[2],
            capture_output=True,
            check=False,
        )
        self.assertEqual(result.returncode, 0)
        self.assertEqual((result.stdout, result.stderr), (b"", b""))

    def test_analytics_and_table_commands_skip_unrelated_converters(self):
        script = """
import io
import sys
from contextlib import redirect_stdout
from vrfkit_tools import cli

with redirect_stdout(io.StringIO()):
    assert cli.main(["card", "--help"]) == 0
    assert "vrfkit_tools.convert" not in sys.modules
    assert "vrfkit_tools.parquet" not in sys.modules
    assert "vrfkit_tools.ops.release" not in sys.modules
    assert cli.main(["jsonl", "--help"]) == 0
    assert "vrfkit_tools.convert.valplay" not in sys.modules
    assert cli.main(["valplay", "--help"]) == 0
    assert "vrfkit_tools.convert.valplay" not in sys.modules
from vrfkit_tools.convert import valplay_bundle
assert callable(valplay_bundle)
assert not {"pyarrow", "numpy"}.intersection(sys.modules)
"""
        subprocess.run([sys.executable, "-B", "-S", "-W", "error", "-c", script],
                       cwd=Path(__file__).resolve().parents[2], check=True)

    def test_table_help_skips_analytics_and_review_registration(self):
        with patch("vrfkit_tools.cli.analytics.register") as analytics, \
                patch("vrfkit_tools.cli.review.register") as review, redirect_stdout(io.StringIO()):
            for command in ("jsonl", "valplay", "extract", "match-report"):
                self.assertEqual(cli.main([command, "--help"]), 0)
            analytics.assert_not_called()
            review.assert_not_called()

    def test_help_and_optional_hook(self):
        module = ModuleType("vrfkit_tools.cli.bridge")

        def register(routes):
            routes.add_parser("synthetic-bridge").set_defaults(func=lambda args: 7)

        module.register = register
        with patch.dict(sys.modules, {module.__name__: module}), redirect_stdout(io.StringIO()):
            self.assertEqual(cli.main(["synthetic-bridge"]), 7)
            for command in (
                "",
                "aggregate",
                "tactical",
                "card",
                "export-formats",
                "diff",
                "map",
                "session",
                "review",
                "patch",
                "patch onboard",
                "patch drift",
                "mode",
                "mode inspect",
                "mode verify",
                "export-replays",
            ):
                with self.subTest(command=command):
                    self.assertEqual(cli.main([*command.split(), "--help"]), 0)

    def test_arguments_never_reflected(self):
        stream = io.StringIO()
        with redirect_stderr(stream):
            self.assertEqual(cli.main(["card", "--lang", "SENSITIVE_TEST_LABEL"]), 2)
        self.assertNotIn("SENSITIVE_TEST_LABEL", stream.getvalue())

    def test_documented_commands_show_help_and_keep_unrecognized_options_private(self):
        from vrfkit_tools.ops.docs import _PYTHON

        commands = _PYTHON | {command.split()[0] for command in _PYTHON} | {""}
        for command in sorted(commands):
            out, err = io.StringIO(), io.StringIO()
            with self.subTest(command=command), redirect_stdout(out), redirect_stderr(err):
                args = command.split()
                self.assertEqual(cli.main([*args, "--help"]), 0)
                self.assertTrue(out.getvalue())
                self.assertFalse(err.getvalue())
                out.seek(0)
                out.truncate()
                self.assertEqual(cli.main([*args, "--unknown-SENSITIVE_TEST_LABEL"]), 2)
                self.assertTrue(err.getvalue())
                self.assertNotIn("SENSITIVE_TEST_LABEL", out.getvalue() + err.getvalue())

    def test_audit_hook_runs_before_bridge_extension(self):
        audit = ModuleType("vrfkit_tools.ops.audit")
        bridge = ModuleType("vrfkit_tools.cli.bridge")

        def base(routes):
            parser = routes.add_parser("audit")
            parser.commands = parser.add_subparsers(required=True)
            parser.commands.add_parser("package").set_defaults(func=lambda args: 5)

        def extend(routes):
            routes.choices["audit"].commands.add_parser("shims").set_defaults(handler=lambda args: 6)

        audit.register, bridge.register = base, extend
        modules = {m.__name__: m for m in (audit, bridge)}
        with patch.dict(sys.modules, modules):
            self.assertEqual(cli.main(["audit", "shims"]), 6)
            self.assertEqual(cli.main(["audit", "package"]), 5)

    def test_import_error_inside_an_installed_hook_is_visible(self):
        broken = ModuleNotFoundError(name="missing_import_inside_hook")
        with patch.object(cli, "import_module", side_effect=broken), self.assertRaises(ModuleNotFoundError):
            cli.build_parser()
