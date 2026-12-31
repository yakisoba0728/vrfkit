"""Build from a disposable source tree and consume the installed wheel without the checkout."""

import hashlib
import os
import shutil
import subprocess
import sys
import unittest
import venv
from importlib.util import find_spec
from pathlib import Path
from tempfile import TemporaryDirectory

from tests.bridge.support import ROOT, bridge_env, isolated

CHECK_INSTALL = """
import hashlib
import json
import sys
from importlib import metadata, resources
from importlib.util import find_spec
from pathlib import Path

import vrfkit_tools
from vrfkit_tools.core.catalog import load_catalog

assert Path(vrfkit_tools.__file__).resolve().is_relative_to(Path(sys.prefix).resolve())
assert metadata.version("vrfkit-tools")
assert find_spec("pyarrow") is None and find_spec("numpy") is None
root = resources.files("vrfkit_tools")
assert root.joinpath("py.typed").is_file()
raw = root.joinpath("contracts", "routes.v1.json").read_bytes()
assert hashlib.sha256(raw).hexdigest() == sys.argv[1]
snapshot = json.loads(raw)
assert snapshot["schema_version"] == 1 and snapshot["routes"]
catalog = load_catalog()
assert tuple(snapshot["builds"]) == catalog.builds
assert len(snapshot["routes"]) == len(catalog.routes)
"""


class InstalledWheelTests(unittest.TestCase):
    def test_offline_wheel_in_fresh_venv(self):
        base = Path(self.enterContext(TemporaryDirectory())).resolve()
        source, wheels, env = base / "source", base / "wheels", base / "env"
        source.mkdir()
        for filename in ("pyproject.toml", "README.md", "LICENSE"):
            shutil.copyfile(ROOT / filename, source / filename)
        package = ROOT / "vrfkit_tools"
        shutil.copytree(package, source / package.name, ignore=shutil.ignore_patterns("__pycache__"))
        # Hosted CI preinstalls the pinned backend. A pip-free uv development
        # environment can use the same pinned wheels from its local cache.
        if find_spec("pip") and find_spec("setuptools"):
            command = [sys.executable, "-I", "-B", "-m", "pip", "wheel", "--no-build-isolation",
                       "--no-deps", "--no-index", "--no-cache-dir", "--wheel-dir", wheels, source]
        else:
            command = ["uv", "build", "--offline", "--wheel", "--python", sys.executable,
                       "--build-constraints", ROOT / "dev/ci/bridge.txt", "--out-dir", wheels, source]
        build = subprocess.run(command, cwd=base, env=bridge_env(), capture_output=True, timeout=120)
        self.assertEqual(build.returncode, 0, build.stderr.decode(errors="replace"))
        wheel, = wheels.glob("vrfkit_tools-*.whl")
        shutil.rmtree(source)

        venv.create(env, with_pip=True)
        python = env / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
        install = subprocess.run(
            [python, "-I", "-B", "-m", "pip", "install", "--no-index", "--no-deps", wheel],
            cwd=base, env=bridge_env(), capture_output=True, timeout=120,
        )
        self.assertEqual(install.returncode, 0, install.stderr.decode(errors="replace"))
        digest = hashlib.sha256((package / "contracts" / "routes.v1.json").read_bytes()).hexdigest()
        isolated(base, "-c", CHECK_INSTALL, digest, python=python)
        help_text = isolated(base, "-m", "vrfkit_tools", "--help", python=python)
        self.assertIn(b"review", help_text.stdout)
