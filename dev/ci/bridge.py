"""Confirm that the installed tools and pinned consumer work off checkout."""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def install_tools() -> None:
    # Building in place creates vrfkit_tools.egg-info next to the package,
    # which the generated adapters correctly reject as a package shadow.
    with tempfile.TemporaryDirectory() as temp:
        source = Path(temp).resolve()
        for name in ("pyproject.toml", "README.md", "LICENSE", "NOTICE.md"):
            shutil.copyfile(ROOT / name, source / name)
        shutil.copytree(ROOT / "vrfkit_tools", source / "vrfkit_tools",
                        ignore=shutil.ignore_patterns("__pycache__"))
        subprocess.run([sys.executable, "-m", "pip", "install", "--no-build-isolation",
                        "--no-index", "--no-deps", source], cwd=source, check=True)


def run_suite(directory: Path) -> None:
    """Import both installed packages before making checkout fixtures importable."""
    import unittest

    import vrfkit_tools
    import vrfview_bridge

    prefix = Path(sys.prefix).resolve()
    package = Path(vrfkit_tools.__file__).resolve().parent
    consumer = Path(vrfview_bridge.__file__).resolve().parent
    if not package.is_relative_to(prefix) or not consumer.is_relative_to(prefix):
        raise ValueError("expected installed bridge packages")

    def contents(root):
        return {p.relative_to(root): p.read_bytes() for p in root.rglob("*")
                if p.is_file() and "__pycache__" not in p.parts}

    checkout = ROOT / "vrfkit_tools"
    if package == checkout or contents(package) != contents(checkout):
        raise ValueError("installed tools differ from the checkout")
    sys.path.append(str(ROOT))
    suite = unittest.defaultTestLoader.discover(str(directory.resolve()), top_level_dir=str(ROOT))
    result = unittest.TextTestRunner().run(suite)
    if not result.wasSuccessful() or not result.testsRun or result.skipped:
        raise SystemExit(1)


def verify() -> None:
    pack = shutil.which("vrfview-pack")
    if not pack:
        raise ValueError("missing consumer command")
    with tempfile.TemporaryDirectory() as temp:
        temp = Path(temp).resolve()
        cmd = [sys.executable, "-I", "-B", "-W", "error"]
        subprocess.run([*cmd, "-m", "vrfkit_tools", "--help"], cwd=temp, check=True)
        subprocess.run([*cmd, "-c",
                        ("from importlib.resources import files\n"
                        "import json, vrfview_bridge\n"
                        "root = files('vrfkit_tools')\n"
                        "if not root.joinpath('py.typed').is_file(): raise SystemExit(1)\n"
                        "doc = json.loads(root.joinpath('contracts', 'routes.v1.json').read_bytes())\n"
                        "if doc['schema_version'] != 1 or not doc['routes']: raise SystemExit(1)")],
                       cwd=temp, check=True)
        subprocess.run([pack, "--help"], cwd=temp, check=True)
    with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as env:
        print("BPY=" + sys.executable, "PACK=" + str(Path(pack).absolute()), sep="\n", file=env)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--install-tools", action="store_true")
    action.add_argument("--suite", type=Path)
    args = parser.parse_args()
    if args.install_tools:
        install_tools()
    elif args.suite:
        run_suite(args.suite)
    else:
        verify()
