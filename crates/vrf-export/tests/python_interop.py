"""Check that pyarrow reads the Parquet files the Rust write_interop_files test
writes: row counts, column names and order, nullability and dictionary types.
Mismatches are collected, never asserted, so `python -O` checks the same."""
import os
import struct
import sys
from pathlib import Path

import pyarrow.parquet as pq
import pyarrow.types

# file -> (rows, columns in order, nullable columns, dictionary columns)
EXPECTED = {
    "fields_interop.parquet": (
        10_000,
        ["time_ms", "packet_id", "channel_index", "actor_net_guid", "object_net_guid",
         "group_path", "handle", "field_name", "compatible_checksum", "bit_count",
         "raw_bits", "value_i64", "value_f64", "value_bool", "value_str"],
        {"object_net_guid", "field_name", "compatible_checksum", "raw_bits",
         "value_i64", "value_f64", "value_bool", "value_str"},
        {"group_path", "field_name", "value_str"},
    ),
    "movement_interop.parquet": (
        50_000,
        # Appended after vel_z, not interleaved: consumers read by position.
        ["time_ms", "packet_id", "character_net_guid", "pos_x", "pos_y", "pos_z",
         "yaw", "pitch", "vel_x", "vel_y", "vel_z",
         "timestamp", "movement_state", "move_type"],
        set(),
        set(),
    ),
}


def interop_dir() -> Path:
    """Only the exact directory the Rust test wrote, never a guessed temp one:
    argv[1] is that directory (as CI passes it); VRFKIT_INTEROP_DIR is the
    root whose `interop` child holds the files."""
    if len(sys.argv) > 1:
        return Path(sys.argv[1]).resolve()
    configured = os.environ.get("VRFKIT_INTEROP_DIR")
    if configured:
        return (Path(configured) / "interop").resolve()
    sys.exit(
        "explicit interop directory required: pass the fixture directory as "
        "argv[1], or set VRFKIT_INTEROP_DIR to the root the Rust "
        "write_interop_files test wrote under"
    )


def problems_in(path: Path, rows, columns, nullable, dictionary) -> list[str]:
    # An owned reader: its handle is closed before the checks run.
    with pq.ParquetFile(path, pre_buffer=False) as source:
        table = source.read()
    found = []
    if table.num_rows != rows:
        found.append(f"{path.name}: {table.num_rows} rows, expected {rows}")
    if table.schema.names != columns:
        found.append(f"{path.name}: columns {table.schema.names}, expected {columns}")
    for field in table.schema:
        where = f"{path.name}.{field.name}"
        if field.nullable != (field.name in nullable):
            found.append(f"{where}: nullable={field.nullable}")
        if pyarrow.types.is_dictionary(field.type) != (field.name in dictionary):
            found.append(f"{where}: type {field.type}")
        if field.nullable and table.column(field.name).null_count == 0:
            found.append(f"{where}: no null survived")
    return found


def event_problems(directory: Path) -> list[str]:
    """Rust's driver::tests::event_writer_interop sends these three synthetic chunks."""
    path = directory / "events_interop.parquet"
    if not path.is_file():
        return ["missing event writer fixture"]
    with pq.ParquetFile(path, pre_buffer=False) as source:
        rows = source.read().to_pylist()
    label = "EReplayEventGroup::CharacterDeath"
    raw = struct.pack("<IIII", 8, 17, 29, len(label) + 1) + label.encode("ascii") + b"\0" + struct.pack("<f", 1.5)
    expected = []
    for group in ("characterDeath", "unknown", "roundStarted"):
        known = group == "characterDeath"
        expected.append(dict(id="synthetic", group=group, metadata="metadata", time1=1500, time2=1510,
                             payload_size=len(raw), raw_payload=raw,
                             word0=17 if known else None, word1=29 if known else None,
                             payload_tag=8 if known else None, payload_name=label if known else None,
                             payload_seconds=1.5 if known else None))
    return [] if rows == expected else ["event rows differ from their wire values and nulls"]


def main() -> int:
    directory = interop_dir()
    print(f"Interop dir: {directory}")
    if not all((directory / name).exists() for name in EXPECTED):
        print("ERROR: Interop parquet files not found. Run `cargo test -p vrf-export` first.")
        return 1
    problems = [p for name, expected in EXPECTED.items()
                for p in problems_in(directory / name, *expected)]
    driver_events = "--driver-events" in sys.argv[2:]
    if driver_events:
        problems.extend(event_problems(directory))
    for problem in problems:
        print(f"FAIL {problem}")
    print(f"{len(problems)} problem(s) in {len(EXPECTED) + driver_events} files")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
