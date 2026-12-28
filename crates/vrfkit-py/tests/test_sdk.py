# SPDX-License-Identifier: Apache-2.0
"""Installed-wheel contract tests. All inputs are synthetic."""

import ast
import concurrent.futures
import gzip
import inspect
import json
import os
import signal
import struct
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import zlib
from importlib import metadata, resources
from pathlib import Path

import vrfkit as sdk
from fixtures import BRANCH, MARKER, REPLAY, chunk, corrupt_archive, preamble

READERS = (
    sdk.inspect,
    sdk.inspect_json,
    sdk.gameplay,
    sdk.gameplay_json,
    sdk.validate,
    sdk.to_vrfview_bytes,
)


class BadPath:
    def __fspath__(self):
        raise ValueError(MARKER)


class BytesPath:
    def __init__(self, path):
        self.path = path

    def __fspath__(self):
        return os.fsencode(self.path)


class WheelTests(unittest.TestCase):
    def test_identity(self):
        self.assertEqual(sdk.version(), metadata.version("vrfkit-py"))
        info = sdk.abi_info()
        self.assertEqual(info["python_abi"], "cp311-abi3")
        self.assertEqual(info["binding_api"], 1)
        self.assertEqual(info["vrfview_version"], 1)
        self.assertIn("gzip", info["capabilities"])
        self.assertIn(BRANCH, info["supported_builds"])
        self.assertGreaterEqual(len(info["supported_builds"]), 29)
        info.clear()
        self.assertTrue(sdk.abi_info())
        routes = sdk.supported_routes()
        self.assertIsInstance(routes, tuple)
        self.assertEqual(len(set(routes)), len(routes))
        self.assertIn("TrackedRewards", routes)
        self.assertIn("RoundResults", routes)

    def test_installed_typing(self):
        package = resources.files("vrfkit")
        self.assertTrue(package.joinpath("py.typed").is_file())
        tree = ast.parse(package.joinpath("__init__.pyi").read_text(encoding="utf8"))
        exports = next(
            item.value
            for item in tree.body
            if isinstance(item, ast.Assign)
            and getattr(item.targets[0], "id", None) == "__all__"
        )
        self.assertEqual(ast.literal_eval(exports), sdk.__all__)
        declared = set()
        for item in tree.body:
            if isinstance(item, ast.ClassDef):
                declared.add(item.name)
            if isinstance(item, ast.FunctionDef):
                declared.add(item.name)
                self.assertIsNotNone(item.returns)
                arguments = item.args.args + item.args.kwonlyargs
                self.assertTrue(all(arg.annotation is not None for arg in arguments))
                signature = inspect.signature(getattr(sdk, item.name))
                self.assertEqual(list(signature.parameters), [a.arg for a in arguments])
                self.assertEqual(
                    [
                        k
                        for k, p in signature.parameters.items()
                        if p.kind == p.KEYWORD_ONLY
                    ],
                    [a.arg for a in item.args.kwonlyargs],
                )
        self.assertEqual(declared, set(sdk.__all__) - {"MAX_INPUT_BYTES"})

    def test_readers(self):
        with tempfile.TemporaryDirectory() as tmp:
            file = Path(tmp) / (MARKER + " 한글")
            file.write_bytes(REPLAY)
            interleaved = bytearray(len(REPLAY) * 2)
            interleaved[::2] = REPLAY
            for read in READERS:
                with self.subTest(reader=read.__name__):
                    expected = read(REPLAY)
                    for source in (
                        file,
                        str(file),
                        BytesPath(file),
                        bytearray(REPLAY),
                        memoryview(REPLAY),
                        memoryview(interleaved)[::2],
                    ):
                        self.assertEqual(
                            read(source, max_input_bytes=len(REPLAY)), expected
                        )
                        with self.assertRaises(sdk.VrfLimitError):
                            read(source, max_input_bytes=len(REPLAY) - 1)
                    self.assertNotIn(MARKER, str(expected))
                    with self.assertRaises(sdk.VrfContainerError):
                        read(os.fsencode(file))

    def test_inspection(self):
        data = preamble() + chunk(1, b"012") + chunk(2) + chunk(3) + chunk(9) + chunk(0)
        text = sdk.inspect_json(data)
        self.assertNotIn(MARKER, text)
        self.assertNotIn(MARKER.encode().hex(), text)
        doc = sdk.inspect(data)
        self.assertEqual(doc, json.loads(text))
        self.assertEqual(doc["file_size_bytes"], len(data))
        self.assertEqual(
            doc["chunks"],
            {
                "replay_data": {"count": 1, "bytes": 3},
                "checkpoint": 1,
                "event": 1,
                "unknown": 1,
                "header_extra": 1,
            },
        )
        for key in ("friendly_name", "timestamp_ticks"):
            self.assertIsNone(doc["replay_info"][key])
        self.assertIsNone(doc["header"]["platform"])
        self.assertIsNone(doc["header"]["guid"])
        self.assertEqual(doc["header"]["replay_version"]["branch"], BRANCH)
        private = sdk.inspect(data, redact_identifiers=False)
        self.assertEqual(private["replay_info"]["friendly_name"], MARKER)
        self.assertEqual(private["replay_info"]["timestamp_ticks"], 42)
        self.assertEqual(private["header"]["guid"], [1, 2, 3, 4])
        self.assertEqual(private["header"]["platform"], MARKER)
        self.assertNotIn("valorant_header_extension", private["header"])
        self.assertNotIn("level_names_and_times", private["header"])
        self.assertNotIn("custom_versions", private["replay_info"])

    def test_validation(self):
        empty = sdk.validate(preamble())
        self.assertEqual(empty["exit_code"], 2)
        self.assertEqual(empty["verdict"], "no_content_blocks")
        self.assertFalse(empty["passed"])
        clean = sdk.validate(REPLAY)
        self.assertEqual(clean["exit_code"], 0)
        self.assertEqual(clean["verdict"], "passed")
        self.assertTrue(clean["passed"])
        self.assertGreater(clean["content_blocks"], 0)

    def test_validation_scope(self):
        malformed = chunk(3, b"x")
        data = preamble() + malformed + REPLAY[len(preamble()) :] + malformed
        self.assertEqual(sdk.validate(data), sdk.validate(REPLAY))
        self.assertEqual(sdk.inspect(data)["chunks"]["event"], 2)
        for read in (sdk.gameplay, sdk.to_vrfview_bytes):
            with self.assertRaises(sdk.VrfContainerError):
                read(data)
        with self.assertRaises(sdk.VrfContainerError):
            sdk.validate(data[:-1])

    def test_loss_verdict(self):
        # Extend the second chunk without growing the archive inside it.
        data = bytearray(REPLAY + b"x")
        first = len(preamble()) + 4
        second = first + 8 + struct.unpack_from("<I", data, first)[0]
        size = struct.unpack_from("<I", data, second)[0]
        struct.pack_into("<I", data, second, size + 1)
        failed = sdk.validate(data)
        self.assertEqual(failed["exit_code"], 1)
        self.assertEqual(failed["verdict"], "failed")
        self.assertFalse(failed["passed"])
        self.assertEqual(failed["replay_data_trailing_bytes"], 1)

    def test_gameplay(self):
        text = sdk.gameplay_json(REPLAY)
        self.assertEqual(text, sdk.gameplay_json(REPLAY, redact_identifiers=False))
        self.assertTrue(text.endswith("\n"))
        doc = sdk.gameplay(REPLAY)
        self.assertEqual(doc, json.loads(text))
        self.assertEqual(doc["schema_version"], 1)
        self.assertEqual(doc["coverage"]["block_verdict"], "passed")
        self.assertEqual(len(doc["players"]), 1)
        self.assertEqual(doc["replay_build"], BRANCH)

    def test_viewer(self):
        for hz in (0, 12, 1000):
            plain = sdk.to_vrfview_bytes(REPLAY, sample_hz=hz)
            compressed = sdk.to_vrfview_bytes(REPLAY, sample_hz=hz, gzip=True)
            self.assertEqual(
                compressed, sdk.to_vrfview_bytes(REPLAY, sample_hz=hz, gzip=True)
            )
            self.assertEqual(plain, gzip.decompress(compressed))
            stream = zlib.decompressobj(31)
            self.assertEqual(stream.decompress(compressed), plain)
            self.assertTrue(stream.eof)
            self.assertFalse(stream.unused_data)
            self.assertEqual(compressed[3:8], bytes(5))
            self.assertEqual(compressed[9], 255)
            self.assertTrue(plain.endswith(b"\n"))
            doc = json.loads(plain)
            self.assertEqual((doc["format"], doc["version"]), ("vrfview", 1))
            self.assertTrue(doc["provenance"]["redacted"])
            self.assertEqual(doc["tracks"][0]["samples"], [1250, 2, -2, 3, 90, 45])
        self.assertEqual(
            sdk.to_vrfview_bytes(REPLAY), sdk.to_vrfview_bytes(REPLAY, sample_hz=12)
        )

    def test_no_subprocess_or_file_for_bytes(self):
        code = """
import sys, vrfkit
def guard(event, args):
    if event in {'open', 'subprocess.Popen', 'os.system', 'os.exec', 'os.posix_spawn'}:
        raise AssertionError(event)
data = sys.stdin.buffer.read()
sys.addaudithook(guard)
vrfkit.to_vrfview_bytes(data, gzip=True)
vrfkit.gameplay(data)
vrfkit.inspect(data)
vrfkit.validate(data)
"""
        result = subprocess.run(
            [sys.executable, "-I", "-c", code],
            input=REPLAY,
            check=False,
            capture_output=True,
            timeout=30,
        )
        self.assertEqual(result.returncode, 0)
        self.assertEqual((result.stdout, result.stderr), (b"", b""))


class ErrorTests(unittest.TestCase):
    def check_error(self, exc, read, source, **kwargs):
        with self.assertRaises(exc) as ctx:
            read(source, **kwargs)
        error = ctx.exception
        self.assertIsInstance(error, sdk.VrfError)
        self.assertNotIn(MARKER, repr(error))
        self.assertNotIn(MARKER, repr(vars(error)))
        self.assertIsNone(error.__cause__)
        self.assertIsNone(error.__context__)
        self.assertEqual(error.args, (str(error),))

    def test_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            file = Path(tmp) / MARKER
            for read in READERS:
                for source in (BadPath(), file, Path(tmp), MARKER + "\0", object()):
                    self.check_error(sdk.VrfInputError, read, source)
            file.touch()
            for read in READERS:
                self.check_error(sdk.VrfInputError, read, file)
            with file.open("wb") as stream:
                stream.truncate(sdk.MAX_INPUT_BYTES + 1)
            for read in READERS:
                self.check_error(sdk.VrfLimitError, read, file)
            file.write_bytes(MARKER.encode())
            for read in READERS:
                self.check_error(sdk.VrfContainerError, read, file)

    def test_inputs(self):
        released = memoryview(b"abc")
        released.release()
        for read in READERS:
            for source in (b"", bytearray(), memoryview(b""), released, None, 1):
                self.check_error(sdk.VrfInputError, read, source)
            for source in (MARKER.encode(), REPLAY[:-1], REPLAY + b"x"):
                self.check_error(sdk.VrfContainerError, read, source)
            self.check_error(
                sdk.VrfUnsupportedVersionError, read, REPLAY[:4] + bytes(4) + REPLAY[8:]
            )
        self.check_error(sdk.VrfDecodeError, sdk.to_vrfview_bytes, preamble())
        self.check_error(
            sdk.VrfContainerError, sdk.validate, preamble() + chunk(1, b"x")
        )

    def test_codec_failure_is_private(self):
        code = """
import sys, vrfkit
data = sys.stdin.buffer.read()
for read in (vrfkit.validate, vrfkit.to_vrfview_bytes, vrfkit.gameplay_json):
    try:
        read(data)
    except vrfkit.VrfContainerError as error:
        assert str(error) == "invalid replay container"
        assert error.__context__ is None
    else:
        raise AssertionError("expected a container refusal")
"""
        result = subprocess.run(
            [sys.executable, "-I", "-c", code],
            input=corrupt_archive(),
            capture_output=True,
            timeout=30,
            check=False,
        )
        self.assertEqual(result.returncode, 0)
        self.assertEqual((len(result.stdout), len(result.stderr)), (0, 0))

    def test_branch(self):
        data = preamble(MARKER)
        self.assertIsNone(sdk.inspect(data)["header"]["replay_version"]["branch"])
        self.assertEqual(
            sdk.inspect(data, redact_identifiers=False)["header"]["replay_version"][
                "branch"
            ],
            MARKER,
        )
        for read in (sdk.validate, sdk.to_vrfview_bytes, sdk.gameplay_json):
            self.check_error(sdk.VrfUnsupportedVersionError, read, data)
        self.check_error(
            sdk.VrfUnsupportedVersionError, sdk.gameplay, data, redact_identifiers=False
        )

    def test_options(self):
        for value in (True, 0, -1, None, 1.5, 10**100):
            self.check_error(
                sdk.VrfInputError, sdk.inspect, BadPath(), max_input_bytes=value
            )
        for value in (True, -1, 1001, 10**100, 1.5, None, "12"):
            self.check_error(
                sdk.VrfInputError, sdk.to_vrfview_bytes, BadPath(), sample_hz=value
            )
        for value in (1, 0, None, "false"):
            self.check_error(
                sdk.VrfInputError, sdk.to_vrfview_bytes, BadPath(), gzip=value
            )
            for read in (sdk.inspect, sdk.gameplay):
                self.check_error(
                    sdk.VrfInputError, read, BadPath(), redact_identifiers=value
                )


class ThreadTests(unittest.TestCase):
    def test_independent_calls(self):
        expected = sdk.to_vrfview_bytes(REPLAY, gzip=True)

        def call(index):
            if index % 2:
                return sdk.to_vrfview_bytes(REPLAY, gzip=True)
            self.assertTrue(sdk.validate(REPLAY)["passed"])
            return expected

        with concurrent.futures.ThreadPoolExecutor(4) as pool:
            self.assertEqual(list(pool.map(call, range(32))), [expected] * 32)

    def test_gil_and_snapshot(self):
        data = bytearray(REPLAY + chunk(9) * 1_000_000)
        go = threading.Event()
        done = threading.Event()

        def mutate():
            go.wait()
            time.sleep(0.001)
            data.clear()
            done.set()

        thread = threading.Thread(target=mutate)
        thread.start()
        previous = sys.getswitchinterval()
        try:
            sys.setswitchinterval(1.0)
            go.set()
            result = sdk.inspect(data)
            self.assertTrue(done.is_set())
            self.assertEqual(result["chunks"]["unknown"], 1_000_000)
        finally:
            sys.setswitchinterval(previous)
            thread.join(5)

    def test_interrupt(self):
        # Python's signal handler runs on the calling thread upon reattachment.
        data = REPLAY + chunk(9) * 2_000_000
        timer = threading.Timer(0.001, signal.raise_signal, args=(signal.SIGINT,))
        with self.assertRaises(KeyboardInterrupt):
            timer.start()
            try:
                sdk.inspect(data)
            finally:
                timer.join()
        self.assertTrue(sdk.validate(REPLAY)["passed"])
