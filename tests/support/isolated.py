"""Load a bridge module exactly as the standalone isolated review adapter does."""
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]


def typed(module, *, source, probe, package=ROOT, expect_failure=False):
    code = """import importlib, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
bridge = importlib.import_module(sys.argv[2])
root = Path(sys.argv[3])
""" + probe
    env = dict(os.environ, OPENBLAS_NUM_THREADS="1", OMP_NUM_THREADS="1", ARROW_NUM_THREADS="1")
    proc = subprocess.run([sys.executable, "-I", "-B", "-c", code, package / "tools", module, source],
                          cwd=source.parent, capture_output=True, env=env, timeout=60)
    if bool(proc.returncode) != expect_failure:
        raise AssertionError(f"isolated adapter returned {proc.returncode}: {proc.stderr.decode()}")
    return proc


def invoke(view, root, *flags, directory=True, destination=None, exit_code=0, package=ROOT):
    """Call the adjacent adapter from an unrelated working directory."""
    target = destination or root.parent / (view + ".out")
    options = ("--export-dir", "--out-dir") if directory else ("--export", "--out")
    cmd = [sys.executable, "-I", "-B", package / "tools" / f"extract_{view}.py", options[0], root,
           options[1], target, *flags]
    env = dict(os.environ, OPENBLAS_NUM_THREADS="1", OMP_NUM_THREADS="1", ARROW_NUM_THREADS="1")
    proc = subprocess.run(cmd, cwd=root.parent, capture_output=True, env=env, timeout=60)
    if proc.returncode != exit_code:
        raise AssertionError(f"{view} returned {proc.returncode}: {proc.stderr.decode()}")
    return target


def read_stream(directory, name):
    import json

    return [json.loads(row) for row in (directory / (name + ".ndjson")).read_bytes().splitlines()]


def receipt(directory):
    import hashlib
    import json

    item = json.loads((directory / "receipt.json").read_bytes())
    observed = {file.name: hashlib.sha256(file.read_bytes()).hexdigest() for file in directory.glob("*.ndjson")}
    if item["output_sha256"] != observed or item["input_sha256_before"] != item["input_sha256_after"]:
        raise AssertionError("receipt and materialized report disagree")
    return item
