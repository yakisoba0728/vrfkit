"""Create and check reproducible, source-bound vrfkit binary distributions."""

from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import json
import os
import re
import struct
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WINDOWS = "x86_64-pc-windows-msvc"
LINUX = "x86_64-unknown-linux-gnu"
DOCUMENTS = ("LICENSE", "NOTICE.md")
CONTENTS = frozenset({"vrfkit.exe", *DOCUMENTS, "build-info.json"})
EPOCH = (1980, 1, 1, 0, 0, 0)
LIMIT = 256 * 1024 * 1024
_NUMBER = r"(?:0|[1-9][0-9]*)"
_SUFFIX = r"[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*"
_TAG = re.compile(rf"v{_NUMBER}\.{_NUMBER}\.{_NUMBER}(?:-({_SUFFIX}))?(?:\+{_SUFFIX})?")
PathLike = str | os.PathLike[str]


def validate_identity(tag: str, commit: str) -> bool:
    """Validate both labels before forming any paths. Return the prerelease flag."""
    match = _TAG.fullmatch(tag)
    if not match or any(part.isdigit() and part.startswith("0") and len(part) > 1
                        for part in (match[1] or "").split(".")):
        raise ValueError("expected a v-prefixed semantic version")
    if not re.fullmatch(r"[a-f0-9]{40}", commit):
        raise ValueError("expected a full lowercase source revision")
    return match[1] is not None


def workspace_version(repository: PathLike = ROOT) -> str:
    """Return the Cargo workspace version, including any prerelease suffix."""
    with (Path(repository) / "Cargo.toml").open("rb") as source:
        try:
            value = tomllib.load(source)["workspace"]["package"]["version"]
        except (KeyError, TypeError) as exc:
            raise ValueError("missing Cargo workspace version") from exc
    if not isinstance(value, str) or not value:
        raise ValueError("invalid Cargo workspace version")
    validate_identity("v" + value, "0" * 40)
    return value


def require_workspace_version(tag: str, repository: PathLike = ROOT) -> None:
    if tag.partition("+")[0] != "v" + workspace_version(repository).partition("+")[0]:
        raise ValueError("release tag differs from the Cargo workspace version")


def archive_name(tag: str, target: str = WINDOWS, archive_format: str | None = None) -> str:
    validate_identity(tag, "0" * 40)
    if target == WINDOWS and archive_format in (None, "zip"):
        return f"vrfkit-{tag}-windows-x64.zip"
    if target == LINUX and archive_format in (None, "zip", "tar.gz"):
        return f"vrfkit-{tag}-linux-x64.{archive_format or 'tar.gz'}"
    raise ValueError("unsupported archive target or format")


def _check_image(binary: bytes, target: str) -> None:
    if len(binary) < 64:
        raise ValueError("truncated executable")
    if target == WINDOWS:
        offset, = struct.unpack_from("<I", binary, 60)
        if (binary.startswith(b"MZ") and 64 <= offset <= len(binary) - 26
                and binary[offset:offset + 6] == b"PE\0\0\x64\x86"
                and binary[offset + 24:offset + 26] == b"\x0b\x02"):
            return
        raise ValueError("expected an AMD64 PE32+ image")
    start, = struct.unpack_from("<Q", binary, 32)
    length, count = struct.unpack_from("<HH", binary, 54)
    kind, machine, version = struct.unpack_from("<HHI", binary, 16)
    if (target != LINUX or binary[:7] != b"\x7fELF\x02\x01\x01" or binary[7] not in (0, 3)
            or kind not in (2, 3) or machine != 62 or version != 1 or length != 56
            or start < 64 or start + count * length > len(binary)):
        raise ValueError("expected a Linux x86-64 ELF image")
    loaders = []
    for pos in range(start, start + count * length, length):
        header, _, offset, _, _, size = struct.unpack_from("<IIQQQQ", binary, pos)
        if header == 3:
            if offset + size > len(binary):
                raise ValueError("truncated ELF interpreter")
            loaders.append(binary[offset:offset + size])
    if loaders != [b"/lib64/ld-linux-x86-64.so.2\0"]:
        raise ValueError("unexpected ELF interpreter")


def _regular(path: Path, limit: int = LIMIT) -> bytes:
    if path.is_symlink() or not path.is_file() or path.stat().st_size > limit:
        raise ValueError("missing, redirected or oversized release input")
    with path.open("rb") as source:
        data = source.read(limit + 1)
    if not data or len(data) > limit:
        raise ValueError("empty or oversized release input")
    return data


def _files(binary: bytes, root: Path, tag: str, commit: str, target: str) -> dict[str, bytes]:
    _check_image(binary, target)
    info = {
        "commit": commit, "tag": tag, "target": target,
        "executable_sha256": hashlib.sha256(binary).hexdigest(),
    }
    contents = {name: _regular(root / name).replace(b"\r\n", b"\n") for name in DOCUMENTS}
    if not all(data.strip() for data in contents.values()):
        raise ValueError("empty license or notice")
    contents["build-info.json"] = (json.dumps(info, sort_keys=True, indent=2) + "\n").encode()
    contents["vrfkit.exe" if target == WINDOWS else "vrfkit"] = binary
    if sum(map(len, contents.values())) > LIMIT:
        raise ValueError("oversized release")
    return contents


def _mode(name: str) -> int:
    return 0o755 if name == "vrfkit" else 0o644


def _write(path: Path, contents: dict[str, bytes]) -> None:
    if path.suffix == ".zip":
        with zipfile.ZipFile(path, "x") as archive:
            for name, data in sorted(contents.items()):
                item = zipfile.ZipInfo(name, EPOCH)
                item.create_system = 3
                item.external_attr = (0o100000 | _mode(name)) << 16
                archive.writestr(item, data, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
        return
    with (
        path.open("xb") as raw,
        gzip.GzipFile(fileobj=raw, filename="", mode="wb", mtime=0) as stream,
        tarfile.open(mode="w", fileobj=stream, format=tarfile.USTAR_FORMAT) as tar,
    ):
        for name, data in sorted(contents.items()):
            member = tarfile.TarInfo(name)
            member.mode = _mode(name)
            member.size = len(data)
            tar.addfile(member, io.BytesIO(data))


def _read_zip(data: bytes, names: list[str]) -> dict[str, bytes]:
    if not data.startswith(b"PK\x03\x04") or data[-22:-18] != b"PK\x05\x06":
        raise ValueError("invalid ZIP envelope")
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        entries = archive.infolist()
        if archive.comment or archive.namelist() != names or sum(i.file_size for i in entries) > LIMIT:
            raise ValueError("unexpected ZIP contents")
        for item in entries:
            if (item.orig_filename != item.filename or item.is_dir() or item.date_time != EPOCH
                    or item.create_system != 3 or item.external_attr != (0o100000 | _mode(item.filename)) << 16
                    or item.flag_bits or item.extra or item.comment or item.compress_type != zipfile.ZIP_DEFLATED):
                raise ValueError("unexpected ZIP entry metadata")
        return {name: archive.read(name) for name in names}


def _read_tar(data: bytes, names: list[str]) -> dict[str, bytes]:
    with gzip.GzipFile(fileobj=io.BytesIO(data)) as gz:
        raw = gz.read(LIMIT + 1)
        if len(raw) > LIMIT or gz.mtime != 0:
            raise ValueError("invalid release gzip")
    with tarfile.open(mode="r:", fileobj=io.BytesIO(raw)) as archive:
        contents = {}
        for name in names:
            item = archive.next()
            if (item is None or item.name != name or not item.isreg() or item.mode != _mode(name)
                    or item.mtime or item.pax_headers or not 0 < item.size <= LIMIT):
                raise ValueError("unexpected tar entry")
            source = archive.extractfile(item)
            if source is None:
                raise ValueError("unreadable tar entry")
            with source:
                contents[name] = source.read()
        if archive.next() is not None:
            raise ValueError("extra tar entries")
        return contents


def _sidecar(name: str, digest: str) -> bytes:
    return f"{digest}  {name}\n".encode("ascii")


def verify_package(directory: PathLike, tag: str, commit: str, *, repository: PathLike = ROOT,
                   expected_sha256: str | None = None, target: str = WINDOWS,
                   archive_format: str | None = None, smoke: bool = False,
                   replay: PathLike | None = None, public: bool = False) -> Path:
    """Validate a single immutable snapshot. Only the verified executable bytes may run."""
    validate_identity(tag, commit)
    require_workspace_version(tag, repository)
    folder = Path(directory)
    name = archive_name(tag, target, archive_format)
    if folder.is_symlink() or {entry.name for entry in folder.iterdir()} != {name, name + ".sha256"}:
        raise ValueError("expected exactly the archive and its sidecar")
    archive = folder / name
    raw = _regular(archive, LIMIT + 1024 * 1024)
    digest = hashlib.sha256(raw).hexdigest()
    if expected_sha256 is not None and digest != expected_sha256:
        raise ValueError("archive does not match the producer SHA-256")
    if _regular(folder / (name + ".sha256"), 1024) != _sidecar(name, digest):
        raise ValueError("archive checksum sidecar mismatch")
    executable = "vrfkit.exe" if target == WINDOWS else "vrfkit"
    names = sorted((CONTENTS - {"vrfkit.exe"}) | {executable})
    try:
        files = (_read_zip if archive.suffix == ".zip" else _read_tar)(raw, names)
    except (EOFError, RuntimeError, zlib.error, tarfile.TarError, zipfile.BadZipFile) as exc:
        raise ValueError("corrupt release archive") from exc
    if files != _files(files[executable], Path(repository), tag, commit, target):
        raise ValueError("wrong release provenance, license or notice")
    if smoke or replay is not None or public:
        from .smoke import public_fixture, smoke_executable, smoke_exports, smoke_replay

        with tempfile.TemporaryDirectory(prefix="vrfkit-package-") as temp:
            program = Path(temp) / executable
            program.write_bytes(files[executable])
            program.chmod(0o755)
            version = workspace_version(repository)
            smoke_executable(program, version)
            if public:
                with public_fixture("12.10", parent=Path(temp)) as path:
                    smoke_replay(program, path, version)
                    smoke_exports(program, path, "12.10")
            elif replay is not None:
                smoke_replay(program, Path(replay), version)
    return archive


def create_package(executable: PathLike, directory: PathLike, tag: str, commit: str, *,
                   repository: PathLike = ROOT, target: str = WINDOWS,
                   archive_format: str | None = None) -> Path:
    """Publish a fresh directory only after a full read-back of both assets."""
    validate_identity(tag, commit)
    require_workspace_version(tag, repository)
    name = archive_name(tag, target, archive_format)
    folder = Path(directory)
    if os.path.lexists(folder):
        raise FileExistsError("package destination already exists")
    contents = _files(_regular(Path(executable)), Path(repository), tag, commit, target)
    folder.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=folder.parent, prefix=".vrfkit-") as temp:
        stage = Path(temp) / "dist"
        stage.mkdir()
        _write(stage / name, contents)
        digest = hashlib.sha256((stage / name).read_bytes()).hexdigest()
        (stage / (name + ".sha256")).write_bytes(_sidecar(name, digest))
        verify_package(stage, tag, commit, repository=repository, target=target, archive_format=archive_format,
                       expected_sha256=digest)
        if os.path.lexists(folder):
            raise FileExistsError("package destination appeared during creation")
        stage.rename(folder)
    return folder / name


def _dispatch(args: argparse.Namespace) -> int:
    try:
        if args.release_command == "version":
            print(workspace_version())
            return 0
        options = {"target": args.target, "archive_format": args.archive_format}
        if args.release_command == "create":
            archive = create_package(args.exe, args.directory, args.tag, args.commit, **options)
        else:
            archive = verify_package(args.directory, args.tag, args.commit, **options,
                                     expected_sha256=args.expected_sha256, smoke=args.smoke,
                                     replay=args.replay, public=args.public)
    except (OSError, ValueError, KeyError, TypeError, RuntimeError, tarfile.TarError,
            zipfile.BadZipFile, subprocess.SubprocessError):
        print("Release verification failed. Check inputs, provenance and artifact integrity.", file=sys.stderr)
        return 1
    print(f"Verified {archive.name}")
    return 0


def register(subparsers: argparse._SubParsersAction) -> None:
    parser = subparsers.add_parser("release", help="package and verify native CLI releases")
    commands = parser.add_subparsers(dest="release_command", required=True)
    parser.set_defaults(func=_dispatch)
    commands.add_parser("version", help="print the Cargo workspace version")
    for command in ("create", "verify"):
        task = commands.add_parser(command)
        task.add_argument("--tag", required=True)
        task.add_argument("--commit", required=True)
        task.add_argument("--directory", type=Path, required=True)
        task.add_argument("--target", choices=(WINDOWS, LINUX), default=WINDOWS)
        task.add_argument("--format", choices=("zip", "tar.gz"), dest="archive_format")
        if command == "create":
            task.add_argument("--exe", type=Path, required=True)
        else:
            task.add_argument("--expected-sha256")
            task.add_argument("--smoke", action="store_true", help="run the verified CLI on this host")
            fixtures = task.add_mutually_exclusive_group()
            fixtures.add_argument("--public", action="store_true", help="smoke the pinned 12.10 replay")
            fixtures.add_argument("--replay", type=Path, help="use an existing, digest-checked public input")
