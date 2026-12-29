"""Read native Parquet independently, including complete public JSONL round trips."""

from __future__ import annotations

import argparse
import json
import struct
import subprocess
import sys
from collections import Counter
from collections.abc import Iterable, Iterator
from pathlib import Path
from typing import Any

from vrfkit_tools.ops.smoke import (
    MAIN_TABLES,
    ROOT,
    SAVED_TABLES,
    _count,
    _object,
    sha256_file,
)

Row = dict[str, Any]
Spec = tuple[str, str, int | None]
_TYPED = {"Bool": "value_bool", "Float": "value_f64", "Double": "value_f64", "FName": "value_str",
          "ObjectNetGuid": "value_i64", "Int32": "value_i64", "UInt32": "value_i64",
          "Byte": "value_i64", "EnumByte": "value_i64"}


def public_specs() -> dict[Spec, str]:
    """The sixteen public checks cover six wire encodings, with scoped checksums."""
    state = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
    game = "/Game/GameModes/Bomb/BombGameState.BombGameState_C"
    gun = "/Game/Equippables/Guns/Sidearms/BasePistol/BasePistol.BasePistol_C_ClassNetCache"
    shooter = "/Script/ShooterGame."
    inventory = shooter + "AresInventory"
    command = "MulticastPlayContinuousEffectFromClient."
    specs: dict[Spec, str] = {
        (f"/Game/Characters/{agent}/{agent}_PC.{agent}_PC_C", "ReplayLastTransformUpdateTimeStamp", None): "Float"
        for agent in ("Deadeye", "Gumshoe", "Thorne")
    }
    specs.update({(state, field, None): "Bool" for field in (
        "bFadeCrosshairWithFiringError", "bShowMinError", "bShowSpectatedPlayerCrosshair",
        "bUsePrimaryCrosshairForADS",
    )})
    specs.update({
        (shooter + "EquippableStateMachineComponent", "TransitionContext", None): "ObjectNetGuid",
        (inventory, "CorrectionIndex", 3198546915): "Int32",
        (inventory, "LastSeenClientCorrectionIndex", 1076231069): "Int32",
        (shooter + "AresEquippableDataTracker", "OriginalBuyerTeam", 255019476): "FName",
        (gun, command + "EffectManagerComponent", 1051633025): "ObjectNetGuid",
        (gun, command + "AllianceFilter", 2270825073): "EnumByte",
        (shooter + "ForceModuleManagerComponent_ClassNetCache",
         "NetMulticastRemoveForceModule.ModuleType", 3263282135): "EnumByte",
        (game, "CurrentLossStreak", 1863385026): "Int32",
        (game, "LossStreakTeam", 22256526): "ObjectNetGuid",
    })
    return specs


def _packed(data: bytes) -> int:
    if not 1 <= len(data) <= 5 or data[-1] & 1 or any(b & 1 == 0 for b in data[:-1]):
        raise ValueError("invalid packed u32")
    value = sum((byte >> 1) << (index * 7) for index, byte in enumerate(data))
    if value >= 2**32:
        raise ValueError("packed u32 overflow")
    return value


def decode(kind: str, data: bytes, bits: int) -> int | float | str | bool:
    if (not isinstance(data, bytes) or type(bits) is not int or not 0 < bits <= 16384
            or len(data) != (bits + 7) // 8 or int.from_bytes(data, "little") >> bits):
        raise ValueError("invalid field width or high bits")
    if kind == "Bool" and bits == 1:
        return bool(data[0])
    if kind == "EnumByte" and bits <= 8:
        return data[0]
    if kind == "ObjectNetGuid" and bits % 8 == 0:
        return _packed(data)
    if kind == "FName" and bits % 8 == 1:
        body = (int.from_bytes(data, "little") >> 1).to_bytes(bits // 8, "little")
        if data[0] & 1:
            return str(_packed(body))
        if len(body) < 8:
            raise ValueError("short name")
        length, = struct.unpack_from("<i", body)
        number, = struct.unpack_from("<i", body, len(body) - 4)
        width = 2 if length < 0 else 1
        raw = body[4:-4]
        if number < 0 or len(raw) != abs(length) * width or (length and not raw.endswith(bytes(width))):
            raise ValueError("invalid name")
        name = raw[:-width].decode("utf-16-le" if width == 2 else "utf-8")
        return f"{name}_{number - 1}" if number else name
    fmt = {"Int32": "<i", "UInt32": "<I", "Float": "<f", "Double": "<d", "Byte": "<B"}.get(kind)
    if fmt and bits == struct.calcsize(fmt) * 8:
        return struct.unpack(fmt, data)[0]
    raise ValueError("unsupported wire encoding or width")


def compare_typed(rows: Iterable[Row], specs: dict[Spec, str]) -> Counter[Spec]:
    compared: Counter[Spec] = Counter()
    for row in rows:
        pair = row["group_path"], row["field_name"]
        key = (*pair, row["compatible_checksum"])
        if key not in specs:
            key = (*pair, None)
        if key not in specs:
            continue
        _u32(row["handle"])
        if row["compatible_checksum"] is not None:
            _u32(row["compatible_checksum"])
        kind = specs[key]
        expected = decode(kind, row["raw_bits"], row["bit_count"])
        column = _TYPED[kind]
        if (type(row[column]) is not type(expected) or row[column] != expected
                or any(row[c] is not None for c in set(_TYPED.values()) - {column})):
            raise ValueError("typed overlay differs from raw bits")
        compared[key] += 1
    return compared


def _evidence(folder: Path, selection: Path | None) -> list[int]:
    if selection is not None:
        # User selections may include all supported wire types and scoped RPC
        # declarations. Keep that language in the package's evidence reader.
        from vrfkit_tools.parquet.validate_type_evidence import (
            load_specifications,
            validate,
        )

        report = validate(folder, load_specifications(selection), compare_typed=True)
        if (_count(report, "failure_count") or _count(report, "typed_mismatch_count")
                or _count(report, "parquet_files") != 2):
            raise ValueError("invalid selected field evidence")
        fields = report["fields"]
        names = sorted(set(fields) | set(report["missing"]))
        return [_count(fields[key], "rows") if key in fields else 0 for key in names]
    # Independently compare all six encodings represented by the public set.
    specs = public_specs()
    observed: Counter[Spec] = Counter()
    columns = ["group_path", "field_name", "handle", "compatible_checksum", "raw_bits", "bit_count",
               *sorted(set(_TYPED.values()))]
    for table in ("fields", "checkpoint_fields"):
        observed.update(compare_typed(_rows(folder / (table + ".parquet"), columns), specs))
    return [observed[key] for key in specs]


def _u32(n: Any) -> int:
    if type(n) is not int or not 0 <= n < 2**32:
        raise ValueError("invalid u32")
    return n


def compare_guids(main: Iterable[Row], saved: Iterable[Row], *, strict: bool) -> Counter[str]:
    """Resolve indices only against preceding literals in the same checkpoint."""
    guids = {}
    for row in main:
        key = _u32(row["net_guid"])
        outer = row["outer_net_guid"]
        if key in guids or not isinstance(row["path"], str) or outer is not None and not _u32(outer):
            raise ValueError("ambiguous main GUID")
        guids[key] = (row["path"], outer)
    totals: Counter[str] = Counter()
    literals: list[tuple[str, int, int]] = []
    previous, ordinal = -1, 0
    for row in saved:
        checkpoint = _u32(row["checkpoint_index"])
        if checkpoint > previous:
            previous, ordinal = checkpoint, 0
            literals.clear()
        if previous != checkpoint or _u32(row["ordinal"]) != ordinal:
            raise ValueError("checkpoint ordinal error")
        ordinal += 1
        key, outer = _u32(row["net_guid"]), _u32(row["outer_net_guid"])
        value, index = row["literal_path"], row["name_index"]
        if row["path_is_string"] is True and type(value) is str and index is None:
            literals.append((value, key, outer))
            kind = "literal"
        elif row["path_is_string"] is False and value is None and _u32(index) < len(literals):
            value, donor, origin = literals[index]
            kind = "indexed"
        else:
            raise ValueError("malformed checkpoint GUID entry")
        if key not in guids:
            totals[kind + "_unjoined"] += 1
            continue
        expected, parent = guids[key]
        if (outer or None) != parent:
            raise ValueError("checkpoint outer mismatch")
        if value != expected:
            if (strict or kind != "indexed" or not outer or not origin or origin == outer
                    or guids.get(donor) != (value, origin) or not value.isascii() or not expected.isascii()
                    or not value.isidentifier() or value.lower() != expected.lower()):
                raise ValueError("checkpoint path mismatch")
            totals["indexed_case_alias"] += 1
        totals[kind + "_joined"] += 1
    if not totals["indexed_joined"]:
        raise ValueError("no indexed GUID evidence")
    return totals


def _rows(table: Path, columns: list[str] | None = None) -> Iterator[Row]:
    import pyarrow.parquet as pq

    with pq.ParquetFile(table, pre_buffer=False) as parquet:
        for batch in parquet.iter_batches(batch_size=8192, columns=columns, use_threads=False):
            batch.validate(full=True)
            yield from batch.to_pylist()


def _counts(quality: Row) -> dict[str, int]:
    sink = quality["sink"]
    totals = {
        "fields": _count(sink, "fields_emitted"),
        "actors": _count(sink, "sink_actor_opens") + _count(sink, "sink_actor_closes"),
        "net_guids": _count(quality, "net_guid_rows"), "events": _count(quality, "event_rows"),
        "movement": _count(quality, "movement_rows"), "partials": _count(quality, "partial_rows"),
    }
    if quality["checkpoints_enabled"]:
        saved = quality["checkpoints"]
        totals["partials"] += _count(saved, "checkpoint_partial_rows")
        totals["checkpoint_fields"] = _count(saved["sink"], "fields_emitted")
        for table, label in zip(SAVED_TABLES[1:], ("actor", "net_guid", "block", "guid_entry",
                                                   "export_group", "export_field"), strict=True):
            totals[table] = _count(saved, f"checkpoint_{label}_rows_written")
        for key, parsed in (("guid_entries", "guid_entries"), ("export_groups", "group_records"),
                            ("export_fields", "exported_fields")):
            if totals["checkpoint_" + key] != _count(saved, "checkpoint_" + parsed):
                raise ValueError("checkpoint row loss")
    return totals


def _tables(directory: Path, *, compare_main: bool) -> dict[str, int]:
    import pyarrow.parquet as pq

    folder = directory / "export"
    totals = _counts(_object((folder / "manifest.json").read_bytes())["quality"])
    main = directory / "main"
    expected = _counts(_object((main / "manifest.json").read_bytes())["quality"]) if compare_main else {}
    for table in (*MAIN_TABLES, *SAVED_TABLES):
        name = table + ".parquet"
        with pq.ParquetFile(folder / name, pre_buffer=False) as saved:
            if saved.metadata.num_rows != totals[table] or not saved.schema_arrow.names:
                raise ValueError("Parquet and manifest disagree")
            rows = 0
            for batch in saved.iter_batches(batch_size=65536, use_threads=False):
                batch.validate(full=True)
                rows += batch.num_rows
            if rows != totals[table]:
                raise ValueError("incomplete Parquet data")
            if not compare_main or table not in MAIN_TABLES:
                continue
            with pq.ParquetFile(main / name, pre_buffer=False) as plain:
                if (plain.metadata.num_rows != expected[table] or not plain.schema_arrow.equals(saved.schema_arrow)
                        or expected[table] > totals[table] or table != "partials" and expected[table] != totals[table]):
                    raise ValueError("checkpoint mode changed a main table")
                batches = saved.iter_batches(batch_size=65536, use_threads=False)
                for batch in plain.iter_batches(batch_size=65536, use_threads=False):
                    batch.validate(full=True)
                    peer = next(batches, None)
                    if peer is None or not batch.equals(peer.slice(0, batch.num_rows)):
                        raise ValueError("checkpoint mode changed main rows")
    return totals


def _tools(directory: Path) -> None:
    main, saved = directory / "main", directory / "export"
    stream = directory / "events.jsonl"
    cmd = [sys.executable, "-B", "-W", "error", "-m", "vrfkit_tools"]
    checks: tuple[list[str | Path], ...] = (
        ["review", directory / "viewer.json", "--round-trip"],
        ["review", saved, "--check-exports", main, "--round-trip"],
        ["jsonl", main, "--table", "events", "--out", stream],
    )
    for args in checks:
        subprocess.run([*cmd, *args], cwd=ROOT, check=True, capture_output=True, timeout=600)
    with stream.open("rb") as source:
        schema = _object(next(source))
        if (schema["format"] != "vrfkit.parquet-jsonl" or schema["type"] != "schema"
                or schema["table"] != "events.parquet" or schema["version"] != 1):
            raise ValueError("invalid JSONL schema")
        count = 0
        for line, row in zip(source, _rows(main / "events.parquet"), strict=True):
            obj = _object(line)
            expected = {key: value.hex() if isinstance(value, bytes) else value for key, value in row.items()}
            if (obj["type"] != "row" or obj["values"] != expected
                    or list(expected) != [c["name"] for c in schema["columns"]]):
                raise ValueError("JSONL round trip mismatch")
            count += 1
        if _count(schema, "rows") != count:
            raise ValueError("incomplete JSONL stream")


def verify(directory: Path, *, strict: bool, evidence: Path | None, public: bool = False) -> dict[str, int]:
    folder = directory / "export"
    sources = (folder, directory / "main") if public else (folder,)
    if public and not (directory / "viewer.json").is_file():
        raise ValueError("missing viewer output")
    before = {p: sha256_file(p) for root in sources for p in root.iterdir()}
    totals = _tables(directory, compare_main=public)
    counts = compare_guids(
        _rows(folder / "net_guids.parquet", ["net_guid", "path", "outer_net_guid"]),
        _rows(folder / "checkpoint_guid_entries.parquet", [
            "checkpoint_index", "ordinal", "net_guid", "outer_net_guid", "literal_path",
            "name_index", "path_is_string",
        ]), strict=strict,
    )
    observed = _evidence(folder, evidence)
    if not any(observed):
        raise ValueError("no typed field observations")
    counts["indexed_case_alias"] = counts.get("indexed_case_alias", 0)
    counts.update({f"table_{table}_rows": rows for table, rows in totals.items()})
    counts.update({f"evidence_{index}_rows": rows for index, rows in enumerate(observed)})
    counts["typed_values_compared"] = sum(observed)
    if evidence is None:
        counts["evidence_mask"] = sum(1 << index for index, value in enumerate(observed) if value)
    if public:
        _tools(directory)
    if before != {p: sha256_file(p) for root in sources for p in root.iterdir()}:
        raise ValueError("verification changed the native export")
    return dict(counts)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("directory", type=Path)
    parser.add_argument("--public", action="store_true")
    parser.add_argument("--strict-guid-case", action="store_true")
    parser.add_argument("--evidence", type=Path)
    args = parser.parse_args()
    print(json.dumps(verify(args.directory, strict=args.strict_guid_case, evidence=args.evidence, public=args.public)))
