"""Package and verify Windows x64 and opt-in Linux x64 builds before publishing a tagged release.

Archive metadata is deterministic for identical inputs. Verification binds
the archive to the requested tag and source commit, and the tag to the Cargo
workspace version. Smoke tests run the extracted binary. `version` prints that workspace
version, from which CI builds the placeholder tag of an untagged run. No command
in this tool creates tags, releases, or uploads assets.
"""
from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import json
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile
import zlib

from atomic_io import display_text, sha256_file, strict_json_loads, walk_directories

REPO = Path(__file__).resolve().parents[1]
TAG = re.compile(r"v(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)"
                 r"(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?"
                 r"(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?", re.ASCII)
WINDOWS = "x86_64-pc-windows-msvc"
LINUX = "x86_64-unknown-linux-gnu"
CONTENTS = {"vrfkit.exe", "LICENSE", "NOTICE.md", "build-info.json"}
COMMANDS = ("inspect", "validate", "gameplay", "vrfview", "diag", "export")


def validate_identity(tag: str, commit: str) -> bool:
    """Return whether a valid SemVer tag is a prerelease; reject unsafe labels."""
    match = TAG.fullmatch(tag)
    if not match or any(part.isdigit() and len(part) > 1 and part[0] == "0"
                        for part in (match[1] or "").split(".")):
        raise ValueError("tag must be vMAJOR.MINOR.PATCH with optional SemVer suffixes")
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise ValueError("commit must be the full lowercase Git SHA")
    return match[1] is not None


def crate_sources(repository: Path) -> list[Path]:
    """Rust sources followed by crate manifests, in the order hashed by the build audit."""
    sources, manifests = [], []
    # A path dependency has no registry checksum in Cargo.lock.
    for directory in ("crates", "vendor/oozextract"):
        for _, paths, _ in walk_directories(repository / directory):
            for path in paths:
                if path.match("*.rs"):
                    sources.append(path)
                elif path.match("Cargo.toml"):
                    manifests.append(path)
    return sorted(sources) + sorted(manifests)


def workspace_version(repository: Path = REPO) -> str:
    """`[workspace.package] version` from the repository's Cargo.toml."""
    with (repository / "Cargo.toml").open("rb") as stream:
        manifest = tomllib.load(stream)
    try:
        version = manifest["workspace"]["package"]["version"]
    except (KeyError, TypeError):
        version = None
    if not isinstance(version, str) or not version:
        raise ValueError("Cargo.toml has no [workspace.package] version")
    return version


def require_workspace_version(tag: str, repository: Path = REPO) -> None:
    """The tag must name the version the binary was built as. Build metadata
    (`+...`) does not identify a SemVer version, so it is ignored on both
    sides; a prerelease suffix is part of the version and must match."""
    version = workspace_version(repository)
    if tag.removeprefix("v").split("+", 1)[0] != version.split("+", 1)[0]:
        raise ValueError(f"tag {tag} does not name the Cargo workspace version {version}")


def require_windows_x64(data: bytes) -> None:
    if len(data) < 64 or data[:2] != b"MZ":
        raise ValueError("executable is not a Windows PE image")
    offset = struct.unpack_from("<I", data, 60)[0]
    if (offset + 26 > len(data) or data[offset:offset + 4] != b"PE\0\0"
            or struct.unpack_from("<H", data, offset + 4)[0] != 0x8664
            or struct.unpack_from("<H", data, offset + 24)[0] != 0x20B):
        raise ValueError("executable must be Windows x64 (AMD64, PE32+)")


def require_linux_x64(data: bytes) -> None:
    """Check ELF64 little-endian executable/PIE and the GNU x86-64 interpreter."""
    if (len(data) < 64 or data[:7] != b"\x7fELF\x02\x01\x01" or data[7] not in (0, 3)
            or struct.unpack_from("<H", data, 16)[0] not in (2, 3)
            or struct.unpack_from("<HI", data, 18) != (62, 1)):
        raise ValueError("executable must be Linux x64 (ELF64)")
    offset, = struct.unpack_from("<Q", data, 32)
    size, count = struct.unpack_from("<HH", data, 54)
    if size != 56 or offset < 64 or offset + count * size > len(data):
        raise ValueError("invalid ELF program headers")
    loaders = []
    for i in range(offset, offset + count * size, size):
        kind, _, start, _, _, length = struct.unpack_from("<IIQQQQ", data, i)
        if kind == 3:  # PT_INTERP
            if start + length > len(data):
                raise ValueError("truncated ELF interpreter")
            loaders.append(data[start:start + length])
    if loaders != [b"/lib64/ld-linux-x86-64.so.2\0"]:
        raise ValueError("expected the GNU x86-64 ELF interpreter")


def archive_name(tag: str, target: str = WINDOWS, archive_format: str | None = None) -> str:
    if target == WINDOWS and archive_format in (None, "zip"):
        return f"vrfkit-{tag}-windows-x64.zip"
    if target == LINUX and archive_format in (None, "tar.gz", "zip"):
        return f"vrfkit-{tag}-linux-x64.{archive_format or 'tar.gz'}"
    raise ValueError("unsupported target or archive format")


def smoke_executable(executable: Path, version: str) -> None:
    """Probe actual dispatch, including bounded failures in public modes."""
    def run(*args):
        return subprocess.run([str(executable), *args], cwd=executable.parent, capture_output=True,
                              text=True, encoding="utf-8", errors="replace", timeout=30)

    for args in [("--help",), *((command, "--help") for command in COMMANDS)]:
        help_text = run(*args)
        usage = {tuple(line.split(maxsplit=3)[:3]) for line in help_text.stdout.splitlines()}
        required = COMMANDS if len(args) == 1 else args[:1]
        if help_text.returncode or any(("vrfkit", command, "<file.vrf>") not in usage for command in required):
            raise ValueError(f"extracted executable failed its {' '.join(args)} smoke test")
    reported = run("--version")
    if reported.returncode or reported.stdout.splitlines() != [f"vrfkit {version}"]:
        raise ValueError("extracted executable failed its version smoke test")
    for command in COMMANDS:
        result = run(command)
        if (result.returncode != 1 or result.stdout
                or result.stderr.splitlines() != [f"error: {command} requires <file.vrf>"]):
            raise ValueError(f"extracted executable failed its {command} smoke test")
    marker = "smoke-canary"
    missing = str(executable.parent / marker / "smoke-canary.vrf")
    invalid = run("vrfview", missing, "--sample-hz", "1001")
    if (invalid.returncode != 1 or invalid.stdout or marker in invalid.stderr
            or "--sample-hz requires an integer in 0..=1000" not in invalid.stderr):
        raise ValueError("vrfview rate smoke test failed")
    for mode in (("inspect", "--redact-identifiers", "--json"), ("gameplay", "--json"),
                 ("vrfview",), ("vrfview", "--gzip")):
        for args, expected in [([missing], "I/O error"), ([missing, marker + "-extra"], "surplus argument")]:
            result = run(*mode, *args)
            if (result.returncode != 1 or result.stdout or expected not in result.stderr
                    or marker in result.stderr or str(executable.parent) in result.stderr):
                raise ValueError(f"{mode[0]} redaction smoke test failed")


def check_gzip(plain: bytes, compressed: bytes) -> None:
    """gzip.decompress accepts multiple members and zero padding. Require exactly one."""
    if (len(compressed) < 18 or compressed[:8] != b"\x1f\x8b\x08\0\0\0\0\0"
            or compressed[9] != 255):
        raise ValueError("unexpected vrfview gzip header")
    decoder = zlib.decompressobj(16 + zlib.MAX_WBITS)
    try:
        raw = decoder.decompress(compressed, len(plain) + 1)
    except zlib.error as error:
        raise ValueError("invalid vrfview gzip stream") from error
    if raw != plain or not decoder.eof or decoder.unused_data or decoder.unconsumed_tail:
        raise ValueError("expected one complete gzip member matching plain vrfview output")


def check_viewer(raw: bytes, rate: int, version: str) -> int:
    doc = strict_json_loads(raw)
    if not isinstance(doc, dict):
        raise ValueError("invalid viewer document")
    meta, players, tracks = (doc.get(key) for key in ("provenance", "players", "tracks"))
    if (doc.get("format") != "vrfview" or type(doc.get("version")) is not int or doc["version"] != 1
            or not isinstance(meta, dict) or meta.get("redacted") is not True
            or meta.get("source") != "vrfkit" or meta.get("projection") != "native"
            or meta.get("vrfkitVersion") != version or type(meta.get("sampleHz")) is not int
            or meta["sampleHz"] != rate or not isinstance(players, list) or not players
            or not isinstance(tracks, list) or not tracks):
        raise ValueError("invalid viewer version, provenance or coverage")
    for number, player in enumerate(players, 1):
        if (not isinstance(player, dict) or set(player) - {"id", "label", "team", "agent"}
                or type(player.get("id")) is not int or player["id"] != number
                or player.get("label") != f"Player {number}"):
            raise ValueError("unexpected viewer player identity")
    samples = 0
    for track in tracks:
        if (not isinstance(track, dict) or type(track.get("p")) is not int or not 1 <= track["p"] <= len(players)
                or not isinstance(track.get("samples"), list) or not track["samples"]
                or len(track["samples"]) % 6 or any(type(v) not in (int, float) for v in track["samples"])):
            raise ValueError("invalid viewer movement track")
        samples += len(track["samples"]) // 6
    if re.search(rb'"(?:puuid|subject|account_?id|riot_?id|friendly_?name|timestamp_?ticks|session_?guid|'
                 rb'player_?name|source_?path|file_?name)"\s*:', raw, re.I):
        raise ValueError("unexpected viewer identity field")
    return samples


def smoke_replay(executable: Path, replay: Path, version: str) -> None:
    """Use a hash-checked public fixture. Keep the viewer streams out of CI artifacts."""
    def run(*args):
        result = subprocess.run([executable, *args], capture_output=True, timeout=180)
        if result.returncode or result.stderr:
            raise ValueError(f"{args[0]} public replay smoke test failed")
        return result.stdout

    inspected = strict_json_loads(run("inspect", replay, "--json", "--redact-identifiers"))
    for group, key in (("replay_info", "friendly_name"), ("replay_info", "timestamp_ticks"), ("header", "guid")):
        if (not isinstance(inspected, dict) or not isinstance(inspected.get(group), dict)
                or inspected[group].get(key, False) is not None):
            raise ValueError("inspection redaction failed")
    sizes = {}
    for rate in (0, 4, 12, 1000):
        args = ("vrfview", replay, "--sample-hz", str(rate))
        raw = run(*args)
        sizes[rate] = check_viewer(raw, rate, version)
        if replay.name.encode() in raw:
            raise ValueError("viewer exposed the replay filename")
        if rate == 4:
            check_gzip(raw, run(*args, "--gzip"))
        if rate == 12 and run("vrfview", replay) != raw:
            raise ValueError("default viewer output differs from 12 Hz")
    if max(sizes.values()) > sizes[0]:
        raise ValueError("sampling generated extra viewer movement")


def metadata(binary: bytes, target: str, tag: str, commit: str) -> dict[str, str]:
    (require_windows_x64 if target == WINDOWS else require_linux_x64)(binary)
    return {"tag": tag, "commit": commit, "target": target,
            "executable_sha256": hashlib.sha256(binary).hexdigest()}


def read_archive(archive: Path, executable: str) -> dict[str, bytes]:
    expected = (CONTENTS - {"vrfkit.exe"}) | {executable}
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as bundle:
            names = bundle.namelist()
            if len(names) != len(expected) or set(names) != expected:
                raise ValueError("ZIP has unexpected, missing, or duplicate entries")
            for entry in bundle.infolist():
                mode = entry.external_attr >> 16
                if (entry.orig_filename != entry.filename or mode >> 12 not in (0, 8)
                        or (entry.filename == "vrfkit" and mode != 0o100755)):
                    raise ValueError("invalid ZIP entry type or mode")
            try:
                return {name: bundle.read(name) for name in names}
            except (RuntimeError, EOFError, zlib.error) as error:
                raise ValueError("unreadable ZIP entry") from error
    with tarfile.open(archive, "r:gz") as bundle:
        entries = bundle.getmembers()
        if len(entries) != len(expected) or {e.name for e in entries} != expected:
            raise ValueError("tar has unexpected, missing, or duplicate entries")
        data = {}
        for entry in entries:
            if not entry.isfile() or entry.mode != (0o755 if entry.name == executable else 0o644):
                raise ValueError("invalid tar entry type or mode")
            with bundle.extractfile(entry) as stream:
                data[entry.name] = stream.read()
        return data


def verify_package(directory: Path, tag: str, commit: str, *, smoke: bool = False,
                   repository: Path = REPO, expected_sha256: str | None = None,
                   target: str = WINDOWS, archive_format: str | None = None, replay: Path | None = None) -> Path:
    validate_identity(tag, commit)
    require_workspace_version(tag, repository)
    archive = directory / archive_name(tag, target, archive_format)
    digest = sha256_file(archive)
    if expected_sha256 is not None and digest != expected_sha256:
        raise ValueError("archive does not match the independent build SHA-256")
    expected = f"{digest}  {archive.name}\n"
    if archive.with_name(archive.name + ".sha256").read_bytes() != expected.encode("ascii"):
        raise ValueError("archive checksum or checksum filename does not match")
    name = "vrfkit.exe" if target == WINDOWS else "vrfkit"
    data = read_archive(archive, name)
    if strict_json_loads(data["build-info.json"]) != metadata(data[name], target, tag, commit):
        raise ValueError("archive provenance does not match the tag, commit, target or executable")
    for document in ("LICENSE", "NOTICE.md"):
        if not data[document].strip():
            raise ValueError("archive license or notice is empty")
        if data[document] != (repository / document).read_bytes().replace(b"\r\n", b"\n"):
            raise ValueError("archive license or notice differs from source")
    if smoke or replay is not None:
        with tempfile.TemporaryDirectory(prefix="vrfkit-release-") as temporary:
            executable = Path(temporary) / name
            executable.write_bytes(data[name])
            if target == LINUX:
                executable.chmod(0o755)
            version = workspace_version(repository)
            smoke_executable(executable, version)
            if replay is not None:
                smoke_replay(executable, replay, version)
    return archive


def write_archive(archive: Path, data: dict[str, bytes]) -> None:
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive, "x") as bundle:
            for name, payload in sorted(data.items()):
                entry = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
                entry.create_system = 3
                entry.external_attr = (0o100755 if name == "vrfkit" else 0o100644) << 16
                bundle.writestr(entry, payload, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
    else:
        with archive.open("xb") as out, gzip.GzipFile(filename="", fileobj=out, mode="wb", mtime=0) as gz:
            with tarfile.open(fileobj=gz, mode="w", format=tarfile.USTAR_FORMAT) as bundle:
                for name, payload in sorted(data.items()):
                    entry = tarfile.TarInfo(name)
                    entry.mode = 0o755 if name == "vrfkit" else 0o644
                    entry.size = len(payload)
                    bundle.addfile(entry, io.BytesIO(payload))


def create_package(executable: Path, directory: Path, tag: str, commit: str,
                   *, repository: Path = REPO, target: str = WINDOWS, archive_format: str | None = None) -> Path:
    validate_identity(tag, commit)
    require_workspace_version(tag, repository)
    archive = directory / archive_name(tag, target, archive_format)
    binary = executable.read_bytes()
    info = metadata(binary, target, tag, commit)
    data = {name: (repository / name).read_bytes().replace(b"\r\n", b"\n") for name in ("LICENSE", "NOTICE.md")}
    data["vrfkit.exe" if target == WINDOWS else "vrfkit"] = binary
    data["build-info.json"] = (json.dumps(info, indent=2, sort_keys=True) + "\n").encode()
    # Only remove a directory created by this invocation.
    directory.mkdir(parents=True, exist_ok=False)
    try:
        write_archive(archive, data)
        digest = sha256_file(archive)
        archive.with_name(archive.name + ".sha256").write_bytes(f"{digest}  {archive.name}\n".encode("ascii"))
        return verify_package(directory, tag, commit, smoke=True, repository=repository,
                              target=target, archive_format=archive_format)
    except BaseException:
        shutil.rmtree(directory, ignore_errors=True)
        raise


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("create", "verify", "version"))
    parser.add_argument("--tag")
    parser.add_argument("--commit")
    parser.add_argument("--directory", type=Path)
    parser.add_argument("--exe", type=Path)
    parser.add_argument("--target", choices=(WINDOWS, LINUX), default=WINDOWS)
    parser.add_argument("--format", choices=("tar.gz", "zip"), dest="archive_format")
    parser.add_argument("--expected-sha256", help="verify against the original build job's archive SHA-256")
    parser.add_argument("--smoke", action="store_true", help="run the extracted binary on the native host")
    parser.add_argument("--replay", type=Path, help="verify only: smoke with a pinned public replay (implies --smoke)")
    args = parser.parse_args(argv)
    try:
        if (args.expected_sha256 is not None or args.replay is not None) and args.command != "verify":
            parser.error("--expected-sha256 and --replay apply only to verify")
        if args.command == "version":
            print(workspace_version())
            return 0
        missing = [flag for flag in ("tag", "commit", "directory") if getattr(args, flag) is None]
        if missing:
            parser.error(f"{args.command} requires " + ", ".join("--" + flag for flag in missing))
        options = {"target": args.target, "archive_format": args.archive_format}
        if args.command == "create":
            if args.exe is None:
                parser.error("create requires --exe")
            archive = create_package(args.exe, args.directory, args.tag, args.commit, **options)
        else:
            archive = verify_package(args.directory, args.tag, args.commit, smoke=args.smoke,
                                     expected_sha256=args.expected_sha256, replay=args.replay, **options)
    except (OSError, ValueError, EOFError, zlib.error, tarfile.TarError, zipfile.BadZipFile,
            subprocess.TimeoutExpired) as error:
        parser.exit(1, f"release package: {display_text(error, sys.stderr)}\n")
    print(f"Verified: {archive.name}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
