"""Confirm that the installed tools and pinned consumer work off checkout."""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


def verify() -> None:
    pack = shutil.which("vrfview-pack")
    if not pack:
        raise ValueError("missing consumer command")
    with tempfile.TemporaryDirectory() as temp:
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
    verify()
