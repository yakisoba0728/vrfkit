"""Checks that exercise the native boundary in an isolated interpreter."""

import subprocess
import sys
import unittest

from fixtures import data, event, preamble


class Runtime(unittest.TestCase):
    def isolated(self, program):
        result = subprocess.run(
            [sys.executable, "-I", "-B", "-W", "error", "-c",
             "import sys, vrfkit as sdk\nraw = sys.stdin.buffer.read()\n" + program],
            input=preamble() + data() + event(),
            capture_output=True,
            timeout=30,
            check=False,
        )
        # Never echo native stderr or a failed replay document into a test log.
        self.assertEqual(result.returncode, 0)
        self.assertEqual((len(result.stdout), len(result.stderr)), (0, 0))

    def test_no_child_or_python_file_access(self):
        self.isolated("""
def reject(name, args):
    if name in {"open", "os.system", "subprocess.Popen", "os.posix_spawn", "os.exec"}:
        raise AssertionError
sys.addaudithook(reject)
assert sdk.validate(raw)["passed"]
assert sdk.inspect(raw)["chunks"]["event"] == 1
assert sdk.stream_gameplay(raw, lambda event: None).emitted == 1
assert sdk.timeline(raw, categories="gameplay,random_state")["counts"]["gameplay"] == 1
""")

    def test_interrupt_stops_delivery(self):
        self.isolated("""
import _thread
seen = []
def stop(event):
    seen.append(event)
    _thread.interrupt_main()
try:
    sdk.stream_gameplay(raw, stop)
except KeyboardInterrupt:
    assert len(seen) == 1
else:
    raise AssertionError
assert sdk.validate(raw)["passed"]
""")

    def test_snapshot_and_gil(self):
        self.isolated("""
import struct, threading
# The worker must run during native traversal. Prevent Python bytecode from
# voluntarily switching threads between releasing the worker and the call.
start = threading.Event()
finished = threading.Event()
buf = bytearray(raw + struct.pack("<II", 42, 0) * 2_000_000)
def mutate():
    start.wait()
    buf.clear()
    finished.set()
worker = threading.Thread(target=mutate)
worker.start()
sys.setswitchinterval(60)
start.set()
report = sdk.inspect(buf)
assert finished.is_set()
assert report["chunks"]["unknown"] == 2_000_000
worker.join()
""")
