# vrfkit-py

Read VALORANT replays in process from standard CPython 3.11 through 3.14 with the GIL.
The wheel contains the Rust reader. It needs no CLI, temporary export directory,
PyArrow, NumPy or Python runtime dependencies.

```python
from pathlib import Path
import vrfkit


def summarize(replay: Path) -> tuple[dict, bytes]:
    metadata = vrfkit.inspect(replay)
    payload = vrfkit.to_vrfview_bytes(replay, sample_hz=12, gzip=True)
    return metadata, payload
```

## API

All replay functions take a positional or keyword `source`. Other arguments
are keyword-only. Pass `bytes` for encoded content, including when the bytes
look like a path. A `bytearray` or `memoryview` is copied in logical C order
before releasing the GIL. Strings and `os.PathLike` values identify regular
files. Keep files and buffers stable during each call.

* `to_vrfview_bytes(source, *, sample_hz=12, gzip=False, max_input_bytes=...)`
  returns redacted vrfview v1 UTF-8 bytes with a final LF. Rates are integers
  from 0 through 1000. Zero keeps every distinct eligible timestamp. Gzip
  produces a single deterministic member with zero modification time. This
  is the native main-stream projection. Check its layer availability before
  drawing conclusions about absent events.
* `gameplay_json(source, *, redact_identifiers=True, max_input_bytes=...)`
  returns the newline-terminated gameplay v1 CLI report as a string.
  `gameplay(...)` returns a dictionary. The CLI report always omits account
  subjects and session identifiers. Passing `False` keeps that behavior.
  Local numeric object references, reward names and ceremonies remain.
* `inspect_json(source, *, redact_identifiers=True, max_input_bytes=...)`
  returns a newline-terminated JSON string. `inspect(...)` returns a dictionary.
  Inspection reads the preamble and checks all chunk extents, skipping payloads.
  It projects the CLI metadata onto file size, replay info, network versions
  and checksum, replay version, trailing byte count, game-data lengths and
  chunk counts. The default nulls friendly name, timestamp, session GUID,
  platform and unregistered branches. Passing `False` reveals these values.
  Neither mode returns custom-version tables, level names, build settings,
  extension bytes, key contents or game-specific text. Treat private mode as
  sensitive. Redacted output can still reveal recognizable behavior.
* `validate(source, *, max_input_bytes=...)` returns a dictionary with
  `passed`, `verdict` (`passed`, `failed`, `no_content_blocks`), `exit_code`
  (0, 1, 2 respectively) and main-stream counts. The reader applies the CLI
  block verdict and skips checkpoints. Validation does not certify all
  decoded values or gameplay coverage.
* `version()` returns the distribution version. `supported_routes()` lists
  Rust wire route names in counter order. `abi_info()` returns the binding
  API level, ABI, capabilities, supported build branches and schema versions.

### Limits and failures

`max_input_bytes` defaults to `MAX_INPUT_BYTES` (256 MiB). Supply a positive
integer up to this ceiling to restrict it further. Paths used for decoding
are buffered from one checked file handle. Immutable bytes are borrowed.
Viewer output is capped at 512 MiB. These limits do not bound total memory.
Large decoded histories and concurrent calls can consume considerably more.

Catch `VrfError` or one of its subclasses. `VrfInputError` covers invalid
options, paths and empty inputs. `VrfContainerError` is malformed framing,
`VrfUnsupportedVersionError` an unsupported version or build,
`VrfLimitError` a resource refusal and `VrfDecodeError` a reader, evidence
or processing failure. Error messages omit paths and parser details.
Treat all input, output and debug traces as private.

Each call has independent state. The extension releases the GIL during
file I/O, parsing, formatting and compression. It checks Python signals on
entry and return. A signal may wait for the native call to finish.
Recoverable Rust unwinds map to fixed errors. A host Rust panic hook may
write diagnostics before unwinding. The SDK leaves hooks and streams alone.
Use a separate process for untrusted inputs, hard deadlines, memory isolation
or strict control over native diagnostics. Allocator aborts and stack
exhaustion cannot be caught.

## Build and test

Build a wheel from a complete repository checkout with Rust 1.86 and
Maturin 1.17.1. The binding has its own workspace and lock. The parent
workspace must exclude `crates/vrfkit-py` from its `crates/*` glob for parent
Cargo commands. Keep the local sibling crates and vendored codec in place.

```sh
cargo +1.86.0 fmt --manifest-path crates/vrfkit-py/Cargo.toml --check
cargo +1.86.0 clippy --manifest-path crates/vrfkit-py/Cargo.toml --all-targets -- -D warnings
RUSTFLAGS="--remap-path-prefix=$HOME=. --remap-path-prefix=$PWD=vrfkit" \
  maturin build --release --locked --manifest-path crates/vrfkit-py/Cargo.toml \
  -i python3.11 --out "$WHEEL_DIR"
python -I crates/vrfkit-py/tests/audit_wheel.py "$WHEEL_DIR"/*.whl
python -m pip install --no-deps "$WHEEL_DIR"/*.whl
python -I -m unittest discover -s crates/vrfkit-py/tests -v
```

Use an empty wheel directory and a fresh environment. Verify each target
wheel for ABI symbols, build paths, dependencies and notices before sharing.
The binding enables only the core `vrfview-gzip` feature. This supplies viewer
JSON and gzip without Arrow, Parquet or Zstd. Source distributions and free-threaded Python
are outside the supported build matrix.

Apache-2.0. See LICENSE and NOTICE.md for attribution and third-party terms.

See [the integration contract](INTEGRATION_CONTRACT.md) for the parent
workspace exclusion, wheel matrix and opt-in packer contract. For a private
Linux comparison against a matched release binary set `VRFKIT_CLI` and
`VRFKIT_ARCHIVE`, then run the installed-wheel interpreter on
`benchmarks/corpus.py`. The harness checks allowlisted inspection for every
input and uses the upper median by size per branch for all projections.
It emits wall milliseconds and Linux peak RSS in KiB for each backend.
CLI timing includes launch and stdout capture. Its RSS is the child high-water
mark. SDK timing starts after import and any preload of the bytes input.
SDK RSS includes the interpreter and live input. Each sample uses a fresh
process. Comparisons and decompression checks happen outside those timings.

For an exhaustive comparison run `python -B crates/vrfkit-py/benchmarks/verify_all.py`
from a trusted checkout with the same environment variables. This adds
validation, gameplay and uncompressed viewer comparisons on every input.
