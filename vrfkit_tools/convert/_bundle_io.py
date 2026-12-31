"""Publish only to a new, empty, or previously owned same-source bundle tree."""
from __future__ import annotations

import hashlib
import json
import os
import re
import sys
import tempfile
from contextlib import contextmanager
from pathlib import Path, PureWindowsPath

from ..parquet._io import MAIN, PACKAGE, check_path, exists, generation, manifest, require_file
from ..wire import InputError, is_u32

INPUTS = (*MAIN, "movement.parquet")
FILES = ("manifest.json", "events.ndjson", "movement.ndjson")
VERSION = 2
# This identifier belongs to the v2 on-disk protocol, including replacement checks.
CONVERTER = "vrfkit/tools/to_valplay_bundle.py"


def source_key(root, info):
    fields = ("source_file", "source_size_bytes", "replay_build", "duration_ms", "timestamp_ticks", "guid")
    identity = {key: info.get(key) for key in fields}
    guid = identity["guid"]
    if guid is not None and (type(guid) is not list or len(guid) != 4 or not all(map(is_u32, guid))):
        raise InputError("invalid manifest guid")
    if identity["source_file"] is not None and not isinstance(identity["source_file"], str):
        raise InputError("manifest source_file must be a string")
    if not any(guid or ()) and not identity["timestamp_ticks"]:
        identity["export_dir"] = str(root)
    return hashlib.sha256(json.dumps(identity, sort_keys=True, allow_nan=False).encode()).hexdigest()


def default_output(root, info):
    label = PureWindowsPath(info["source_file"]).stem if info.get("source_file") else root.name
    safe = re.sub(r'[<>:"/\\|?*\x00-\x1f]', "_", label).strip(". ")
    stem = safe.encode("utf-8")[:242].decode("utf-8", errors="ignore") or "replay"
    return PACKAGE.parent / "out" / "valplay_bundle" / (stem + "-" + source_key(root, info)[:12])


def destination_stamp(target: Path, key: str):
    if not exists(target):
        return None
    if not target.is_dir():
        raise InputError("expected a bundle directory")
    stat = target.stat()
    names = {p.name for p in target.iterdir()}
    if names:
        if names != set(FILES):
            raise InputError("refusing to replace unrelated bundle contents")
        for name in names:
            require_file(target / name)
        existing = manifest(target)
        if (existing.get("converter") != CONVERTER or type(existing.get("bundle_schema_version")) is not int
                or existing["bundle_schema_version"] != VERSION or not isinstance(existing.get("adapter"), dict)
                or existing["adapter"].get("source_key") != key):
            raise InputError("refusing to replace an unrelated bundle")
    return stat.st_dev, stat.st_ino, generation(target, FILES)


def _cleanup(folder, files):
    # A late, unrelated addition must survive cleanup of an old directory.
    try:
        if exists(folder):
            if check_path(folder) != folder:
                raise InputError("transaction path changed")
            for name in files:
                (folder / name).unlink(missing_ok=True)
            folder.rmdir()
    except (OSError, InputError):
        try:
            print("A bundle transaction directory remains for recovery.", file=sys.stderr)
        except (OSError, ValueError):
            pass


@contextmanager
def transaction(root, target, key, generation_before):
    source = check_path(root)
    dest = check_path(Path(target))
    if (source.is_relative_to(dest) or dest.is_relative_to(source)
            or dest.is_relative_to(PACKAGE) or dest.is_relative_to(PACKAGE.parent / "tools")):
        raise InputError("input and output directories overlap")
    prior = destination_stamp(dest, key)
    dest.parent.mkdir(parents=True, exist_ok=True)
    folder = Path(tempfile.mkdtemp(prefix=".bundle.", dir=dest.parent))
    stage, old = folder / "new", folder / "old"
    try:
        stage.mkdir()
        yield stage
        if generation(source, INPUTS) != generation_before:
            raise InputError("input changed during bundle conversion")
        if (check_path(dest) != dest or check_path(stage) != stage or exists(old)
                or destination_stamp(dest, key) != prior):
            raise InputError("bundle destination changed")
        current = destination_stamp(stage, key)
        if current is None or None in current[2].values():
            raise InputError("bundle generation incomplete")
        try:
            if prior is not None:
                os.replace(dest, old)
                if destination_stamp(old, key) != prior:
                    raise InputError("bundle contents changed during publication")
            os.replace(stage, dest)
        except BaseException:
            if prior is not None and exists(old) and not exists(dest):
                os.replace(old, dest)
            raise
        if prior is not None:
            _cleanup(old, (k for k in FILES if prior[2][k] is not None))
    finally:
        _cleanup(stage, FILES)
        _cleanup(folder, ())
