"""Bounded smoke tests for native binaries and digest-checked public replays."""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import re
import subprocess
import sys
import tempfile
import time
import urllib.request
import zlib
from collections import Counter
from collections.abc import Iterator, Sequence
from concurrent.futures import ProcessPoolExecutor, ThreadPoolExecutor, as_completed
from contextlib import contextmanager
from dataclasses import dataclass
from http.client import HTTPException
from multiprocessing import get_context
from pathlib import Path
from typing import Any

from .release import ROOT, PathLike, workspace_version

COMMANDS = ("scan", "inspect", "validate", "diag", "gameplay", "vrfview", "export")
PUBLIC_REPLAYS = (
    "https://raw.githubusercontent.com/michel-giehl/ValorantReplayParser/"
    "b51d67423b7b4952d59051cf91e55efa1c42da05/tests/Test.Integration/Replays"
)
MAIN_TABLES = ("fields", "movement", "actors", "net_guids", "events", "partials")
SAVED_TABLES = tuple("checkpoint_" + table for table in (
    "fields", "actors", "net_guids", "blocks", "guid_entries", "export_groups", "export_fields",
))
_ORACLE = ("Total content blocks", "Fields emitted", "RPCs emitted", "Malformed framing", "Skipped bits")
_IDENTITIES = re.compile(
    rb'"(?:puuid|subject|account_?id|riot_?id|friendly_?name|timestamp_?ticks|session_?guid|'
    rb'player_?name|source_?(?:file|path)|file_?name|game_?name|tag_?line)"\s*:', re.IGNORECASE
)
Json = dict[str, Any]


@dataclass(frozen=True, slots=True)
class Fixture:
    filename: str
    sha256: str
    counters: tuple[int, int, int, int, int]


FIXTURES = {
    "12.10": Fixture("9f8b32c5-c243-41ec-bbbb-832582edf652.12_10.vrf",
                     "a4ce1b72f9bdf99492162013c1c909e6994a0d22bef1899e687fde71fbc86606",
                     (13680, 7928, 9613, 0, 12628)),
    "12.11": Fixture("5c673443-5bdc-4576-b416-aab3f62471a5.12_11.vrf",
                     "7a7a5492ddf286bb04413da96f0d3b216f91150e8174a3a4397493529e17ebdd",
                     (6506, 4704, 3600, 0, 10765)),
    "13.00": Fixture("12974d2b-848f-490d-80ba-5f03a033c2d5.13_00.vrf",
                     "fd49091dd43171bb060eb6bbae50ed6677aa1077344572c5bf65f0c6fe2b4c1a",
                     (8860, 4562, 5729, 0, 17817)),
}


def sha256_file(path: Path) -> str:
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


@contextmanager
def public_fixture(build: str, *, parent: PathLike | None = None) -> Iterator[Path]:
    """Retry transport failures only. Remove partial downloads and all generated files."""
    fixture = FIXTURES[build]
    with tempfile.TemporaryDirectory(dir=parent, prefix="vrfkit \ud14c\uc2a4\ud2b8 \U0001f310 ") as temp:
        path = Path(temp) / fixture.filename
        for attempt in range(3):
            try:
                with urllib.request.urlopen(f"{PUBLIC_REPLAYS}/{fixture.filename}", timeout=45) as response:
                    size = 0
                    with path.open("wb") as out:
                        while chunk := response.read(1024 * 1024):
                            size += len(chunk)
                            if size > 128 * 1024 * 1024:
                                raise ValueError("public input exceeds limit")
                            out.write(chunk)
                break
            except (OSError, HTTPException):
                if attempt == 2:
                    raise ValueError("public download failed after three attempts") from None
                time.sleep(2 ** attempt)
        if sha256_file(path) != fixture.sha256:
            raise ValueError("public input checksum mismatch")
        yield path
        if sha256_file(path) != fixture.sha256:
            raise ValueError("public input changed during smoke test")


def _json(data: bytes) -> Any:
    def unique(items: list[tuple[str, Any]]) -> Json:
        result = dict(items)
        if len(result) != len(items):
            raise ValueError("duplicate JSON key")
        return result

    def finite(value: str) -> float:
        number = float(value)
        if not math.isfinite(number):
            raise ValueError("nonfinite JSON number")
        return number

    return json.loads(data.decode("utf-8"), object_pairs_hook=unique, parse_constant=finite, parse_float=finite)


def _object(data: bytes) -> Json:
    value = _json(data)
    if not isinstance(value, dict):
        raise TypeError("expected a JSON object")
    return value


def _run(exe: Path, *arguments: PathLike, code: int = 0, timeout: int = 180,
         encoding: str = "utf-8") -> bytes:
    env = dict(os.environ, PYTHONUTF8=str(int(encoding == "utf-8")), PYTHONIOENCODING=encoding)
    result = subprocess.run([exe, *arguments], cwd=exe.parent, env=env, capture_output=True,
                            timeout=timeout, stdin=subprocess.DEVNULL, check=False)
    if result.returncode != code or (code and result.stdout):
        raise ValueError("unexpected CLI exit or output stream")
    if code:
        return result.stderr
    if arguments[0] in {"export", "validate", "diag"}:
        return result.stdout + result.stderr
    if result.stderr:
        raise ValueError("unexpected diagnostics")
    return result.stdout


def smoke_executable(executable: PathLike, version: str) -> None:
    """Check each command dispatch, redacted failures and UTF-8 paths."""
    exe = Path(executable).resolve(strict=True)
    if _run(exe, "--version").splitlines() != [f"vrfkit {version}".encode()]:
        raise ValueError("wrong CLI version")
    for verb in ("", *COMMANDS):
        usage = _run(exe, *((verb,) if verb else ()), "--help").decode()
        for name in (verb,) if verb else COMMANDS:
            operand = r"\[DIR\]" if name == "scan" else r"<file\.vrf>"
            if not re.search(rf"(?m)^\s*vrfkit\s+{name}\s+{operand}(?:\s|$)", usage):
                raise ValueError("missing command usage")
        if verb and verb != "scan":
            expected_error = f"error: {verb} requires <file.vrf>".encode()
            if _run(exe, verb, code=1).splitlines() != [expected_error]:
                raise ValueError("unexpected missing input error")
    canary = "vrfkit-canary"
    # Always supply an isolated directory. The system default can contain real recordings.
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder).resolve()
        (root / canary).mkdir()
        (root / canary / "sample.vrf").touch()
        raw = _run(exe, "scan", "--recursive", "--json", "--redact", "--", root)
        inventory = _object(raw)
        rows = inventory.get("files")
        if (inventory.get("schema_version") != 1 or not isinstance(rows, list) or len(rows) != 1
                or not isinstance(rows[0], dict) or rows[0].get("path") != "#1"
                or rows[0].get("status") != "invalid" or canary.encode() in raw):
            raise ValueError("unexpected or unredacted scan inventory")
    missing = exe.parent / (canary + " \ud55c\uae00 \U0001f310") / "missing.vrf"
    error = _run(exe, "vrfview", missing, "--sample-hz", "1001", code=1)
    if canary.encode() in error or b"--sample-hz requires an integer in 0..=1000" not in error:
        raise ValueError("missing or unsafe rate error")
    for mode in (("inspect", "--redact-identifiers", "--json"), ("gameplay", "--json"),
                 ("vrfview",), ("vrfview", "--gzip")):
        for extra, expected in (((), b"I/O error"), ((canary,), b"surplus argument")):
            error = _run(exe, *mode, missing, *extra, code=1, encoding="cp949")
            if (expected not in error or canary.encode() in error or str(exe.parent).encode() in error
                    or error.decode("cp949").encode("cp949") != error):
                raise ValueError("unsafe public failure")


def check_gzip(plain: bytes, compressed: bytes) -> None:
    if (len(compressed) < 18 or compressed[:8] != b"\x1f\x8b\x08\x00\x00\x00\x00\x00"
            or compressed[9] != 255):
        raise ValueError("unexpected gzip header")
    decoder = zlib.decompressobj(16 + zlib.MAX_WBITS)
    try:
        decoded = decoder.decompress(compressed, len(plain) + 1)
    except zlib.error as exc:
        raise ValueError("invalid gzip data") from exc
    if decoded != plain or not decoder.eof or decoder.unused_data or decoder.unconsumed_tail:
        raise ValueError("expected exactly one complete gzip member")


def check_viewer(raw: bytes, rate: int, version: str) -> int:
    bundle = _object(raw)
    meta = bundle["provenance"]
    players, tracks = bundle["players"], bundle["tracks"]
    if (bundle["format"] != "vrfview" or type(bundle["version"]) is not int or bundle["version"] != 1
            or meta["source"] != "vrfkit" or meta["projection"] != "native" or meta["redacted"] is not True
            or meta["vrfkitVersion"] != version or type(meta["sampleHz"]) is not int or meta["sampleHz"] != rate
            or not isinstance(players, list) or not players or not isinstance(tracks, list) or not tracks
            or _IDENTITIES.search(raw)):
        raise ValueError("unexpected viewer provenance or coverage")
    for index, player in enumerate(players, 1):
        if (set(player) - {"id", "label", "agent", "team"} or type(player["id"]) is not int
                or player["id"] != index or player["label"] != f"Player {index}"):
            raise ValueError("unexpected player identity")
    count = 0
    for track in tracks:
        values = track["samples"]
        if (type(track["p"]) is not int or not 1 <= track["p"] <= len(players)
                or not isinstance(values, list) or not values or len(values) % 6
                or any(type(item) not in (int, float) for item in values)):
            raise ValueError("invalid viewer samples")
        count += len(values) // 6
    return count


def validation_counts(text: str, returncode: int = 0) -> tuple[str, dict[str, int]]:
    def take(label: str) -> str:
        values = re.findall(rf"(?m)^[ \t]*{re.escape(label)}:[ \t]*(.*)$", text)
        if len(values) != 1:
            raise ValueError("missing or ambiguous validation counter")
        return values[0].strip()

    branch = take("Branch")
    rate = re.fullmatch(r"100(?:\.0+)?%\s+\(([0-9]{1,20}) / ([0-9]{1,20}) blocks passed\)",
                        take("ORACLE PASS RATE"))
    if (returncode or not re.fullmatch(r"\+\+Ares-Core\+release-(?:china-)?[0-9]+\.[0-9]+", branch)
            or not rate or not 0 < int(rate[1]) == int(rate[2]) < 2**64):
        raise ValueError("validation failed or incomplete")
    return branch, {"oracle_passed_blocks": int(rate[1]), "oracle_scored_blocks": int(rate[2])}


def smoke_replay(executable: PathLike, replay: PathLike, version: str, *,
                 all_rates: bool = True) -> bytes:
    """Return the verified default bundle for downstream review."""
    exe, path = Path(executable).resolve(strict=True), Path(replay).resolve(strict=True)
    digest = sha256_file(path)
    build = next((key for key, item in FIXTURES.items() if digest == item.sha256), None)
    if build is None:
        raise ValueError("expected an approved public fixture")
    inspection = _run(exe, "inspect", "--json", "--redact-identifiers", "--", path)
    inspected = _object(inspection)
    if (inspected["replay_info"]["friendly_name"] is not None
            or inspected["replay_info"]["timestamp_ticks"] is not None or inspected["header"]["guid"] is not None
            or path.name.encode() in inspection):
        raise ValueError("inspection redaction failed")
    gameplay = _run(exe, "gameplay", "--json", "--", path, encoding="cp949")
    game = _object(gameplay)
    if (type(game["schema_version"]) is not int or game["schema_version"] != 1
            or game["coverage"]["block_verdict"] != "passed" or not game["players"]
            or path.name.encode() in gameplay or _IDENTITIES.search(gameplay)):
        raise ValueError("invalid gameplay report")
    validation = _run(exe, "validate", "--", path).decode()
    branch, _ = validation_counts(validation)
    if branch != "++Ares-Core+release-" + build:
        raise ValueError("fixture build mismatch")
    for label, expected in zip(_ORACLE, FIXTURES[build].counters, strict=True):
        matches = re.findall(rf"(?m)^[ \t]*{re.escape(label)}:[ \t]*(.*)$", validation)
        if len(matches) != 1 or matches[0].strip() != str(expected):
            raise ValueError("public oracle regression")
    for verb in ("validate", "diag"):
        safe = _run(exe, verb, "--redact-identifiers", "--", path)
        if not safe or path.name.encode() in safe or branch.encode() in safe:
            raise ValueError("unredacted public output")
    samples = {}
    default = _run(exe, "vrfview", "--", path)
    for rate in ((0, 4, 12, 1000) if all_rates else (12,)):
        args = ("vrfview", "--sample-hz", str(rate))
        raw = _run(exe, *args, "--", path)
        samples[rate] = check_viewer(raw, rate, version)
        if path.name.encode() in raw or (rate == 12 and raw != default):
            raise ValueError("viewer default or redaction mismatch")
        if rate in (4, 12):
            check_gzip(raw, _run(exe, *args, "--gzip", "--", path))
    if all_rates and max(samples.values()) > samples[0]:
        raise ValueError("sampled tracks exceed source observations")
    if sha256_file(path) != digest:
        raise ValueError("input changed during verification")
    return default


_MANIFEST_ZERO = "header_trailing_bytes dropped_field_exports replaced_export_groups renamed_field_exports"
_QUALITY_ZERO = (
    "frame_non_finite_times content_blocks_lost event_trailing_bytes replay_data_trailing_bytes "
    "event_layout_mismatches overlay_error_buckets overlay_errors_reported overlay_errors_unattributed unknown_chunks"
)
_CHECKPOINT_ZERO = (
    "checkpoint_frame_non_finite_times checkpoint_trailing_bytes checkpoint_actor_rows_dropped "
    "checkpoint_dropped_field_exports checkpoint_replaced_export_groups checkpoint_renamed_field_exports"
)
_NET_ZERO = (
    "malformed_packets partial_errors unfinished_partials unfinished_partial_bits bunch_header_failures "
    "content_block_framing_failures malformed_content_blocks transform_failures field_stream_failures "
    "channel_reopens_while_open actor_opens_missing_spawn channel_state_limit_failures partial_resource_limit_failures "
    "failed_reopens_while_open bunches_on_unopened_channel unopened_channel_bits package_map_exports "
    "rep_layout_export_bunches"
)
_SINK_ZERO = (
    "overlay_decoded_err struct_blobs_failed movement_rpc_errors array_errors array_truncations "
    "array_unconsumed_root_bits array_unconsumed_nested_bits array_implicit_terminations array_leaf_decode_errors "
    "array_leaf_refusals truncated_rpcs cnc_bruteforce_payloads_unwalked movement_component_errors "
    "movement_skipped_properties movement_skipped_property_bits"
)


def _count(values: Json, name: str) -> int:
    n = values[name]
    if type(n) is not int or not 0 <= n < 2**64:
        raise ValueError("invalid manifest counter")
    return n


def _movement(sink: Json, *, main: bool) -> None:
    streams, complete, errors, empty, envelopes, size, unused, inputs, discrepancies = (
        _count(sink, "movement_component_" + key)
        for key in ("streams", "complete", "errors", "empty", "envelopes", "payload_bytes",
                    "unused_bits", "input_headers", "discrepancy_headers")
    )
    if (streams != complete + errors or not empty <= complete <= envelopes <= streams
            or errors > _count(sink, "movement_rpc_errors") or unused > 7 * (envelopes - empty)
            or size < envelopes - empty or not complete - empty <= inputs <= envelopes - empty
            or discrepancies > inputs or main and not inputs
            or any(k.startswith(("movement_sized_section_", "movement_open_section_", "movement_envelope_trailer"))
                   for k in sink)):
        raise ValueError("movement bookkeeping does not reconcile")


def manifest_counts(manifest: Json, *, checkpoints: bool = True) -> tuple[dict[str, int], list[str]]:
    """Require actual u64 counters. Preserved opaque RPCs are distinct from loss."""
    quality = manifest["quality"]
    if quality["checkpoints_enabled"] is not checkpoints:
        raise ValueError("unexpected checkpoint mode")
    counts: dict[str, int] = {}
    failures = []

    def require_zero(source: Json, keys: str, prefix: str = "") -> None:
        for key in keys.split():
            counts[prefix + key] = _count(source, key)
            if counts[prefix + key]:
                failures.append(prefix + key)

    require_zero(manifest, _MANIFEST_ZERO)
    require_zero(quality, _QUALITY_ZERO)
    scopes = [("main_", quality)]
    if checkpoints:
        saved = quality["checkpoints"]
        require_zero(saved, _CHECKPOINT_ZERO)
        scopes.append(("checkpoint_", saved))
        counts["checkpoint_chunks"] = _count(saved, "checkpoint_chunks")
        literals, indices, resolved, entries = (
            _count(saved, "checkpoint_" + key)
            for key in ("literal_paths", "indexed_paths", "resolved_path_indices", "guid_entries")
        )
        if (saved["checkpoint_path_resolution_mode"] != "preceding_literal_zero_based"
                or indices != resolved or literals + indices != entries):
            failures.append("checkpoint_guid_paths")
    elif quality["checkpoints"] is not None:
        raise ValueError("unexpected saved-stream quality")
    for prefix, scope in scopes:
        net, sink = scope["net"], scope["sink"]
        require_zero(net, _NET_ZERO, prefix)
        require_zero(sink, _SINK_ZERO, prefix)
        if prefix == "checkpoint_":
            require_zero(sink, "rpc_suffix_bits_dropped", prefix)
        _movement(sink, main=prefix == "main_")
        for field in ("skipped_bits", "rpc_stream_failures", "unresolved_rpc_payloads_preserved"):
            counts[prefix + field] = _count(net, field)
        for counter in ("fields_emitted", "movement_fast_forward_flags", "struct_blobs_decoded",
                        "overlay_handle_conflicts_refused", "cnc_bruteforce_payloads_attempted",
                        "rpc_suffix_bits_dropped", "overlay_decoded_ok", "overlay_raw_or_skip",
                        "overlay_not_in_table", "overlay_no_field_name"):
            counts[prefix + counter] = _count(sink, counter)
        for key in ("rpcs", "actor_opens", "actor_closes", "content_blocks"):
            twin = "sink_rpcs_emitted" if key == "rpcs" else "sink_" + key
            counts[prefix + key] = _count(net, key)
            counts[prefix + twin] = _count(sink, twin)
            if counts[prefix + twin] != counts[prefix + key]:
                failures.append(prefix + twin)
        lost = counts[prefix + "rpc_stream_failures"] - counts[prefix + "unresolved_rpc_payloads_preserved"]
        counts[prefix + "rpc_loss"] = lost
        if lost:
            failures.append(prefix + "rpc_loss")
        counts[prefix + "overlay_offered"] = sum(
            counts[prefix + "overlay_" + key]
            for key in ("decoded_ok", "decoded_err", "raw_or_skip", "not_in_table", "no_field_name")
        )
    if not counts["main_content_blocks"]:
        failures.append("no_content_blocks")
    return counts, failures


def _export(exe: Path, path: Path, destination: Path, branch: str, *, checkpoints: bool) -> dict[str, int]:
    extra = ("--checkpoints",) if checkpoints else ()
    summary = _run(exe, "export", *extra, "--out", destination, "--", path, timeout=1800).decode()
    tables = MAIN_TABLES + (SAVED_TABLES if checkpoints else ())
    files = list(destination.iterdir())
    if (destination.is_symlink() or any(f.is_symlink() or not f.is_file() for f in files)
            or {f.name for f in files} != {"manifest.json", *(name + ".parquet" for name in tables)}):
        raise ValueError("unexpected export layout")
    for table in tables:
        with (destination / (table + ".parquet")).open("rb") as data:
            if data.read(4) != b"PAR1" or data.seek(-4, 2) < 8 or data.read() != b"PAR1":
                raise ValueError("invalid Parquet envelope")
    manifest = _object((destination / "manifest.json").read_bytes())
    if manifest["replay_build"] != branch or _count(manifest, "source_size_bytes") != path.stat().st_size:
        raise ValueError("validation and export disagree")
    counts, errors = manifest_counts(manifest, checkpoints=checkpoints)
    if errors:
        raise ValueError("export reports data loss")
    quality = manifest["quality"]
    for label, scope in (("Sink tally", quality), ("Checkpoint sink", quality["checkpoints"])):
        if scope is None:
            continue
        measured = tuple(_count(scope["sink"], key) for key in (
            "fields_emitted", "sink_rpcs_emitted", "sink_actor_opens", "sink_actor_closes", "sink_content_blocks",
        ))
        printed = re.findall(rf"(?m)^[ \t]*{label}:[ \t]*(.*)$", summary)
        expected = "{} fields / {} RPCs / {} opens / {} closes / {} content blocks".format(*measured)
        if len(printed) != 1 or printed[0].strip() != expected:
            raise ValueError("printed sink tally differs from manifest")
    labels = {"Decoded OK": "decoded_ok", "Decode errors": "decoded_err", "Raw/Skip": "raw_or_skip",
              "Not in table": "not_in_table", "No field name": "no_field_name"}
    expected_overlay = {label: quality["sink"]["overlay_" + key] for label, key in labels.items()}
    expected_overlay["Rows offered"] = counts["main_overlay_offered"]
    for label, total in expected_overlay.items():
        actual = re.findall(rf"(?m)^[ \t]*{re.escape(label)}:[ \t]*(.*)$", summary)
        if len(actual) != 1 or actual[0].strip() != str(total):
            raise ValueError("printed overlay differs from manifest")
    return counts


def _interop(directory: Path, *, strict_guid_case: bool = False, evidence: Path | None = None,
             public: bool = False) -> Json:
    # The optional Arrow interpreter runs separately. The caller needs only
    # stdlib even under -S, and child diagnostics never leave the private job.
    args = [sys.executable, "-B", "-W", "error", "-m", "dev.ci.interop", str(directory)]
    if public:
        args.append("--public")
    if strict_guid_case:
        args.append("--strict-guid-case")
    if evidence:
        args.extend(["--evidence", str(evidence)])
    result = subprocess.run(args, cwd=ROOT, capture_output=True, timeout=1800, check=False)
    if result.returncode:
        raise ValueError("Arrow interoperability check failed")
    report = _object(result.stdout)
    if not _count(report, "typed_values_compared") or not _count(report, "indexed_joined"):
        raise ValueError("no Arrow interoperability evidence")
    return report


def smoke_exports(exe: Path, replay: Path, build: str) -> None:
    """Require the six main tables and the thirteen-table checkpoint export to agree."""
    branch = "++Ares-Core+release-" + build
    main = _export(exe, replay, replay.parent / "main", branch, checkpoints=False)
    saved = _export(exe, replay, replay.parent / "export", branch, checkpoints=True)
    if any(saved[key] != value for key, value in main.items()):
        raise ValueError("checkpoint mode changed the main report")
    if not saved["checkpoint_content_blocks"] or not saved["checkpoint_overlay_decoded_ok"]:
        raise ValueError("no checkpoint evidence")


def public_smoke(executable: PathLike, *, builds: Sequence[str], interop: bool = False) -> dict[str, str]:
    exe = Path(executable).resolve(strict=True)
    if not builds or len(set(builds)) != len(builds):
        raise ValueError("expected distinct public builds")
    version = workspace_version()
    smoke_executable(exe, version)
    hashes = {}
    observed = 0
    for build in builds:
        with public_fixture(build) as path:
            raw = smoke_replay(exe, path, version, all_rates=build == "12.10")
            hashes[build] = hashlib.sha256(raw).hexdigest()
            (path.parent / "viewer.json").write_bytes(raw)
            smoke_exports(exe, path, build)
            if interop:
                observed |= _count(_interop(path.parent, public=True), "evidence_mask")
        print(f"Verified public build {build}", flush=True)
    if interop and set(builds) == FIXTURES.keys() and observed != (1 << 16) - 1:
        raise ValueError("incomplete public typed evidence")
    return hashes


def _audit_one(job: tuple[Path, Path, Path, str, bool, Path | None]) -> Json:
    exe, path, work, digest, strict, evidence = job
    row: Json = {"sha256": digest, "branch": None, "counts": {}, "failures": []}
    try:
        work.mkdir(mode=0o700)
    except OSError:
        row["failures"].append("work directory unavailable")
        return row
    try:
        branch, counts = validation_counts(_run(exe, "validate", "--", path, timeout=1800).decode())
        row.update(branch=branch, counts=counts)
        counts.update(_export(exe, path, work / "export", branch, checkpoints=True))
        manifest = work / "export" / "manifest.json"
        before = sha256_file(manifest)
        counts.update(_interop(work, strict_guid_case=strict, evidence=evidence))
        if sha256_file(path) != digest or sha256_file(manifest) != before:
            raise ValueError("inputs changed during verification")
    except (ValueError, TypeError, LookupError, OSError, subprocess.SubprocessError, ArithmeticError) as exc:
        # The batch must finish even after a malformed input or an unexpected
        # worker error. Exception messages can include paths and raw values.
        row["failures"].append(type(exc).__name__)
    try:
        if work.resolve() != work:
            raise OSError("redirected work directory")
        _write_json(work / "result.json", row)
    except OSError:
        row["failures"].append("report write failed")
    return row


def _write_json(destination: Path, data: Json, *, replace: bool = False) -> None:
    payload = (json.dumps(data, sort_keys=True, allow_nan=False, indent=2) + "\n").encode()
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=destination.parent) as temp:
        staged = Path(temp) / "report"
        staged.write_bytes(payload)
        if replace:
            staged.replace(destination)
        else:
            os.link(staged, destination)


def _destinations(work_dir: PathLike, output: PathLike) -> tuple[Path, Path]:
    work, report = Path(work_dir).resolve(), Path(output).resolve()
    if (any(os.path.lexists(p) for p in (work_dir, output, work, report)) or work.is_relative_to(report)
            or any(p.exists() and not p.is_dir() for path in (work, report) for p in path.parents)):
        raise ValueError("expected new work and report destinations")
    if report.is_relative_to(work):
        name = report.relative_to(work).parts[0].partition(":")[0].rstrip(". ").casefold()
        if name in {"inputs.json", "result.json", "progress.json"} or re.fullmatch(r"[a-f0-9]{64}", name):
            raise ValueError("report conflicts with work directory contents")
    return work, report


def _run_corpus(program: Path, unique: dict[str, Path], work: Path, *, jobs: int, executor: str,
                strict: bool, specifications: Path | None) -> list[Json]:
    pool = (ProcessPoolExecutor(max_workers=jobs, mp_context=get_context("spawn")) if executor == "process"
            else ThreadPoolExecutor(max_workers=jobs))
    rows: list[Json] = []
    last_progress = 0.0
    with pool:
        tasks = {pool.submit(_audit_one, (program, path, work / key, key, strict, specifications)): key
                 for key, path in sorted(unique.items())}
        for future in as_completed(tasks):
            if future.cancelled() or future.exception() is not None:
                rows.append({"sha256": tasks[future], "branch": None, "counts": {}, "failures": ["worker failed"]})
            else:
                rows.append(future.result())
            now = time.monotonic()
            if len(rows) in (1, len(tasks)) or now - last_progress >= 30:
                state = {"completed": len(rows), "total": len(tasks),
                         "failed": sum(bool(row["failures"]) for row in rows)}
                try:
                    _write_json(work / "progress.json", state, replace=True)
                except OSError:
                    print("Could not update corpus progress", file=sys.stderr)
                last_progress = now
    return sorted(rows, key=lambda row: row["sha256"])


def verify_build_corpus(corpus: Sequence[PathLike], *, exe: PathLike, work_dir: PathLike,
                        output: PathLike, jobs: int = 4, executor: str = "thread",
                        parser_commit: str | None = None, strict_guid_case: bool = False,
                        evidence: PathLike | None = None) -> Json:
    """Deduplicate by input digest. Only aggregate counters and hashes enter the report."""
    if (type(jobs) is not int or jobs < 1 or executor not in ("thread", "process")
            or executor == "process" and os.name == "nt" and jobs > 61):
        raise ValueError("invalid concurrency")
    if parser_commit is not None and not re.fullmatch("[0-9a-fA-F]{40}", parser_commit):
        raise ValueError("expected full parser revision")
    program = Path(exe).resolve(strict=True)
    work, report = _destinations(work_dir, output)
    specifications = Path(evidence).resolve(strict=True) if evidence is not None else None
    if not program.is_file() or specifications and not specifications.is_file():
        raise ValueError("expected regular inputs")
    if specifications:
        from ..parquet.validate_type_evidence import (
            check_specifications,
            load_specifications,
        )

        check_specifications(load_specifications(specifications))
    evidence_source = specifications or ROOT / "dev/ci/interop.py"
    evidence_hash = sha256_file(evidence_source)
    paths: set[Path] = set()
    for source in corpus:
        root = Path(source).resolve(strict=True)
        if not root.is_dir() or work.is_relative_to(root) or report.is_relative_to(root):
            raise ValueError("keep outputs outside replay roots")
        paths.update(p for p in root.rglob("*") if p.suffix.lower() == ".vrf" and p.is_file() and not p.is_symlink())
    if not paths:
        raise ValueError("empty corpus")
    ordered = sorted(paths)
    with ThreadPoolExecutor(max_workers=jobs) as hashing:
        unique = dict(zip(hashing.map(sha256_file, ordered), ordered, strict=True))
    executable_hash = sha256_file(program)
    work.mkdir(parents=True, mode=0o700)
    rows = _run_corpus(program, unique, work, jobs=jobs, executor=executor,
                       strict=strict_guid_case, specifications=specifications)
    builds: Json = {}
    for row in rows:
        summary = builds.setdefault(row["branch"] or "unidentified",
                                    {"replays": 0, "passed": 0, "failed": 0, "counts": Counter()})
        summary["replays"] += 1
        summary["failed" if row["failures"] else "passed"] += 1
        metrics = row["counts"].copy()
        if "evidence_mask" in metrics:
            summary["counts"]["evidence_mask"] |= metrics.pop("evidence_mask")
        summary["counts"].update(metrics)
    errors = []
    for branch, summary in builds.items():
        observed = all(summary["counts"][key] for key in ("checkpoint_content_blocks", "checkpoint_overlay_decoded_ok"))
        summary["checkpoint_evidence"] = "observed" if observed else "absent"
        if not observed:
            errors.append(branch)
    result = {
        "provenance": {"parser_commit": parser_commit, "exe_sha256": executable_hash,
                       "runner_sha256": sha256_file(Path(__file__)), "evidence_sha256": evidence_hash,
                       "discovered_paths": len(paths),
                       "unique_replays": len(unique), "duplicates": len(paths) - len(unique),
                       "corpus_sha256": hashlib.sha256("\n".join(sorted(unique)).encode()).hexdigest()},
        "builds": builds, "build_errors": errors, "strict_guid_case": strict_guid_case,
        "failures": [{"sha256": row["sha256"], "branch": row["branch"], "errors": row["failures"]}
                     for row in rows if row["failures"]],
        "executable_changed": sha256_file(program) != executable_hash,
        "evidence_changed": sha256_file(evidence_source) != evidence_hash,
    }
    if report.resolve() != report or work.resolve() != work:
        raise ValueError("report location changed during verification")
    _write_json(report, result)
    return result


def _dispatch(args: argparse.Namespace) -> int:
    try:
        if args.smoke_command == "public":
            hashes = public_smoke(args.exe, builds=tuple(FIXTURES) if args.all_builds else ("12.10",),
                                  interop=args.interop)
            if args.ci_output:
                with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8", newline="\n") as out:
                    print("viewer_sha256=" + hashes["12.10"], file=out)
        elif args.smoke_command == "corpus":
            result = verify_build_corpus(args.corpus, exe=args.exe, work_dir=args.work_dir, output=args.output,
                                         jobs=args.jobs, executor=args.executor, parser_commit=args.parser_commit,
                                         strict_guid_case=args.strict_guid_case, evidence=args.evidence)
            return int(bool(result["failures"] or result["build_errors"] or result["executable_changed"]
                            or result["evidence_changed"]))
        else:
            smoke_executable(args.exe, workspace_version())
    except (ImportError, OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError, RuntimeError) as exc:
        print(f"Smoke check failed ({type(exc).__name__}). No input data was retained in the log.", file=sys.stderr)
        return 1
    return 0


def register(subparsers: argparse._SubParsersAction) -> None:
    parser = subparsers.add_parser("smoke", help="check a built CLI or a corpus")
    parser.set_defaults(func=_dispatch)
    commands = parser.add_subparsers(dest="smoke_command", required=True)
    for name in ("cli", "public", "corpus"):
        command = commands.add_parser(name)
        command.add_argument("--exe", type=Path, required=True)
        if name == "public":
            command.add_argument("--all-builds", action="store_true")
            command.add_argument("--ci-output", action="store_true", help="emit the native 12 Hz hash for GitHub Actions")
            command.add_argument("--interop", action="store_true", help="also verify Arrow, JSONL and review")
        if name == "corpus":
            command.add_argument("--corpus", type=Path, action="append", required=True)
            command.add_argument("--work-dir", type=Path, required=True)
            command.add_argument("--output", type=Path, required=True)
            command.add_argument("--jobs", type=int, default=4)
            command.add_argument("--executor", choices=("thread", "process"), default="thread")
            command.add_argument("--parser-commit")
            command.add_argument("--strict-guid-case", action="store_true")
            command.add_argument("--evidence", type=Path)
