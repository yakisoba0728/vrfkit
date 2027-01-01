# Language bindings

Use the [Rust API](RUST_API.md) for direct access to records and
[opt-in gameplay histories](HISTORIES.md). A successful API call can
return a failed [validation verdict](USAGE.md#validate). Check the
framing verdict separately from gameplay coverage.

| Client | Gameplay result | Validation check |
| --- | --- | --- |
| [Python SDK](#python-sdk) | Gameplay v1 as a dictionary or JSON, or typed callbacks | Inspect `validate(source)["verdict"]` |
| [Browser worker](#browser-worker) | Redacted gameplay v1 JSON | Parse `validate_vrf_json` and check `verdict` |
| [C and C++](#c-abi) | Compact JSON in an owned buffer | Check the status, then `block_verdict` |
| [Node.js](#nodejs) | Gameplay v1 JSON | Check `passed` on the validation result |
| [Go](#go) and [.NET](#net) | A copy of the compact C report | Check for call errors, then `block_verdict` |

## Python SDK

Build `vrfkit-py` from the checkout inside an active virtual environment
with CPython 3.11–3.14. The binding uses PyO3 0.29.3, maturin 1.17.1,
`abi3-py311` and the extension `vrfkit._native`. Import the public
`vrfkit` module. The SDK requests only `vrfview-gzip`. The independent
`vrfkit_tools` package analyzes resulting documents and exports.

```sh
python -m pip install ./crates/vrfkit-py
```

```python
import vrfkit

assert vrfkit.abi_info()["binding_api"] == 1
path = "match.vrf"
report = vrfkit.gameplay(path)
print(report["coverage"]["block_verdict"])
counts = vrfkit.stream_gameplay(path, print)
viewer = vrfkit.to_vrfview_bytes(path, sample_hz=12, gzip=True)
```

### SDK signatures

These are functions of `vrfkit`. Names after `*` are keyword-only.

| Call | Return type |
| --- | --- |
| `version()` | `str` |
| `abi_info()` | `dict[str, Any]` |
| `supported_builds()` | `tuple[str, ...]` |
| `supported_routes()` | `tuple[str, ...]` |
| `inspect(source, *, redact_identifiers=True, max_input_bytes=MAX_INPUT_BYTES)` | `dict[str, Any]` |
| `inspect_json(source, *, redact_identifiers=True, max_input_bytes=MAX_INPUT_BYTES)` | `str` |
| `validate(source, *, max_input_bytes=MAX_INPUT_BYTES)` | `dict[str, Any]` |
| `gameplay(source, *, redact_identifiers=True, max_input_bytes=MAX_INPUT_BYTES)` | `dict[str, Any]` |
| `gameplay_json(source, *, redact_identifiers=True, max_input_bytes=MAX_INPUT_BYTES)` | `str` |
| `timeline(source, *, categories='all', max_input_bytes=MAX_INPUT_BYTES)` | `dict[str, Any]` |
| `timeline_json(source, *, categories='all', max_input_bytes=MAX_INPUT_BYTES)` | `str` |
| `stream_gameplay(source, on_event, *, max_input_bytes=MAX_INPUT_BYTES)` | `EventCounts` |
| `to_vrfview_bytes(source, *, sample_hz=12, gzip=False, max_input_bytes=MAX_INPUT_BYTES)` | `bytes` |

Pass a regular local file as `str` or `os.PathLike`, or supply replay data
as `bytes`, `bytearray` or `memoryview`. Bare `bytes` always means data.
Mutable buffers and views are copied. Keep the file stable until the
call returns. Gameplay and viewer reads can prefetch chunks through a
second cursor whose file size must match the first. Streaming uses one
handle. Memory use also depends on the decoded data and the output.
Use a positive integer no larger than `vrfkit.MAX_INPUT_BYTES` (256 MiB)
for the input limit. Empty inputs fail. Viewer output is limited to
512 MiB, including LF or the gzip member.
Boolean options require booleans and `sample_hz` requires an integer 0–1000.

By default, `inspect` and `inspect_json` return the exact registered
`header.replay_version.branch` or `null` for an unknown branch. The browser
worker applies the same rule. The CLI can retain unknown labels, while
redacted Node and C reports always return `null` for the branch. See
[redacted inspection by API](USAGE.md#redacted-inspection-by-api).
Disabling inspection redaction can expose private metadata. Gameplay
omits direct identifiers in either mode. Check `validate(source)["verdict"]`
and `["exit_code"]` even when no exception was raised. The gameplay
document instead puts its verdict in `coverage.block_verdict`.

`version()` returns the Python distribution version, also available as
`vrfkit.__version__`. `abi_info()` reports the binding API, supported
builds and capabilities. `supported_builds()` returns the 35 exact branch
names accepted by the transform registry.
`supported_routes()` lists known decoder routes. Coverage depends on the
specific build and stream.

`on_event` has type `Callable[[GameplayEvent], None]`. Frozen events carry
a snake_case `kind`, zero-based `ordinal`, `time_ms` and optional details
such as an `ActorReference` or `RoundPhase`. For actor references,
`net_guid` zero has status `null`. Other references have status
`unresolved`. For phases, `wire_value` preserves the byte even when
`kind` is `unknown`. The decoder releases the interpreter between
callbacks and signal checks. Returning anything other than `None` raises
`VrfInputError`. Raising in the callback stops delivery immediately and
preserves the original exception. The final `EventCounts` includes `emitted`, one count per kind,
`unknown_events` and `unknown_phases`.

Catch `VrfError` for SDK failures. More specific exceptions include
`VrfInputError`, `VrfLimitError`, `VrfContainerError`, `VrfDecodeError`
and `VrfUnsupportedVersionError`. Handle application callback exceptions
separately. Avoid exposing exception contents in shared logs.

### DataFrames

Import `vrfkit.dataframes` from the SDK to read a local file or an
in-memory replay. Each call below stands alone. Use `parse_match` when
you need several tables from the same read.

```python
from vrfkit.dataframes import parse_events, parse_match, parse_ticks

ticks = parse_ticks("match.vrf", fields=["time_ms", "player", "x", "y"], sample_hz=12)
kills = parse_events("match.vrf", "kills")
tables = parse_match("match.vrf", sample_hz=12)
```

The default `as_format="columns"` returns Python lists by field. Use
`list_tick_fields()` and `list_event_tables()` to discover available
names. Install the corresponding optional library for `"pyarrow"`,
`"polars"` or `"pandas"`. With DuckDB installed, `tables.to_duckdb()`
registers views in a new in-memory connection. Close it when finished.
`MatchFrames` also provides `to_columns()`, `to_pyarrow()`,
`to_polars()` and `to_pandas()`. Missing measurements are null.

The independent `vrfkit_tools.dataframes` module also reads gameplay v1
and vrfview v1 documents, JSON or gzip files and Parquet directories.
Install PyArrow for Parquet input. For a replay path, its keyword-only
`backend="auto"` selects the native SDK when available. If the SDK is
absent, it uses the local CLI. Set `backend="native"` or `backend="cli"`
to require a specific decoder. Replay bytes require the SDK.

The CLI first requests a viewer bundle. Only missing roster or movement
evidence triggers one retry with gameplay JSON. Both calls share a
120-second deadline. Each has a 512 MiB output limit and a 64 KiB
diagnostic limit. Gameplay reports can omit starts and Spike events
outside played rounds, as well as movement and shots. Check the actual
projection before comparing counts across backends.

```python
from vrfkit_tools.dataframes import ReplayData

replay = ReplayData("match.vrf", backend="auto")
frames = replay.parse_match()
print(frames.provenance.backend, frames.provenance.projection)
print(frames.provenance.omitted_evidence)
times = replay.parse_ticks(["time_ms", "player"])
```

`ReplayData` caches the first full match read. Later event selections
and tick selections at the same sample rate reuse it. A different rate
requires a new read. Round intervals include their start and exclude
their end. Keep the one-based viewer `round_number` separate from the
optional `source_number` declared by the replay.

## Browser worker

Use the private `@vrfkit/browser` ABI 1 ES module in a fresh dedicated
worker. Build from the checkout root so Cargo applies the
`--max-memory=268435456` linker setting. Install Binaryen 123 (`wasm-opt`),
Node 26 and Python 3.11+ alongside the Rust toolchain and its standard
library notices. Set `OUT` to a private directory outside a clean checkout.
The package directory, archive and checksum must all be new.

```sh
rustup target add --toolchain 1.86.0 wasm32-unknown-unknown
cargo +stable install --locked --version 0.2.126 wasm-bindgen-cli
python3 -B -S crates/vrfkit-wasm/build.py --out-dir "${OUT:?set OUT first}/pkg"
```

The [package builder](https://github.com/yakisoba0728/vrfkit/blob/main/crates/vrfkit-wasm/WASM_CONTRACT.md#verification-and-packaging)
checks the optimized binding in a worker against native output. Use
`--boundary-only` in place of `--out-dir ...` to test without retaining
the package. Serve `vrfkit_wasm.js` beside `vrfkit_wasm_bg.wasm` with MIME
type `application/wasm` for the Wasm file. In your bundler, map the
[quick start](../README.md#five-quick-starts) package import to the JS
entry point. The default `init()` loads the adjacent
asset. For direct browser modules, save the worker below beside the assets.
It passes an explicit same-origin response to the initializer.

Admit one local file of 1 byte through 256 MiB without outer compression.
Request confirmation at 48 MiB or more. Only then start the worker with
`{ type: "module" }` and call `worker.postMessage(file.slice())` to send
an immutable Blob without the filename.

```js
import init, { abi_version, convert_vrf_to_vrfview_json } from "./vrfkit_wasm.js";

self.onmessage = async ({ data: blob }) => {
  self.onmessage = null;
  try {
    if (!(blob instanceof Blob) || blob instanceof File) throw 1;
    const size = blob.size;
    if (!Number.isSafeInteger(size) || size < 1 || size > 256 * 1024 * 1024) throw 1;
    const url = new URL("./vrfkit_wasm_bg.wasm", import.meta.url);
    const response = await fetch(url, { mode: "same-origin" });
    if (!response.ok) throw 0;
    const { memory } = await init({ module_or_path: response });
    if (abi_version() !== 1) throw new Error("ABI mismatch");
    const reader = new FileReaderSync();
    const readAt = (offset, length) =>
      new Uint8Array(reader.readAsArrayBuffer(blob.slice(offset, offset + length)));
    const progress = (phase, done, total) => { self.postMessage({ phase, done, total }); };
    const json = convert_vrf_to_vrfview_json(size, readAt, progress, true);
    if (memory.buffer.byteLength >= 240 * 1024 * 1024) throw 10;
    self.postMessage({ json }, [json.buffer]);
  } catch (error) {
    const code = Number.isInteger(error) && error >= 1 && error <= 15 ? error : 0;
    self.postMessage({ code });
  } finally {
    self.close();
  }
};
```

The named exports and callbacks have these TypeScript signatures.

```text
export function abi_version(): number;
export type ReadAt = (offset: number, length: number) => Uint8Array;
export type Progress = (phase: 1 | 2 | 3, done: number, total: number) => void;
export function convert_vrf_to_vrfview_json(
    fileBytes: number, readAt: ReadAt, progress: Progress, redact?: true
): Uint8Array;
export function inspect_vrf_json(fileBytes: number, readAt: ReadAt, redact?: true): string;
export function validate_vrf_json(fileBytes: number, readAt: ReadAt, progress?: Progress, redact?: true): string;
export function gameplay_vrf_json(fileBytes: number, readAt: ReadAt, progress?: Progress, redact?: true): string;
```

The three report functions return redacted JSON strings. Use `JSON.parse`.
Inspection reads the physical container and retains registered regional
branch names. Unknown names become null with `supported: false`.
Validation returns a verdict and `exit_code` even when validation fails.
Gameplay returns the native gameplay v1 document with a final LF.
Validation and gameplay each read the main stream once. Their optional
progress callback receives phases 1 and 3. Gameplay allows up to 65,536
combined custody, death, kill observation and reward rows.

Conversion is synchronous. Omit the final argument or pass primitive
`true` or `undefined`. All other values fail before I/O. Each read must
synchronously return an exact, fresh, zero-offset `Uint8Array` covering a
fixed, unshared buffer disjoint from module memory. Never return a Promise
or a view into Wasm.
Read windows are at most 256 KiB. Two passes over the same Blob can seek
backward or skip ranges.

Progress returns `undefined`. Phases 1 (evidence) and 2 (movement) run
from 0 through the input length. Phase 3 (assembly) sends `(3, 0, 0)`.
The host cancels by terminating the worker. Discard stale jobs and traps.
On success, terminate the decoder and validate the transferred bytes and
redacted provenance against the trusted `browser-policy.json` before
replacing the current view. The result is independent of module memory,
12 Hz, main only and uncompressed. Append one LF for native plain JSON
byte comparison. Do not interpret catalog strings as network locations.

| Bound | Limit |
| --- | --- |
| Input and independent result | 256 MiB and 48 MiB |
| Linear memory | Refusal at 3,840 pages (240 MiB), maximum 4,096 pages (256 MiB). Budget separately for JS and the Blob. A `WeakSet` detects reused buffers without retaining released windows. |
| Movement | Future minima per 256 moves, at most 8,192 pending, 384,000 retained samples |
| Viewer projection | 64 players, 256 rounds, 4,096 mapped resets, 128,000 states, 131,072 events and 16,384 loadouts |
| Per pass | 1 MiB header, 65,536 following chunks, 32 MiB per ReplayData body and plain chunk, 512 MiB total plain data, 1 MiB per event payload, 16 MiB total event payloads |

Numeric failures are 1 input size, 2 read, 3 container, 4 version,
5 encrypted, 6 decode, 7 roster, 8 movement, 9 timing, 10 budget,
11 ordering limit, 12 output limit, 13 privacy, 14 callback and
15 serialization. The example maps unexpected errors to a host-only 0.
Keep the previous view on failure. Never display raw exception text.

## C ABI

ABI 1 is a standalone C library with a C11 header usable from C++17.
Build it with the command below. Include `crates/vrfkit-ffi/include` and
link the matching target library. For example, save the client as
`client.c` and use this Linux shared-library build from the source root.

```sh
cargo +1.86.0 build --locked --release --manifest-path crates/vrfkit-ffi/Cargo.toml
libdir="${CARGO_TARGET_DIR:-crates/vrfkit-ffi/target}/release"
cc -std=c11 -Wall -Wextra -Icrates/vrfkit-ffi/include client.c -L"$libdir" -lvrfkit_ffi -o client
LD_LIBRARY_PATH="$libdir" ./client
```

```c
#include <stdio.h>
#include "vrfkit.h"

int main(void) {
    const char *path = "match.vrf";
    if (vrfkit_abi_version() != VRFKIT_ABI_VERSION) return 1;
    VrfkitBuffer out = {NULL, 0};
    VrfkitStatus status = vrfkit_gameplay_path(path, &out);
    if (status != VRFKIT_STATUS_OK) {
        fprintf(stderr, "%s\n", vrfkit_status_message(status));
        return 1;
    }
    int failed = fwrite(out.ptr, 1, out.len, stdout) != out.len;
    vrfkit_buffer_free(out);
    return failed || fflush(stdout) == EOF;
}
```

### C prototypes

Install [`vrfkit.h`](https://github.com/yakisoba0728/vrfkit/blob/main/crates/vrfkit-ffi/include/vrfkit.h)
and [`vrfkit_bytes.h`](https://github.com/yakisoba0728/vrfkit/blob/main/crates/vrfkit-ffi/include/vrfkit_bytes.h)
together. Including `vrfkit.h` provides all 12 declarations. Earlier ABI 1
libraries lack the four buffer readers, so deploy the matching library.

```text
uint32_t vrfkit_abi_version(void);
const char *vrfkit_status_message(VrfkitStatus code);
VrfkitStatus vrfkit_version(VrfkitBuffer *out);
VrfkitStatus vrfkit_inspect_path(const char *path_utf8, bool redact_identifiers, VrfkitBuffer *out);
VrfkitStatus vrfkit_validate_path(const char *path_utf8, VrfkitBuffer *out);
VrfkitStatus vrfkit_gameplay_path(const char *path_utf8, VrfkitBuffer *out);
VrfkitStatus vrfkit_vrfview_path(const char *path_utf8, uint16_t sample_hz, bool gzip, VrfkitBuffer *out);
void vrfkit_buffer_free(VrfkitBuffer buf);
VrfkitStatus vrfkit_inspect_bytes(const uint8_t *data, size_t len, bool redact_identifiers, VrfkitBuffer *out);
VrfkitStatus vrfkit_validate_bytes(const uint8_t *data, size_t len, VrfkitBuffer *out);
VrfkitStatus vrfkit_gameplay_bytes(const uint8_t *data, size_t len, VrfkitBuffer *out);
VrfkitStatus vrfkit_vrfview_bytes(const uint8_t *data, size_t len, uint16_t sample_hz, bool gzip, VrfkitBuffer *out);
```

The status message is a borrowed, NUL-terminated ASCII string valid while
the library remains loaded. Never free it. Each call taking `out` returns
an owned buffer on success. `vrfkit_version` returns the package version
as UTF-8 bytes. Inspection, validation and gameplay return compact JSON
with `schema_version` 1 and no final LF.

- Passing `true` to either inspection function sets the friendly name,
  timestamp and branch to `null`, even for a registered branch.
- For validation, OK means a report exists. Require `block_verdict` equal
  to `passed` before accepting the result.
- C gameplay exposes `players`, `rounds`, `deaths`, `awarded_rounds`,
  `unknown_events` and a top-level `block_verdict`. Use the CLI or Python
  SDK for the full gameplay v1 document consumed by the analytics tools.
- Viewer conversion takes an explicit rate (12 for the default) and gzip
  flag. Plain JSON ends at `}`. Gzip includes a final LF inside the member.

Use a readable, NUL-terminated UTF-8 path disjoint from the writable,
aligned and exclusive output slot. Keep the path and file stable until
return. Release any previous allocation before reusing the slot.

For `*_bytes` pass a non-null pointer to `len` initialized bytes in one
allocation. Keep them readable, unchanged and separate from `out` until
return. The library retains no input pointer. Empty buffers and lengths
above `VRFKIT_MAX_INPUT_BYTES` (256 MiB) fail with `VRFKIT_STATUS_REPLAY`
for otherwise valid arguments. The input buffer cap applies only to
`*_bytes`.

A valid output slot is cleared on failure. Results have an explicit byte
length and no trailing NUL. Pass the original pointer and length pair
**by value** exactly once to the same library's `vrfkit_buffer_free(out)`. The pointer form
`vrfkit_buffer_free(&out)` is a type error in ABI 1. Never use the host
allocator or reuse the bytes after release. A null data pointer or zero
length is inert. Invalid non-null pointers violate the caller contract.

| `VrfkitStatus` (32-bit unsigned) | Header constant | Meaning |
| --- | --- | --- |
| 0 | `VRFKIT_STATUS_OK` | Report or version available |
| 1 | `VRFKIT_STATUS_NULL_POINTER` | Null path, input buffer or output slot |
| 2 | `VRFKIT_STATUS_INVALID_UTF8` | Path is invalid UTF-8 |
| 3 | `VRFKIT_STATUS_INVALID_RATE` | Sample rate exceeds 1000 |
| 4 | `VRFKIT_STATUS_IO` | I/O failure |
| 5 | `VRFKIT_STATUS_REPLAY` | Replay could not be decoded |
| 6 | `VRFKIT_STATUS_SERIALIZATION` | Result could not be serialized |
| 7 | `VRFKIT_STATUS_INTERNAL_PANIC` | Internal panic caught at the ABI boundary |

On MSVC use the DLL's `.dll.lib` import library for dynamic linkage.
The static `.lib` has separate link requirements. For static clients
query the matching target with `cargo rustc --locked --lib -- --print=native-static-libs`
from the standalone crate and use the reported native libraries.

## Node.js, Go and .NET

### Node.js

Use [`@vrfkit/node`](https://github.com/yakisoba0728/vrfkit/blob/main/crates/vrfkit-node/README.md)
on Node.js 18 or later. Run `npm run build`, `npm test` and `npm pack`
in `crates/vrfkit-node` on the deployment platform. The native Node-API 8
addon supports CommonJS and ESM, with TypeScript declarations.
`supportedBuilds()` lists all registered branches. The async `Path` and
`Bytes` methods accept files and byte views respectively, including
`timelinePath(path, categories?)` and `timelineBytes(buf, categories?)`
(`"all"` for 23 categories or `"everything"` for 34). With the default
`{ redact: true }`, all four inspection methods return a null branch.
Check `passed` before interpreting a validation result.

```js
import { validatePath, gameplayPath } from "@vrfkit/node";

export async function readMatch(path) {
  const check = await validatePath(path);
  if (!check.passed) throw new Error(check.verdict);
  return JSON.parse(await gameplayPath(path));
}
```

### Go

The [Go package](https://github.com/yakisoba0728/vrfkit/blob/main/bindings/go/README.md)
uses cgo. `InspectBytes(data, true)` returns `([]byte, error)`. Pass
`true` explicitly for redaction.

### .NET

The [`Vrfkit.Net` package](https://github.com/yakisoba0728/vrfkit/blob/main/bindings/csharp/README.md)
targets .NET 8 or later. `Replay.ValidateBytes(data)` returns validation
JSON. Inspection enables redaction by default.

Both wrappers follow the [C ABI](#c-abi) inspection policy, accept file
paths and memory, copy native results and free the original buffers.
Deploy the matching ABI 1 shared library for the host architecture.
Check `block_verdict` in validation JSON.
