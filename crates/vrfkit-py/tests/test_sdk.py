"""Run with an installed wheel from an unrelated working directory."""

import ast
import inspect
import json
import os
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from importlib import metadata, resources
from pathlib import Path

import vrfkit as sdk
from fixtures import BRANCH, PRIVATE, chunk, data, event, preamble, words


def stream(source, **options):
    return sdk.stream_gameplay(source, lambda e: None, **options)


READ = (sdk.inspect, sdk.inspect_json, sdk.validate, stream, sdk.gameplay,
        sdk.gameplay_json, sdk.timeline_json, sdk.timeline, sdk.to_vrfview_bytes)


class Wheel(unittest.TestCase):
    def test_pep440_versions(self):
        for cargo, expected in (
            ("1.2.3-alpha.4", "1.2.3a4"),
            ("1.2.3-beta.5", "1.2.3b5"),
            ("1.2.3-rc.12", "1.2.3rc12"),
            ("1.2.3", "1.2.3"),
        ):
            with self.subTest(cargo=cargo):
                self.assertEqual(sdk._pep440_version(cargo), expected)

    def test_abi(self):
        installed = metadata.version("vrfkit-py")
        self.assertEqual(sdk.__version__, installed)
        self.assertEqual(sdk.version(), installed)
        info = sdk.abi_info()
        self.assertEqual(info["version"], installed)
        self.assertEqual((info["binding_api"], info["python_abi"]), (1, "cp311-abi3"))
        self.assertEqual(info["max_input_bytes"], 256 << 20)
        self.assertEqual(info["pending"], ())
        self.assertIn("timeline", info["capabilities"])
        self.assertEqual(info["timeline_versions"], (1, 2))
        self.assertIn(BRANCH, info["supported_builds"])
        info.clear()
        self.assertEqual(sdk.abi_info()["gameplay_version"], 1)
        routes = sdk.supported_routes()
        self.assertIsInstance(routes, tuple)
        self.assertEqual(len(routes), len(set(routes)))
        self.assertTrue({"RoundResults", "TrackedRewards"}.issubset(routes))

    def test_supported_builds_preserve_regional_names(self):
        builds = sdk.supported_builds()
        self.assertEqual(builds, sdk.abi_info()["supported_builds"])
        prefix = "++Ares-Core+release-"
        expected = [f"{prefix}11.{n:02}" for n in range(6, 12)]
        expected += [f"{prefix}12.{n:02}" for n in range(12)]
        expected += [f"{prefix}13.{n:02}" for n in range(12) if n not in (3, 7)]
        regional = [f"{prefix}china-13.{n:02}" for n in (2, 4, 5, 8, 9, 10, 11)]
        self.assertCountEqual(builds, expected + regional)
        # The synthetic preamble uses the modern header extension.
        for branch in regional:
            with self.subTest(branch=branch):
                raw = preamble(branch)
                self.assertEqual(sdk.inspect(raw)["header"]["replay_version"]["branch"], branch)
                self.assertEqual(sdk.validate(raw)["verdict"], "no_content_blocks")

    def test_stub(self):
        root = resources.files(sdk)
        self.assertTrue(root.joinpath("py.typed").is_file())
        tree = ast.parse(root.joinpath("__init__.pyi").read_text(encoding="ascii"))
        exports = next(node.value for node in tree.body if isinstance(node, ast.Assign)
                       and node.targets[0].id == "__all__")
        self.assertEqual(ast.literal_eval(exports), sdk.__all__)
        public = {"MAX_INPUT_BYTES"}
        for node in tree.body:
            if isinstance(node, ast.ClassDef):
                public.add(node.name)
            if isinstance(node, ast.FunctionDef):
                public.add(node.name)
                sig = inspect.signature(getattr(sdk, node.name))
                args = node.args.args + node.args.kwonlyargs
                self.assertEqual(list(sig.parameters), [a.arg for a in args])
                self.assertTrue(node.returns and all(a.annotation for a in args))
                self.assertEqual([p.name for p in sig.parameters.values() if p.kind == p.KEYWORD_ONLY],
                                 [a.arg for a in node.args.kwonlyargs])
                if "max_input_bytes" in sig.parameters:
                    self.assertEqual(sig.parameters["max_input_bytes"].default, sdk.MAX_INPUT_BYTES)
        self.assertEqual(set(sdk.__all__), public)


class Reports(unittest.TestCase):
    def test_gameplay_contract(self):
        raw = preamble() + data()
        text = sdk.gameplay_json(raw)
        self.assertTrue(text.endswith("}\n"))
        self.assertNotIn(PRIVATE, text)
        self.assertEqual(text, sdk.gameplay_json(raw, redact_identifiers=False))
        self.assertEqual(json.loads(text), sdk.gameplay(raw))
        self.assertEqual(json.loads(text)["coverage"]["block_verdict"], "passed")

    def test_timeline_presets_and_selection(self):
        raw = preamble() + event() + data() + chunk(2)
        legacy = sdk.timeline_json(raw)
        self.assertEqual(legacy, sdk.timeline_json(raw, categories="all"))
        self.assertEqual(json.loads(legacy), sdk.timeline(raw))
        for selection, version, mask in (
            ("all", 1, 0x7FFFFF),
            ("everything", 2, 0x3FFFFFFFF),
            ("gameplay,damage", 1, 3),
            (" RANDOM_STATE, gameplay ", 2, (1 << 33) | 1),
        ):
            text = sdk.timeline_json(raw, categories=selection)
            self.assertTrue(text.isascii() and text.endswith("}\n"))
            self.assertNotIn(PRIVATE, text)
            report = sdk.timeline(raw, categories=selection)
            self.assertEqual(json.loads(text), report)
            self.assertEqual(report["schema_version"], version)
            self.assertEqual(report["enabled_mask"], mask)
            self.assertEqual(len(report["counts"]), mask.bit_count())
            self.assertEqual(report["counts"]["gameplay"], 1)
            self.assertEqual(report["events"][0]["time_ms"], 1000)
            self.assertEqual(report["events"][0]["category"], "gameplay")
            with tempfile.TemporaryDirectory() as root:
                path = Path(root) / PRIVATE
                path.write_bytes(raw)
                self.assertEqual(sdk.timeline_json(path, categories=selection), text)
                self.assertEqual(sdk.timeline(path, categories=selection), report)

    def test_viewer_requires_evidence(self):
        for hz in (0, 12, 1000):
            for gzip in (False, True):
                with self.assertRaises(sdk.VrfDecodeError):
                    sdk.to_vrfview_bytes(preamble(), sample_hz=hz, gzip=gzip)

    def test_allowlist(self):
        encoded = preamble() + chunk(1, b"abc") + chunk(2) + chunk(0) + chunk(8) + event()
        report = sdk.inspect_json(encoded)
        self.assertTrue(report.endswith("\n"))
        self.assertNotIn(PRIVATE, report)
        doc = sdk.inspect(encoded)
        self.assertEqual(json.loads(report), doc)
        self.assertEqual(doc["file_size_bytes"], len(encoded))
        self.assertEqual(doc["chunks"], dict(header_extra=1, replay_data=dict(bytes=3, count=1),
                                             unknown=1, event=1, checkpoint=1))
        for section, keys in (("replay_info", ["timestamp_ticks", "friendly_name"]),
                              ("header", ["guid", "platform"])):
            for key in keys:
                self.assertIsNone(doc[section][key])
        self.assertEqual(doc["header"]["replay_version"]["branch"], BRANCH)
        explicit = sdk.inspect(encoded, redact_identifiers=False)
        self.assertEqual(explicit["replay_info"]["friendly_name"], PRIVATE)
        self.assertEqual(explicit["replay_info"]["timestamp_ticks"], 123)
        self.assertEqual(explicit["header"]["guid"], [3, 4, 5, 6])
        self.assertEqual(explicit["header"]["platform"], PRIVATE)
        self.assertEqual(explicit["header"]["game_specific_data_lengths"], [len(PRIVATE)])
        self.assertEqual(set(explicit["header"]), {"network_version", "network_checksum", "guid",
                         "engine_network_protocol_version", "game_network_protocol_version",
                         "replay_version", "platform", "trailing_bytes", "game_specific_data_lengths"})

    def test_unknown_build(self):
        raw = preamble(PRIVATE)
        self.assertIsNone(sdk.inspect(raw)["header"]["replay_version"]["branch"])
        self.assertEqual(sdk.inspect(raw, redact_identifiers=False)["header"]["replay_version"]["branch"],
                         PRIVATE)
        for read in (sdk.validate, stream, sdk.gameplay_json, sdk.timeline_json, sdk.timeline, sdk.to_vrfview_bytes):
            with self.assertRaises(sdk.VrfUnsupportedVersionError):
                read(raw)

    def test_verdict_and_scope(self):
        for extra, code, label in [(b"", 2, "no_content_blocks"), (data(), 0, "passed"),
                                   (data(b"x"), 1, "failed")]:
            result = sdk.validate(preamble() + extra)
            self.assertEqual((result["exit_code"], result["verdict"], result["passed"]),
                             (code, label, code == 0))
            self.assertEqual(result["replay_data_trailing_bytes"], int(code == 1))
        malformed_event = chunk(3, b"x")
        raw = preamble() + malformed_event + data() + chunk(2) + chunk(16)
        self.assertEqual(sdk.inspect(raw)["chunks"]["event"], 1)
        result = sdk.validate(raw)
        self.assertEqual(result["content_blocks"], 1)
        self.assertEqual(result["skipped_checkpoints"], 1)
        self.assertEqual(result["unknown_chunks"], 1)
        with self.assertRaises(sdk.VrfContainerError):
            stream(raw)

    def test_consistent_inputs(self):
        raw = preamble() + event() + data()

        class FileName:
            def __fspath__(self):
                return os.fsencode(path)

        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "\ud14c\uc2a4\ud2b8"
            path.write_bytes(raw)
            interleaved = bytearray(len(raw) * 2)
            interleaved[::2] = raw
            for read in (sdk.inspect_json, sdk.inspect, sdk.validate, stream,
                         sdk.gameplay_json, sdk.timeline_json, sdk.timeline):
                expected = read(raw)
                for source in [path, str(path), FileName(), memoryview(interleaved)[::2],
                               bytearray(raw), memoryview(raw[::-1])[::-1]]:
                    with self.subTest(read=read.__name__, source=type(source).__name__):
                        self.assertEqual(read(source, max_input_bytes=len(raw)), expected)
                        with self.assertRaises(sdk.VrfLimitError):
                            read(source, max_input_bytes=len(raw) - 1)
                with self.assertRaises(sdk.VrfContainerError):
                    read(os.fsencode(path))

    def test_concurrent_reads(self):
        raw = preamble() + data()
        with ThreadPoolExecutor(4) as pool:
            results = list(pool.map(sdk.validate, [raw] * 32))
        self.assertEqual(results, [sdk.validate(raw)] * len(results))


class Failure(unittest.TestCase):
    def check(self, kind, call, *args, **kwargs):
        with self.assertRaises(kind) as caught:
            call(*args, **kwargs)
        error = caught.exception
        self.assertIsInstance(error, sdk.VrfError)
        self.assertIsNone(error.__context__)
        self.assertIsNone(error.__cause__)
        self.assertNotIn(PRIVATE, repr(error))
        self.assertEqual(error.args, (str(error),))

    def test_protocols_and_limits(self):
        class Broken:
            def __fspath__(self):
                raise ValueError(PRIVATE)

        released = memoryview(b"x")
        released.release()
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / PRIVATE
            for call in READ:
                for source in (Broken(), path, folder, released, None, b"", "", PRIVATE + "\0"):
                    self.check(sdk.VrfInputError, call, source)
                for limit in (True, -2, None, 1.0, 0, sdk.MAX_INPUT_BYTES + 1, 2**100):
                    self.check(sdk.VrfInputError, call, b"x", max_input_bytes=limit)
                self.check(sdk.VrfLimitError, call, memoryview(bytearray(8)).cast("I"), max_input_bytes=4)
            path.touch()
            for call in READ:
                self.check(sdk.VrfInputError, call, path)
            with path.open("wb") as handle:
                handle.truncate(sdk.MAX_INPUT_BYTES + 1)
            for call in READ:
                self.check(sdk.VrfLimitError, call, path)

    def test_structural_errors(self):
        raw = preamble()
        for read in READ:
            for invalid in (b"x", raw[:-1], raw + b"x", raw + words(1, 0xFFFFFFFF), raw + event()[:-1]):
                self.check(sdk.VrfContainerError, read, invalid)
            self.check(sdk.VrfUnsupportedVersionError, read, raw[:4] + words(8) + raw[8:])
        self.check(sdk.VrfContainerError, sdk.validate, raw + chunk(1, b"x"))
        self.check(sdk.VrfLimitError, sdk.validate, raw + chunk(1, words(0, 1, 0, (256 << 20) + 1)))

    def test_header_limit_precedes_header_decoding_on_paths_and_buffers(self):
        raw = preamble()
        payload = raw.index(words(0x2CF5A13D))
        info = raw[:payload - 8]
        limit = 16 << 20
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "synthetic"
            for prefix in (raw[payload:], b"invalid"):
                data = info + chunk(0, prefix.ljust(limit + 1, b"\0"))
                path.write_bytes(data)
                for read in READ:
                    for source in (path, data):
                        with self.subTest(read=read.__name__, source=type(source).__name__):
                            self.check(sdk.VrfLimitError, read, source)

        # The extent check still wins for a truncated oversized chunk.
        truncated = info + words(0, limit + 1)
        for read in READ:
            self.check(sdk.VrfContainerError, read, truncated)

    def test_codec_diagnostic(self):
        body = bytes.fromhex("0c 0a 00 00 07 88 00 05") + bytes(5)
        archive = words(64, len(body)) + body
        raw = preamble(compressed=True) + chunk(1, words(0, 1000, len(archive), 64) + archive)
        for call in (sdk.validate, stream, sdk.gameplay_json, sdk.timeline_json, sdk.timeline, sdk.to_vrfview_bytes):
            with self.assertRaisesRegex(sdk.VrfContainerError, "^invalid replay container$"):
                call(raw)

    def test_timeline_rejects_invalid_selections_and_failed_projections(self):
        raw = preamble() + event() + event("roundStarted", 1000, 1)
        for call in (sdk.timeline_json, sdk.timeline):
            for invalid in (True, None, b"all", ["gameplay"], "", PRIVATE, "\ud800",
                            "gameplay,", "gameplay,GAMEPLAY", "all,melee", "everything,all"):
                self.check(sdk.VrfInputError, call, raw, categories=invalid)
            with self.assertRaises(TypeError):
                call(raw, "all")
            self.check(sdk.VrfDecodeError, call, raw, categories="regions")
        self.assertEqual(sdk.timeline(raw, categories="gameplay")["counts"], {"gameplay": 2})

    def test_options(self):
        for invalid in (True, -1, 1001, 1.5, "12", None):
            self.check(sdk.VrfInputError, sdk.to_vrfview_bytes, b"x", sample_hz=invalid)
        for invalid in (1, None, "false"):
            self.check(sdk.VrfInputError, sdk.to_vrfview_bytes, b"x", gzip=invalid)
            for call in (sdk.inspect, sdk.gameplay):
                self.check(sdk.VrfInputError, call, b"x", redact_identifiers=invalid)
        self.check(sdk.VrfInputError, sdk.stream_gameplay, b"x", 0)
