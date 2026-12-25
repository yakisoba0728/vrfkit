#!/usr/bin/env python3
"""Derive unique_ids.json from an export: the decoded FUniqueNetIdRepl evidence
of `UniqueId` and `*SubjectUniqueId` rows, checked against typed values and the
manifest.

Each selected row (main `fields.parquet` and optional `checkpoint_fields.parquet`,
streamed in batches) is decoded independently from its raw bits at its own
`bit_count`. A measured `FUniqueNetIdRepl` window is exactly 408 bits: one u8
prefix byte, then two FStrings (the type and the id). Each FString is an i32
length whose sign chooses UTF-8 bytes or UTF-16-LE units, a null terminator and
exact consumption. Every malformed shape is counted by reason (wrong width,
invalid window, truncated, missing terminator, residual bits, bad UTF-8), with
zeros printed.

When the exporter typed the row, its compact JSON object
`{"prefix":248,"type":"Riot","id":"<uuid>"}` is parsed and compared with the
decoded value. Malformed JSON, including duplicate keys and non-finite
numbers, is counted. The decoded id is compared with `manifest.players.subject`: matched rows, unmatched rows, distinct
ids and duplicate counts are reported. No player name or team is inferred; the
decoded ids are identity evidence only.

The document holds one aggregate entry per decoded `(prefix, type, id)`, the
tallies of prefix bytes, type strings, group paths, field names and main versus
checkpoint rows, and every counter including zeros. A readable export exits 0;
an unusable input fails with InputError and exits 1.
"""

from __future__ import annotations

from collections import Counter
from pathlib import Path

import pyarrow.compute as pc

from atomic_io import is_file, path_exists, run_json_cli, strict_json_loads
from wire_bits import InputError, iter_selected, text_mask

SCHEMA_VERSION = 1
WINDOW_BITS = 408
UNIQUE_ID_FIELD = "UniqueId"
SUBJECT_SUFFIX = "SubjectUniqueId"
_COLUMNS = ["group_path", "field_name", "bit_count", "raw_bits", "value_str"]
COUNT_KEYS = (
    "rows",
    "main rows",
    "checkpoint rows",
    "decoded rows",
    "malformed rows",
    "rows with wrong width",
    "rows with an invalid raw window",
    "rows truncated",
    "rows with a missing terminator",
    "rows with residual bits",
    "rows with bad UTF-8",
    "manifest players",
    "manifest players without a subject",
    "distinct manifest subjects",
    "manifest subjects shared by more than one player",
    "rows with no manifest players",
    "distinct decoded ids",
    "decoded ids seen on more than one row",
    "distinct decoded types",
    "rows matched to a manifest subject",
    "rows not matched to a manifest subject",
    "distinct unmatched ids",
    "rows with a typed value_str",
    "rows with no typed value_str",
    "typed values matching the decoded value",
    "typed values disagreeing with the decoded value",
    "rows with malformed typed JSON",
    "typed rows without a decoded value",
)


class _Malformed(Exception):
    """A window that is not an exact FUniqueNetIdRepl, with its counter reason."""

    def __init__(self, reason: str):
        super().__init__(reason)
        self.reason = reason


REASON_COUNTERS = {
    "wrong_width": "rows with wrong width",
    "invalid_window": "rows with an invalid raw window",
    "truncated": "rows truncated",
    "missing_terminator": "rows with a missing terminator",
    "residual_bits": "rows with residual bits",
    "bad_utf8": "rows with bad UTF-8",
}


class _WindowReader:
    """An LSB-first bit reader over one exact payload window."""

    __slots__ = ("raw", "pos", "end")

    def __init__(self, raw: bytes, bit_count: int):
        self.raw, self.pos, self.end = raw, 0, bit_count

    def remaining(self) -> int:
        return self.end - self.pos

    def _take(self, width: int) -> int:
        if width < 0 or width > self.remaining():
            raise _Malformed("truncated")
        start, shift = divmod(self.pos, 8)
        value = int.from_bytes(self.raw[start:(self.pos + width + 7) // 8], "little")
        self.pos += width
        return (value >> shift) & ((1 << width) - 1)

    def read_bits(self, width: int) -> int:
        return self._take(width)

    def read_i32(self) -> int:
        value = self._take(32)
        return value - (1 << 32) if value >= (1 << 31) else value

    def take_bytes(self, width: int) -> bytes:
        return self._take(width).to_bytes((width + 7) // 8, "little")


def _read_fstring(reader: _WindowReader) -> str:
    length = reader.read_i32()
    if length == 0:
        return ""
    if length > 0:
        units, unit_bytes, encoding = length, 1, "utf-8"
    else:
        units, unit_bytes, encoding = -length, 2, "utf-16-le"
    byte_count = units * unit_bytes
    if byte_count * 8 > reader.remaining():
        raise _Malformed("truncated")
    data = reader.take_bytes(byte_count * 8)
    terminator = b"\0" * unit_bytes
    if data[-unit_bytes:] != terminator:
        raise _Malformed("missing_terminator")
    try:
        return data[:-unit_bytes].decode(encoding)
    except UnicodeDecodeError:
        raise _Malformed("bad_utf8") from None


def decode_unique_id(raw, bit_count) -> tuple[int, str, str]:
    """`(prefix, type, id)` of an exact 408-bit FUniqueNetIdRepl window."""
    if type(bit_count) is not int or bit_count != WINDOW_BITS:
        raise _Malformed("wrong_width")
    expected = (WINDOW_BITS + 7) // 8
    if not isinstance(raw, (bytes, bytearray)):
        raise _Malformed("invalid_window")
    raw = bytes(raw)
    if len(raw) < expected:
        raise _Malformed("truncated")
    if len(raw) > expected:
        raise _Malformed("invalid_window")
    reader = _WindowReader(raw, WINDOW_BITS)
    prefix = reader.read_bits(8)
    type_string = _read_fstring(reader)
    id_string = _read_fstring(reader)
    if reader.remaining():
        raise _Malformed("residual_bits")
    return prefix, type_string, id_string


def _typed_matches(parsed, prefix: int, type_string: str, id_string: str) -> bool:
    return (isinstance(parsed, dict)
            and set(parsed) == {"prefix", "type", "id"}
            and type(parsed["prefix"]) is int and parsed["prefix"] == prefix
            and parsed["type"] == type_string and parsed["id"] == id_string)


def _label(value) -> str:
    return value if isinstance(value, str) else "null"


def _sorted_counts(counter: Counter, *, int_key: bool = False) -> dict:
    items = sorted(counter.items(), key=lambda kv: (kv[0] if int_key else str(kv[0])))
    return {(str(k) if int_key else k): v for k, v in items}


def _mask(batch):
    def unique_id(field):
        matches = pc.or_(pc.equal(field, UNIQUE_ID_FIELD), pc.ends_with(field, SUBJECT_SUFFIX))
        return pc.fill_null(matches, False)

    return text_mask(batch, "field_name", unique_id)


def _load_manifest(export: Path) -> dict:
    if not export.is_dir():
        raise InputError(f"export directory not found: {export}")
    manifest_path = export / "manifest.json"
    fields_path = export / "fields.parquet"
    if not manifest_path.is_file():
        raise InputError(f"export has no manifest.json: {export}")
    if not fields_path.is_file():
        raise InputError(f"export has no fields.parquet: {export}")
    try:
        manifest = strict_json_loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, ValueError, RecursionError) as exc:
        raise InputError(f"cannot read manifest.json: {exc}") from exc
    if not isinstance(manifest, dict):
        raise InputError("manifest.json is not a JSON object")
    return manifest


def build(export: Path) -> dict:
    manifest = _load_manifest(export)
    build_name = manifest.get("replay_build")
    if build_name is not None and not isinstance(build_name, str):
        raise InputError("manifest replay_build is not a string")
    players = manifest.get("players", [])
    if not isinstance(players, list):
        raise InputError("manifest players is not a list")
    counts = Counter(dict.fromkeys(COUNT_KEYS, 0))
    subjects = []
    for player in players:
        if not isinstance(player, dict):
            raise InputError("manifest player entry is not an object")
        counts["manifest players"] += 1
        subject = player.get("subject")
        if subject is not None and not isinstance(subject, str):
            raise InputError("manifest player subject is not a string")
        if not subject:
            counts["manifest players without a subject"] += 1
            continue
        subjects.append(subject)
    subject_counts = Counter(subjects)
    manifest_subjects = set(subjects)
    counts["distinct manifest subjects"] = len(manifest_subjects)
    counts["manifest subjects shared by more than one player"] = sum(
        count > 1 for count in subject_counts.values())

    prefixes, types, groups, field_names = Counter(), Counter(), Counter(), Counter()
    decoded_ids, id_rows, unmatched_ids = set(), Counter(), set()
    identities = {}

    def identity(prefix, type_string, id_string):
        key = (prefix, type_string, id_string)
        entry = identities.get(key)
        if entry is None:
            entry = identities[key] = {
                "prefix": prefix, "type": type_string, "id": id_string,
                "rows": 0, "main_rows": 0, "checkpoint_rows": 0,
                "matched_manifest_subject": id_string in manifest_subjects,
                "field_names": Counter(), "group_paths": Counter(),
                "typed_matches": 0, "typed_mismatches": 0,
                "typed_malformed": 0, "untyped": 0,
            }
        return entry

    def process_table(path: Path, scope: str) -> None:
        rows = iter_selected(path, _COLUMNS, _mask, probe_columns=["field_name"])
        try:
            for _, row in rows:
                counts["rows"] += 1
                counts[f"{scope} rows"] += 1
                if not players:
                    counts["rows with no manifest players"] += 1
                group = _label(row["group_path"])
                name = _label(row["field_name"])
                groups[group] += 1
                field_names[name] += 1

                decoded = None
                try:
                    prefix, type_string, id_string = decode_unique_id(
                        row["raw_bits"], row["bit_count"])
                except _Malformed as exc:
                    counts["malformed rows"] += 1
                    counts[REASON_COUNTERS[exc.reason]] += 1
                else:
                    decoded = (prefix, type_string, id_string)
                    counts["decoded rows"] += 1
                    prefixes[prefix] += 1
                    types[type_string] += 1
                    decoded_ids.add(id_string)
                    id_rows[id_string] += 1
                    matched = id_string in manifest_subjects
                    counts["rows matched to a manifest subject"] += matched
                    counts["rows not matched to a manifest subject"] += not matched
                    if not matched:
                        unmatched_ids.add(id_string)
                    entry = identity(prefix, type_string, id_string)
                    entry["rows"] += 1
                    entry[f"{scope}_rows"] += 1
                    entry["field_names"][name] += 1
                    entry["group_paths"][group] += 1

                typed = row["value_str"]
                typed_status = "untyped"
                if typed is None:
                    counts["rows with no typed value_str"] += 1
                else:
                    counts["rows with a typed value_str"] += 1
                    malformed = False
                    parsed = None
                    try:
                        parsed = strict_json_loads(typed)
                        malformed = not isinstance(parsed, dict)
                    except (TypeError, ValueError, RecursionError):
                        malformed = True
                    if malformed:
                        counts["rows with malformed typed JSON"] += 1
                        typed_status = "malformed"
                    elif decoded is None:
                        counts["typed rows without a decoded value"] += 1
                        typed_status = "typed_without_decoded"
                    elif _typed_matches(parsed, *decoded):
                        counts["typed values matching the decoded value"] += 1
                        typed_status = "match"
                    else:
                        counts["typed values disagreeing with the decoded value"] += 1
                        typed_status = "mismatch"
                if decoded is not None:
                    entry = identity(*decoded)
                    if typed_status == "match":
                        entry["typed_matches"] += 1
                    elif typed_status == "mismatch":
                        entry["typed_mismatches"] += 1
                    elif typed_status == "malformed":
                        entry["typed_malformed"] += 1
                    else:
                        entry["untyped"] += 1
        except InputError:
            raise
        except (OSError, ValueError) as exc:
            raise InputError(f"cannot read {path.name}: {exc}") from exc
        finally:
            rows.close()

    process_table(export / "fields.parquet", "main")
    checkpoint_path = export / "checkpoint_fields.parquet"
    if path_exists(checkpoint_path):
        if not is_file(checkpoint_path):
            raise InputError(f"checkpoint_fields.parquet is not a file: {export}")
        process_table(checkpoint_path, "checkpoint")

    counts["distinct decoded ids"] = len(decoded_ids)
    counts["decoded ids seen on more than one row"] = sum(
        count > 1 for count in id_rows.values())
    counts["distinct decoded types"] = len(types)
    counts["distinct unmatched ids"] = len(unmatched_ids)

    stray = sorted(set(counts) - set(COUNT_KEYS))
    if stray:
        raise ValueError(f"counters missing from COUNT_KEYS: {stray}")

    identity_rows = []
    for (prefix, type_string, id_string), entry in sorted(identities.items()):
        identity_rows.append({
            "prefix": prefix, "type": type_string, "id": id_string,
            "rows": entry["rows"], "main_rows": entry["main_rows"],
            "checkpoint_rows": entry["checkpoint_rows"],
            "matched_manifest_subject": entry["matched_manifest_subject"],
            "field_names": _sorted_counts(entry["field_names"]),
            "group_paths": _sorted_counts(entry["group_paths"]),
            "typed_matches": entry["typed_matches"],
            "typed_mismatches": entry["typed_mismatches"],
            "typed_malformed": entry["typed_malformed"],
            "untyped": entry["untyped"],
        })

    summary = {
        "rows": counts["rows"],
        "main_rows": counts["main rows"],
        "checkpoint_rows": counts["checkpoint rows"],
        "decoded_rows": counts["decoded rows"],
        "malformed_rows": counts["malformed rows"],
        "distinct_ids": counts["distinct decoded ids"],
        "distinct_types": counts["distinct decoded types"],
        "manifest_players": counts["manifest players"],
        "manifest_subjects": counts["distinct manifest subjects"],
        "matched_rows": counts["rows matched to a manifest subject"],
        "unmatched_rows": counts["rows not matched to a manifest subject"],
        "distinct_unmatched_ids": counts["distinct unmatched ids"],
        "duplicate_manifest_subjects": counts["manifest subjects shared by more than one player"],
        "duplicate_decoded_ids": counts["decoded ids seen on more than one row"],
        "typed_rows": counts["rows with a typed value_str"],
        "typed_matches": counts["typed values matching the decoded value"],
        "typed_mismatches": counts["typed values disagreeing with the decoded value"],
        "typed_malformed": counts["rows with malformed typed JSON"],
        "untyped_rows": counts["rows with no typed value_str"],
        "typed_without_decoded": counts["typed rows without a decoded value"],
        "prefixes": _sorted_counts(prefixes, int_key=True),
        "types": _sorted_counts(types),
        "group_paths": _sorted_counts(groups),
        "field_names": _sorted_counts(field_names),
    }
    return {
        "schema_version": SCHEMA_VERSION,
        "build": build_name,
        "identities": identity_rows,
        "summary": summary,
        "counts": {key: counts[key] for key in COUNT_KEYS},
    }


def summarize(document: dict, out: Path):
    s = document["summary"]
    yield (f"{s['rows']} row(s): {s['decoded_rows']} decoded, {s['main_rows']} main, "
           f"{s['checkpoint_rows']} checkpoint, {s['distinct_ids']} distinct id(s), "
           f"{s['matched_rows']} matched manifest subject(s), "
           f"{s['unmatched_rows']} unmatched")
    for key, value in document["counts"].items():
        yield f"  {key}: {value}"
    yield f"  prefixes: {s['prefixes']}"
    yield f"  types: {s['types']}"
    yield f"  group paths: {s['group_paths']}"
    yield f"  field names: {s['field_names']}"
    yield f"wrote {out}"


def main(argv=None) -> int:
    return run_json_cli(__doc__, build, summarize, argv, sources=[Path(__file__)])


if __name__ == "__main__":
    raise SystemExit(main())
