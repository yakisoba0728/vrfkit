"""capture_native_transforms.py without pefile, unicorn or a game binary.

The emulator and the PE parser are optional analysis dependencies and the
binaries are never in the repository, so `capture` runs here against stand-ins
for those two modules that implement the same calls. What is tested is this
file's own logic: the input vectors, the hash and bounds refusals, the position
and instruction-limit checks, the row format, and how `main` routes archived and
recovered roots, checks the committed fixture and writes a new one.
"""
import contextlib
import hashlib
import io
import json
import re
import struct
import sys
import types
import unittest
from unittest import mock

from support import REPO, TempDirTestCase
import capture_native_transforms as tool

FIXTURE = REPO / "crates" / "vrf-transform" / "tests" / "data" / "native_vectors.rs"


class FakePE:
    machine = 0x8664
    size = 0x2000

    def __init__(self, data=None, fast_load=False):
        self.FILE_HEADER = types.SimpleNamespace(Machine=type(self).machine)
        self.OPTIONAL_HEADER = types.SimpleNamespace(ImageBase=0x140000000, SizeOfImage=type(self).size)
        self.closed = False

    def get_memory_mapped_image(self):
        return bytes(self.OPTIONAL_HEADER.SizeOfImage)

    def close(self):
        self.closed = True


class FakeUc:
    """Stands in for the emulated reader: copies the first ceil(bits/8) payload
    bytes to the destination and advances the reader's bit position."""

    position_delta = 0
    stop_short = False
    instances = []

    def __init__(self, *_):
        self.mem, self.regs, self.maps, self.starts = {}, {}, [], []
        self.inputs = []
        type(self).instances.append(self)

    def mem_map(self, base, size):
        self.maps.append((base, size))

    def mem_write(self, address, data):
        self.mem[address] = bytes(data)

    def mem_read(self, address, size):
        return (self.mem.get(address, b"") + bytes(size))[:size]

    def reg_write(self, register, value):
        self.regs[register] = value

    def reg_read(self, register):
        return self.regs[register]

    def emu_start(self, begin, stop, timeout=0, count=0):
        self.starts.append((begin, stop, timeout, count))
        reader, dest, bits = self.regs["rcx"], self.regs["rdx"], self.regs["r8"]
        self.inputs.append((self.mem.get(reader + 0xA8), self.mem.get(reader + 0xB8)))
        source = struct.unpack("<Q", self.mem[reader + 0x98])[0]
        self.mem[dest] = self.mem[source][: (bits + 7) // 8]
        self.mem[reader + 0xB0] = struct.pack("<Q", bits + type(self).position_delta)
        self.regs["rip"] = 0 if type(self).stop_short else stop


def fake_modules():
    unicorn = types.ModuleType("unicorn")
    unicorn.Uc, unicorn.UC_ARCH_X86, unicorn.UC_MODE_64 = FakeUc, 1, 2
    constants = types.ModuleType("unicorn.x86_const")
    for name in ("RCX", "RDX", "R8", "RSP", "RBP", "RIP"):
        setattr(constants, f"UC_X86_REG_{name}", name.lower())
    pefile = types.ModuleType("pefile")
    pefile.PE = FakePE
    return {"pefile": pefile, "unicorn": unicorn, "unicorn.x86_const": constants}


class CaseTests(unittest.TestCase):
    def test_the_vector_set_has_a_fixed_shape(self):
        cases = list(tool.cases())
        self.assertEqual(len(cases), 11 + 6 * 6 + 32)
        for payload, bits, seed in cases:
            self.assertIsInstance(payload, bytes)
            self.assertGreaterEqual(len(payload) * 8, bits)
            self.assertTrue(0 <= seed < 2**32)
        self.assertEqual(list(tool.cases()), cases, "the vectors must not depend on global state")

    def test_the_staging_boundaries_include_zero_and_the_whole_payload(self):
        first = list(tool.cases())[:11]
        self.assertEqual([bits for _, bits, _ in first], [0, 1, 7, 8, 31, 32, 63, 64, 65, 287, 288])
        self.assertEqual({len(payload) for payload, _, _ in first}, {36})
        self.assertEqual([seed for _, bits, seed in first], [bits ^ 2 for _, bits, _ in first])

    def test_committed_fixture_inputs_are_exactly_these_vectors(self):
        """The committed Rust fixture was captured from these inputs; any change
        to `cases()` makes `--check` compare different machine-code runs."""
        pattern = re.compile(r'^\s*\("\+\+Ares-Core\+release-([^"]+)", (\d+), (\d+), "([0-9A-F]*)", "[0-9A-F]*"\),$')
        per_build = {}
        for line in FIXTURE.read_text(encoding="utf-8").splitlines():
            match = pattern.match(line)
            if match:
                build, bits, seed, payload = match.groups()
                per_build.setdefault(build, []).append((payload, int(bits), int(seed)))
        expected = [(payload.hex().upper(), bits, seed) for payload, bits, seed in tool.cases()]
        catalog = json.loads(tool.CATALOG.read_text(encoding="utf-8"))
        self.assertEqual(sorted(per_build), sorted(entry["build"] for entry in catalog))
        for build, rows in per_build.items():
            with self.subTest(build=build):
                self.assertEqual(rows, expected)

    def test_the_catalog_names_every_field_main_reads(self):
        catalog = json.loads(tool.CATALOG.read_text(encoding="utf-8"))
        self.assertTrue(catalog)
        for entry in catalog:
            with self.subTest(build=entry["build"]):
                self.assertRegex(entry["exe_sha256"], r"^[0-9a-f]{64}$")
                self.assertGreaterEqual(int(entry["function_rva"], 0), 0)
        self.assertEqual(len({entry["build"] for entry in catalog}), len(catalog))


class CaptureTests(TempDirTestCase):
    def setUp(self):
        FakeUc.position_delta, FakeUc.stop_short, FakeUc.instances = 0, False, []
        FakePE.machine, FakePE.size = 0x8664, 0x2000
        self.enterContext(mock.patch.dict(sys.modules, fake_modules()))
        self.exe = self.tmp() / "VALORANT-Win64-Shipping.exe"
        self.exe.write_bytes(b"pe image stand-in")
        self.entry = {"build": "13.99", "function_rva": "0x1000",
                      "exe_sha256": hashlib.sha256(self.exe.read_bytes()).hexdigest()}

    def test_every_case_becomes_a_row_with_uppercase_hex(self):
        rows = tool.capture(self.exe, self.entry)
        cases = list(tool.cases())
        self.assertEqual(len(rows), len(cases))
        for (bits, seed, payload, result), (raw, want_bits, want_seed) in zip(rows, cases):
            self.assertEqual((bits, seed, payload), (want_bits, want_seed, raw.hex().upper()))
            self.assertEqual(result, raw[: (bits + 7) // 8].hex().upper())
        [vm] = FakeUc.instances
        self.assertEqual(vm.inputs, [(struct.pack("<Q", len(raw) * 8), struct.pack("<I", seed))
                                     for raw, _, seed in cases])
        base = 0x140000000
        self.assertTrue(all(begin == base + 0x1000 for begin, *_ in vm.starts))
        self.assertTrue(all(count == 1_000_000 for *_, count in vm.starts))

    def test_a_binary_that_is_not_the_pinned_one_is_refused_before_emulation(self):
        self.entry["exe_sha256"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
            tool.capture(self.exe, self.entry)
        self.assertEqual(FakeUc.instances, [])

    def test_a_non_x64_image_is_refused(self):
        FakePE.machine = 0x14C
        with self.assertRaisesRegex(ValueError, "expected x86-64 PE"):
            tool.capture(self.exe, self.entry)

    def test_a_reader_rva_outside_the_image_is_refused(self):
        for rva in ("0x2000", "0x99999999"):
            with self.subTest(rva=rva), self.assertRaisesRegex(ValueError, "outside the PE image"):
                tool.capture(self.exe, dict(self.entry, function_rva=rva))
        self.assertEqual(tool.capture(self.exe, dict(self.entry, function_rva="0x1fff"))[0][0], 0)

    def test_a_reader_that_stops_at_the_wrong_bit_position_fails_loudly(self):
        FakeUc.position_delta = 1
        with self.assertRaisesRegex(RuntimeError, "native reader position 1 != 0"):
            tool.capture(self.exe, self.entry)

    def test_a_reader_that_never_returns_fails_loudly(self):
        FakeUc.stop_short = True
        with self.assertRaisesRegex(RuntimeError, "exceeded instruction/time limit"):
            tool.capture(self.exe, self.entry)


class MainTests(TempDirTestCase):
    def setUp(self):
        root = self.tmp()
        self.catalog = root / "catalog.json"
        self.output = root / "native_vectors.rs"
        entries = [{"build": "11.06", "exe_sha256": "a" * 64, "function_rva": "0x10", "recovered": True},
                   {"build": "13.99", "exe_sha256": "b" * 64, "function_rva": "0x20"}]
        self.catalog.write_text(json.dumps(entries), encoding="utf-8")
        self.calls = []
        self.archive, self.recovered = root / "archive", root / "recovered"

        def capture(exe, entry):
            self.calls.append((exe, entry["build"]))
            return [(8, 9, "AB", "CD"), (16, 1, "0102", "0304")]

        self.enterContext(mock.patch.multiple(tool, CATALOG=self.catalog, OUTPUT=self.output, capture=capture))

    def run_main(self, *args):
        out, err = io.StringIO(), io.StringIO()
        with mock.patch.object(sys, "argv", ["capture_native_transforms.py", *map(str, args)]), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            try:
                tool.main()
            except SystemExit as exit_:
                return exit_.code, out.getvalue(), err.getvalue()
        return None, out.getvalue(), err.getvalue()

    def test_without_check_it_writes_the_fixture_from_the_right_root_per_build(self):
        code, out, _ = self.run_main("--binaries", self.archive, "--recovered-binaries", self.recovered)
        self.assertIsNone(code)
        self.assertEqual(self.calls, [
            (self.recovered / "11.06" / tool.BINARY_PATH, "11.06"),
            (self.archive / "13.99" / tool.BINARY_PATH, "13.99")])
        text = self.output.read_text(encoding="utf-8")
        self.assertTrue(text.startswith("// Expected output captured from original x86-64 reader functions.\n"))
        self.assertTrue(text.endswith("];\n"))
        self.assertIn('    ("++Ares-Core+release-11.06", 8, 9, "AB", "CD"),\n', text)
        self.assertIn('    ("++Ares-Core+release-13.99", 16, 1, "0102", "0304"),\n', text)
        self.assertIn(f'    // 11.06: executable SHA-256 {"a" * 64}\n    // Reader RVA 0x10.\n', text)
        self.assertEqual(out.count("captured 2 native cases"), 2)
        self.assertNotIn("\r", text)

    def test_check_passes_only_when_the_committed_text_is_identical(self):
        self.run_main("--binaries", self.archive, "--recovered-binaries", self.recovered)
        written = self.output.read_text(encoding="utf-8")
        code, out, _ = self.run_main("--binaries", self.archive, "--recovered-binaries", self.recovered, "--check")
        self.assertIsNone(code)
        self.assertIn("PASS: committed fixture matches original machine code", out)
        self.assertEqual(self.output.read_text(encoding="utf-8"), written, "--check must not write")
        self.output.write_text(written.replace('"CD"', '"CE"'), encoding="utf-8")
        code, out, _ = self.run_main("--binaries", self.archive, "--recovered-binaries", self.recovered, "--check")
        self.assertEqual(code, "native transform fixture differs from original machine code")
        self.assertNotIn("PASS", out)

    def test_recovered_builds_require_the_recovered_root_before_any_capture(self):
        code, _, err = self.run_main("--binaries", self.archive)
        self.assertEqual(code, 2)
        self.assertIn("builds 11.06 need --recovered-binaries", err)
        self.assertEqual(self.calls, [])
        self.assertFalse(self.output.exists())

    def test_a_catalog_without_recovered_builds_needs_no_recovered_root(self):
        self.catalog.write_text(json.dumps([{"build": "13.99", "exe_sha256": "b" * 64,
                                             "function_rva": "0x20"}]), encoding="utf-8")
        code, _, _ = self.run_main("--binaries", self.archive)
        self.assertIsNone(code)
        self.assertEqual(self.calls, [(self.archive / "13.99" / tool.BINARY_PATH, "13.99")])

    def test_a_failed_capture_leaves_no_fixture(self):
        def failing(exe, entry):
            raise RuntimeError("native reader position 1 != 0")

        with mock.patch.object(tool, "capture", failing), self.assertRaises(RuntimeError):
            self.run_main("--binaries", self.archive, "--recovered-binaries", self.recovered)
        self.assertFalse(self.output.exists())


if __name__ == "__main__":
    unittest.main()
