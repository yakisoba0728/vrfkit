# Rust API and bindings

Depend on the `vrfkit` facade for application code. Pick the least detailed
output that answers the question. A **completed match** reconciles evidence
across time. An **event stream** delivers observations immediately. A
**record visitor** exposes the wire evidence needed to audit a result.

## Install and select features

For a native consumer next to a source checkout, add this dependency and
adjust the path for your project. Use Rust 1.86.0 or a compatible newer
compiler with edition 2024.

```toml
[dependencies]
vrfkit = { path = "../vrfkit/crates/vrfkit", default-features = false }
```

| Selection | Library behavior | CLI availability |
| --- | --- | --- |
| `default-features = false` | Container, records, reader and gameplay. The engine enables portable Oodle decoding. | Native `inspect`, `validate`, `diag`, `gameplay` |
| `vrfview` | Add viewer projection and plain JSON. | Core commands |
| `vrfview-gzip` | Also enable reproducible gzip using the Rust flate2 backend. | Core commands |
| `vrfview-browser` | Viewer plus browser read and projection limits. Select alone for bare Wasm. | Browser library path |
| `export` (default) | Include `vrfview-gzip` and native Arrow, Parquet and Zstandard export. | Native core plus `vrfview` and `export` |

Cargo features combine. Disable defaults to avoid selecting export when
requesting just one viewer feature. Native paths, prefetch, transactions and
the binary are target-specific. The dedicated worker uses
`wasm32-unknown-unknown` with no WASI, files, native threads, gzip or
columnar writer. For the framing-only container crate, disabling its own
default `oodle` feature is a separate choice.

## Read a match

```rust
use vrfkit::gameplay::{self, MatchError, MatchSummary};
use vrfkit::ReadError;

fn load_match(path: &str) -> Result<MatchSummary, ReadError<MatchError>> {
    let decoded = gameplay::read_path(path)?;
    Ok(decoded.value)
}
```

Use `gameplay::read(&bytes)` for an in-memory slice. Both entry points
return `Result<Decoded<MatchSummary>, ReadError<MatchError>>`. The `value`
is the gameplay projection. The `summary` describes the replay traversal
and can include sensitive metadata. Keep it private.

The match projection uses the main stream, tracked rewards, round results
and movement counts. Use it for the final roster, played rounds versus
unplayed awards, spike custody, corroborated deaths, actor wake evidence
and late credit. A successful read may still contain ambiguous references,
unknown signals and missing evidence. Consult coverage and loss counts
before presenting rates. For a stable public JSON shape, use
[gameplay v1](USAGE.md#gameplay) or the SDK's `gameplay_json`.

## Subscribe to gameplay

```rust
use vrfkit::gameplay::GameplayEvent;

fn run() -> Result<(), vrfkit::ReadError<()>> {
    let path = "match.vrf";
    let mut sink = |e: GameplayEvent| { println!("{} ms", e.time_ms); Ok::<_, ()>(()) };
    vrfkit::gameplay::stream_path(path, &mut sink)?;
    Ok(())
}

fn main() {
    if run().is_err() {
        eprintln!("Discard provisional observations");
    }
}
```

`gameplay::stream(&bytes, &mut sink)` and native
`gameplay::stream_path(path, &mut sink)` return
`Result<EventCounts, ReadError<S::Error>>`. A matching `FnMut` implements
`GameplayEventSink`. For a stateful subscriber, implement the trait
directly. The following sink retains a scalar and rejects an observation
before it would exceed its own budget.

```rust
use vrfkit::gameplay::{GameplayEvent, GameplayEventSink};

struct Counter {
    seen: u64,
    limit: u64,
}

impl GameplayEventSink for Counter {
    type Error = &'static str;

    fn on_event(&mut self, _event: GameplayEvent) -> Result<(), Self::Error> {
        if self.seen >= self.limit {
            return Err("event limit");
        }
        self.seen += 1;
        Ok(())
    }
}
```

Events are owned, redacted and main-stream only. `ordinal: u64` preserves
delivery order, `time_ms: u32` is a replay time in milliseconds, and
`kind: GameplayKind` identifies the observation.

| Observation | Interpretation |
| --- | --- |
| `RoundStarted`, `SwitchTeams`, `RoundPhaseObserved` | A native marker or phase write. Preserve repeats and clock regressions. |
| `CharacterDeath`, `CharacterUltimateUsed` | An observed event with replay-local references. A late correction can change final attribution. |
| `SpikePlanted`, `SpikeDefused`, `SpikeExploded` | Objective signals. Resolve custody and round membership with the completed match. |

The stream never reads checkpoints, generates identities or sorts by time.
Unknown evidence contributes to counts. Unresolved references stay
unresolved. The first sink rejection stops delivery and returns
`ReadError::Consumer(error)`. A later decode failure invalidates success
even if several callbacks ran. Stage derived results until the call
returns `Ok`. A callback that pushes every event into a vector takes memory
proportional to the match.

### World doors

`vrfkit::gameplay::doors` exposes the opt-in `Builder` from
`vrf_game::world::doors`. Select its requirements on a dedicated reader,
visit the records, then finish on a successful summary. Default gameplay,
event subscriptions and the CLI do not request this projection.

| Exact 13.11 observation | Property table | Independent function table |
| --- | --- | --- |
| Bind, Breeze and Fracture proximity door, `TimedDoorEvac_C` | `DoorState` handle 17 and `Transition` 18, bounded 3-bit and 2-bit values | Empty `MulticastRoundBegin`, function 0 |
| Ascent A Heaven window, `RespawningDestructible_C` | `bHidden` 1 and `IsAlive` 15, including explicit false | Inherited `OnDie` 0 and empty `RoundBeginBroadcast` 1 |

Full receiver and function paths must match their declarations. A handle
alone is insufficient. Do not infer a position, use a wall plate as a door
witness, or carry a measurement over to a neighboring branch. The
[upstream change](https://github.com/michel-giehl/ValorantReplayParser/pull/27)
describes the original observations.

## Inspect records

Use this layer when a projection omits the evidence you need. This example
counts callbacks without retaining any packet buffers.

```rust
use vrfkit::{ReadOptions, ReplayEvent, ReplayReader};

fn visit(bytes: &[u8]) -> Result<usize, vrfkit::ReadError<()>> {
    let reader = ReplayReader::new(ReadOptions::default());
    let mut seen = 0;
    let mut visitor = |_: ReplayEvent<'_>| {
        seen += 1;
        Ok::<_, ()>(())
    };
    reader.read(bytes, &mut visitor)?;
    Ok(seen)
}
```

### Sources and ownership

- `ReplayReader::default()` takes the default read options. Use
  `ReplayReader::new(options)` to configure an immutable reader.
- `read` accepts `&[u8]`. `read_seek` uses a seekable source and `read_path`
  opens a local file on native targets. Pass a mutable visitor last.
  `read_bounded` buffers a nonseekable source up to the encoded byte limit
  and probes one byte beyond the limit **before any callback**. The byte
  budget excludes consumer memory and decoded expansion.
- A `ReplayVisitor` supplies `type Error` and
  `visit(&mut self, event: ReplayEvent<'_>) -> Result<(), Self::Error>`.
  A closure that works for every callback lifetime also qualifies.
  Metadata appears once, followed by physical `ContainerEvent`, `Records`
  and, if enabled, `Checkpoint` events. Borrowed rows, byte spans and the
  packet's final schema expire when the callback returns. Copy only what
  must outlive it.
- On success a read returns a `ReplaySummary` after pending partials are
  finalized. A `RecordSink: ReplayVisitor` additionally defines `Output`
  and `finish(self, summary: &ReplaySummary) -> Result<Self::Output, Self::Error>`.
  `project` and `project_path` consume the sink, call `finish` once after a
  successful traversal and return `Decoded<Output>`. On failure discard all
  provisional work.
- A builder's `requirements()` describes the `ReadOptions` it needs.
  Preserve the union of requested routes when combining consumers. Check
  each builder's finish result before publishing any combined projection.

### Options, errors and units

| Read option | Default and effect |
| --- | --- |
| `with_checkpoints` | `Skip`. `Include` enables independent snapshots in file order. |
| `with_movement` | `Rows`. `Counts` retains totals without rows. `RowsWithWire` adds wire evidence. |
| `with_routes` | Optional capture is disabled. A disabled capture differs from an enabled one with no matches. |
| `with_schema_limits` | Bound schema storage and rebuild work per registry. Keep separate limits on bytes and retained consumer data. |

`ReadError::InputLimit { limit }` identifies a bounded input refusal.
`ReadError::Replay(fault)` covers replay and source errors.
`ReadError::Consumer(error)` preserves the consumer's own error. Match the
variants and expose fixed diagnostics. Source error strings may contain
paths or payload data.

Keep byte offsets, bit lengths, milliseconds and frame times distinct.
Native limits include 16,384 packet bits, 4,096 channels and partial chains,
256 KiB per partial and 64 MiB across partials. Preserve raw fallback rows
and checked prefix lengths when a type cannot be resolved. A layout miss
today can be invalidated by the next schema generation.

### Checkpoints

`CheckpointReader::open(path)` indexes native file locations.
`checkpoints()` preserves original ordinals. `at_or_before(time_ms)`
chooses the latest header start at or before the query, breaking ties
toward the later ordinal. `at_or_after(time_ms)` chooses the earliest
eligible start and earlier ordinal. `in_window(range)` preserves file order
and the requested inclusive or exclusive bounds.

Call `read` on the selected index to decode the snapshot and obtain its
own summary. Retry or select another checkpoint after an error. Header
start time and decoded frame time can differ. Indexed field offsets start
locally at zero. Streamed checkpoint offsets advance cumulatively. Keep
the original checkpoint ordinal in either case. Each snapshot starts a
new registry, channel state and declarations. Preserve empty blocks and
final partials. Never join actor identities across these streams.

## Viewer and export

Add `features = ["vrfview-gzip"]` to the dependency for both JSON and gzip.
Select the sample rate before decoding.

```rust
use vrfkit::vrfview::{self, Options, SampleRate};

fn render(path: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let rate = SampleRate::try_from(12_u16)?;
    let options = Options::default().with_sample_rate(rate);
    let decoded = vrfview::read_path(path, options)?;
    let mut json = Vec::new();
    decoded.value.write_json(&mut json)?;
    Ok(json)
}
```

`vrfview::read(&bytes, options)` also returns a decoded `Bundle`.
`Bundle::write_json` and, under `vrfview-gzip`, `Bundle::write_gzip` take
`&mut impl Write`. Default 12 Hz, integer 1–1000 Hz or 0 for all distinct
timestamps. A rate of 1001 is invalid. Ties use stable per-player ordinals.
Forced samples and clock resets survive projection. Native JSON has a
single trailing LF. Gzip encloses that same LF and uses level 5, mtime 0,
OS 255 and no filename. Check final writer and flush errors.

With `export` enabled, use `vrfkit::export` for the Arrow and Parquet
surface and `vrfkit::native::publish(ExportRequest)` for a native
transaction and `ExportReceipt`. Respect cancellation and preserve the old
destination on failure. See the [table inventory](USAGE.md#export).
For embedded CLI dispatch, `vrfkit::cli::run` accepts the argument slice
**including argv[0]**, stdout and stderr writers. Inspect the returned exit
code, especially for `validate`.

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

- A source may be a local path or replay bytes. Prefer a path for large
  inputs and immutable `bytes` for owned data. `max_input_bytes` defaults
  to `vrfkit.MAX_INPUT_BYTES` (256 MiB). Use a positive integer no greater
  than that limit. Mutable buffers can require a defensive copy.
- `inspect` and `gameplay` return dictionaries. `inspect_json` and
  `gameplay_json` return JSON text. `redact_identifiers=True` is the
  default. Gameplay omits direct identifiers in either mode. Treat
  inspection with redaction disabled as private.
- `validate(source)` returns the main-stream verdict, status and counts.
  Read the verdict even after a successful call. Use `version()`,
  `abi_info()` and `supported_routes()` to identify the linked capabilities.
- `stream_gameplay(source, on_event, *, max_input_bytes=MAX_INPUT_BYTES)`
  returns `EventCounts`. Callbacks receive frozen events with snake_case
  discriminants, matching Rust ordinals and milliseconds. Return `None`.
  Raising stops the read immediately and preserves the original exception.
  Decode releases the interpreter between callbacks and signal checks.
- `to_vrfview_bytes(source, *, sample_hz=12, gzip=False, max_input_bytes=MAX_INPUT_BYTES)`
  returns native JSON bytes with LF, optionally gzipped. Boolean options
  require booleans. `sample_hz` must be an integer from 0 to 1000.
- Catch `VrfError` for SDK failures. More specific exceptions include
  `VrfInputError`, `VrfLimitError`, `VrfContainerError`, `VrfDecodeError`
  and `VrfUnsupportedVersionError`. Handle application callback exceptions
  separately. Avoid exposing exception contents in shared logs.

## Browser worker

Use the `@vrfkit/browser` ABI 1 ES module in a fresh dedicated worker.
For a local build install the Wasm target, matching wasm-bindgen CLI 0.2.126
and Binaryen 123. Build from the checkout root so Cargo applies the
`--max-memory=268435456` linker setting. The following prepares web assets
in a new local directory.

```sh
rustup target add --toolchain 1.86.0 wasm32-unknown-unknown
cargo +stable install --locked --version 0.2.126 wasm-bindgen-cli
cargo +1.86.0 build --locked --release --target wasm32-unknown-unknown -p vrfkit-wasm
wasm-bindgen --target web --out-dir build/web target/wasm32-unknown-unknown/release/vrfkit_wasm.wasm
mv build/web/vrfkit_wasm_bg.wasm build/bound.wasm
wasm-opt build/bound.wasm -O3 --strip-debug --strip-producers -o build/web/vrfkit_wasm_bg.wasm
```

Serve `vrfkit_wasm.js` and the optimized module together, with the module
named `vrfkit_wasm_bg.wasm` and served as `application/wasm`. Map the
package import in the [quick start](../README.md#five-quick-starts) to
that JS entry point in your bundler. For direct browser modules, save
this worker beside the assets and load it with `{ type: "module" }`.
Admit a single immutable local Blob, remove the name with `file.slice()`
and request confirmation at 48 MiB or more before sending it to the worker.

```js
import init, { abi_version, convert_vrf_to_vrfview_json } from "./vrfkit_wasm.js";

self.onmessage = async ({ data: blob }) => {
  try {
    const size = blob.size;
    if (!Number.isSafeInteger(size) || size < 1 || size > 64 * 1024 * 1024) throw 1;
    const { memory } = await init();
    if (abi_version() !== 1) throw new Error("ABI mismatch");
    const reader = new FileReaderSync();
    const readAt = (offset, length) =>
      new Uint8Array(reader.readAsArrayBuffer(blob.slice(offset, offset + length)));
    const progress = (phase, done, total) => { self.postMessage({ phase, done, total }); };
    const json = convert_vrf_to_vrfview_json(size, readAt, progress, true);
    if (memory.buffer.byteLength > 240 * 1024 * 1024) throw 10;
    self.postMessage({ json }, [json.buffer]);
  } catch (error) {
    const code = Number.isInteger(error) && error >= 1 && error <= 15 ? error : 0;
    self.postMessage({ code });
  } finally {
    self.close();
  }
};
```

`convert_vrf_to_vrfview_json(fileBytes, readAt, progress, redact?)` is
synchronous. Pass primitive `true` or omit the final argument. Other values
except `undefined` fail before I/O. Each read must synchronously return
an exact, fresh, zero-offset `Uint8Array` covering a fixed, unshared buffer
disjoint from module memory. Never return a Promise or a view into Wasm.
Read windows are at most 256 KiB. Two passes over the same Blob can seek
backward or skip ranges.

Progress returns `undefined`. Phases 1 (evidence) and 2 (movement) run
from 0 through the input length. Phase 3 (assembly) sends `(3, 0, 0)`.
The host cancels by terminating the worker. Discard stale jobs and traps.
On success, validate the transferred bytes and redacted provenance before
replacing the current view. The result is independent of module memory,
12 Hz, main only and uncompressed. Append one LF for native plain JSON
byte comparison. Do not interpret catalog strings as network locations.

| Bound | Limit |
| --- | --- |
| Input and independent result | 64 MiB and 32 MiB |
| Linear memory | 3,840 pages soft limit, 4,096 hard (240 and 256 MiB). JS allocations are separate. |
| Movement | Future minima per 256 moves, at most 8,192 pending, 384,000 retained samples |
| Projection | 64 players, 256 rounds, 4,096 mapped resets, 128,000 states, 65,536 events and 16,384 loadouts |
| Per pass | 65,536 chunks, 32 MiB per ReplayData body and plain chunk, 512 MiB total plain data, 1 MiB per event payload, 16 MiB total event payloads |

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
cc -std=c11 -Wall -Wextra -Icrates/vrfkit-ffi/include client.c -Lcrates/vrfkit-ffi/target/release -lvrfkit_ffi -o client
LD_LIBRARY_PATH=crates/vrfkit-ffi/target/release ./client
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
    return failed;
}
```

`vrfkit_abi_version` and `vrfkit_status_message` return an integer and a
static string respectively. Never free the message. `vrfkit_version`,
`vrfkit_inspect_path`, `vrfkit_validate_path`, `vrfkit_gameplay_path` and
`vrfkit_vrfview_path` write an owned `VrfkitBuffer` on success. Inspection
takes a redaction boolean. Viewer conversion takes a `uint16_t` sample rate
and gzip boolean. For validation, OK means a report exists. Read its
`block_verdict` before accepting the input.

Use a readable, NUL-terminated UTF-8 path disjoint from the writable,
aligned and exclusive output slot. A valid output slot is cleared on
failure. Results have an explicit byte length and no trailing NUL. Pass
the original pointer and length pair **by value** exactly once to the
same library's `vrfkit_buffer_free(out)`. The pointer form
`vrfkit_buffer_free(&out)` is a type error in ABI 1. Never use the host
allocator or reuse the bytes after release. A null data pointer or zero
length is inert. Invalid non-null pointers violate the caller contract.

| `VrfkitStatus` (32-bit unsigned) | Meaning |
| --- | --- |
| 0 | OK |
| 1, 2, 3 | Null pointer, invalid UTF-8, invalid sample rate |
| 4, 5, 6 | I/O, replay or serialization failure |
| 7 | Internal panic |

On MSVC use the DLL's `.dll.lib` import library for dynamic linkage.
The static `.lib` has separate link requirements. For static clients
query the matching target with `cargo rustc --locked --lib -- --print=native-static-libs`
from the standalone crate and use the reported native libraries.

## Migrating from v0.9.0

The CLI and manifest producer retain the 0.9.0 contract. Treat this source
rewrite as a Rust API migration even when the displayed producer version
matches. Pin a reviewed source revision.

| Previous usage | Migration |
| --- | --- |
| Construct the unit `ReplayReader` and pass per-call options or `read_with_options` | Construct `ReplayReader::new(options)`. Pass `&mut visitor` and use `read` or the appropriate source method. |
| Boolean checkpoint and movement flags | Select checkpoint scope and movement detail explicitly. Revisit schema limits and route requirements. |
| Manual lifecycle and summary plumbing | Use `RecordSink::finish` after a successful traversal via `project` or `project_path`. Split `Decoded` into `value` and `summary`. |
| Project raw native events in every packet callback | Subscribe with `GameplayEventSink` for owned observations. Keep the record visitor for evidence that needs raw context. |
| `vrfview::Options::with_sample_hz` and reads on the options object | Validate `SampleRate` first and pass `Options` to `vrfview::read` or `read_path`. Write the returned bundle explicitly. |
| `run_cli` writing to process streams | Pass argument zero and both writers to `cli::run`. Handle command errors separately from the validation verdict. |
| Standalone analysis scripts under `tools/` | Use [`vrfkit_tools` routes](USAGE.md#python-commands). Only the [24 bridge adapters](REVIEW_V1.md#bridge-adapters) keep their old filenames. |

The browser and C ABIs stay at 1. The Python binding API stays at 1 and adds
synchronous streaming. Rebuild clients against the corresponding header,
stubs or JS module and rerun the cross-language checks before deployment.
