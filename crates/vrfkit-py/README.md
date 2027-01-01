# vrfkit-py

Read VALORANT replays in-process with standard, GIL-enabled CPython 3.11 to
3.14. The `vrfkit` import comes from a `vrfkit-py` wheel. It has no Python
runtime dependencies and does not invoke the CLI.

```python
from pathlib import Path
import vrfkit

def summarize(path: Path) -> vrfkit.EventCounts:
    verdict = vrfkit.validate(path)
    if not verdict["passed"]:
        raise ValueError(verdict["verdict"])

    def observe(event: vrfkit.GameplayEvent) -> None:
        if event.kind == "round_started":
            print(event.ordinal, event.time_ms, event.round_number)

    return vrfkit.stream_gameplay(path, observe)
```

## Read a match

`gameplay(source, *, redact_identifiers=True, max_input_bytes=MAX_INPUT_BYTES)`
returns the finalized v1 report as a dictionary. `gameplay_json` takes the
same arguments and returns the CLI-compatible JSON string ending in LF.
Both identifier settings omit account and session IDs. Use the finalized
report for kill credit, roster joins and completed rounds.

## Read a timeline

`timeline(source, *, categories="all", max_input_bytes=MAX_INPUT_BYTES)`
returns a dictionary with an enabled mask, per-category counts and events in
time order. `timeline_json` takes the same arguments and returns the public
JSON string ending in LF. Both read the main stream once and skip checkpoints.

Use `categories="gameplay,damage,melee"` to select unique category names.
The default `"all"` keeps the original 23 categories and schema version 1.
Use `"everything"` for all 34. Selecting any of the 11 extra categories
uses schema version 2. A refused category fails the read.

## Subscribe to gameplay

`stream_gameplay(source, on_event, *, max_input_bytes=MAX_INPUT_BYTES)`
calls the listener on the calling thread. The listener must return `None`.
Raising stops delivery immediately and preserves the exception object.
A non-None result raises `VrfInputError`. Treat every observation as provisional
until the read returns successfully. A malformed suffix can still fail a read.

A frozen `GameplayEvent` has a zero-based `ordinal`, an integer `time_ms` and a
snake_case `kind`. Delivery follows the main stream, including repeated writes
and backward clock steps. Checkpoints are skipped. Unused fields are `None`.

| kind | Additional fields |
| --- | --- |
| `round_started` | `round_number` |
| `character_death` | `killer`, `victim` |
| `character_ultimate_used` | `character` |
| `switch_teams` | `completed_round` |
| `round_phase_observed` | `phase` |
| `spike_planted`, `spike_defused`, `spike_exploded` | None |

An `ActorReference` holds the replay-local `net_guid`. Its `status` is `null`
for zero and `unresolved` otherwise. A `RoundPhase` retains `wire_value` and
labels the byte with `kind`. Unknown bytes keep their original value.

The frozen `EventCounts` result has `emitted`, one count per kind using the
same field names as the table, `unknown_events` for skipped native groups
and `unknown_phases` for unknown phase bytes included in delivered events.
The listener owns any event history it chooses to keep.

## Inspect evidence

- `inspect(source, *, redact_identifiers=True, max_input_bytes=MAX_INPUT_BYTES)`
  returns selected file, header and chunk metadata. `inspect_json` returns
  the same data as LF-terminated JSON. Inspection checks declared chunk
  extents without decoding their bodies. Private mode reveals friendly
  name, timestamp, header GUID, platform and unrecognized branch. Neither
  mode exposes key contents, roster, extension data or level names.
- `validate(source, *, max_input_bytes=MAX_INPUT_BYTES)` returns the CLI
  block verdict, `passed`, `exit_code` and main-stream counts. Codes 0, 1 and
  2 mean `passed`, `failed` and `no_content_blocks` respectively. Validation
  excludes event semantics and checkpoints.
- `to_vrfview_bytes(source, *, sample_hz=12, gzip=False, max_input_bytes=MAX_INPUT_BYTES)`
  returns redacted v1 JSON bytes with LF, optionally in one deterministic
  gzip member. Integer rates range from 0 to 1000. Zero keeps distinct
  timestamps. The serialized output limit is 512 MiB.
- `version()` returns the Python distribution version. `supported_builds()`
  returns 35 exact branch names, including seven China releases.
  `supported_routes()` returns names in counter order. `abi_info()` describes
  ABI 1, schema versions, API capabilities, input limit and supported builds.
  All projections are enabled, so `abi_info()["pending"]` is empty.

## Query replay columns

```python
from vrfkit.dataframes import parse_events, parse_match, parse_ticks

positions = parse_ticks("match.vrf", fields=["time_ms", "player", "x", "y"])
kills = parse_events("match.vrf", "kills")
tables = parse_match("match.vrf", sample_hz=12)
```

Use `parse_match` for multiple tables from a single read. The default
`as_format="columns"` uses Python lists. Install PyArrow, Polars or pandas
to select `"pyarrow"`, `"polars"` or `"pandas"`. With DuckDB installed,
`tables.to_duckdb()` registers views in an in-memory connection. Use
`list_tick_fields()` and `list_event_tables()` in `vrfkit.dataframes`
to discover field and table names. Replay bytes and paths use the native
reader. Decoded JSON, gzip and exported directories need `vrfkit-tools`.

## Input and failure handling

Pass `str` or `os.PathLike` for regular files. Raw `bytes` are always replay
content. Immutable bytes are borrowed, and mutable buffers and strided
memoryviews are copied in logical C order. Keep files stable until return.
Gameplay and viewer file reads can prefetch chunks with a second cursor
whose file size must match the checked handle. Event streaming uses one
handle. All operations check the 16 MiB header limit before decoding header
fields, for both files and buffers. Input limits must be positive
integers up to `MAX_INPUT_BYTES` (256 MiB). Total memory also depends on
decoded data and concurrent reads.

The binding releases the interpreter during native work and checks signals at
the boundaries and around callbacks. Long stretches without an event can
delay interruption. Catch `VrfError` for fixed SDK diagnostics, or handle
`VrfInputError`, `VrfLimitError`, `VrfUnsupportedVersionError`,
`VrfContainerError` and `VrfDecodeError` separately. Callback errors belong to
the application. Keep inputs, outputs and tracebacks private. Native panic
hooks may log before a recoverable unwind. Use process isolation when hard
resource limits or control of native diagnostics are required.

## Build and verify

Use a complete checkout, Rust 1.86.0 and Maturin 1.17.1. This standalone
workspace enables only `vrfview-gzip` on the facade. Its lock excludes Arrow,
Parquet and Zstd. Build a release wheel in a fresh virtual environment.
The following POSIX commands start at the repository root.

```sh
set -eu
root="$PWD"
work="$(mktemp -d)"
export CARGO_TARGET_DIR="$root/target/vrfkit-py"
python3 -m venv "$work/env"
. "$work/env/bin/activate"
python -m pip install -r dev/ci/sdk.txt
export RUSTFLAGS="--remap-path-prefix=$HOME=. --remap-path-prefix=$root=vrfkit"
maturin build --locked --release -i python --out "$work" --manifest-path crates/vrfkit-py/Cargo.toml
python -I -B crates/vrfkit-py/tests/audit_wheel.py "$work"/*.whl
cd "$work"
python -m pip install --no-index --no-deps ./*.whl
python -m pip check
python -I -B -W error -m unittest discover -s "$root/crates/vrfkit-py/tests"
```

Run `mypy --strict` on `tests/typing_contract.py` against the installed wheel.
Verify the ABI with `abi3audit --strict`. The packaged LICENSE and NOTICE.md
must match the root legal documents byte for byte.
